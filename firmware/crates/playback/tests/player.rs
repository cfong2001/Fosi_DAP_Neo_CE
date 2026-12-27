//! The player's state machine against a fake core 1 whose tracks are
//! synthetic: each frame's bytes name its track and frame number.

use neo_link::{Chunk, Codec, Eq, Event, Flush, Format, LinkError, Micros, Status, Tag};
use neo_playback::dsp::{
    Cross, Design, Dsp, EqSettings, Preamp, ReplayGain, RgMode, RgSettings, replay_gain, times,
    to_q28,
};
use neo_playback::{Clock, Core1, Error, Notice, Player, Queue, Repeat, Sink, Stage, Transport};
use std::collections::VecDeque;

const F44: Format = Format {
    rate: 44100,
    channels: 2,
    bits: 16,
};
const F8K: Format = Format {
    rate: 8000,
    channels: 2,
    bits: 16,
};
const RING: usize = 4096;

#[derive(Clone, Copy, Debug)]
struct Track {
    id: u8,
    codec: Codec,
    format: Format,
    frames: u32,
    open: Status,
    /// How the stream ends, and after how many frames.
    end: (Status, u32),
    /// Core 1 faults once this many frames are out.
    fault_at: Option<u32>,
}

fn track(id: u8, codec: Codec, format: Format, frames: u32) -> Track {
    Track {
        id,
        codec,
        format,
        frames,
        open: Status::Ok,
        end: (Status::End, frames),
        fault_at: None,
    }
}

/// Frame `i` of track `id`: `[id, i, i >> 8, 0]`.
fn pcm(t: &Track, frames: std::ops::Range<u32>) -> Vec<u8> {
    frames
        .flat_map(|i| [t.id, i as u8, (i >> 8) as u8, 0])
        .collect()
}

#[derive(Debug, Clone, Copy)]
enum Cmd {
    Open(Codec, Track, Tag, Flush),
    Seek(u32),
    Close(Flush),
}

#[derive(Default)]
struct Fake {
    /// Codec masks of the program images.
    loaded: Option<u32>,
    ready: bool,
    booting: bool,
    /// Whether a stream was open since the program was loaded: then those
    /// whose `open` is `State` need it loaded again.
    used: bool,
    pending: Option<Cmd>,
    events: VecDeque<Event>,
    ring: VecDeque<(Tag, Format, Vec<u8>)>,
    live: Option<(Tag, Track, u32)>,
    open: Option<(Tag, Track)>,
    loads: Vec<Codec>,
    opens: Vec<(Tag, Flush)>,
    closes: Vec<Flush>,
    /// Commands posted, the one that started the live segment, the one
    /// the EQ is set for, and the EQ: core 1's filter, whose state
    /// outlives a reload as core 1's does.
    seq: u32,
    seg: u32,
    eq_for: Option<u32>,
    dsp: Dsp,
}

impl Fake {
    fn held(&self) -> usize {
        self.ring.iter().map(|s| s.2.len()).sum()
    }

    /// Streams with a record, as the link keeps them: each until its last
    /// byte is read, and the live one from its OPEN.
    fn streams(&self) -> usize {
        let unread = self.ring.iter().filter(|s| !s.2.is_empty()).count();
        let live = self.live.is_some_and(|(tag, ..)| {
            self.ring
                .back()
                .is_none_or(|s| s.0 != tag || s.2.is_empty())
        });
        unread + usize::from(live)
    }
}

