//! The playback engine: a [`Player`] plays a [`Queue`] through core 1
//! ([`Core1`]) into an output [`Sink`], with time from a [`Clock`].
//!
//! The player is two state machines side by side. [`Transport`] is what
//! the listener asked for: `Stopped`, `Playing` or `Paused`. [`Stage`] is
//! where core 1 is on the way there:
//!
//! - `Idle`: no stream for playback.
//! - `Booting(t)`: the program for track `t` is loading.
//! - `Opening(t, flush)`: OPEN is posted for `t`, with `Keep` for a
//!   gapless hand-off and `Discard` to start afresh.
//! - `Decoding(t)`: core 1 decodes `t`. The next track's file is already
//!   open and probed, so its OPEN follows `t`'s END at once.
//! - `Following(t)`: `t` ended while the PCM ring held as many streams as
//!   the link keeps, so the next OPEN waits until the oldest has played.
//! - `Seeking(t, frame)`: SEEK is posted.
//! - `Reloading(t)`: `t` needs another program, so the PCM ring drains
//!   into the sink before the load.
//! - `Closing`: the queue ended and the last PCM drains.
//!
//! PCM reaches the sink in stream order. A format change waits until the
//! sink has played what it holds, then reconfigures it and redesigns the
//! EQ for the new rate. Between tracks of one format nothing is dropped
//! or inserted, so the joins are exact to the sample, across a program
//! reload too. A track that will not open, ends in an error, or takes
//! core 1 down is reported and skipped.
//!
//! Core 1 runs the EQ and the track's ReplayGain on the PCM before it
//! enters the ring ([`dsp`] is the arithmetic, and its [`Dsp`] the model
//! core 1 must equal), both off by default. The player designs them and
//! hands each segment its parameters as core 1 opens or seeks it
//! ([`Core1::set_eq`]); core 1 writes no frame of a segment before. The
//! filter state starts afresh at a start, a seek and a change of format,
//! and runs on across gapless joins, a program reload included. Designing
//! 31 bands takes about 20 million instructions, so with
//! [`Player::defer_designs`] the player only asks for a design
//! ([`Player::wanted_design`]), as soon as it knows a stream's rate, and
//! another context hands it over ([`Player::install_design`]); a segment
//! of a new rate waits for its design, so its first sample is filtered as
//! the ones after. Once a rate's design is in, the player asks for the
//! other rate family's (48 kHz for 44.1, and their multiples) and keeps the
//! design it replaced, so a change between the two waits for no design.
//! [`Repeat`] decides what follows the last track, or
//! whether a track follows itself.

#![no_std]

pub mod catalog;
pub mod dsp;
pub mod library;
pub mod marks;
pub mod output;
pub mod settings;
pub mod upnext;

#[cfg(doc)]
use dsp::Dsp;
use dsp::{Cross, Design, EqSettings, ReplayGain, RgSettings, UNITY, replay_gain, times, to_q28};
use neo_eq::Biquad;
use neo_link::{
    Chunk, Codec, Eq, Event, Fifo, Flush, Format, Link, LinkError, Micros, Port, Reader, Status,
    Tag,
};

/// Playing longer than this makes "previous" restart the track.
pub const RESTART_THRESHOLD_US: u64 = 3_000_000;

/// How long an auditioned preset settles unheard on core 1 before it
/// crossfades in ([`Player::audition_eq`]): a band near 20 Hz started from
/// another filter's state rings for about this long before it is 50 dB
/// down.
pub const AUDITION_WARM_MS: u32 = 120;
/// How long any other EQ change settles ([`Player::set_eq`]): a half-dB
/// edit rings less, and is heard sooner.
pub const EDIT_WARM_MS: u32 = 12;
/// The most PCM bytes one copy into the sink moves.
const COPY_BYTES: usize = 1024;
/// The most copies into the sink one poll makes.
const DRAIN_CHUNKS: usize = 16;

/// The rate of the other family at the same multiple: 44.1 kHz and 48 kHz,
/// 88.2 and 96, 176.4 and 192.
fn sibling(rate: u32) -> Option<u32> {
    match rate {
        44_100 | 88_200 | 176_400 => Some(rate / 147 * 160),
        48_000 | 96_000 | 192_000 => Some(rate / 160 * 147),
        _ => None,
    }
}

/// A band as the link carries it.
fn coefs(b: &Biquad) -> [i32; 5] {
    [b.b0, b.b1, b.b2, b.a1, b.a2]
}

pub trait Clock {
    fn now(&self) -> Micros;
}

