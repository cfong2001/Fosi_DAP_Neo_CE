//! The link: core 0's half of every exchange in ABI.md, as a non-blocking
//! state machine. The caller polls it with the time; nothing here waits.

use crate::abi::{
    CE_ABI_VERSION, CE_BLOCK_SIZE, CE_CMD_CLOSE, CE_CMD_OPEN, CE_CMD_SEEK, CE_CODE_LOAD,
    CE_DSP_BLOCK, CE_DSP_MAGIC, CE_EQ_BANDS_MAX, CE_EQ_COEFS, CE_EQ_RESET, CE_EQ_STATE,
    CE_EQ_STATE_BYTES, CE_ERR_IO, CE_FRAMES_UNKNOWN, CE_HOST_BLOCK, CE_MB_A2B_CMD0, CE_MB_A2B_DAT0,
    CE_MB_B2A_CMD0, CE_MB_B2A_DAT0, CE_MB_B2A_STATUS, CE_MB_BASE, CE_MB_CHANNEL0, CE_MB_KICK,
    CE_MB_READY, CE_OK, CE_OPEN_EQ, CE_OPEN_RAISE, CE_STATE_FAULT, CE_STATE_IDLE, CE_XF_STATE,
    CE_XF_STATE_BYTES, Codec, Format, Status, dsp, host,
};
use crate::image::{CRC_FIELD, Crc32, HEADER_END, ImageError, Program};
use crate::{Fifo, Micros, Port, Reader};

/// How long core 1 may take from reset release to READY.
pub const READY_TIMEOUT: Micros = 200_000;
/// How long core 1 may leave every counter unchanged while core 0 waits
/// on it: for a command, or for PCM while the PCM ring is empty.
pub const STALL_TIMEOUT: Micros = 1_000_000;
/// The most input bytes one poll copies, so a poll stays short.
pub const INPUT_PER_POLL: usize = 16 * 1024;
/// PCM that core 1 holds ahead, in milliseconds, past which input is
/// served at most once every [`INPUT_PACE`]: core 1 then only decodes
/// ahead, and a card read a millisecond would take most of core 0.
pub const PACED_AHEAD_MS: u32 = 100;
/// The least time between two paced input serves.
pub const INPUT_PACE: Micros = 4_000;
/// Streams whose PCM the ring can hold at once: the one being drained and
/// those opened after it.
pub const MAX_STREAMS: usize = 4;

/// A caller's name for a stream, returned with its events and PCM.
pub type Tag = u32;

/// What to do with PCM already in the ring when a command is posted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flush {
    /// Play it: the new stream follows the old one in the ring (gapless).
    Keep,
    /// Drop it once core 1 acknowledges.
    Discard,
}

/// Something the link saw. [`Link::event`] returns them in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// The program booted and answered READY.
    Ready,
    Opened {
        tag: Tag,
        format: Format,
        total_frames: Option<u32>,
    },
    OpenFailed {
        tag: Tag,
        status: Status,
    },
    Seeked {
        tag: Tag,
        frame: u32,
    },
    SeekFailed {
        tag: Tag,
        status: Status,
    },
    Closed,
    /// Core 1 wrote the stream's last frame: `status` is `End`, or the
    /// error that ended it (the frames before it are valid).
    Ended {
        tag: Tag,
        status: Status,
    },
    /// [`Link::read_pcm`] returned the stream's last byte.
    Played {
        tag: Tag,
    },
}

/// What a stalled core 1 was supposed to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wait {
    Ready,
    Command,
    Pcm,
}

/// A way core 1 broke the ABI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Violation {
    /// The B2A doorbell after reset was not READY with the core-1 block.
    Ready,
    /// The core-1 block does not match the image header after READY.
    Identity,
    /// OPEN succeeded with a format outside the ABI's range.
    Format,
    /// A segment's id or first byte is not where the ABI puts it.
    Segment,
    /// A segment ended inside a frame.
    PartialFrame,
    /// SEEK started its segment at another frame.
    SeekFrame,
    /// Core 1 consumed input that was never written.
    InputRing,
    /// Core 1 wrote more PCM than the ring holds.
    PcmRing,
    /// Core 1 asked for input past the end of the file.
    InputOffset,
}

/// Why the link stopped. Any of them leaves the link `Failed`, and only
/// [`Link::load`] starts it again; except `NotReady`, `Busy`, `NoStream`
/// and `TooLarge`, which refuse a call and change nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkError {
    Image(ImageError),
    /// No program is booted.
    NotReady,
    /// A command is outstanding, or the ring holds `MAX_STREAMS` streams.
    Busy,
    /// SEEK with no open stream.
    NoStream,
    /// The input is longer than the ABI's 32-bit `open_size`.
    TooLarge,
    /// Core 1 took a fault and parked.
    Fault {
        pc: u32,
    },
    Timeout(Wait),
    Protocol(Violation),
}