impl Core1 for Fake {
    type Input = Track;
    fn carries(&self, codec: Codec) -> bool {
        self.loaded == Some(codec.bit())
    }
    fn is_ready(&self) -> bool {
        self.ready
    }
    fn busy(&self) -> bool {
        self.pending.is_some()
    }
    fn load(&mut self, codec: Codec, _: Micros) -> Result<(), Error> {
        self.loads.push(codec);
        *self = Fake {
            loaded: Some(codec.bit()),
            booting: true,
            loads: std::mem::take(&mut self.loads),
            opens: std::mem::take(&mut self.opens),
            closes: std::mem::take(&mut self.closes),
            dsp: std::mem::take(&mut self.dsp),
            ..Fake::default()
        };
        Ok(())
    }
    fn open(&mut self, codec: Codec, t: Track, tag: Tag, flush: Flush) -> Result<(), LinkError> {
        assert!(self.ready && self.pending.is_none());
        if flush == Flush::Keep && !self.can_follow() {
            return Err(LinkError::Busy);
        }
        self.opens.push((tag, flush));
        self.seq += 1;
        self.pending = Some(Cmd::Open(codec, t, tag, flush));
        Ok(())
    }
    fn seek(&mut self, frame: u32) -> Result<(), LinkError> {
        assert!(self.pending.is_none() && self.open.is_some());
        self.seq += 1;
        self.pending = Some(Cmd::Seek(frame));
        Ok(())
    }
    fn close(&mut self, flush: Flush) -> Result<(), LinkError> {
        assert!(self.pending.is_none());
        self.closes.push(flush);
        self.seq += 1;
        self.pending = Some(Cmd::Close(flush));
        Ok(())
    }
    fn poll(&mut self, _: Micros) -> Result<(), LinkError> {
        if self.booting {
            self.booting = false;
            self.ready = true;
            self.events.push_back(Event::Ready);
            return Ok(());
        }
        match self.pending.take() {
            Some(Cmd::Open(codec, t, tag, flush)) => {
                self.live = None;
                if flush == Flush::Discard {
                    self.ring.clear();
                }
                let status = if self.carries(codec) {
                    let fresh = !core::mem::replace(&mut self.used, true);
                    if fresh && t.open == Status::State {
                        Status::Ok
                    } else {
                        t.open
                    }
                } else {
                    Status::Unsupported
                };
                if status != Status::Ok {
                    self.open = None;
                    self.events.push_back(Event::OpenFailed { tag, status });
                } else {
                    self.seg = self.seq;
                    self.live = Some((tag, t, 0));
                    self.open = Some((tag, t));
                    let (format, total_frames) = (t.format, Some(t.frames));
                    self.events.push_back(Event::Opened {
                        tag,
                        format,
                        total_frames,
                    });
                }
            }
            Some(Cmd::Seek(frame)) => {
                let (tag, t) = self.open.unwrap();
                self.ring.clear();
                if frame > t.frames {
                    self.live = None;
                    let status = Status::Range;
                    self.events.push_back(Event::SeekFailed { tag, status });
                } else {
                    self.seg = self.seq;
                    self.live = Some((tag, t, frame));
                    self.events.push_back(Event::Seeked { tag, frame });
                }
            }
            Some(Cmd::Close(flush)) => {
                self.live = None;
                self.open = None;
                if flush == Flush::Discard {
                    self.ring.clear();
                }
                self.events.push_back(Event::Closed);
            }
            None => {
                let held = self.held();
                let Some((tag, t, next)) = &mut self.live else {
                    return Ok(());
                };
                let room = ((RING - held) / 4) as u32;
                let n = room.min(t.end.1 - *next).min(100);
                if n > 0 && self.eq_for != Some(self.seg) {
                    // No frame before the segment's EQ.
                    return Ok(());
                }
                if t.fault_at.is_some_and(|f| *next + n >= f) {
                    return Err(LinkError::Fault { pc: 0x100 });
                }
                let mut bytes = pcm(t, *next..*next + n);
                self.dsp.process(&mut bytes, t.format);
                *next += n;
                match self.ring.back_mut() {
                    Some(seg) if seg.0 == *tag => seg.2.extend(bytes),
                    _ => self.ring.push_back((*tag, t.format, bytes)),
                }
                if *next == t.end.1 {
                    let (tag, status) = (*tag, t.end.0);
                    self.live = None;
                    self.events.push_back(Event::Ended { tag, status });
                }
            }
        }
        Ok(())
    }
    fn event(&mut self) -> Option<Event> {
        self.events.pop_front()
    }
    fn front(&mut self) -> Option<(Tag, Format)> {
        if matches!(
            self.pending,
            Some(Cmd::Seek(_)) | Some(Cmd::Open(.., Flush::Discard))
        ) {
            return None;
        }
        while self.ring.front().is_some_and(|s| s.2.is_empty()) {
            self.ring.pop_front();
        }
        self.ring.front().map(|s| (s.0, s.1))
    }
    fn read_pcm(&mut self, buf: &mut [u8]) -> Result<Option<Chunk>, LinkError> {
        let Some((tag, format)) = self.front() else {
            return Ok(None);
        };
        let seg = &mut self.ring.front_mut().unwrap().2;
        let n = seg.len().min(buf.len()) / 4 * 4;
        if n == 0 {
            return Ok(None);
        }
        buf[..n].copy_from_slice(&seg[..n]);
        seg.drain(..n);
        Ok(Some(Chunk {
            tag,
            format,
            bytes: n,
        }))
    }
    fn pcm_held(&mut self) -> u32 {
        self.held() as u32
    }
    fn can_follow(&mut self) -> bool {
        self.streams() < neo_link::MAX_STREAMS
    }
    fn stop(&mut self) {
        self.ready = false;
        self.loaded = None;
        self.live = None;
        self.open = None;
        self.pending = None;
        self.ring.clear();
    }
    fn set_eq(&mut self, eq: &Eq<'_>) -> bool {
        // As the link: the segment an OPEN or SEEK posted starts, else the
        // live one.
        let target = match self.pending {
            Some(Cmd::Open(..) | Cmd::Seek(_)) => self.seq,
            Some(Cmd::Close(_)) => return false,
            None if self.live.is_some() => self.seg,
            None => return false,
        };
        if self.eq_for == Some(target) {
            // A change within the segment crossfades, as on core 1.
            if !self.dsp.change(eq.bands, eq.gain, eq.warm) {
                self.dsp = Dsp::new();
                self.dsp.set_coefs(eq.bands);
                self.dsp.set_gain(eq.gain);
            }
            return true;
        }
        if eq.reset {
            self.dsp.reset();
        }
        self.eq_for = Some(target);
        self.dsp.set_coefs(eq.bands);
        self.dsp.set_gain(eq.gain);
        true
    }
}

/// A sink that plays 1000 bytes per poll.
#[derive(Default)]
struct TestSink {
    played: Vec<u8>,
    pending: VecDeque<u8>,
    paused: bool,
    formats: Vec<Format>,
    volume: u8,
    /// Each change asked for while something was pending, and the bytes
    /// pending then.
    changes: Vec<(Format, usize)>,
    /// Polls a pause still fades for: it plays on through them.
    fade: u32,
    /// Plays 200 bytes per poll, slower than core 1 decodes.
    slow: bool,
}

impl Sink for TestSink {
    fn configure(&mut self, format: Format) {
        // A change of rate waits for the sink to play out; the rest joins.
        let joins = self.formats.last().is_some_and(|f| f.rate == format.rate);
        assert!(joins || self.pending.is_empty());
        self.formats.push(format);
    }
    fn change(&mut self, next: Format) -> bool {
        self.changes.push((next, self.pending.len()));
        self.formats.last().is_some_and(|f| f.rate == next.rate)
    }
    fn space(&self) -> usize {
        8192 - self.pending.len()
    }
    fn write(&mut self, pcm: &[u8]) {
        self.pending.extend(pcm);
    }
    fn pending(&self) -> usize {
        self.pending.len()
    }
    fn pause(&mut self, paused: bool) {
        self.paused = paused;
    }
    fn fading(&self) -> bool {
        self.fade > 0
    }
    fn flush(&mut self) {
        self.pending.clear();
    }
    fn set_volume(&mut self, volume: u8) {
        self.volume = volume;
    }
}

/// The tracks, the ReplayGain tags of the first few, and the files opened.
struct Tracks(Vec<Option<Track>>, Vec<ReplayGain>, usize);

impl Queue for Tracks {
    type Input = Track;
    fn tracks(&self) -> usize {
        self.0.len()
    }
    fn open(&mut self, i: usize) -> Option<(Codec, Track)> {
        self.2 += 1;
        self.0[i].map(|t| (t.codec, t))
    }
    fn replay_gain(&self, i: usize) -> ReplayGain {
        self.1.get(i).copied().unwrap_or_default()
    }
}

struct NoClock;

impl Clock for NoClock {
    fn now(&self) -> Micros {
        0
    }
}

type P = Player<Fake, TestSink, Tracks, NoClock>;

fn player(tracks: Vec<Option<Track>>) -> P {
    Player::new(
        Fake::default(),
        TestSink::default(),
        Tracks(tracks, Vec::new(), 0),
        NoClock,
    )
}