/// What the player needs from core 1: [`neo_link::Link`] plus loading a
/// program by codec. [`Engine`] is the real one.
pub trait Core1 {
    type Input;
    /// The loaded program, booted or booting, carries `codec`.
    fn carries(&self, codec: Codec) -> bool;
    fn is_ready(&self) -> bool;
    fn busy(&self) -> bool;
    /// Starts loading a program that carries `codec`.
    fn load(&mut self, codec: Codec, now: Micros) -> Result<(), Error>;
    fn open(
        &mut self,
        codec: Codec,
        input: Self::Input,
        tag: Tag,
        flush: Flush,
    ) -> Result<(), LinkError>;
    fn seek(&mut self, frame: u32) -> Result<(), LinkError>;
    fn close(&mut self, flush: Flush) -> Result<(), LinkError>;
    fn poll(&mut self, now: Micros) -> Result<(), LinkError>;
    fn event(&mut self) -> Option<Event>;
    fn front(&mut self) -> Option<(Tag, Format)>;
    fn read_pcm(&mut self, buf: &mut [u8]) -> Result<Option<Chunk>, LinkError>;
    fn pcm_held(&mut self) -> u32;
    /// The ring takes another stream to follow those it holds
    /// ([`Link::can_follow`]).
    fn can_follow(&mut self) -> bool {
        true
    }
    /// Holds core 1 in reset.
    fn stop(&mut self);
    /// The EQ for the segment core 1 writes now, the last one opened or
    /// sought: every segment waits for it. False when there is no such
    /// segment.
    fn set_eq(&mut self, eq: &Eq<'_>) -> bool;
    /// Keeps core 1 at most `bytes` of PCM ahead, 0 for its whole ring.
    fn set_lead(&mut self, _bytes: u32) {}
}

/// The audio output: I2S and the DAC on the device. It duplicates mono
/// and widens samples for I2S itself.
pub trait Sink {
    /// Sets rate, width and channels. Called when nothing is pending, or
    /// when [`Sink::change`] said the format can follow what is.
    fn configure(&mut self, format: Format);
    /// The next PCM is in `next`, a format other than the sink's, and
    /// something is pending. True if `next` can follow it without a gap,
    /// and [`Sink::configure`] follows at once. Otherwise the sink is to
    /// fade out the end of what is pending, and `configure` follows once
    /// it has played. Called again on each poll until then.
    fn change(&mut self, next: Format) -> bool {
        let _ = next;
        false
    }
    /// Bytes of PCM, in the ring's format, that `write` takes now.
    fn space(&self) -> usize;
    fn write(&mut self, pcm: &[u8]);
    /// Bytes written and not yet played.
    fn pending(&self) -> usize;
    fn pause(&mut self, paused: bool);
    /// A pause is still fading out: the player goes on writing, so the
    /// fade does not run dry.
    fn fading(&self) -> bool {
        false
    }
    /// Drops what is pending.
    fn flush(&mut self);
    fn set_volume(&mut self, volume: u8);
    /// With `deep`, [`Sink::space`] may offer all the sink holds, not just
    /// what keeps its latency low: the player asks while it moves core 1's
    /// PCM out before a program reload, so the output plays on through it.
    fn reserve(&mut self, deep: bool) {
        let _ = deep;
    }
}

/// The tracks to play, in order.
pub trait Queue {
    type Input;
    fn tracks(&self) -> usize;
    /// Opens `track` and picks its codec, or `None` if it cannot.
    fn open(&mut self, track: usize) -> Option<(Codec, Self::Input)>;
    /// The track's ReplayGain tags.
    fn replay_gain(&self, track: usize) -> ReplayGain {
        let _ = track;
        ReplayGain::default()
    }
}

/// What plays after a track ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Repeat {
    /// The next track; the queue ends after the last.
    Off,
    /// The next track, the first after the last.
    All,
    /// The same track again. A skip still moves on.
    One,
}

/// The program images [`Engine`] loads from.
pub trait Images {
    type Image: Reader;
    fn image(&mut self, codec: Codec) -> Option<Self::Image>;
}

/// Why a track was skipped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The queue could not open the file or tell its format.
    Unreadable,
    /// No program image carries the codec.
    NoProgram(Codec),
    /// Core 1 refused the stream or ended it with this error.
    Decode(Status),
    /// The link failed while the track was in core 1.
    Link(LinkError),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transport {
    Stopped,
    Playing,
    Paused,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Idle,
    Booting(usize),
    Opening(usize, Flush),
    Decoding(usize),
    Following(usize),
    Seeking(usize, u32),
    Reloading(usize),
    Closing,
}

impl Stage {
    /// The track core 1 is busy with.
    fn track(self) -> Option<usize> {
        match self {
            Stage::Booting(t)
            | Stage::Opening(t, _)
            | Stage::Decoding(t)
            | Stage::Following(t)
            | Stage::Seeking(t, _)
            | Stage::Reloading(t) => Some(t),
            Stage::Idle | Stage::Closing => None,
        }
    }
}

/// What the player reports, oldest first from [`Player::event`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notice {
    /// The track's first PCM went to the sink.
    TrackStarted(usize),
    TrackFailed(usize, Error),
    /// The last track played out, or every track failed.
    QueueEnded,
}

/// A track opened by the queue and not yet handed to core 1.
struct Prepared<I> {
    /// The track it follows, if it was opened to follow one.
    after: Option<usize>,
    track: usize,
    codec: Codec,
    input: I,
}

/// A stream's tag: its track, with the top bit flipped when a track
/// follows itself, so the two streams stay apart in the ring.
const LAP: Tag = 1 << 31;

fn plain_track(tag: Tag) -> usize {
    (tag & !LAP) as usize
}

/// The segment core 1 writes, as the EQ sees it.
#[derive(Clone, Copy, Debug)]
struct Segment {
    tag: Tag,
    format: Format,
    /// Its filter state starts from silence.
    reset: bool,
}

/// The track whose PCM goes to the sink, and the frame it has reached.
#[derive(Clone, Copy, Debug)]
struct Audible {
    tag: Tag,
    track: usize,
    frame: u64,
    rate: u32,
}