/// The EQ core 1 runs on a segment's PCM (ABI.md "EQ"): a gain stage in
/// Q4.28, then biquads in Q2.30, `[b0, b1, b2, a1, a2]` each.
#[derive(Clone, Copy, Debug)]
pub struct Eq<'a> {
    /// The segment starts from silence: core 1 clears the filter state
    /// before its first frame.
    pub reset: bool,
    pub gain: i32,
    pub bands: &'a [[i32; 5]],
    /// Frames a change within the segment runs unheard before core 1
    /// crossfades to it, 0 for `CE_EQ_FADE_WARM`: long enough, and the
    /// change's filters settle on the signal first.
    pub warm: u32,
    /// The crossfeed's strength, Q16, 0 for none (ABI.md "Crossfeed").
    pub crossfeed: u32,
}

/// Bands core 1 runs at most.
pub const EQ_BANDS: usize = CE_EQ_BANDS_MAX as usize;

/// PCM returned by [`Link::read_pcm`]: whole frames of one stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chunk {
    pub tag: Tag,
    pub format: Format,
    pub bytes: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Boot {
    Held,
    /// The image is being copied in, `at` bytes so far ([`Link::load_some`]).
    Placing {
        at: u32,
        crc: u32,
    },
    Booting {
        deadline: Micros,
    },
    Ready,
    Failed,
}

#[derive(Clone, Copy, Debug)]
enum Command {
    Open { tag: Tag, flush: Flush },
    Seek { frame: u32 },
    Close { flush: Flush },
}

/// A stream's PCM in the ring: `start..end` in `out_head` positions.
#[derive(Clone, Copy, Debug)]
struct Stream {
    tag: Tag,
    format: Format,
    start: u32,
    /// Set once core 1 will write no more of it.
    end: Option<u32>,
}

/// Counters that move when core 1 makes progress.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
struct Progress {
    out_head: u32,
    in_tail: u32,
    in_want_epoch: u32,
    cmd_ack: u32,
}

/// The input being served: the file of the latest OPEN.
struct Input<R> {
    reader: R,
    size: u32,
    pos: u32,
    /// An epoch has been served since the OPEN, so bytes may be written.
    serving: bool,
    failed: bool,
}

/// Core 0's side of the core-1 ABI over a [`Port`], serving input from
/// readers of type `R`.
pub struct Link<P, R> {
    port: P,
    program: Option<Program>,
    boot: Boot,
    cmd_seq: u32,
    pending: Option<Command>,
    /// `cmd_seq` of the segment core 1 is writing, while it may still write.
    live: Option<u32>,
    /// The open stream, which SEEK restarts.
    open: Option<(Tag, Format)>,
    streams: Fifo<Stream, MAX_STREAMS>,
    input: Option<Input<R>>,
    in_head: u32,
    in_epoch: u32,
    out_tail: u32,
    events: Fifo<Event, 16>,
    progress: Progress,
    /// When `progress` last changed or core 0 started waiting on core 1.
    since: Micros,
    waiting: bool,
    /// The most input bytes one poll serves.
    input_per_poll: usize,
    /// When input was last served.
    input_at: Micros,
    /// OPEN asks core 1 to filter the stream ([`Link::filter_streams`]).
    filter: bool,
    /// OPEN asks core 1 to raise a rate the DAC lacks ([`Link::raise_rates`]).
    raise: bool,
    /// The last `eq_seq` written; even between publications.
    eq_seq: u32,
    /// `out_lead`, written again at each load.
    lead: u32,
    /// See [`Link::silent`].
    silent: bool,
}

impl<P: Port, R: Reader> Link<P, R> {
    /// A link with core 1 not started. Holds core 1 in reset.
    pub fn new(mut port: P) -> Self {
        port.hold_core1();
        Link {
            port,
            program: None,
            boot: Boot::Held,
            cmd_seq: 0,
            pending: None,
            live: None,
            open: None,
            streams: Fifo::new(),
            input: None,
            in_head: 0,
            in_epoch: 0,
            out_tail: 0,
            events: Fifo::new(),
            progress: Progress::default(),
            since: 0,
            waiting: false,
            input_per_poll: INPUT_PER_POLL,
            input_at: 0,
            filter: false,
            raise: false,
            eq_seq: 0,
            lead: 0,
            silent: false,
        }
    }

