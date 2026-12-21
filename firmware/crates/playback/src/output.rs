//! The output's small buffers and its gain ramps.
//!
//! PCM reaches I2S in two steps. The engine turns it into I2S words and
//! pushes them into a [`Staging`] queue; the DMAC's block interrupt then
//! moves half a ring at a time from there into the half of the I2S ring
//! that just played ([`Feed::fill`]). So what is heard trails the staging
//! queue by at most the two halves of the ring, and every change of gain
//! is applied there, at the last moment.
//!
//! The ramps ([`RAMP_MS`], linear in Q15) are the only place the output
//! differs from the PCM it is given:
//!
//! - A pause fades out over the next frames, then holds: silence, nothing
//!   taken from the queue. A resume fades the held frames back in.
//! - A flush (a skip, a seek, a stop) fades out what is queued, drops the
//!   rest, and fades in whatever is pushed after it.
//! - An end ([`Staging::end_here`], before a change of format the output
//!   cannot join without a gap) fades out the last frames queued before
//!   it, plays every one of them, and plays what is pushed after it as
//!   given. Running out after an end is no underrun.
//! - Everything else, a start included, plays as given, bit for bit.
//!
//! Frame `k` of a fade-out (from 0) is scaled by `UNIT - (k + 1) * step`
//! and frame `k` of a fade-in by `(k + 1) * step`, both clamped to
//! `0..=UNIT`, where `step` is `UNIT` over the ramp's frames, rounded up.

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU32, Ordering};

/// The length of every ramp.
pub const RAMP_MS: u32 = 2;
/// Full gain, Q15.
pub const UNIT: i32 = 1 << 15;

/// How a frame lies in I2S words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Width {
    /// A 16-bit frame in one word, left in the low half.
    Packed16,
    /// 24-bit samples, one left-justified word each, left then right.
    Word24,
}

impl Width {
    pub const fn words_per_frame(self) -> usize {
        match self {
            Width::Packed16 => 1,
            Width::Word24 => 2,
        }
    }
}

/// One I2S word scaled by `gain` (Q15), rounding toward minus infinity.
pub fn scale(word: u32, width: Width, gain: i32) -> u32 {
    match width {
        Width::Packed16 => {
            let half = |h: u32| ((i32::from(h as u16 as i16) * gain) >> 15) as u16 as u32;
            half(word & 0xFFFF) | half(word >> 16) << 16
        }
        Width::Word24 => (((i64::from(word as i32 >> 8) * i64::from(gain)) >> 15) as u32) << 8,
    }
}

/// A gain that ramps between silence and full one frame at a time.
#[derive(Clone, Copy, Debug)]
pub struct Fader {
    gain: i32,
    step: i32,
}

impl Fader {
    /// At full gain, with ramps of [`RAMP_MS`] at `rate`.
    pub fn new(rate: u32) -> Self {
        let frames = (rate * RAMP_MS / 1000).max(1) as i32;
        Fader {
            gain: UNIT,
            step: (UNIT + frames - 1) / frames,
        }
    }

    pub fn gain(&self) -> i32 {
        self.gain
    }

    /// The frames a ramp takes.
    pub fn frames(&self) -> u32 {
        (UNIT / self.step + i32::from(UNIT % self.step != 0)) as u32
    }

    fn step(&mut self, up: bool) -> i32 {
        self.gain = if up {
            (self.gain + self.step).min(UNIT)
        } else {
            (self.gain - self.step).max(0)
        };
        self.gain
    }
}

/// The I2S words between the engine, which pushes them, and the DMAC's
/// interrupt, which takes them. `N` is a power of two. Each counter is
/// written by one side only.
pub struct Staging<const N: usize> {
    words: UnsafeCell<[u32; N]>,
    /// Words pushed; the producer's.
    head: AtomicU32,
    /// Words taken or dropped; the consumer's.
    tail: AtomicU32,
    /// `head` at the last flush; the producer's.
    mark: AtomicU32,
    /// Flushes so far; the producer's.
    flushes: AtomicU32,
    /// `head` at the last end; the producer's.
    end: AtomicU32,
    /// Ends so far; the producer's.
    ends: AtomicU32,
}

// SAFETY: the producer writes only words in `head..tail + N` before
// releasing `head`, and the consumer reads only words in `tail..head` after
// acquiring it; `reset` runs only while no consumer does.
unsafe impl<const N: usize> Sync for Staging<N> {}

impl<const N: usize> Default for Staging<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> Staging<N> {
    const MASK: u32 = {
        assert!(N.is_power_of_two() && N <= 1 << 30);
        N as u32 - 1
    };