pub struct Player<C: Core1, S, Q, K> {
    core1: C,
    sink: S,
    queue: Q,
    clock: K,
    transport: Transport,
    stage: Stage,
    /// The track playback stands at: playing, paused, or next to play.
    cursor: usize,
    audible: Option<Audible>,
    /// The stream [`Notice::TrackStarted`] last named since a start.
    started: Option<Tag>,
    /// The tag of the last OPEN.
    opened: Option<Tag>,
    /// The next track's file, opened before the current one ends, or the
    /// track a program loads for.
    prepared: Option<Prepared<C::Input>>,
    /// A start at (track, frame) that waits for core 1 to be free.
    restart: Option<(usize, u32)>,
    /// A frame to seek to once the opening track opens.
    seek_after_open: Option<u32>,
    /// Where a seek, or a reopened track, goes on: the position until its
    /// first PCM goes to the sink.
    sought: Option<Audible>,
    /// The start or seek under way goes on from what the sink holds, which
    /// still plays: it is not flushed.
    keep: bool,
    close_wanted: bool,
    /// Failures since a track last opened, to stop when every track fails.
    failures: usize,
    sink_format: Option<Format>,
    eq: EqSettings,
    cross: Cross,
    rg: RgSettings,
    repeat: Repeat,
    /// Designs come from [`Player::install_design`], not from here.
    defer: bool,
    /// What `design` was designed for.
    designed: Option<(EqSettings, u32)>,
    design: Design,
    /// A design handed over for a rate still to come.
    ready: Option<((EqSettings, u32), Design)>,
    /// The design asked for.
    wanted: Option<(EqSettings, u32)>,
    /// The segment core 1 writes now, and the format of the last one.
    segment: Option<Segment>,
    last_format: Option<Format>,
    /// The next segment opened starts from silence: a start.
    fresh: bool,
    /// The gain stage and the bands handed to core 1 last.
    gain: i32,
    bands: usize,
    /// How long the next EQ change settles on core 1 before it is heard.
    warm_ms: u32,
    /// Core 1's lead over the output, 0 for its whole ring.
    lead_ms: u32,
    /// Stage all the sink holds ([`Player::stage_deep`]).
    deep: bool,
    notices: Fifo<Notice, 32>,
    /// A stream tag that names another track since [`Player::requeue`].
    alias: Option<(Tag, usize)>,
    /// The frame counts of the last streams opened, when their containers
    /// said: the playing one and those decoded ahead of it, several when
    /// the tracks last less than a second.
    lengths: [(Tag, u32); neo_link::MAX_STREAMS + 1],
    buf: [u8; COPY_BYTES],
}