    /// With `on`, every OPEN from now asks core 1 to put the stream through
    /// the EQ, and each of its segments then waits for [`Link::set_eq`].
    pub fn filter_streams(&mut self, on: bool) {
        self.filter = on;
    }

    /// With `on`, every OPEN from now asks core 1 to raise a stream under
    /// 32 kHz, or at 64 or 128 kHz, to a rate the DAC takes; the format
    /// it publishes is the raised one.
    pub fn raise_rates(&mut self, on: bool) {
        self.raise = on;
    }

    /// Publishes the EQ for the segment core 1 writes now: the OPEN or
    /// SEEK acknowledged last, while it lasts and no command is posted
    /// after it; or, while an OPEN or SEEK waits for its acknowledgement,
    /// for the segment it starts, so core 1 need not wait for it. False,
    /// and nothing written, when there is neither.
    pub fn set_eq(&mut self, eq: &Eq<'_>) -> bool {
        let seg = match self.pending {
            Some(Command::Open { .. } | Command::Seek { .. }) => Some(self.cmd_seq),
            Some(Command::Close { .. }) => None,
            None => self.live,
        };
        let (Some(seg), Boot::Ready) = (seg, self.boot) else {
            return false;
        };
        let bands = &eq.bands[..eq.bands.len().min(EQ_BANDS)];
        let p = &mut self.port;
        // Odd while the fields change: core 1 takes no half-written copy.
        self.eq_seq = self.eq_seq.wrapping_add(1);
        p.write32(host!(eq_seq), self.eq_seq);
        p.barrier();
        p.write32(host!(eq_seg), seg);
        p.write32(host!(eq_flags), if eq.reset { CE_EQ_RESET } else { 0 });
        p.write32(host!(eq_gain), eq.gain as u32);
        p.write32(host!(eq_bands), bands.len() as u32);
        p.write32(host!(eq_warm), eq.warm);
        p.write32(host!(xf_level), eq.crossfeed);
        for (k, band) in bands.iter().enumerate() {
            for (i, &c) in band.iter().enumerate() {
                let at = host!(eq_coef) + 4 * (k as u32 * CE_EQ_COEFS + i as u32);
                p.write32(at, c as u32);
            }
        }
        p.barrier();
        self.eq_seq = self.eq_seq.wrapping_add(1);
        p.write32(host!(eq_seq), self.eq_seq);
        true
    }

    /// Keeps core 1 at most `bytes` of PCM ahead of what core 0 has taken,
    /// 0 for its whole ring: less lead, and an EQ change is heard sooner.
    pub fn set_lead(&mut self, bytes: u32) {
        self.lead = bytes;
        self.port.write32(host!(out_lead), bytes);
    }

    /// Rings A2B channel 0, which wakes core 1 from its sleep (ABI.md
    /// "Sleep"): after a command, input, a hold and its release. PCM taken
    /// and the EQ wait for its own wake, which comes within
    /// `CE_WAKE_CLOCKS` of its clock.
    fn kick(&mut self) {
        self.port.write32(CE_MB_BASE + CE_MB_A2B_CMD0, CE_MB_KICK);
        self.port.write32(CE_MB_BASE + CE_MB_A2B_DAT0, self.cmd_seq);
    }

    /// Asks core 1 to stop at its next wait and stay asleep there (ABI.md
    /// "Hold"), so core 0 can change the clocks. True once it is there, or
    /// when no program runs (not while one boots); call it again until
    /// then. A held core 1 decodes nothing, so the caller releases it
    /// soon.
    pub fn hold(&mut self) -> bool {
        match self.boot {
            Boot::Ready => {}
            Boot::Booting { .. } => return false,
            _ => return true,
        }
        let p = &mut self.port;
        let posted = p.read32(host!(hold));
        let held = p.read32(dsp!(held));
        if posted == 0 {
            // A number `held` does not hold, which may still be the last
            // hold's: core 1 writes it back only once at its wait.
            p.write32(host!(hold), held.wrapping_add(1).max(1));
            self.kick();
            return false;
        }
        held == posted
    }

    /// Ends a [`Link::hold`].
    pub fn release(&mut self) {
        if self.boot == Boot::Ready && self.port.read32(host!(hold)) != 0 {
            self.port.write32(host!(hold), 0);
            self.kick();
        }
    }

    /// Serves at most `bytes` of input per [`Link::poll`] (by default
    /// [`INPUT_PER_POLL`]), so a poll's storage reads stay short.
    pub fn set_input_per_poll(&mut self, bytes: usize) {
        self.input_per_poll = bytes.max(512);
    }