/// One poll, then the sink plays 1000 bytes unless paused.
fn step(p: &mut P, notices: &mut Vec<Notice>) {
    p.poll();
    while let Some(n) = p.event() {
        notices.push(n);
    }
    let sink = p.sink_mut();
    if !sink.paused {
        let n = sink.pending.len().min(if sink.slow { 200 } else { 1000 });
        let played: Vec<u8> = sink.pending.drain(..n).collect();
        sink.played.extend(played);
    }
}

/// Steps until `done`, handing over any EQ design the player asks for at
/// once. With the `deferred-designs` feature on, as `cargo test --workspace`
/// turns it on for the device crate, the player never designs one itself.
fn run_until(p: &mut P, notices: &mut Vec<Notice>, mut done: impl FnMut(&P) -> bool) {
    for _ in 0..100_000 {
        step(p, notices);
        if let Some((eq, rate)) = p.wanted_design() {
            p.install_design(eq, rate, &Design::new(&eq, rate));
        }
        if done(p) || notices.last() == Some(&Notice::QueueEnded) {
            return;
        }
    }
    panic!("never done; stage {:?}", p.stage());
}

fn run(p: &mut P) -> Vec<Notice> {
    let mut notices = Vec::new();
    p.play();
    run_until(p, &mut notices, |_| false);
    notices
}

#[test]
fn same_program_tracks_join_in_the_ring() {
    let ts = [
        track(1, Codec::Flac, F44, 1000),
        track(2, Codec::Flac, F44, 333),
        track(3, Codec::Flac, F44, 2000),
    ];
    let mut p = player(ts.iter().copied().map(Some).collect());
    let notices = run(&mut p);
    let want: Vec<u8> = ts.iter().flat_map(|t| pcm(t, 0..t.frames)).collect();
    assert_eq!(p.sink().played, want);
    assert_eq!(p.sink().formats, [F44]);
    let fake = p.core1_mut();
    assert_eq!(fake.loads, [Codec::Flac]);
    assert_eq!(
        fake.opens,
        [(0, Flush::Discard), (1, Flush::Keep), (2, Flush::Keep)]
    );
    assert_eq!(fake.closes, [Flush::Keep]);
    use Notice::*;
    assert_eq!(
        notices,
        [
            TrackStarted(0),
            TrackStarted(1),
            TrackStarted(2),
            QueueEnded
        ]
    );
}

#[test]
fn short_tracks_past_the_links_stream_records_wait_and_join() {
    // Twelve tracks of 100 to 133 frames: while paused, the ring takes all
    // of more tracks than the link keeps records for. Each further track
    // waits for a record and joins the one before it with no byte lost or
    // added.
    let ts: Vec<Track> = (0..12)
        .map(|i| track(i + 1, Codec::Flac, F44, 100 + 3 * u32::from(i)))
        .collect();
    let mut p = player(ts.iter().copied().map(Some).collect());
    let mut notices = Vec::new();
    p.play();
    run_until(&mut p, &mut notices, |p| !p.sink().played.is_empty());
    p.pause();
    let mut waited = 0;
    run_until(&mut p, &mut notices, |p| {
        waited += usize::from(matches!(p.stage(), Stage::Following(_)));
        // The playing track's length outlasts those opened ahead of it.
        let playing = ts[p.position().0].frames;
        assert_eq!(p.audible().unwrap().1, Some(playing));
        waited > 100
    });
    p.play();
    run_until(&mut p, &mut notices, |_| false);
    let want: Vec<u8> = ts.iter().flat_map(|t| pcm(t, 0..t.frames)).collect();
    assert_eq!(p.sink().played, want);
    assert_eq!(p.core1_mut().loads, [Codec::Flac]);
    assert_eq!(started(&notices), (0..12).collect::<Vec<_>>());
    assert!(!notices.iter().any(|n| matches!(n, Notice::TrackFailed(..))));
}

#[test]
fn a_skip_to_the_opened_next_track_reads_no_file_again() {
    let ts = [
        track(1, Codec::Flac, F44, 5000),
        track(2, Codec::Flac, F44, 300),
    ];
    let mut p = player(ts.iter().copied().map(Some).collect());
    let mut notices = Vec::new();
    p.play();
    // Track 0 decodes and track 1 is open to follow it.
    run_until(&mut p, &mut notices, |p| {
        p.stage() == Stage::Decoding(0) && p.queue().2 == 2
    });
    p.next();
    run_until(&mut p, &mut notices, |_| false);
    assert_eq!(p.queue().2, 2, "each file opened once");
    let fake = p.core1_mut();
    assert_eq!(fake.opens, [(0, Flush::Discard), (1, Flush::Discard)]);
    assert!(notices.contains(&Notice::TrackStarted(1)));
}

#[test]
fn another_program_or_format_waits_for_the_ring_and_the_sink() {
    let ts = [
        track(1, Codec::Wav, F44, 1500),
        track(2, Codec::Mp3, F44, 700),
        track(3, Codec::Mp3, F8K, 900),
    ];
    let mut p = player(ts.iter().copied().map(Some).collect());
    run(&mut p);
    let want: Vec<u8> = ts.iter().flat_map(|t| pcm(t, 0..t.frames)).collect();
    assert_eq!(p.sink().played, want);
    assert_eq!(p.sink().formats, [F44, F8K]);
    assert_eq!(p.core1_mut().loads, [Codec::Wav, Codec::Mp3]);
    assert_eq!(p.transport(), Transport::Stopped);
}

#[test]
fn a_format_the_sink_joins_is_set_at_once_and_one_it_cannot_after_an_end() {
    let mono = Format { channels: 1, ..F44 };
    let ts = [
        track(1, Codec::Mp3, F44, 1500),
        track(2, Codec::Mp3, mono, 700),
        track(3, Codec::Mp3, F8K, 900),
    ];
    let mut p = player(ts.iter().copied().map(Some).collect());
    p.sink_mut().slow = true;
    run(&mut p);
    let want: Vec<u8> = ts.iter().flat_map(|t| pcm(t, 0..t.frames)).collect();
    assert_eq!(p.sink().played, want);
    assert_eq!(p.sink().formats, [F44, mono, F8K]);
    let changes = &p.sink().changes;
    // The channel change: asked once, with track 1 still pending.
    assert_eq!(changes.iter().filter(|c| c.0 == mono).count(), 1);
    // The rate change: asked on each poll until track 2 has played out.
    let to_8k: Vec<usize> = changes.iter().filter(|c| c.0 == F8K).map(|c| c.1).collect();
    assert!(to_8k.len() > 1 && to_8k.iter().all(|&n| n > 0), "{to_8k:?}");
}