impl<C, S, Q, K> Player<C, S, Q, K>
where
    C: Core1,
    S: Sink,
    Q: Queue<Input = C::Input>,
    K: Clock,
{
    pub fn new(core1: C, sink: S, queue: Q, clock: K) -> Self {
        Player {
            core1,
            sink,
            queue,
            clock,
            transport: Transport::Stopped,
            stage: Stage::Idle,
            cursor: 0,
            audible: None,
            started: None,
            opened: None,
            prepared: None,
            restart: None,
            seek_after_open: None,
            sought: None,
            keep: false,
            close_wanted: false,
            failures: 0,
            sink_format: None,
            eq: EqSettings::FLAT,
            cross: Cross::Off,
            rg: RgSettings::OFF,
            repeat: Repeat::Off,
            defer: false,
            designed: None,
            design: Design::FLAT,
            ready: None,
            wanted: None,
            segment: None,
            last_format: None,
            fresh: true,
            gain: UNITY,
            bands: 0,
            warm_ms: EDIT_WARM_MS,
            lead_ms: 0,
            deep: false,
            notices: Fifo::new(),
            alias: None,
            lengths: [(LAP, 0); neo_link::MAX_STREAMS + 1],
            buf: [0; COPY_BYTES],
        }
    }

    pub fn core1_mut(&mut self) -> &mut C {
        &mut self.core1
    }

    pub fn sink(&self) -> &S {
        &self.sink
    }

    pub fn queue(&self) -> &Q {
        &self.queue
    }

    /// The queue, for a caller that changes it: stop the player first.
    pub fn queue_mut(&mut self) -> &mut Q {
        &mut self.queue
    }

    pub fn sink_mut(&mut self) -> &mut S {
        &mut self.sink
    }

    pub fn transport(&self) -> Transport {
        self.transport
    }

    pub fn stage(&self) -> Stage {
        self.stage
    }

    /// The track playback stands at, and the frame of it sent to the sink.
    pub fn position(&self) -> (usize, u64) {
        (self.cursor, self.stands().map_or(0, |a| a.frame))
    }

    /// The cursor's track as the sink has it, or as a seek left it.
    fn stands(&self) -> Option<&Audible> {
        [&self.audible, &self.sought]
            .into_iter()
            .flatten()
            .find(|a| a.track == self.cursor)
    }

    pub fn event(&mut self) -> Option<Notice> {
        self.notices.pop()
    }

    /// The rate of the cursor's track and its length in frames, if its
    /// container gave one.
    pub fn audible(&self) -> Option<(u32, Option<u32>)> {
        let a = self.stands()?;
        let length = self
            .lengths
            .iter()
            .find(|(t, n)| *t == a.tag && *n > 0)
            .map(|&(_, n)| n);
        Some((a.rate, length))
    }

    pub fn play(&mut self) {
        match self.transport {
            Transport::Playing => {}
            Transport::Paused => {
                self.transport = Transport::Playing;
                self.sink.pause(false);
            }
            Transport::Stopped => {
                self.transport = Transport::Playing;
                self.failures = 0;
                self.restart = Some((self.cursor, 0));
            }
        }
    }

    /// Holds the sink; core 1 then waits for space in the PCM ring.
    pub fn pause(&mut self) {
        if self.transport == Transport::Playing {
            self.transport = Transport::Paused;
            self.sink.pause(true);
        }
    }

    /// Stops and drops what was buffered. The cursor stays on its track.
    pub fn stop(&mut self) {
        self.transport = Transport::Stopped;
        self.keep = false;
        self.sink.flush();
        self.sink.pause(false);
        self.restart = None;
        self.prepared = None;
        self.seek_after_open = None;
        self.audible = None;
        self.segment = None;
        self.close_wanted = !matches!(self.stage, Stage::Idle | Stage::Booting(_));
        self.stage = Stage::Idle;
    }

    pub fn jump(&mut self, track: usize) {
        if track >= self.queue.tracks() {
            return;
        }
        self.cursor = track;
        self.keep = false;
        if self.transport != Transport::Stopped {
            self.failures = 0;
            self.restart = Some((track, 0));
        }
    }

    /// The queue was rebuilt under the track at the cursor, which is now
    /// track `place` of it: renumbers it without touching the sound, and
    /// opens what follows it in the new queue. Returns false, changing
    /// nothing, while a start, a seek or a change of stream is under way;
    /// try again later.
    pub fn requeue(&mut self, place: usize) -> bool {
        let old = self.cursor;
        let current = self.current();
        if !self.settled() || place >= self.queue.tracks() {
            return false;
        }
        self.alias = current.map(|tag| (tag, place));
        self.cursor = place;
        if let Some(a) = &mut self.audible {
            a.track = place;
        }
        if let Some(s) = self.sought.as_mut().filter(|s| s.track == old) {
            s.track = place;
        }
        self.prepared = None;
        match self.stage {
            Stage::Decoding(_) => {
                self.stage = Stage::Decoding(place);
                self.prepared = self.prepare_after(place);
            }
            Stage::Following(_) => self.stage = Stage::Following(place),
            // It was the last track, and the stream of it is closed: what
            // follows it now starts once it has played out.
            Stage::Closing => {
                if let Some(p) = self.prepare_after(place) {
                    self.stage = Stage::Reloading(p.track);
                    self.prepared = Some(p);
                }
            }
            _ => {}
        }
        true
    }

    /// The stream core 1 decodes or has decoded for the cursor's track, if
    /// it is the last one opened.
    fn current(&self) -> Option<Tag> {
        let tag = self.opened?;
        let own = match self.stage {
            Stage::Decoding(t) | Stage::Following(t) => t == self.cursor,
            Stage::Closing => self.track_of(tag) == self.cursor,
            _ => false,
        };
        own.then_some(tag)
    }

    /// No start, seek or change of stream is under way: the queue after
    /// the cursor may change, followed by [`Player::requeue`] at the
    /// cursor. Nothing after the cursor's track is opened in core 1 then.
    pub fn settled(&self) -> bool {
        let settled = self.stage == Stage::Idle
            || self
                .current()
                .is_some_and(|tag| self.audible.is_none_or(|a| a.tag == tag));
        settled && self.restart.is_none()
    }

    fn track_of(&self, tag: Tag) -> usize {
        match self.alias {
            Some((t, place)) if t == tag => place,
            _ => plain_track(tag),
        }
    }

    pub fn next(&mut self) {
        if let Some(track) = self.successor(self.cursor, true) {
            self.jump(track);
        } else if self.transport != Transport::Stopped {
            self.stop();
            self.notices.push(Notice::QueueEnded);
        }
    }

    /// Back to the track's start, or to the track before when this one
    /// has played for less than [`RESTART_THRESHOLD_US`].
    pub fn previous(&mut self) {
        let played_us = self
            .stands()
            .map_or(0, |a| a.frame * 1_000_000 / u64::from(a.rate));
        if played_us < RESTART_THRESHOLD_US {
            self.jump(self.cursor.saturating_sub(1));
        } else {
            self.jump(self.cursor);
        }
    }

    /// While paused with core 1 past the cursor's track, on the next one or
    /// on the same one again under a repeat, the queue after the cursor
    /// cannot change ([`Player::settled`]) until that is heard. Reopens the
    /// cursor's track where the sink's PCM ends instead; its stream then
    /// waits at its end until play resumes, so a queue edit made while
    /// paused applies at once, and no frame is lost. Whether it reopened.
    pub fn settle_paused(&mut self) -> bool {
        // A track reopened at its very end gives no PCM of its own.
        let past = self.stage.track() != Some(self.cursor);
        let at = self.audible.or(self.sought.filter(|_| past));
        let Some(a) = at.filter(|a| a.track == self.cursor) else {
            return false;
        };
        if self.transport != Transport::Paused
            || self.settled()
            || self.restart.is_some()
            || matches!(self.stage, Stage::Seeking(..))
            // What is pending still plays, down to silence.
            || self.sink.fading()
        {
            return false;
        }
        // Not a seek of the stream core 1 is on, which may be another lap.
        self.restart = Some((a.track, a.frame as u32));
        self.keep = true;
        true
    }

    /// Moves the current track to `frame`: SEEK when core 1 still decodes
    /// it, else a fresh OPEN and then SEEK.
    pub fn seek(&mut self, frame: u32) {
        self.keep = false;
        self.go_on_at(frame);
    }

    fn go_on_at(&mut self, frame: u32) {
        if self.transport == Transport::Stopped {
            return;
        }
        let track = self.cursor;
        if self.stage == Stage::Decoding(track) && self.restart.is_none() && !self.core1.busy() {
            match self.core1.seek(frame) {
                Ok(()) => {
                    if !core::mem::take(&mut self.keep) {
                        self.sink.flush();
                    }
                    // The stream keeps its format: its EQ goes out with
                    // the SEEK, so core 1 need not wait for it.
                    if let Some(s) = self.segment.take()
                        && self.designed == Some((self.eq, s.format.rate))
                    {
                        let design = self.design;
                        self.publish(s.tag, true, &design);
                    }
                    self.stage = Stage::Seeking(track, frame);
                }
                Err(e) => self.recover(e),
            }
        } else {
            self.restart = Some((track, frame));
        }
    }

    pub fn set_volume(&mut self, volume: u8) {
        self.sink.set_volume(volume);
    }

    /// Sets the EQ, designed for the rate of the segment core 1 writes. It
    /// reaches the PCM that core 1 decodes from now on.
    pub fn set_eq(&mut self, eq: EqSettings) {
        self.warm_ms = EDIT_WARM_MS;
        self.eq = eq;
        self.apply_eq();
    }

    /// As [`Player::set_eq`], for a whole new curve: core 1 lets it settle
    /// for [`AUDITION_WARM_MS`] before crossfading to it, so it starts
    /// without a click.
    pub fn audition_eq(&mut self, eq: EqSettings) {
        self.warm_ms = AUDITION_WARM_MS;
        self.eq = eq;
        self.apply_eq();
    }

    /// Keeps core 1 at most `ms` of PCM ahead of the output, 0 for its
    /// whole ring: the EQ screens ask for little, so a change is heard
    /// within tens of milliseconds instead of a ring's 370.
    pub fn set_lead_ms(&mut self, ms: u32) {
        self.lead_ms = ms;
        self.apply_lead();
    }

    /// With `on`, the sink stages all it holds ([`Sink::reserve`]) unless
    /// core 1's lead is held short: the caller is about to hold the
    /// engine off for longer than the sink's usual depth covers.
    pub fn stage_deep(&mut self, on: bool) {
        self.deep = on;
    }

    fn apply_lead(&mut self) {
        let bytes = match self.last_format {
            Some(f) if self.lead_ms > 0 => {
                f.rate * self.lead_ms / 1000 * u32::from(f.channels) * u32::from(f.bits / 8)
            }
            _ => 0,
        };
        self.core1.set_lead(bytes);
    }

    pub fn set_replay_gain(&mut self, rg: RgSettings) {
        self.rg = rg;
        self.apply_gain();
    }

    /// The crossfeed, on the PCM core 1 decodes from now on.
    pub fn set_crossfeed(&mut self, cross: Cross) {
        if self.cross != cross {
            self.cross = cross;
            self.apply_gain();
        }
    }

    pub fn set_repeat(&mut self, repeat: Repeat) {
        self.repeat = repeat;
        // What was opened to follow the track may be another one now.
        match self.stage {
            Stage::Decoding(_) | Stage::Seeking(..) | Stage::Following(_) => self.prepared = None,
            Stage::Reloading(_) => {
                if let Some(tag) = self.opened {
                    self.prepared = None;
                    self.stage = Stage::Following(self.track_of(tag));
                }
            }
            _ => {}
        }
    }

    pub fn repeat(&self) -> Repeat {
        self.repeat
    }

    /// The gain stage (Q4.28) and the number of bands handed to core 1 last.
    pub fn eq_in_use(&self) -> (i32, usize) {
        (self.gain, self.bands)
    }

    /// What core 1's filters cost, in EQ bands: the bands, two for the
    /// crossfeed, and with no bands, four for the gain stage, the limiter
    /// and the dither, which any filter brings (beside bands,
    /// `EQ_BAND_COST` covers them). For the clock core 1 needs.
    pub fn filter_cost(&self) -> usize {
        let cross = 2 * usize::from(self.cross != Cross::Off);
        let rest = 4 * usize::from(self.bands == 0 && (cross > 0 || self.gain != UNITY));
        self.bands + cross + rest
    }

    /// Leaves EQ designs to [`Player::install_design`].
    pub fn defer_designs(&mut self) {
        self.defer = true;
    }

    /// The EQ design the player waits for, settings and rate.
    pub fn wanted_design(&self) -> Option<(EqSettings, u32)> {
        self.wanted
    }

    /// Hands over the design asked for: used now if it is for the rate of
    /// the segment core 1 writes, else kept for the stream it was asked for.
    pub fn install_design(&mut self, eq: EqSettings, rate: u32, design: &Design) {
        let key = (eq, rate);
        if self.wanted == Some(key) {
            self.wanted = None;
        }
        if self.segment.map(|s| (self.eq, s.format.rate)) == Some(key) {
            self.install(key, design);
        } else {
            self.ready = Some((key, *design));
        }
    }

    fn apply_eq(&mut self) {
        if let Some(s) = self.segment {
            self.use_design((self.eq, s.format.rate));
        }
    }

    /// Puts the design for `key` in the DSP: one handed over, one made
    /// here (a flat EQ costs nothing), or, deferred, one asked for.
    fn use_design(&mut self, key: (EqSettings, u32)) {
        if self.designed == Some(key) {
            return;
        }
        match self.ready.take() {
            Some((k, design)) if k == key => return self.install(key, &design),
            other => self.ready = other,
        }
        if !key.0.enabled {
            // A flat EQ needs no design.
            self.install(key, &Design::FLAT);
        } else if self.defer {
            self.wanted = Some(key);
        } else {
            self.design_now(key);
        }
    }

    #[cfg(not(feature = "deferred-designs"))]
    fn design_now(&mut self, key: (EqSettings, u32)) {
        self.install(key, &Design::new(&key.0, key.1));
    }

    /// The `deferred-designs` build never designs: the device runs
    /// [`Design::new`] in an overlay, which the engine may not reach.
    #[cfg(feature = "deferred-designs")]
    fn design_now(&mut self, key: (EqSettings, u32)) {
        self.wanted = Some(key);
    }

    /// Asks ahead for the design a stream at `rate` will need.
    fn prefetch(&mut self, rate: u32) {
        let key = (self.eq, rate);
        let held = self.ready.as_ref().map(|(k, _)| *k);
        if self.defer && self.eq.enabled && self.designed != Some(key) && held != Some(key) {
            self.wanted = Some(key);
        }
    }

    fn install(&mut self, key: (EqSettings, u32), design: &Design) {
        // The design it replaces waits, for a change back.
        if let Some(old) = self.designed.filter(|&k| k != key)
            && self.ready.is_none()
        {
            self.ready = Some((old, self.design));
        }
        self.design = *design;
        self.designed = Some(key);
        self.apply_gain();
        // Albums move between the two rate families most: have the other
        // one's design ready, so a change between them waits for none.
        if self.wanted.is_none()
            && let Some(rate) = sibling(key.1)
        {
            self.prefetch(rate);
        }
    }

    /// Hands core 1 the EQ for its segment: the bands designed for its
    /// rate, and a gain stage of the EQ preamp and its track's
    /// ReplayGain. Waits for a design still to come.
    fn apply_gain(&mut self) {
        let Some(s) = self.segment else {
            return;
        };
        if self.designed != Some((self.eq, s.format.rate)) {
            return;
        }
        let design = self.design;
        self.publish(s.tag, s.reset, &design);
    }

    /// Hands core 1 `design` and the gain stage for the stream `tag`.
    fn publish(&mut self, tag: Tag, reset: bool, design: &Design) {
        let tags = self.queue.replay_gain(self.track_of(tag));
        let gain = to_q28(times(design.preamp, replay_gain(self.rg, tags)));
        let active = &design.bands[..design.active];
        let mut bands = [[0i32; 5]; neo_link::EQ_BANDS];
        for (out, b) in bands.iter_mut().zip(active) {
            *out = coefs(b);
        }
        let rate = self.last_format.map_or(0, |f| f.rate);
        let eq = Eq {
            crossfeed: self.cross.level(),
            reset,
            gain,
            bands: &bands[..active.len()],
            warm: rate / 1000 * self.warm_ms,
        };
        if self.core1.set_eq(&eq) {
            (self.gain, self.bands) = (gain, active.len());
        }
    }

    /// Core 1 starts a segment: of a stream opened or sought.
    fn begin_segment(&mut self, tag: Tag, format: Format, reset: bool) {
        let reset = reset || self.last_format != Some(format);
        let rate_changed = self.last_format.map(|f| f.rate) != Some(format.rate);
        self.last_format = Some(format);
        if rate_changed && self.lead_ms > 0 {
            self.apply_lead();
        }
        self.segment = Some(Segment { tag, format, reset });
        let key = (self.eq, format.rate);
        if self.designed == Some(key) {
            self.apply_gain();
        } else {
            self.use_design(key);
        }
    }

    /// The track after `track`: by [`Repeat`], or simply the next one
    /// (wrapping under `All` and `One`) when `skip` is set.
    fn successor(&self, track: usize, skip: bool) -> Option<usize> {
        let tracks = self.queue.tracks();
        match self.repeat {
            Repeat::One if !skip => Some(track),
            Repeat::Off => (track + 1 < tracks).then_some(track + 1),
            _ if tracks == 0 => None,
            _ => Some((track + 1) % tracks),
        }
    }

    /// Runs the engine: core 1's events, waiting starts, and PCM into the
    /// sink. Call it often.
    pub fn poll(&mut self) {
        if let Err(e) = self.core1.poll(self.clock.now()) {
            self.recover(e);
        }
        while let Some(event) = self.core1.event() {
            self.on_event(event);
        }
        if self.close_wanted && self.core1.is_ready() && !self.core1.busy() {
            self.close_wanted = false;
            if let Err(e) = self.core1.close(Flush::Discard) {
                self.recover(e);
            }
        }
        if let Some((track, frame)) = self.restart
            && !self.core1.busy()
        {
            self.restart = None;
            self.start(track, frame);
        }
        match self.stage {
            Stage::Following(track)
                if self.core1.can_follow() && self.transport != Transport::Paused =>
            {
                self.hand_off(track, false);
            }
            Stage::Reloading(track) if self.core1.pcm_held() == 0 && !self.core1.busy() => {
                self.boot(track);
            }
            Stage::Closing
                if !self.core1.busy() && self.core1.pcm_held() == 0 && self.sink.pending() == 0 =>
            {
                self.end_queue();
            }
            _ => {}
        }
        self.sink
            .reserve(self.deep && self.lead_ms == 0 || matches!(self.stage, Stage::Reloading(_)));
        let fading = self.transport == Transport::Paused && self.sink.fading();
        if self.transport == Transport::Playing || fading {
            self.drain();
        }
    }

    /// Starts `track` at `frame`, keeping nothing of the old stream. A
    /// skip to the track already opened to follow this one reuses it, so
    /// its OPEN goes out without reading the card first.
    fn start(&mut self, track: usize, frame: u32) {
        if !self.keep {
            self.sink.flush();
        }
        self.keep &= frame != 0;
        self.fresh = true;
        self.segment = None;
        // Until its PCM comes, the track stands where it is to go on.
        self.sought = self.stands().filter(|a| a.track == track).map(|a| Audible {
            frame: frame.into(),
            ..*a
        });
        self.audible = None;
        self.started = None;
        self.opened = None;
        self.alias = None;
        self.close_wanted = false;
        let ready = self.prepared.take().filter(|p| p.track == track);
        let Some(p) = ready.or_else(|| self.prepare(track)) else {
            return self.end_queue();
        };
        self.cursor = p.track;
        self.seek_after_open = (frame != 0).then_some(frame);
        if self.core1.carries(p.codec) && self.core1.is_ready() {
            self.post_open(p, Flush::Discard);
        } else {
            let track = p.track;
            self.prepared = Some(p);
            self.boot(track);
        }
    }

    /// Opens `track`, or the first track after it that opens.
    fn prepare(&mut self, track: usize) -> Option<Prepared<C::Input>> {
        let mut track = (track < self.queue.tracks()).then_some(track);
        for _ in 0..self.queue.tracks() {
            let t = track?;
            if let Some((codec, input)) = self.queue.open(t) {
                return Some(Prepared {
                    after: None,
                    track: t,
                    codec,
                    input,
                });
            }
            self.notices.push(Notice::TrackFailed(t, Error::Unreadable));
            track = self.successor(t, true);
        }
        None
    }

    /// Opens what follows `track`.
    fn prepare_after(&mut self, track: usize) -> Option<Prepared<C::Input>> {
        let next = self.successor(track, false)?;
        let mut p = self.prepare(next)?;
        p.after = Some(track);
        Some(p)
    }

    /// Starts again after `track` failed, or ends the queue.
    fn skip_failed(&mut self, track: usize) {
        match self.successor(track, true) {
            Some(next) => self.restart = Some((next, 0)),
            None => self.end_queue(),
        }
    }

    fn boot(&mut self, track: usize) {
        let Some(codec) = self.prepared.as_ref().map(|p| p.codec) else {
            return self.end_queue();
        };
        match self.core1.load(codec, self.clock.now()) {
            Ok(()) => self.stage = Stage::Booting(track),
            Err(e) => self.fail(track, e),
        }
    }

    fn post_open(&mut self, p: Prepared<C::Input>, flush: Flush) {
        let track = p.track;
        let mut tag = track as Tag;
        if let Some(last) = self.opened.filter(|&last| self.track_of(last) == track) {
            // The same track again: the other lap's tag. Its own number,
            // not the last tag's, which a requeue may have renumbered.
            tag |= (last & LAP) ^ LAP;
        }
        // The renumbered stream keeps its tag until it has played out.
        if self.alias.is_some_and(|(t, _)| t == tag) {
            tag ^= LAP;
        }
        match self.core1.open(p.codec, p.input, tag, flush) {
            Ok(()) => {
                self.opened = Some(tag);
                self.stage = Stage::Opening(track, flush);
                // A start with the EQ off needs no rate for its EQ: it goes
                // out with the OPEN, so core 1 need not wait for it.
                if self.fresh && !self.eq.enabled {
                    self.publish(tag, true, &Design::FLAT);
                }
            }
            Err(e) => self.recover(e),
        }
    }

    /// After `track`'s stream ends (or fails to open, `failed`): what
    /// follows it plays gapless if the program carries it, else after a
    /// reload once the ring has drained.
    fn hand_off(&mut self, track: usize, failed: bool) {
        let next = match self.prepared.take() {
            Some(p) if !failed && p.after == Some(track) => Some(p),
            _ => self.successor(track, failed).and_then(|t| self.prepare(t)),
        };
        match next {
            Some(p) if self.core1.carries(p.codec) => self.post_open(p, Flush::Keep),
            Some(p) => {
                self.stage = Stage::Reloading(p.track);
                self.prepared = Some(p);
            }
            None => match self.core1.close(Flush::Keep) {
                Ok(()) => self.stage = Stage::Closing,
                Err(e) => self.recover(e),
            },
        }
    }

    fn on_event(&mut self, event: Event) {
        let stage = self.stage;
        match event {
            Event::Ready => {
                if let Stage::Booting(track) = stage
                    && let Some(p) = self.prepared.take()
                {
                    debug_assert_eq!(p.track, track);
                    self.post_open(p, Flush::Discard);
                }
            }
            Event::Opened {
                tag,
                format,
                total_frames,
            } => {
                self.lengths.rotate_right(1);
                self.lengths[0] = (tag, total_frames.unwrap_or(0));
                let fresh = core::mem::take(&mut self.fresh);
                self.begin_segment(tag, format, fresh);
                self.prefetch(format.rate);
                let Stage::Opening(track, _) = stage else {
                    return;
                };
                self.failures = 0;
                self.stage = Stage::Decoding(track);
                if let Some(frame) = self.seek_after_open.take() {
                    self.go_on_at(frame);
                }
                // Open the next file now, so its OPEN can follow END at once.
                if self.prepared.is_none() {
                    self.prepared = self.prepare_after(track);
                }
            }
            Event::OpenFailed { status, .. } => {
                let Stage::Opening(track, flush) = stage else {
                    return;
                };
                // The program has lent the city's drawing what this stream
                // needs (core1/ABI.md, `CE_ERR_STATE`): loaded again it has it.
                #[cfg(feature = "map")]
                if status == Status::State
                    && let Some(p) = self.prepare(track)
                {
                    self.stage = Stage::Reloading(p.track);
                    self.prepared = Some(p);
                    return;
                }
                self.notices
                    .push(Notice::TrackFailed(track, Error::Decode(status)));
                self.failures += 1;
                match flush {
                    Flush::Keep => self.hand_off(track, true),
                    Flush::Discard => self.skip_failed(track),
                }
            }
            Event::Seeked { tag, frame } => {
                if let Some(format) = self.last_format {
                    self.begin_segment(tag, format, true);
                }
                let track = self.track_of(tag);
                if stage == Stage::Seeking(track, frame) {
                    self.stage = Stage::Decoding(track);
                    self.audible = None;
                    self.sought = self.last_format.map(|f| Audible {
                        tag,
                        track,
                        frame: frame.into(),
                        rate: f.rate,
                    });
                }
            }
            Event::SeekFailed { status, .. } => {
                if let Stage::Seeking(track, _) = stage {
                    self.notices
                        .push(Notice::TrackFailed(track, Error::Decode(status)));
                    self.skip_failed(track);
                }
            }
            Event::Ended { tag, status } => {
                let track = self.track_of(tag);
                if stage != Stage::Decoding(track) {
                    return;
                }
                if status != Status::End {
                    // The frames before the error are valid and still play.
                    self.notices
                        .push(Notice::TrackFailed(track, Error::Decode(status)));
                }
                if self.core1.can_follow() && self.transport != Transport::Paused {
                    self.hand_off(track, false);
                } else {
                    // Every stream record is taken by PCM still to play,
                    // or playback is paused: what follows opens once the
                    // oldest has played, or on resume. Until then the
                    // queue after the track may change (`settled`).
                    self.stage = Stage::Following(track);
                }
            }
            Event::Played { .. } | Event::Closed => {}
        }
    }

    /// The link failed and core 1 is down: skip the track it had.
    fn recover(&mut self, error: LinkError) {
        self.core1.stop();
        let bad = self.stage.track().unwrap_or(self.cursor);
        self.fail(bad, Error::Link(error));
    }

    fn fail(&mut self, track: usize, error: Error) {
        self.notices.push(Notice::TrackFailed(track, error));
        self.failures += 1;
        self.stage = Stage::Idle;
        self.prepared = None;
        if self.failures > self.queue.tracks() {
            self.end_queue();
        } else {
            self.skip_failed(track);
        }
    }

    fn end_queue(&mut self) {
        self.stage = Stage::Idle;
        self.transport = Transport::Stopped;
        self.restart = None;
        self.prepared = None;
        self.audible = None;
        self.notices.push(Notice::QueueEnded);
    }

    /// Moves PCM from the ring into the sink, stream by stream, at most
    /// [`DRAIN_CHUNKS`] copies a poll.
    fn drain(&mut self) {
        for _ in 0..DRAIN_CHUNKS {
            let Some((tag, format)) = self.core1.front() else {
                return;
            };
            let track = self.track_of(tag);
            if self.sink_format != Some(format) {
                if self.sink.pending() > 0 && !self.sink.change(format) {
                    return;
                }
                self.sink.configure(format);
                self.sink_format = Some(format);
            }
            if self.audible.is_none_or(|a| a.tag != tag) {
                // The ring plays in order: a renumbered stream that came
                // before this one has played out.
                if self.alias.is_some_and(|(t, _)| t != tag) {
                    self.alias = None;
                }
                let sought = self.sought.take().filter(|s| s.track == track);
                let frame = sought.map_or(0, |s| s.frame);
                self.audible = Some(Audible {
                    tag,
                    track,
                    frame,
                    rate: format.rate,
                });
                self.cursor = track;
                if self.started != Some(tag) {
                    self.started = Some(tag);
                    self.notices.push(Notice::TrackStarted(track));
                }
            }
            let room = self.sink.space().min(COPY_BYTES);
            match self.core1.read_pcm(&mut self.buf[..room]) {
                Ok(Some(chunk)) => {
                    self.sink.write(&self.buf[..chunk.bytes]);
                    if let Some(a) = &mut self.audible {
                        a.frame += (chunk.bytes / chunk.format.frame_bytes() as usize) as u64;
                    }
                }
                Ok(None) => return,
                Err(e) => return self.recover(e),
            }
        }
    }
}