    pub const fn new() -> Self {
        Staging {
            words: UnsafeCell::new([0; N]),
            head: AtomicU32::new(0),
            tail: AtomicU32::new(0),
            mark: AtomicU32::new(0),
            flushes: AtomicU32::new(0),
            end: AtomicU32::new(0),
            ends: AtomicU32::new(0),
        }
    }

    /// Words pushed and not yet taken or dropped.
    pub fn len(&self) -> usize {
        let head = self.head.load(Ordering::Acquire);
        head.wrapping_sub(self.tail.load(Ordering::Acquire)) as usize
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn free(&self) -> usize {
        N - self.len()
    }

    /// Producer: pushes `n` words, the `i`th being `word(i)`. Call with
    /// `n` at most [`Staging::free`].
    pub fn push(&self, n: usize, mut word: impl FnMut(usize) -> u32) {
        debug_assert!(n <= self.free());
        let head = self.head.load(Ordering::Relaxed);
        let words = self.words.get().cast::<u32>();
        for i in 0..n {
            let at = head.wrapping_add(i as u32) & Self::MASK;
            // SAFETY: a free slot (see the Sync impl).
            unsafe { words.add(at as usize).write(word(i)) };
        }
        self.head
            .store(head.wrapping_add(n as u32), Ordering::Release);
    }

    /// Producer: the consumer is to fade out what is queued now and drop
    /// the rest; words pushed after this play after a fade-in.
    pub fn flush(&self) {
        self.mark
            .store(self.head.load(Ordering::Relaxed), Ordering::Relaxed);
        self.flushes.fetch_add(1, Ordering::Release);
    }

    /// Producer: the stream ends with what is queued now; the consumer
    /// fades out its last frames. Calling it again with nothing pushed
    /// since changes nothing.
    pub fn end_here(&self) {
        let head = self.head.load(Ordering::Relaxed);
        if self.ends.load(Ordering::Relaxed) != 0 && self.end.load(Ordering::Relaxed) == head {
            return;
        }
        self.end.store(head, Ordering::Relaxed);
        self.ends.fetch_add(1, Ordering::Release);
    }

    /// Drops everything, flushes noted or not. Only while no consumer runs.
    pub fn reset(&self) {
        let head = self.head.load(Ordering::Relaxed);
        self.mark.store(head, Ordering::Relaxed);
        self.tail.store(head, Ordering::Release);
    }

    /// Any reader: word `i` of the `n` around the next to be taken, half of
    /// them (or what is queued) still to come and the rest taken already,
    /// for a picture of the sound. The past stays until the producer comes
    /// round, so `n` is at most half of `N`; a word it replaces meanwhile
    /// reads as the old one or the new.
    pub fn around(&self, n: usize) -> impl Fn(usize) -> u32 + '_ {
        debug_assert!(n <= N / 2);
        let ahead = self.len().min(n / 2) & !1;
        let from = self
            .tail
            .load(Ordering::Acquire)
            .wrapping_add(ahead as u32)
            .wrapping_sub(n as u32);
        move |i| {
            let at = from.wrapping_add(i as u32) & Self::MASK;
            // SAFETY: inside the buffer, and a word is read whole.
            unsafe {
                self.words
                    .get()
                    .cast::<u32>()
                    .add(at as usize)
                    .read_volatile()
            }
        }
    }

    fn word(&self, at: u32) -> u32 {
        // SAFETY: the consumer reads only released words.
        unsafe {
            self.words
                .get()
                .cast::<u32>()
                .add((at & Self::MASK) as usize)
                .read()
        }
    }
}

/// What one fill did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Filled {
    /// Words taken from the queue into the half.
    pub words: usize,
    /// It ran out while playing a stream: an underrun, unless the stream
    /// has ended.
    pub short: bool,
}

/// The consumer: the interrupt's side of the output.
#[derive(Clone, Copy, Debug)]
pub struct Feed {
    width: Width,
    fader: Fader,
    /// The producer's flush count last acted on.
    seen: u32,
    /// Fading out up to this mark, then dropping to it.
    flushing: Option<u32>,
    /// Something was played since the last flush, end or start.
    primed: bool,
    /// The producer's end count last acted on.
    ends_seen: u32,
    /// Fading out the frames before this end.
    ending: Option<u32>,
}

impl Feed {
    /// For a stream of `width` at `rate`, at full gain: a start plays as
    /// given. `seen` is the queue's flush count now.
    pub fn new<const N: usize>(width: Width, rate: u32, staging: &Staging<N>) -> Self {
        Feed {
            width,
            fader: Fader::new(rate),
            seen: staging.flushes.load(Ordering::Acquire),
            flushing: None,
            primed: false,
            ends_seen: staging.ends.load(Ordering::Acquire),
            ending: None,
        }
    }