    pub fn port(&self) -> &P {
        &self.port
    }

    pub fn port_mut(&mut self) -> &mut P {
        &mut self.port
    }

    /// The program loaded last, booted or booting.
    pub fn program(&self) -> Option<&Program> {
        self.program.as_ref()
    }

    /// The codecs the booted program carries ([`Codec::bit`]) and the
    /// format of the stream it has open, if any.
    pub fn decoding(&self) -> Option<(u32, Format)> {
        Some((self.program?.codec_mask, self.open?.1))
    }

    pub fn is_ready(&self) -> bool {
        self.boot == Boot::Ready
    }

    /// True while a command waits for its acknowledgement.
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    /// The ring has room for another stream's record, so an OPEN with
    /// [`Flush::Keep`] is taken. A stream keeps its record until core 0
    /// has read its last byte, not only until core 1 ends it, and core 1
    /// decodes far ahead of the output: short tracks fill all
    /// [`MAX_STREAMS`] records while their PCM waits in the ring.
    pub fn can_follow(&mut self) -> bool {
        self.note_played();
        self.streams.len() < MAX_STREAMS
    }

    /// Core 1 did not answer READY in time after its last release and has
    /// not answered since: it runs nothing. A hang inside a stream ends in
    /// a stall timeout instead, and the reload after it answers.
    pub fn silent(&self) -> bool {
        self.silent
    }

    /// Checks `image`, places it and releases core 1 (ABI.md "Load and
    /// start", steps 1 to 5). [`Event::Ready`] follows from [`Link::poll`]
    /// once core 1 answers. Core 1 stays held in reset if the image is bad.
    pub fn load<I: Reader>(&mut self, image: &mut I, now: Micros) -> Result<Program, LinkError> {
        let program = self.begin_load(image)?;
        while !self.load_some(image, usize::MAX, now)? {}
        Ok(program)
    }

    /// [`Link::load`] in steps: checks the header and holds core 1;
    /// [`Link::load_some`] then copies the image a part at a time.
    pub fn begin_load<I: Reader>(&mut self, image: &mut I) -> Result<Program, LinkError> {
        self.port.hold_core1();
        self.reset_state();
        self.boot = Boot::Failed;
        let mut front = [0u8; HEADER_END];
        read_exact(image, 0, &mut front).map_err(LinkError::Image)?;
        let program = Program::parse(&front, image.size()).map_err(LinkError::Image)?;
        self.program = Some(program);
        self.boot = Boot::Placing {
            at: 0,
            crc: Crc32::default().0,
        };
        Ok(program)
    }

    /// Copies up to about `budget` more bytes of the image that
    /// [`Link::begin_load`] started; once all are in, checks the CRC and
    /// releases core 1. True when done.
    pub fn load_some<I: Reader>(
        &mut self,
        image: &mut I,
        budget: usize,
        now: Micros,
    ) -> Result<bool, LinkError> {
        let (Boot::Placing { at, crc }, Some(program)) = (self.boot, self.program) else {
            return Err(LinkError::NotReady);
        };
        let mut crc = Crc32(crc);
        let mut at = at as usize;
        let end = program.image_bytes as usize;
        let stop = at.saturating_add(budget).min(end);
        let mut buf = [0u8; 512];
        while at < stop {
            let n = buf.len().min(end - at);
            if let Err(e) = read_exact(image, at as u64, &mut buf[..n]) {
                return Err(self.fail_load(e));
            }
            self.port.write_bytes(CE_CODE_LOAD + at as u32, &buf[..n]);
            for i in CRC_FIELD.max(at)..(CRC_FIELD + 4).min(at + n) {
                buf[i - at] = 0;
            }
            crc.update(&buf[..n]);
            at += n;
        }
        if at < end {
            self.boot = Boot::Placing {
                at: at as u32,
                crc: crc.0,
            };
            return Ok(false);
        }
        if crc.finish() != program.crc32 {
            return Err(self.fail_load(ImageError::Crc));
        }
        // Both blocks, but not the EQ's and the crossfeed's state, which run
        // on across a reload.
        for block in [CE_HOST_BLOCK, CE_DSP_BLOCK] {
            for at in (block..block + CE_BLOCK_SIZE).step_by(4) {
                if !(CE_EQ_STATE..CE_EQ_STATE + CE_EQ_STATE_BYTES).contains(&at)
                    && !(CE_XF_STATE..CE_XF_STATE + CE_XF_STATE_BYTES).contains(&at)
                {
                    self.port.write32(at, 0);
                }
            }
        }
        self.port.write32(host!(out_lead), self.lead);
        self.port
            .write32(CE_MB_BASE + CE_MB_B2A_STATUS, CE_MB_CHANNEL0);
        self.port.barrier();
        self.port.release_core1();
        self.boot = Boot::Booting {
            deadline: now + READY_TIMEOUT,
        };
        Ok(true)
    }