/// The program bytes one [`Engine`] poll copies to core 1 while it loads:
/// read from the eMMC by the CPU, about 2.3 ms at 200 MHz, the longest
/// any engine run keeps SysTick waiting.
pub const LOAD_PER_POLL: usize = 8 * 1024;

/// The real [`Core1`]: the link and the program images. A program loads
/// [`LOAD_PER_POLL`] at a time, one part per poll, so no poll runs long.
pub struct Engine<P, R, I: Images> {
    pub link: Link<P, R>,
    pub images: I,
    /// The image being loaded.
    loading: Option<I::Image>,
}

impl<P: Port, R: Reader, I: Images> Engine<P, R, I> {
    /// Every stream it opens goes through core 1's EQ, at a rate the DAC
    /// takes ([`Link::raise_rates`]).
    pub fn new(mut link: Link<P, R>, images: I) -> Self {
        link.filter_streams(true);
        link.raise_rates(true);
        Engine {
            link,
            images,
            loading: None,
        }
    }
}

impl<P: Port, R: Reader, I: Images> Core1 for Engine<P, R, I> {
    type Input = R;

    fn carries(&self, codec: Codec) -> bool {
        self.link.program().is_some_and(|p| p.carries(codec))
    }

    fn is_ready(&self) -> bool {
        self.link.is_ready()
    }