#[test]
fn bad_tracks_are_skipped_and_their_good_frames_kept() {
    let mut refused = track(2, Codec::Flac, F44, 100);
    refused.open = Status::Format;
    let mut broken = track(3, Codec::Flac, F44, 1000);
    broken.end = (Status::Format, 250);
    let mut crashes = track(4, Codec::Flac, F44, 1000);
    crashes.fault_at = Some(300);
    let good = track(5, Codec::Flac, F44, 400);
    let first = track(1, Codec::Flac, F44, 500);
    let mut p = player(vec![
        Some(first),
        Some(refused),
        None,
        Some(broken),
        Some(crashes),
        Some(good),
    ]);
    let notices = run(&mut p);
    let played = &p.sink().played;
    let before_crash: Vec<u8> = [pcm(&first, 0..500), pcm(&broken, 0..250)].concat();
    assert!(played.starts_with(&before_crash));
    assert!(played.ends_with(&pcm(&good, 0..400)));
    use Notice::*;
    let failed: Vec<Notice> = notices
        .iter()
        .filter(|n| matches!(n, TrackFailed(..)))
        .copied()
        .collect();
    assert_eq!(
        failed,
        [
            TrackFailed(1, Error::Decode(Status::Format)),
            TrackFailed(2, Error::Unreadable),
            TrackFailed(3, Error::Decode(Status::Format)),
            TrackFailed(4, Error::Link(LinkError::Fault { pc: 0x100 })),
        ]
    );
    // The fault took core 1 down: the program loads again for track 5.
    assert_eq!(p.core1_mut().loads, [Codec::Flac, Codec::Flac]);
    assert_eq!(notices.last(), Some(&QueueEnded));
}

#[test]
fn a_queue_where_nothing_plays_ends() {
    let mut t = track(1, Codec::Flac, F44, 100);
    t.open = Status::Unsupported;
    let mut p = player(vec![Some(t), None, Some(t)]);
    let notices = run(&mut p);
    assert_eq!(notices.last(), Some(&Notice::QueueEnded));
    assert!(p.sink().played.is_empty());
}

/// Core 1's program can say that it needs loading again before it plays a
/// stream (core1/ABI.md, `CE_ERR_STATE`): the track plays, after the one
/// before it and from a place in it.
#[cfg(feature = "map")]
#[test]
fn a_program_that_lent_its_room_is_loaded_again() {
    let a = track(1, Codec::Aac, F44, 3000);
    let mut b = track(2, Codec::Aac, F44, 3000);
    b.open = Status::State;
    let mut p = player(vec![Some(a), Some(b), Some(a)]);
    let notices = run(&mut p);
    assert!(
        !notices.iter().any(|n| matches!(n, Notice::TrackFailed(..))),
        "{notices:?}"
    );
    assert_eq!(p.core1_mut().loads, [Codec::Aac; 2]);
    let whole = [a, b, a].map(|t| pcm(&t, 0..3000)).concat();
    assert_eq!(p.sink().played, whole);

    let mut p = player(vec![Some(a), Some(b)]);
    let mut notices = Vec::new();
    p.play();
    run_until(&mut p, &mut notices, |p| p.position().1 >= 1000);
    let before = p.sink().played.len();
    p.jump(1);
    p.seek(2000);
    run_until(&mut p, &mut notices, |_| false);
    assert_eq!(p.core1_mut().loads, [Codec::Aac; 2]);
    assert!(p.sink().played[before..].ends_with(&pcm(&b, 2000..3000)));
}

#[test]
fn pause_holds_and_stop_then_play_restarts_the_track() {
    let a = track(1, Codec::Wav, F8K, 4000);
    let b = track(2, Codec::Wav, F8K, 100);
    let mut p = player(vec![Some(a), Some(b)]);
    let mut notices = Vec::new();
    p.play();
    run_until(&mut p, &mut notices, |p| p.position().1 >= 1000);
    p.pause();
    let at = p.position();
    for _ in 0..50 {
        step(&mut p, &mut notices);
    }
    assert_eq!(p.position(), at);
    p.stop();
    for _ in 0..5 {
        step(&mut p, &mut notices);
    }
    assert_eq!(p.core1_mut().closes, [Flush::Discard]);
    let played_before = p.sink().played.len();
    p.play();
    run_until(&mut p, &mut notices, |_| false);
    let after = &p.sink().played[played_before..];
    assert_eq!(after, [pcm(&a, 0..4000), pcm(&b, 0..100)].concat());
}

/// While a pause fades out the sink still plays, so the player still
/// writes; then it holds, and the resume loses no frame.
#[test]
fn a_fading_pause_is_fed_until_it_is_silent() {
    let a = track(1, Codec::Wav, F8K, 4000);
    let mut p = player(vec![Some(a)]);
    let mut notices = Vec::new();
    p.play();
    run_until(&mut p, &mut notices, |p| p.position().1 >= 1000);
    p.sink_mut().fade = 3;
    p.pause();
    let at = p.position().1;
    for _ in 0..3 {
        p.poll();
        let sink = p.sink_mut();
        sink.fade -= 1;
        let n = sink.pending.len().min(1000);
        assert!(n > 0, "the fade ran dry");
        sink.played
            .extend(sink.pending.drain(..n).collect::<Vec<_>>());
    }
    let held = p.position().1;
    assert!(held > at);
    for _ in 0..50 {
        step(&mut p, &mut notices);
    }
    assert_eq!(p.position().1, held, "then it holds");
    p.play();
    run_until(&mut p, &mut notices, |_| false);
    assert!(p.sink().played == pcm(&a, 0..4000));
}

#[test]
fn the_filters_cost_counts_the_limiter_and_the_crossfeed() {
    let cost = |cross, enabled, gain: i32| {
        let mut p = player(vec![Some(track(1, Codec::Wav, F44, 4000))]);
        p.queue_mut().1 = vec![ReplayGain {
            track_gain: Some(gain),
            ..ReplayGain::default()
        }];
        p.set_eq(EqSettings {
            enabled,
            gains: [10; 31],
            preamp: Preamp::Auto,
        });
        p.set_replay_gain(RgSettings {
            mode: RgMode::Track,
            preamp: 0,
            clip_protect: true,
        });
        p.set_crossfeed(cross);
        p.play();
        run_until(&mut p, &mut Vec::new(), |p| p.position().1 >= 1000);
        p.filter_cost()
    };
    assert_eq!(cost(Cross::Off, false, 0), 0, "nothing runs");
    assert_eq!(cost(Cross::Off, false, -3000), 4);
    assert_eq!(cost(Cross::Light, false, 0), 6);
    assert_eq!(cost(Cross::Off, true, 0), 31);
    assert_eq!(cost(Cross::Strong, true, 0), 33);
}