    pub fn fader(&self) -> &Fader {
        &self.fader
    }

    /// Fills `half` (whole frames) from `staging`: playing, or with
    /// `play` false, fading out to a hold.
    pub fn fill<const N: usize>(
        &mut self,
        half: &mut [u32],
        staging: &Staging<N>,
        play: bool,
    ) -> Filled {
        let flushes = staging.flushes.load(Ordering::Acquire);
        if flushes != self.seen {
            self.seen = flushes;
            self.flushing = Some(staging.mark.load(Ordering::Relaxed));
        }
        let ends = staging.ends.load(Ordering::Acquire);
        if ends != self.ends_seen {
            self.ends_seen = ends;
            self.ending = Some(staging.end.load(Ordering::Relaxed));
        }
        let head = staging.head.load(Ordering::Acquire);
        let mut tail = staging.tail.load(Ordering::Relaxed);
        let wpf = self.width.words_per_frame();
        let mut filled = Filled::default();
        let ramp = self.fader.frames() as usize * wpf;
        // The common case, as a copy: playing at full gain, enough queued,
        // no end within reach.
        if play
            && self.flushing.is_none()
            && self
                .ending
                .is_none_or(|end| end.wrapping_sub(tail) as usize >= half.len() + ramp)
            && self.fader.gain == UNIT
            && head.wrapping_sub(tail) as usize >= half.len()
        {
            for word in half.iter_mut() {
                *word = staging.word(tail);
                tail = tail.wrapping_add(1);
            }
            staging.tail.store(tail, Ordering::Release);
            self.primed = true;
            filled.words = half.len();
            return filled;
        }
        for frame in half.chunks_exact_mut(wpf) {
            if let Some(end) = self.ending {
                let left = end.wrapping_sub(tail) as i32;
                if left <= 0 {
                    // The stream ended: what follows plays as given.
                    self.ending = None;
                    self.primed = false;
                    self.fader.gain = UNIT;
                } else if play && self.flushing.is_none() && left as usize <= ramp {
                    let gain = self.fader.step(false);
                    self.take(frame, staging, &mut tail, gain, &mut filled);
                    continue;
                }
            }
            if let Some(mark) = self.flushing {
                if self.fader.gain > 0 && mark.wrapping_sub(tail) as usize >= wpf {
                    let gain = self.fader.step(false);
                    self.take(frame, staging, &mut tail, gain, &mut filled);
                    continue;
                }
                tail = mark;
                self.flushing = None;
                self.fader.gain = 0;
                self.primed = false;
            }
            let queued = head.wrapping_sub(tail) as usize >= wpf;
            if !play {
                if self.fader.gain > 0 && queued {
                    let gain = self.fader.step(false);
                    self.take(frame, staging, &mut tail, gain, &mut filled);
                } else {
                    frame.fill(0);
                }
            } else if queued {
                let gain = if self.fader.gain < UNIT {
                    self.fader.step(true)
                } else {
                    UNIT
                };
                self.take(frame, staging, &mut tail, gain, &mut filled);
                self.primed = true;
            } else {
                frame.fill(0);
                filled.short |= self.primed;
            }
        }
        staging.tail.store(tail, Ordering::Release);
        filled
    }