    fn fail_load(&mut self, error: ImageError) -> LinkError {
        self.program = None;
        self.boot = Boot::Failed;
        LinkError::Image(error)
    }

    /// Holds core 1 in reset. The program must be loaded again.
    pub fn stop(&mut self) {
        self.port.hold_core1();
        self.reset_state();
    }

    fn reset_state(&mut self) {
        self.program = None;
        self.boot = Boot::Held;
        self.cmd_seq = 0;
        self.pending = None;
        self.live = None;
        self.open = None;
        self.streams = Fifo::new();
        self.input = None;
        self.in_head = 0;
        self.in_epoch = 0;
        self.out_tail = 0;
        self.events = Fifo::new();
        self.progress = Progress::default();
        self.waiting = false;
        self.eq_seq = 0;
    }

    /// The next event, oldest first.
    pub fn event(&mut self) -> Option<Event> {
        self.events.pop()
    }

    /// Posts OPEN for `input` with `codec`. With [`Flush::Keep`] the new
    /// stream's PCM follows what the ring holds; post it once the current
    /// stream has [`Event::Ended`] for a gapless join.
    pub fn open(
        &mut self,
        codec: Codec,
        input: R,
        tag: Tag,
        flush: Flush,
    ) -> Result<(), LinkError> {
        self.check_command()?;
        if flush == Flush::Keep && !self.can_follow() {
            return Err(LinkError::Busy);
        }
        let size = u32::try_from(input.size()).map_err(|_| LinkError::TooLarge)?;
        self.port.write32(host!(open_codec), codec as u32);
        self.port.write32(host!(open_size), size);
        let flags =
            if self.filter { CE_OPEN_EQ } else { 0 } | if self.raise { CE_OPEN_RAISE } else { 0 };
        self.port.write32(host!(open_flags), flags);
        self.input = Some(Input {
            reader: input,
            size,
            pos: 0,
            serving: false,
            failed: false,
        });
        self.open = None;
        self.post(CE_CMD_OPEN, Command::Open { tag, flush });
        Ok(())
    }

    /// Posts SEEK: the open stream restarts at `frame`, and the PCM ring's
    /// contents are dropped once core 1 acknowledges.
    pub fn seek(&mut self, frame: u32) -> Result<(), LinkError> {
        self.check_command()?;
        if self.open.is_none() {
            return Err(LinkError::NoStream);
        }
        self.port.write32(host!(seek_frame), frame);
        self.post(CE_CMD_SEEK, Command::Seek { frame });
        Ok(())
    }

    /// Posts CLOSE. With [`Flush::Keep`] the PCM already written still plays.
    pub fn close(&mut self, flush: Flush) -> Result<(), LinkError> {
        self.check_command()?;
        self.open = None;
        self.post(CE_CMD_CLOSE, Command::Close { flush });
        Ok(())
    }

    fn check_command(&self) -> Result<(), LinkError> {
        match (self.boot, self.pending) {
            (Boot::Ready, None) => Ok(()),
            (Boot::Ready, Some(_)) => Err(LinkError::Busy),
            _ => Err(LinkError::NotReady),
        }
    }

    fn post(&mut self, word: u32, command: Command) {
        self.port.write32(host!(cmd), word);
        self.port.barrier();
        self.cmd_seq = self.cmd_seq.wrapping_add(1);
        self.port.write32(host!(cmd_seq), self.cmd_seq);
        self.kick();
        self.pending = Some(command);
        self.live = None;
    }

    /// Does core 0's share of the work: the READY handshake, command
    /// acknowledgements, segment ends, input requests and the stall and
    /// fault checks. Call it often; events queue up for [`Link::event`].
    pub fn poll(&mut self, now: Micros) -> Result<(), LinkError> {
        let result = self.poll_inner(now);
        if result.is_err() {
            self.boot = Boot::Failed;
            self.pending = None;
        }
        result
    }