#[test]
fn previous_restarts_after_three_seconds_and_goes_back_before() {
    let a = track(1, Codec::Wav, F8K, 1000);
    let b = track(2, Codec::Wav, F8K, 40_000);
    let mut p = player(vec![Some(a), Some(b)]);
    let mut notices = Vec::new();
    p.play();
    run_until(&mut p, &mut notices, |p| p.position() >= (1, 8_000));
    p.previous();
    run_until(&mut p, &mut notices, |p| p.position() == (0, 1000));
    p.next();
    run_until(&mut p, &mut notices, |p| p.position() >= (1, 30_000));
    p.previous();
    run_until(&mut p, &mut notices, |p| {
        p.position().0 == 1 && (1..30_000).contains(&p.position().1)
    });
    use Notice::*;
    let started: Vec<_> = notices
        .iter()
        .filter(|n| matches!(n, TrackStarted(_)))
        .collect();
    assert_eq!(
        started,
        [
            &TrackStarted(0),
            &TrackStarted(1),
            &TrackStarted(0),
            &TrackStarted(1),
            &TrackStarted(1)
        ]
    );
}

#[test]
fn seek_resumes_at_the_frame_and_past_the_end_moves_on() {
    let a = track(1, Codec::Wav, F8K, 3000);
    let b = track(2, Codec::Wav, F8K, 200);
    let mut p = player(vec![Some(a), Some(b)]);
    let mut notices = Vec::new();
    p.play();
    run_until(&mut p, &mut notices, |p| p.position().1 >= 500);
    p.seek(2500);
    run_until(&mut p, &mut notices, |p| {
        p.stage() == Stage::Decoding(0) && p.position().1 >= 2600
    });
    let played = &p.sink().played;
    let at = played
        .windows(4)
        .position(|w| w == pcm(&a, 2500..2501))
        .unwrap();
    assert!(played[at..].starts_with(&pcm(&a, 2500..2600)));
    // Before it, the frames played up to the seek, from the start.
    assert_eq!(played[..at], pcm(&a, 0..(at / 4) as u32));
    p.seek(99_999);
    run_until(&mut p, &mut notices, |_| false);
    assert!(notices.contains(&Notice::TrackFailed(0, Error::Decode(Status::Range))));
    assert!(p.sink().played.ends_with(&pcm(&b, 0..200)));
}

#[test]
fn volume_reaches_the_sink() {
    let mut p = player(vec![Some(track(1, Codec::Wav, F44, 10))]);
    p.set_volume(77);
    assert_eq!(p.sink().volume, 77);
}

#[test]
fn eq_and_replay_gain_change_at_the_exact_track_boundary() {
    let ts = [
        track(1, Codec::Wav, F44, 1500),
        track(2, Codec::Wav, F44, 700),
        track(3, Codec::Mp3, F8K, 900),
    ];
    let mut p = player(ts.iter().copied().map(Some).collect());
    let gain = |mdb| ReplayGain {
        track_gain: Some(mdb),
        ..ReplayGain::default()
    };
    p.queue_mut().1 = vec![gain(-3000), gain(2500)];
    let mut gains = [0; 31];
    gains[4] = 60;
    gains[25] = -45;
    let eq = EqSettings {
        enabled: true,
        gains,
        preamp: Preamp::Fixed(-30),
    };
    let rg = RgSettings {
        mode: RgMode::Track,
        preamp: 0,
        clip_protect: true,
    };
    p.set_eq(eq);
    p.set_replay_gain(rg);
    run(&mut p);
    // The same chain by hand: state runs on across the gapless join and
    // starts afresh at the format change; each track has its own gain.
    let mut want = Vec::new();
    let mut dsp = Dsp::new();
    let mut last = None;
    for (i, t) in ts.iter().enumerate() {
        let design = Design::new(&eq, t.format.rate);
        if last != Some(t.format) {
            dsp.reset();
            dsp.set_bands(&design);
            last = Some(t.format);
        }
        let tags = p.queue().1.get(i).copied().unwrap_or_default();
        dsp.set_gain(to_q28(times(design.preamp, replay_gain(rg, tags))));
        let mut pcm = pcm(t, 0..t.frames);
        dsp.process(&mut pcm, t.format);
        want.extend(pcm);
    }
    assert_eq!(p.sink().played.len(), want.len());
    assert!(p.sink().played == want, "the PCM is not the chain's");
    assert_ne!(
        want,
        ts.iter()
            .flat_map(|t| pcm(t, 0..t.frames))
            .collect::<Vec<_>>()
    );
}

/// Core 1 keeps the EQ's state across a program reload, so a join of one
/// format runs on through it; a seek starts afresh.
#[test]
fn the_eq_state_runs_on_across_a_reload_and_starts_afresh_at_a_seek() {
    let ts = [
        track(1, Codec::Wav, F44, 1200),
        track(2, Codec::Mp3, F44, 800),
    ];
    let mut p = player(ts.iter().copied().map(Some).collect());
    let mut gains = [0; 31];
    gains[2] = 90;
    gains[17] = -70;
    let eq = EqSettings {
        enabled: true,
        gains,
        preamp: Preamp::Auto,
    };
    p.set_eq(eq);
    run(&mut p);
    assert_eq!(p.core1_mut().loads, [Codec::Wav, Codec::Mp3]);
    let design = Design::new(&eq, F44.rate);
    let mut dsp = Dsp::new();
    dsp.set_bands(&design);
    dsp.set_gain(to_q28(design.preamp));
    let mut want = Vec::new();
    for t in &ts {
        let mut pcm = pcm(t, 0..t.frames);
        dsp.process(&mut pcm, t.format);
        want.extend(pcm);
    }
    assert!(
        p.sink().played == want,
        "the join through the reload is not the chain's"
    );

    // A seek: the segment from frame 500 starts from silence.
    let mut p = player(vec![Some(ts[0])]);
    p.set_eq(eq);
    let mut notices = Vec::new();
    p.play();
    run_until(&mut p, &mut notices, |p| p.sink().played.len() >= 4 * 300);
    p.seek(500);
    run_until(&mut p, &mut notices, |_| false);
    let mut dsp = Dsp::new();
    dsp.set_bands(&design);
    dsp.set_gain(to_q28(design.preamp));
    let mut tail = pcm(&ts[0], 500..ts[0].frames);
    dsp.process(&mut tail, F44);
    assert!(
        p.sink().played.ends_with(&tail),
        "the seek did not start afresh"
    );
}