    fn take<const N: usize>(
        &self,
        frame: &mut [u32],
        staging: &Staging<N>,
        tail: &mut u32,
        gain: i32,
        filled: &mut Filled,
    ) {
        for word in frame.iter_mut() {
            let w = staging.word(*tail);
            *word = if gain == UNIT {
                w
            } else {
                scale(w, self.width, gain)
            };
            *tail = tail.wrapping_add(1);
        }
        filled.words += frame.len();
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;

    fn push(s: &Staging<64>, words: &[u32]) {
        s.push(words.len(), |i| words[i]);
    }

    #[test]
    fn scale_halves_each_sample() {
        assert_eq!(scale(0x8000_7FFF, Width::Packed16, UNIT / 2), 0xC000_3FFF);
        assert_eq!(scale(0x7FFF_FF00, Width::Word24, UNIT / 2), 0x3FFF_FF00);
        assert_eq!(scale(0x8000_0000, Width::Word24, 0), 0);
        assert_eq!(scale(0x1234_5600, Width::Word24, UNIT), 0x1234_5600);
    }

    #[test]
    fn around_reads_the_sound_on_both_sides_of_the_consumer() {
        let s: Staging<64> = Staging::new();
        let read = |n| {
            let word = s.around(n);
            (0..n).map(word).collect::<Vec<u32>>()
        };
        let mut feed = Feed::new(Width::Packed16, 48_000, &s);
        let mut out = [0; 40];
        let words: Vec<u32> = (1..=40).collect();
        push(&s, &words);
        assert_eq!(feed.fill(&mut out, &s, true).words, 40);
        let words: Vec<u32> = (41..=60).collect();
        push(&s, &words);
        // Taken up to 40: half before it, half still to come.
        assert_eq!(read(16), (33..=48).collect::<Vec<u32>>());
        // Fewer queued than half: the window ends at the last of them.
        assert_eq!(feed.fill(&mut out[..18], &s, true).words, 18);
        assert_eq!(read(16), (45..=60).collect::<Vec<u32>>());
        // It is a look: the queue still plays what is left.
        assert_eq!(s.len(), 2);
    }

    #[test]
    fn plays_exactly_then_counts_a_short_half() {
        let s: Staging<64> = Staging::new();
        let mut feed = Feed::new(Width::Packed16, 48_000, &s);
        let mut half = [0u32; 4];
        assert_eq!(
            feed.fill(&mut half, &s, true),
            Filled::default(),
            "unprimed: no underrun"
        );
        push(&s, &[1, 2, 3, 4, 5, 6]);
        assert_eq!(feed.fill(&mut half, &s, true).words, 4);
        assert_eq!(half, [1, 2, 3, 4]);
        let f = feed.fill(&mut half, &s, true);
        assert_eq!(
            (half, f),
            (
                [5, 6, 0, 0],
                Filled {
                    words: 2,
                    short: true
                }
            )
        );
    }

    #[test]
    fn pause_fades_out_holds_and_fades_back_in() {
        let s: Staging<64> = Staging::new();
        // 1 kHz: a ramp of two frames, step UNIT / 2.
        let mut feed = Feed::new(Width::Word24, 1000, &s);
        assert_eq!(feed.fader().frames(), 2);
        let w = 0x4000_0000;
        push(&s, &[w; 16]);
        let mut half = [0u32; 6];
        feed.fill(&mut half, &s, false);
        assert_eq!(
            half,
            [0x2000_0000, 0x2000_0000, 0, 0, 0, 0],
            "a frame at 1/2, one at 0, then held"
        );
        assert_eq!(s.len(), 12, "held frames stay queued");
        feed.fill(&mut half, &s, true);
        assert_eq!(half, [0x2000_0000, 0x2000_0000, w, w, w, w]);
    }

    #[test]
    fn flush_fades_out_drops_and_fades_in_what_follows() {
        let s: Staging<64> = Staging::new();
        let mut feed = Feed::new(Width::Packed16, 1000, &s);
        push(&s, &[0x4000_4000; 10]);
        s.flush();
        push(&s, &[0x2000_2000; 4]);
        let mut half = [0u32; 6];
        let f = feed.fill(&mut half, &s, true);
        assert_eq!(
            half,
            [
                0x2000_2000,
                0,
                0x1000_1000,
                0x2000_2000,
                0x2000_2000,
                0x2000_2000
            ],
            "two old frames fade out, the rest drop, the new fade in"
        );
        assert_eq!((f.words, f.short, s.len()), (6, false, 0));
    }

    #[test]
    fn an_end_fades_out_its_last_frames_and_plays_the_next_as_given() {
        let s: Staging<64> = Staging::new();
        // 1 kHz: a ramp of two frames, step UNIT / 2.
        let mut feed = Feed::new(Width::Word24, 1000, &s);
        let w = 0x4000_0000;
        push(&s, &[w; 8]);
        s.end_here();
        s.end_here();
        let mut half = [0u32; 6];
        let f = feed.fill(&mut half, &s, true);
        assert_eq!(half, [w, w, w, w, 0x2000_0000, 0x2000_0000]);
        assert!(!f.short);
        let f = feed.fill(&mut half, &s, true);
        assert_eq!(
            half,
            [0, 0, 0, 0, 0, 0],
            "the last frame at 0, then silence"
        );
        assert!(!f.short, "running out after an end is no underrun");
        push(&s, &[w; 6]);
        let f = feed.fill(&mut half, &s, true);
        assert_eq!((half, f.short), ([w; 6], false), "the next plays as given");
    }

    #[test]
    fn staging_wraps() {
        let s: Staging<64> = Staging::new();
        let mut feed = Feed::new(Width::Packed16, 48_000, &s);
        let mut out = Vec::new();
        let mut half = [0u32; 24];
        for round in 0..10u32 {
            push(&s, &(0..24).map(|i| round * 100 + i).collect::<Vec<_>>());
            feed.fill(&mut half, &s, true);
            out.extend_from_slice(&half);
        }
        assert_eq!(
            out,
            (0..10u32)
                .flat_map(|r| (0..24).map(move |i| r * 100 + i))
                .collect::<Vec<_>>()
        );
    }
}