    fn poll_inner(&mut self, now: Micros) -> Result<(), LinkError> {
        match self.boot {
            Boot::Held | Boot::Failed | Boot::Placing { .. } => return Ok(()),
            Boot::Booting { deadline } => return self.poll_boot(now, deadline),
            Boot::Ready => {}
        }
        if self.port.read32(dsp!(state)) == CE_STATE_FAULT {
            return Err(LinkError::Fault {
                pc: self.port.read32(dsp!(fault_pc)),
            });
        }
        if self.port.read32(CE_MB_BASE + CE_MB_B2A_STATUS) & CE_MB_CHANNEL0 != 0 {
            self.port
                .write32(CE_MB_BASE + CE_MB_B2A_STATUS, CE_MB_CHANNEL0);
        }
        self.poll_command()?;
        let served = (self.in_head, self.in_epoch);
        self.serve_input(now)?;
        if served != (self.in_head, self.in_epoch) {
            self.kick();
        }
        self.note_played();
        self.watch(now)
    }

    fn poll_boot(&mut self, now: Micros, deadline: Micros) -> Result<(), LinkError> {
        let p = &mut self.port;
        if p.read32(dsp!(state)) == CE_STATE_FAULT {
            return Err(LinkError::Fault {
                pc: p.read32(dsp!(fault_pc)),
            });
        }
        if p.read32(CE_MB_BASE + CE_MB_B2A_STATUS) & CE_MB_CHANNEL0 == 0 {
            self.silent |= now > deadline;
            return if now > deadline {
                Err(LinkError::Timeout(Wait::Ready))
            } else {
                Ok(())
            };
        }
        let (cmd, data) = (
            p.read32(CE_MB_BASE + CE_MB_B2A_CMD0),
            p.read32(CE_MB_BASE + CE_MB_B2A_DAT0),
        );
        p.write32(CE_MB_BASE + CE_MB_B2A_STATUS, CE_MB_CHANNEL0);
        if cmd != CE_MB_READY || data != CE_DSP_BLOCK {
            return Err(LinkError::Protocol(Violation::Ready));
        }
        p.barrier();
        let mask = self.program.map(|prog| prog.codec_mask);
        if p.read32(dsp!(magic)) != CE_DSP_MAGIC
            || p.read32(dsp!(abi_version)) != CE_ABI_VERSION
            || Some(p.read32(dsp!(codec_mask))) != mask
            || p.read32(dsp!(state)) != CE_STATE_IDLE
        {
            return Err(LinkError::Protocol(Violation::Identity));
        }
        self.boot = Boot::Ready;
        self.silent = false;
        self.since = now;
        self.events.push(Event::Ready);
        Ok(())
    }

    fn poll_command(&mut self) -> Result<(), LinkError> {
        let Some(command) = self.pending else {
            return self.poll_segment();
        };
        if self.port.read32(dsp!(cmd_ack)) != self.cmd_seq {
            return Ok(());
        }
        self.port.barrier();
        self.pending = None;
        let status = Status::from_word(self.port.read32(dsp!(cmd_status)));
        let p = &mut self.port;
        match command {
            Command::Open { tag, flush } => {
                if status != Status::Ok {
                    let head = p.read32(dsp!(out_head));
                    self.end_streams(head);
                    self.input = None;
                    self.events.push(Event::OpenFailed { tag, status });
                    return Ok(());
                }
                let format = Format::from_words(
                    p.read32(dsp!(sample_rate)),
                    p.read32(dsp!(channels)),
                    p.read32(dsp!(bits)),
                )
                .ok_or(LinkError::Protocol(Violation::Format))?;
                let total = p.read32(dsp!(total_frames));
                let start = self.start_segment()?;
                match flush {
                    Flush::Discard => self.discard_to(start),
                    Flush::Keep => {
                        self.end_streams(start);
                        if self
                            .streams
                            .back()
                            .and_then(|s| s.end)
                            .is_some_and(|e| e != start)
                        {
                            return Err(LinkError::Protocol(Violation::Segment));
                        }
                    }
                }
                self.streams.push(Stream {
                    tag,
                    format,
                    start,
                    end: None,
                });
                self.open = Some((tag, format));
                self.events.push(Event::Opened {
                    tag,
                    format,
                    total_frames: (total != CE_FRAMES_UNKNOWN).then_some(total),
                });
            }
            Command::Seek { frame } => {
                let (tag, format) = self.open.ok_or(LinkError::NoStream)?;
                if status != Status::Ok {
                    // The failed segment is empty: core 1 writes nothing more.
                    let head = p.read32(dsp!(out_head));
                    self.discard_to(head);
                    self.events.push(Event::SeekFailed { tag, status });
                    return Ok(());
                }
                if p.read32(dsp!(seg_frame)) != frame {
                    return Err(LinkError::Protocol(Violation::SeekFrame));
                }
                let start = self.start_segment()?;
                self.discard_to(start);
                self.streams.push(Stream {
                    tag,
                    format,
                    start,
                    end: None,
                });
                self.events.push(Event::Seeked { tag, frame });
            }
            Command::Close { flush } => {
                let head = p.read32(dsp!(out_head));
                match flush {
                    Flush::Keep => self.end_streams(head),
                    Flush::Discard => self.discard_to(head),
                }
                self.input = None;
                self.events.push(Event::Closed);
            }
        }
        Ok(())
    }