fn started(notices: &[Notice]) -> Vec<usize> {
    notices
        .iter()
        .filter_map(|n| match n {
            Notice::TrackStarted(t) => Some(*t),
            _ => None,
        })
        .collect()
}

#[test]
fn repeat_all_wraps_gapless_and_repeat_one_plays_the_track_again() {
    let a = track(1, Codec::Wav, F8K, 300);
    let b = track(2, Codec::Wav, F8K, 200);
    let mut p = player(vec![Some(a), Some(b)]);
    p.set_repeat(Repeat::All);
    let mut notices = Vec::new();
    p.play();
    run_until(&mut p, &mut notices, |p| p.sink().played.len() >= 4 * 1500);
    assert_eq!(started(&notices)[..4], [0, 1, 0, 1]);
    let one_lap = [pcm(&a, 0..300), pcm(&b, 0..200)].concat();
    assert_eq!(p.sink().played[..2 * one_lap.len()], one_lap.repeat(2));
    // Every join was gapless: OPENs after the first kept the ring.
    assert!(p.core1_mut().opens[1..].iter().all(|o| o.1 == Flush::Keep));

    let mut p = player(vec![Some(a), Some(b)]);
    p.set_repeat(Repeat::One);
    let mut notices = Vec::new();
    p.play();
    run_until(&mut p, &mut notices, |p| p.sink().played.len() >= 3 * 1200);
    assert_eq!(started(&notices)[..3], [0, 0, 0]);
    assert_eq!(p.sink().played[..3 * 1200], pcm(&a, 0..300).repeat(3));
    assert!(
        p.position().1 <= 300,
        "the position starts again with the track"
    );
    // A skip still moves on; stopping ends the repeats.
    p.next();
    run_until(&mut p, &mut notices, |p| p.position().0 == 1);
    p.set_repeat(Repeat::Off);
    let notices = run(&mut p);
    assert_eq!(notices.last(), Some(&Notice::QueueEnded));
}

/// Deferred designs: the player asks for each rate's design as the stream
/// opens and waits for it at a change of rate, so what reaches the sink
/// is what an immediate design gives, word for word.
#[test]
fn deferred_designs_are_asked_for_and_waited_for() {
    let ts = [
        track(1, Codec::Wav, F44, 1500),
        track(2, Codec::Mp3, F8K, 900),
    ];
    let mut gains = [0; 31];
    gains[3] = 45;
    gains[20] = -60;
    let eq = EqSettings {
        enabled: true,
        gains,
        preamp: Preamp::Auto,
    };
    let mut now = player(ts.iter().copied().map(Some).collect());
    now.set_eq(eq);
    run(&mut now);
    let mut p = player(ts.iter().copied().map(Some).collect());
    p.defer_designs();
    p.set_eq(eq);
    let mut notices = Vec::new();
    let mut asked = Vec::new();
    p.play();
    while notices.last() != Some(&Notice::QueueEnded) {
        step(&mut p, &mut notices);
        if let Some((e, rate)) = p.wanted_design() {
            asked.push(rate);
            // Handed over a few polls late, as from another context.
            if asked.len() % 3 == 0 {
                p.install_design(e, rate, &Design::new(&e, rate));
            }
        }
    }
    assert_eq!(p.sink().played, now.sink().played);
    asked.dedup();
    // 48 kHz is asked for ahead, once 44.1 kHz is in: the other family.
    assert_eq!(asked, [F44.rate, 48_000, F8K.rate]);
}

/// The other rate family's design is made ahead, so a change from 44.1 to
/// 48 kHz finds its design waiting.
#[test]
fn a_change_of_rate_family_finds_its_design_ready() {
    let f48 = Format {
        rate: 48_000,
        ..F44
    };
    let ts = [
        track(1, Codec::Wav, F44, 1500),
        track(2, Codec::Mp3, f48, 900),
    ];
    let mut gains = [0; 31];
    gains[8] = 50;
    let eq = EqSettings {
        enabled: true,
        gains,
        preamp: Preamp::Auto,
    };
    let mut p = player(ts.iter().copied().map(Some).collect());
    p.defer_designs();
    p.set_eq(eq);
    let mut notices = Vec::new();
    let mut asked = Vec::new();
    p.play();
    while notices.last() != Some(&Notice::QueueEnded) {
        step(&mut p, &mut notices);
        if let Some((e, rate)) = p.wanted_design() {
            asked.push(rate);
            p.install_design(e, rate, &Design::new(&e, rate));
        }
    }
    // Each asked for once: 48 kHz before its stream opened.
    assert_eq!(asked, [F44.rate, f48.rate]);
    assert_eq!(started(&notices), [0, 1]);
}