    fn busy(&self) -> bool {
        self.link.busy()
    }

    fn load(&mut self, codec: Codec, _: Micros) -> Result<(), Error> {
        self.loading = None;
        let mut image = self.images.image(codec).ok_or(Error::NoProgram(codec))?;
        let program = self.link.begin_load(&mut image).map_err(Error::Link)?;
        if program.carries(codec) {
            self.loading = Some(image);
            Ok(())
        } else {
            self.link.stop();
            Err(Error::NoProgram(codec))
        }
    }

    fn open(&mut self, codec: Codec, input: R, tag: Tag, flush: Flush) -> Result<(), LinkError> {
        self.link.open(codec, input, tag, flush)
    }

    fn seek(&mut self, frame: u32) -> Result<(), LinkError> {
        self.link.seek(frame)
    }

    fn close(&mut self, flush: Flush) -> Result<(), LinkError> {
        self.link.close(flush)
    }

    fn poll(&mut self, now: Micros) -> Result<(), LinkError> {
        if let Some(image) = &mut self.loading {
            let done = self.link.load_some(image, LOAD_PER_POLL, now);
            if !matches!(done, Ok(false)) {
                self.loading = None;
            }
            done?;
        }
        self.link.poll(now)
    }

    fn event(&mut self) -> Option<Event> {
        self.link.event()
    }

    fn front(&mut self) -> Option<(Tag, Format)> {
        self.link.front()
    }

    fn read_pcm(&mut self, buf: &mut [u8]) -> Result<Option<Chunk>, LinkError> {
        self.link.read_pcm(buf)
    }

    fn pcm_held(&mut self) -> u32 {
        self.link.pcm_held()
    }

    fn can_follow(&mut self) -> bool {
        self.link.can_follow()
    }

    fn stop(&mut self) {
        self.loading = None;
        self.link.stop();
    }

    fn set_eq(&mut self, eq: &Eq<'_>) -> bool {
        self.link.set_eq(eq)
    }

    fn set_lead(&mut self, bytes: u32) {
        self.link.set_lead(bytes);
    }
}