    /// After OPEN or SEEK succeeded: the new segment's first byte.
    fn start_segment(&mut self) -> Result<u32, LinkError> {
        if self.port.read32(dsp!(seg_id)) != self.cmd_seq {
            return Err(LinkError::Protocol(Violation::Segment));
        }
        self.live = Some(self.cmd_seq);
        Ok(self.port.read32(dsp!(seg_start)))
    }

    /// Ends every stream still open at `head`, where core 1 stopped.
    fn end_streams(&mut self, head: u32) {
        if let Some(last) = self.streams.back_mut()
            && last.end.is_none()
        {
            last.end = Some(head);
        }
    }

    /// Drops every byte before `at` and every stream it held.
    fn discard_to(&mut self, at: u32) {
        self.streams = Fifo::new();
        self.out_tail = at;
        self.port.write32(host!(out_tail), at);
    }

    /// Notes the end of the live segment.
    fn poll_segment(&mut self) -> Result<(), LinkError> {
        let Some(id) = self.live else {
            return Ok(());
        };
        let p = &mut self.port;
        let status = p.read32(dsp!(seg_status));
        if status == CE_OK || p.read32(dsp!(seg_id)) != id {
            return Ok(());
        }
        p.barrier();
        let head = p.read32(dsp!(out_head));
        let stream = self
            .streams
            .back_mut()
            .ok_or(LinkError::Protocol(Violation::Segment))?;
        if !head
            .wrapping_sub(stream.start)
            .is_multiple_of(stream.format.frame_bytes())
        {
            return Err(LinkError::Protocol(Violation::PartialFrame));
        }
        stream.end = Some(head);
        self.live = None;
        self.events.push(Event::Ended {
            tag: stream.tag,
            status: Status::from_word(status),
        });
        Ok(())
    }

    /// ABI.md "Input ring": serves a new epoch, then appends file bytes.
    fn serve_input(&mut self, now: Micros) -> Result<(), LinkError> {
        let program = self.program.ok_or(LinkError::NotReady)?;
        let p = &mut self.port;
        let want = p.read32(dsp!(in_want_epoch));
        if want != self.in_epoch {
            p.barrier();
            let offset = p.read32(dsp!(in_want_offset));
            if let Some(input) = &mut self.input {
                if offset > input.size {
                    return Err(LinkError::Protocol(Violation::InputOffset));
                }
                input.pos = offset;
                input.serving = true;
                input.failed = false;
            }
            p.write32(host!(in_epoch_pos), self.in_head);
            p.write32(host!(in_status), CE_OK);
            p.barrier();
            p.write32(host!(in_epoch), want);
            self.in_epoch = want;
        }
        let Some(input) = self.input.as_mut().filter(|i| i.serving && !i.failed) else {
            return Ok(());
        };
        let used = self.in_head.wrapping_sub(p.read32(dsp!(in_tail)));
        if used > program.in_ring_bytes {
            return Err(LinkError::Protocol(Violation::InputRing));
        }
        let mut budget = (program.in_ring_bytes - used)
            .min(input.size - input.pos)
            .min(self.input_per_poll as u32) as usize;
        if let Some(stream) = self.streams.back() {
            let held = match stream.end {
                Some(end) => end,
                None => p.read32(dsp!(out_head)),
            }
            .wrapping_sub(self.out_tail);
            let per_ms = stream.format.rate / 1000 * stream.format.frame_bytes();
            if held >= PACED_AHEAD_MS * per_ms && now.wrapping_sub(self.input_at) < INPUT_PACE {
                return Ok(());
            }
        }
        if budget > 0 {
            self.input_at = now;
        }
        let mut buf = [0u8; 512];
        while budget > 0 {
            let at = self.in_head & (program.in_ring_bytes - 1);
            let n = budget
                .min(buf.len())
                .min((program.in_ring_bytes - at) as usize);
            let got = match input.reader.read_at(u64::from(input.pos), &mut buf[..n]) {
                Ok(0) | Err(_) => {
                    input.failed = true;
                    p.write32(host!(in_status), CE_ERR_IO);
                    break;
                }
                Ok(got) => got.min(n),
            };
            p.write_bytes(program.in_ring + at, &buf[..got]);
            p.barrier();
            self.in_head = self.in_head.wrapping_add(got as u32);
            p.write32(host!(in_head), self.in_head);
            input.pos += got as u32;
            budget -= got;
        }
        Ok(())
    }