#[test]
fn a_rebuilt_queue_renumbers_the_playing_track_without_a_break() {
    // A queue of the one resumed track, while the library is rebuilt.
    let resumed = track(7, Codec::Flac, F44, 4000);
    let mut p = player(vec![Some(resumed)]);
    let mut notices = Vec::new();
    p.play();
    run_until(&mut p, &mut notices, |p| {
        p.stage() == Stage::Decoding(0) && p.sink().played.len() > 2000
    });
    // The rebuilt library has it at place 2, then two more tracks.
    let after = track(8, Codec::Flac, F44, 500);
    let last = track(9, Codec::Flac, F44, 300);
    let first = track(1, Codec::Flac, F44, 100);
    p.queue_mut().0 = vec![
        Some(first),
        Some(first),
        Some(resumed),
        Some(after),
        Some(last),
    ];
    assert!(p.requeue(2));
    assert_eq!(p.position().0, 2);
    run_until(&mut p, &mut notices, |_| false);
    let want: Vec<u8> = [resumed, after, last]
        .iter()
        .flat_map(|t| pcm(t, 0..t.frames))
        .collect();
    assert_eq!(
        p.sink().played,
        want,
        "one stream, gapless into the new queue"
    );
    use Notice::*;
    assert_eq!(
        notices,
        [
            TrackStarted(0),
            TrackStarted(3),
            TrackStarted(4),
            QueueEnded
        ]
    );
    // Under repeat one, the renumbered track plays again as itself.
    let mut p = player(vec![Some(resumed)]);
    p.set_repeat(Repeat::One);
    let mut notices = Vec::new();
    p.play();
    run_until(&mut p, &mut notices, |p| {
        p.stage() == Stage::Decoding(0) && p.sink().played.len() > 2000
    });
    p.queue_mut().0 = vec![Some(first), Some(resumed), Some(after)];
    assert!(p.requeue(1));
    let want: Vec<u8> = [resumed, resumed]
        .iter()
        .flat_map(|t| pcm(t, 0..t.frames))
        .collect();
    run_until(&mut p, &mut notices, |p| {
        p.sink().played.len() >= want.len()
    });
    assert_eq!(p.sink().played[..want.len()], want[..]);
    assert_eq!(p.position().0, 1);
    assert_eq!(notices, [Notice::TrackStarted(0), Notice::TrackStarted(1)]);
    // While a start waits, nothing changes.
    let mut p = player(vec![Some(resumed)]);
    p.play();
    p.queue_mut().0 = vec![Some(first), Some(resumed)];
    assert!(!p.requeue(1));
    assert_eq!(p.position().0, 0);
}

#[test]
fn a_track_queued_after_the_playing_one_follows_it_gapless() {
    let a = track(1, Codec::Flac, F44, 3000);
    let b = track(2, Codec::Flac, F44, 400);
    let x = track(3, Codec::Flac, F44, 500);
    let mut p = player(vec![Some(a), Some(b)]);
    let mut notices = Vec::new();
    p.play();
    assert!(!p.settled(), "a start is under way");
    run_until(&mut p, &mut notices, |p| {
        p.stage() == Stage::Decoding(0) && p.sink().played.len() > 2000
    });
    assert!(p.settled());
    // "Play next": x goes in at place 1, and what follows a is opened
    // again at its new place.
    let opened = p.queue().2;
    p.queue_mut().0.insert(1, Some(x));
    assert!(p.requeue(0));
    assert_eq!(p.queue().2, opened + 1);
    run_until(&mut p, &mut notices, |_| false);
    let want: Vec<u8> = [a, x, b].iter().flat_map(|t| pcm(t, 0..t.frames)).collect();
    assert_eq!(
        p.sink().played,
        want,
        "one stream, the queued track in place"
    );
    assert_eq!(started(&notices), [0, 1, 2]);
}

/// A queue edit while paused applies at once, whatever core 1 has gone on
/// to, and playback goes on from the frame heard last: the track, the one
/// queued, then the rest, not a word lost or played twice.
#[test]
fn a_queue_edit_while_paused_applies_and_loses_nothing() {
    let a = track(1, Codec::Flac, F44, 2600);
    let x = track(9, Codec::Flac, F44, 700);
    let next = |codec, frames| Some(track(2, codec, F44, frames));
    let cases = [
        ("core 1 decodes the next track", next(Codec::Flac, 3000)),
        ("it has decoded a short next track", next(Codec::Flac, 100)),
        (
            "the next track needs another program",
            next(Codec::Mp3, 3000),
        ),
        ("it was the last track", None),
    ];
    for (what, b) in cases {
        for repeat in [Repeat::Off, Repeat::One] {
            let mut p = player([Some(a), b].into_iter().filter(Option::is_some).collect());
            p.set_repeat(repeat);
            p.sink_mut().slow = true;
            let mut notices = Vec::new();
            p.play();
            run_until(&mut p, &mut notices, |p| {
                p.position().1 >= 1800
                    && p.position().0 == 0
                    && (!p.settled() || p.stage() == Stage::Closing)
                    && !matches!(p.stage(), Stage::Opening(..))
            });
            let what = format!("{what}, {repeat:?}, {:?}", p.stage());
            p.pause();
            for _ in 0..50 {
                step(&mut p, &mut notices);
            }
            let heard = (p.position().1 - p.sink().pending.len() as u64 / 4) as u32;
            let mut waited = 0;
            while !p.settled() {
                p.settle_paused();
                assert_eq!(p.position().0, 0, "{what}");
                assert_eq!(p.audible(), Some((44100, Some(2600))), "{what}");
                step(&mut p, &mut notices);
                waited += 1;
                assert!(waited < 100, "{what}: never settled");
            }
            // Reopened, it stands at the frame heard; what is still to
            // come of a track not reopened waits in the sink.
            let staged = p.sink().pending.len() as u64 / 4;
            assert_eq!(p.position(), (0, u64::from(heard) + staged), "{what}");
            p.queue_mut().0.insert(1, Some(x));
            assert!(p.requeue(0), "{what}");
            p.set_repeat(Repeat::Off);
            assert!(p.sink().played == pcm(&a, 0..heard), "{what}");
            p.play();
            run_until(&mut p, &mut notices, |_| false);
            let mut want = [pcm(&a, 0..2600), pcm(&x, 0..700)].concat();
            if let Some(b) = b {
                want.extend(pcm(&b, 0..b.frames));
            }
            assert!(
                p.sink().played == want,
                "{what}: {} bytes, not {}",
                p.sink().played.len(),
                want.len()
            );
        }
    }
}

/// Previous after a seek while paused starts the same track again.
#[test]
fn a_paused_seek_keeps_the_place_and_the_length() {
    let t = |id| Some(track(id, Codec::Flac, F8K, 40_000));
    let mut p = player(vec![t(1), t(2)]);
    let mut notices = Vec::new();
    p.jump(1);
    p.play();
    run_until(&mut p, &mut notices, |p| p.position().1 > 0);
    p.pause();
    p.seek(30_000);
    for _ in 0..20 {
        step(&mut p, &mut notices);
    }
    assert_eq!(p.position(), (1, 30_000));
    assert_eq!(p.audible(), Some((8000, Some(40_000))));
    p.previous();
    assert_eq!(p.position().0, 1);
}