    /// Copies whole frames of the stream at the ring's tail into `buf`.
    /// Returns `None` when there is nothing to copy now: no PCM, `buf`
    /// smaller than a frame, or a command that drops PCM is outstanding.
    pub fn read_pcm(&mut self, buf: &mut [u8]) -> Result<Option<Chunk>, LinkError> {
        let Some((program, stream)) = self.readable() else {
            return Ok(None);
        };
        let limit = match stream.end {
            Some(end) => end,
            None => {
                let head = self.port.read32(dsp!(out_head));
                self.port.barrier();
                head
            }
        };
        let held = limit.wrapping_sub(self.out_tail);
        if held > program.out_ring_bytes {
            self.boot = Boot::Failed;
            return Err(LinkError::Protocol(Violation::PcmRing));
        }
        let frame = stream.format.frame_bytes() as usize;
        let n = (held as usize).min(buf.len()) / frame * frame;
        if n == 0 {
            return Ok(None);
        }
        let at = self.out_tail & (program.out_ring_bytes - 1);
        let first = n.min((program.out_ring_bytes - at) as usize);
        self.port
            .read_bytes(program.out_ring + at, &mut buf[..first]);
        self.port.read_bytes(program.out_ring, &mut buf[first..n]);
        self.port.barrier();
        self.out_tail = self.out_tail.wrapping_add(n as u32);
        self.port.write32(host!(out_tail), self.out_tail);
        self.note_played();
        Ok(Some(Chunk {
            tag: stream.tag,
            format: stream.format,
            bytes: n,
        }))
    }

    /// The tag and format of the PCM [`Link::read_pcm`] returns next.
    pub fn front(&mut self) -> Option<(Tag, Format)> {
        self.readable().map(|(_, s)| (s.tag, s.format))
    }

    /// The stream at the tail, unless a command that drops PCM is outstanding.
    fn readable(&mut self) -> Option<(Program, Stream)> {
        let program = match (self.boot, self.program, self.pending) {
            (Boot::Ready, Some(program), None) => program,
            (
                Boot::Ready,
                Some(program),
                Some(Command::Open { flush, .. } | Command::Close { flush }),
            ) if flush == Flush::Keep => program,
            _ => return None,
        };
        self.note_played();
        self.streams.front().map(|s| (program, *s))
    }

    /// Bytes of PCM in the ring that [`Link::read_pcm`] has not returned.
    pub fn pcm_held(&mut self) -> u32 {
        match self.streams.back() {
            Some(Stream { end: Some(end), .. }) => end.wrapping_sub(self.out_tail),
            Some(_) => self.port.read32(dsp!(out_head)).wrapping_sub(self.out_tail),
            None => 0,
        }
    }

    /// Pops streams whose every byte was read.
    fn note_played(&mut self) {
        while let Some(stream) = self.streams.front()
            && stream.end == Some(self.out_tail)
        {
            let tag = stream.tag;
            self.streams.pop();
            self.events.push(Event::Played { tag });
        }
    }

    /// Fails when core 1 leaves its counters alone for `STALL_TIMEOUT`
    /// while core 0 waits on it.
    fn watch(&mut self, now: Micros) -> Result<(), LinkError> {
        let p = &mut self.port;
        let progress = Progress {
            out_head: p.read32(dsp!(out_head)),
            in_tail: p.read32(dsp!(in_tail)),
            in_want_epoch: p.read32(dsp!(in_want_epoch)),
            cmd_ack: p.read32(dsp!(cmd_ack)),
        };
        let wait = if self.pending.is_some() {
            Some(Wait::Command)
        } else if self.live.is_some() && progress.out_head == self.out_tail {
            Some(Wait::Pcm)
        } else {
            None
        };
        if progress != self.progress || wait.is_none() || !self.waiting {
            self.progress = progress;
            self.since = now;
            self.waiting = wait.is_some();
            return Ok(());
        }
        match wait {
            Some(wait) if now.saturating_sub(self.since) > STALL_TIMEOUT => {
                Err(LinkError::Timeout(wait))
            }
            _ => Ok(()),
        }
    }
}

fn read_exact<I: Reader>(image: &mut I, offset: u64, buf: &mut [u8]) -> Result<(), ImageError> {
    let mut done = 0;
    while done < buf.len() {
        match image.read_at(offset + done as u64, &mut buf[done..]) {
            Ok(0) | Err(_) => return Err(ImageError::Io),
            Ok(n) => done += n,
        }
    }
    Ok(())
}