/// A track queued while the last one plays out still plays.
#[test]
fn a_track_queued_after_the_last_ones_stream_ended_plays() {
    let a = track(1, Codec::Flac, F44, 2600);
    let x = track(9, Codec::Flac, F44, 700);
    let mut p = player(vec![Some(a)]);
    p.sink_mut().slow = true;
    let mut notices = Vec::new();
    p.play();
    run_until(&mut p, &mut notices, |p| p.stage() == Stage::Closing);
    assert!(p.settled());
    p.queue_mut().0.push(Some(x));
    assert!(p.requeue(0));
    run_until(&mut p, &mut notices, |_| false);
    assert_eq!(
        p.sink().played,
        [pcm(&a, 0..2600), pcm(&x, 0..700)].concat()
    );
}

fn settle(p: &mut P, n: &mut Vec<Notice>) -> bool {
    for _ in 0..3000 {
        if p.settled() {
            return true;
        }
        p.settle_paused();
        step(p, n);
    }
    false
}

/// settle_paused just after a gapless boundary: the last frames of the
/// track before still wait in the sink.
#[test]
fn settle_paused_keeps_the_previous_tracks_tail() {
    let a = track(1, Codec::Flac, F44, 3000);
    let b = track(2, Codec::Flac, F44, 60);
    let c = track(3, Codec::Flac, F44, 3000);
    let mut p = player(vec![Some(a), Some(b), Some(c)]);
    p.sink_mut().slow = true;
    let mut n = Vec::new();
    p.play();
    run_until(&mut p, &mut n, |p| p.position().0 == 1);
    p.pause();
    assert!(!p.settled());
    assert!(settle(&mut p, &mut n));
    p.play();
    run_until(&mut p, &mut n, |_| false);
    let want: Vec<u8> = [a, b, c].iter().flat_map(|t| pcm(t, 0..t.frames)).collect();
    assert_eq!(p.sink().played.len() / 4, want.len() / 4);
    assert!(p.sink().played == want);
}

/// Repeat one chosen while the track's stream has ended and its follower
/// waits (paused): the follower opened ahead must not play.
#[test]
fn set_repeat_after_the_stream_ended_drops_the_file_opened_ahead() {
    let a = track(1, Codec::Flac, F44, 900);
    let b = track(2, Codec::Flac, F44, 400);
    let mut p = player(vec![Some(a), Some(b)]);
    let mut n = Vec::new();
    p.play();
    run_until(&mut p, &mut n, |p| !p.sink().played.is_empty());
    p.pause();
    for _ in 0..200 {
        step(&mut p, &mut n);
    }
    assert_eq!(p.stage(), Stage::Following(0));
    p.set_repeat(Repeat::One);
    p.play();
    let two = 2 * 900 * 4;
    run_until(&mut p, &mut n, |p| p.sink().played.len() >= two);
    assert_eq!(p.position().0, 0, "repeat one went on to the next track");
}

/// A paused reopen at the very end of the track gives no PCM, so
/// `audible` stays empty; once core 1 is on the next track, a paused
/// queue edit never settles.
#[test]
fn a_reopen_at_the_tracks_end_can_still_settle_paused() {
    let a = track(1, Codec::Flac, F44, 100);
    let b = track(2, Codec::Mp3, F44, 1100);
    let mut p = player(vec![Some(a), Some(b)]);
    let mut n = Vec::new();
    p.play();
    run_until(&mut p, &mut n, |p| p.position().1 == 100);
    p.pause();
    // A queue edit: reopens `a` at its end.
    assert!(settle(&mut p, &mut n));
    assert_eq!(p.position(), (0, 100));
    // Play for a moment, pause again while the next program loads.
    p.play();
    run_until(&mut p, &mut n, |p| matches!(p.stage(), Stage::Booting(1)));
    p.pause();
    assert!(
        settle(&mut p, &mut n),
        "wedged: stage {:?} position {:?}",
        p.stage(),
        p.position()
    );
}

/// Random keys, queue edits and repeat changes: no wedge, no frame of a
/// track lost, doubled or out of place but where a key moved it.
#[test]
fn any_order_of_keys_and_edits_keeps_every_frame() {
    for seed in 1..=FUZZ {
        let mut s = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
        let mut r = move |n: u64| {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            (s >> 20) % n
        };
        let codec = |n| if n == 0 { Codec::Mp3 } else { Codec::Flac };
        let mut id = 0;
        let mut one = |r: &mut dyn FnMut(u64) -> u64| {
            id += 1;
            let long = [60, 400, 900, 3000][r(4) as usize];
            track(id, codec(r(4)), F44, long + r(40) as u32)
        };
        let tracks: Vec<Track> = (0..3).map(|_| one(&mut r)).collect();
        let mut p = player(tracks.into_iter().map(Some).collect());
        p.sink_mut().slow = r(2) == 0;
        let (mut n, mut keys, moves) = (Vec::new(), 0, r(2) == 0);
        p.play();
        for _ in 0..40 {
            for _ in 0..r(30) {
                step(&mut p, &mut n);
            }
            if p.transport() == Transport::Stopped {
                break;
            }
            match r(if moves { 8 } else { 5 }) {
                0 => p.pause(),
                1 | 2 => p.play(),
                3 | 4 => {
                    // A queue edit, as the device makes it.
                    for _ in 0..300 {
                        if p.settled() || p.transport() == Transport::Playing {
                            break;
                        }
                        p.settle_paused();
                        step(&mut p, &mut n);
                    }
                    let here = p.position().0;
                    if p.transport() == Transport::Paused {
                        assert!(p.settled(), "seed {seed}: {:?} never settled", p.stage());
                    }
                    if p.settled() {
                        let new = one(&mut r);
                        p.queue_mut().0.insert(here + 1, Some(new));
                        assert!(p.requeue(here));
                    }
                }
                5 => p.next(),
                6 => p.previous(),
                _ => p.seek(r(900) as u32),
            }
            keys += 1;
        }
        if p.transport() != Transport::Stopped {
            n.clear();
            p.play();
            run_until(&mut p, &mut n, |_| false);
        }
        assert_eq!(
            p.transport(),
            Transport::Stopped,
            "seed {seed}, {keys} keys"
        );
        if !moves {
            let want: Vec<u8> = p
                .queue_mut()
                .0
                .iter()
                .flatten()
                .flat_map(|t| pcm(t, 0..t.frames))
                .collect();
            let got = &p.sink().played;
            let same = got.iter().zip(&want).take_while(|(a, b)| a == b).count();
            assert!(
                *got == want,
                "seed {seed}: {} bytes, not {}; the first {same} are right",
                got.len(),
                want.len()
            );
        }
    }
}
const FUZZ: u64 = 2_000;
