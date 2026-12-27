//! The USB audio class, version 1.0: the player as a USB sound card.
//!
//! One audio function with a control interface and one streaming
//! interface, as the USB Audio Class 1.0 specification lays them out:
//!
//! ```text
//! configuration
//!   interface 0, alt 0   AudioControl
//!     header, input terminal 1 (USB streaming, 2 channels),
//!     feature unit 2 (master mute and volume), output terminal 3 (headphones)
//!   interface 1, alt 0   AudioStreaming, no endpoints (zero bandwidth)
//!   interface 1, alt 1   16-bit stereo PCM, 44.1 and 48 kHz
//!     endpoint 0x02      isochronous OUT, asynchronous
//!     endpoint 0x81      isochronous IN, feedback
//!   interface 1, alt 2   24-bit stereo PCM (3-byte subframes), the same
//! ```
//!
//! # Asynchronous mode
//!
//! The DAC's clock is the audio PLL's, made from the 24 MHz crystal
//! (`neo_hal::i2s`), and the USB PHY's 480 MHz clock has nothing to do
//! with it. So the player's clock sets the rate and the host must follow:
//! the OUT endpoint is asynchronous and the feedback endpoint tells the
//! host how many samples a frame to send. Adaptive mode, which would
//! need the I2S clock to follow the host's frames, is not needed.
//!
//! The feedback value comes from the buffer: the ring between the
//! endpoint and the DAC grows when the host sends faster than the DAC
//! plays and shrinks when it sends slower, so the value is the nominal
//! rate nudged against the ring's fill ([`Feedback`]). No DAC frame
//! counter is read.
//!
//! # Speed
//!
//! The firmware connects at full speed, where a frame is a millisecond, an
//! isochronous endpoint has one packet a frame and the feedback is 10.14
//! in 3 bytes. The descriptors and the feedback encoding for high speed
//! (16.16 in 4 bytes) are here and tested, but the frame handling
//! ([`UsbAudio`]'s `frame`) serves full speed only: at high speed a
//! packet's microframe inside the millisecond is the host's choice and
//! the endpoint's frame parity would need to follow it.
//!
//! # What is and is not from stock
//!
//! The descriptors follow the specification, not stock's own, which is
//! UAC1 at 48 kHz and 16 bits only (ref/analysis/usb_capture.md). The
//! controller's isochronous registers (frame parity, the periodic FIFO)
//! are the DesignWare databook's, not recorded from stock; see `otg`.

use neo_hal_regs::Bus;

use crate::device::{self, CONFIGURATION, DEVICE, Function, OTHER_SPEED, QUALIFIER, STRING};
use crate::device::{Setup, Stall};
use crate::otg::{Kind, Speed, Usb};

/// Stock's audio personality (ref/analysis/usb_capture.md): 0x071A:0x3289.
pub const VENDOR: u16 = 0x071A;
pub const PRODUCT: u16 = 0x3289;

/// The OUT endpoint (0x02) and the feedback IN endpoint (0x81).
pub const OUT_EP: usize = 2;
pub const FEEDBACK_EP: usize = 1;
pub const OUT_ADDRESS: u8 = 0x02;
pub const FEEDBACK_ADDRESS: u8 = 0x81;

pub const CONTROL_INTERFACE: u8 = 0;
pub const STREAM_INTERFACE: u8 = 1;
/// Terminal and unit IDs.
pub const INPUT_TERMINAL: u8 = 1;
pub const FEATURE_UNIT: u8 = 2;
pub const OUTPUT_TERMINAL: u8 = 3;

/// The rates the host may pick, and the one before it picks.
pub const RATES: [u32; 2] = [44_100, 48_000];
pub const DEFAULT_RATE: u32 = 48_000;

/// Frames in the largest packet: 48 kHz is 48 a millisecond, and a host
/// that follows the feedback may send one more.
pub const MAX_FRAMES: usize = 49;
/// The largest packet, 24-bit stereo.
pub const MAX_PACKET: usize = MAX_FRAMES * 6;

pub const DEVICE_DESCRIPTOR: [u8; 18] = [
    18,
    DEVICE,
    0x00,
    0x02, // USB 2.0
    0,
    0,
    0, // class in the interfaces
    64,
    VENDOR as u8,
    (VENDOR >> 8) as u8,
    PRODUCT as u8,
    (PRODUCT >> 8) as u8,
    0x01,
    0x01, // release 1.01, so a host's cache of stock's descriptors is not reused
    1,
    2,
    3,
    1,
];

const LANGUAGES: [u8; 4] = [4, STRING, 0x09, 0x04];
const MANUFACTURER: [u8; 22] = device::string("Fosi Audio");
const PRODUCT_NAME: [u8; 32] = device::string("DAP Neo USB DAC");
const SERIAL: [u8; 20] = device::string("NEOCE-DAC");

// Descriptor types and subtypes (USB Audio Class 1.0, A.4 to A.9).
const INTERFACE: u8 = 4;
const ENDPOINT: u8 = 5;
const CS_INTERFACE: u8 = 0x24;
const CS_ENDPOINT: u8 = 0x25;
const HEADER: u8 = 1;
const INPUT: u8 = 2;
const OUTPUT: u8 = 3;
const FEATURE: u8 = 6;
const AS_GENERAL: u8 = 1;
const FORMAT_TYPE: u8 = 2;
const EP_GENERAL: u8 = 1;

/// Bytes of the class-specific AudioControl descriptors: the header, the
/// input terminal, the feature unit and the output terminal. The header's
/// `wTotalLength`.
pub const CONTROL_TOTAL: usize = 9 + 12 + 10 + 9;
/// One streaming alternate setting's descriptors: the interface, the
/// class-specific general and format descriptors, the OUT endpoint with
/// its class-specific one, and the feedback endpoint.
pub const ALT_BYTES: usize = 9 + 7 + (8 + 3 * RATES.len()) + 9 + 7 + 9;
/// A whole configuration.
pub const TOTAL: usize = 9 + 9 + CONTROL_TOTAL + 9 + 2 * ALT_BYTES;

struct Writer {
    out: [u8; TOTAL],
    at: usize,
}

impl Writer {
    const fn put<const N: usize>(mut self, bytes: [u8; N]) -> Self {
        let mut i = 0;
        while i < N {
            self.out[self.at + i] = bytes[i];
            i += 1;
        }
        self.at += N;
        self
    }
}

/// A sample rate as the three bytes the class uses.
const fn freq(hz: u32) -> [u8; 3] {
    [hz as u8, (hz >> 8) as u8, (hz >> 16) as u8]
}

/// The wMaxPacketSize of the OUT endpoint for samples of `bytes` bytes.
pub const fn out_packet(bits: u8) -> u16 {
    (MAX_FRAMES * 2 * (bits as usize / 8)) as u16
}

/// The feedback endpoint's packet: 10.14 in 3 bytes at full speed, 16.16
/// in 4 at high speed.
pub const fn feedback_packet(speed: Speed) -> u16 {
    match speed {
        Speed::Full => 3,
        Speed::High => 4,
    }
}

/// The endpoints' bInterval: every frame (full speed) or every 8th
/// microframe (high speed).
const fn interval(speed: Speed) -> u8 {
    match speed {
        Speed::Full => 1,
        Speed::High => 4,
    }
}

/// How often the feedback endpoint is given a new value (bRefresh): 8 ms.
pub const REFRESH_EXPONENT: u8 = 3;
const REFRESH_FRAMES: u16 = 1 << REFRESH_EXPONENT;

const fn alt(w: Writer, number: u8, bits: u8, speed: Speed) -> Writer {
    let [f1a, f1b, f1c] = freq(RATES[0]);
    let [f2a, f2b, f2c] = freq(RATES[1]);
    let [out_lo, out_hi] = out_packet(bits).to_le_bytes();
    let [fb_lo, fb_hi] = feedback_packet(speed).to_le_bytes();
    w.put([
        9,
        INTERFACE,
        STREAM_INTERFACE,
        number,
        2, // endpoints: the audio and its feedback
        1,
        2,
        0,
        0, // class audio, subclass AudioStreaming, no protocol, no string
    ])
    .put([
        7,
        CS_INTERFACE,
        AS_GENERAL,
        INPUT_TERMINAL, // bTerminalLink
        1,              // bDelay: a frame
        1,
        0, // wFormatTag: PCM
    ])
    .put([
        8 + 3 * RATES.len() as u8,
        CS_INTERFACE,
        FORMAT_TYPE,
        1, // FORMAT_TYPE_I
        2, // channels
        bits / 8,
        bits,
        RATES.len() as u8,
        f1a,
        f1b,
        f1c,
        f2a,
        f2b,
        f2c,
    ])
    .put([
        9,
        ENDPOINT,
        OUT_ADDRESS,
        0x05, // isochronous, asynchronous
        out_lo,
        out_hi,
        interval(speed),
        0,
        FEEDBACK_ADDRESS, // bSynchAddress
    ])
    .put([
        7,
        CS_ENDPOINT,
        EP_GENERAL,
        0x01, // the sampling frequency control
        0,
        0,
        0,
    ])
    .put([
        9,
        ENDPOINT,
        FEEDBACK_ADDRESS,
        0x11, // isochronous, feedback
        fb_lo,
        fb_hi,
        interval(speed),
        REFRESH_EXPONENT,
        0,
    ])
}

/// The configuration descriptor for `speed`, typed `kind` (a
/// configuration, or the other speed's).
pub const fn configuration(kind: u8, speed: Speed) -> [u8; TOTAL] {
    let [total_lo, total_hi] = (TOTAL as u16).to_le_bytes();
    let [control_lo, control_hi] = (CONTROL_TOTAL as u16).to_le_bytes();
    let w = Writer {
        out: [0; TOTAL],
        at: 0,
    }
    .put([
        9, kind, total_lo, total_hi, 2, // interfaces
        1, 0, 0x80, 0xC8, // bus powered, 400 mA, as stock's mass storage
    ])
    .put([
        9,
        INTERFACE,
        CONTROL_INTERFACE,
        0,
        0,
        1,
        1,
        0,
        0, // class audio, subclass AudioControl
    ])
    .put([
        9,
        CS_INTERFACE,
        HEADER,
        0x00,
        0x01, // bcdADC 1.00
        control_lo,
        control_hi,
        1, // one streaming interface
        STREAM_INTERFACE,
    ])
    .put([
        12,
        CS_INTERFACE,
        INPUT,
        INPUT_TERMINAL,
        0x01,
        0x01, // USB streaming
        0,
        2, // channels
        0x03,
        0x00, // left and right
        0,
        0,
    ])
    .put([
        10,
        CS_INTERFACE,
        FEATURE,
        FEATURE_UNIT,
        INPUT_TERMINAL, // source
        1,              // a control bitmap is 1 byte
        0x03,           // master: mute and volume
        0,
        0, // channels 1 and 2: none
        0,
    ])
    .put([
        9,
        CS_INTERFACE,
        OUTPUT,
        OUTPUT_TERMINAL,
        0x02,
        0x03, // headphones
        0,
        FEATURE_UNIT,
        0,
    ])
    .put([
        9,
        INTERFACE,
        STREAM_INTERFACE,
        0,
        0, // no endpoints: no bandwidth
        1,
        2,
        0,
        0,
    ]);
    let w = alt(w, 1, 16, speed);
    alt(w, 2, 24, speed).out
}

pub const FULL_SPEED: [u8; TOTAL] = configuration(CONFIGURATION, Speed::Full);
pub const HIGH_SPEED: [u8; TOTAL] = configuration(CONFIGURATION, Speed::High);

// Class requests (USB Audio Class 1.0, A.9 and A.10).
pub const SET_CUR: u8 = 0x01;
pub const GET_CUR: u8 = 0x81;
pub const GET_MIN: u8 = 0x82;
pub const GET_MAX: u8 = 0x83;
pub const GET_RES: u8 = 0x84;
pub const MUTE_CONTROL: u8 = 1;
pub const VOLUME_CONTROL: u8 = 2;
pub const SAMPLING_FREQ_CONTROL: u8 = 1;

const GET_STATUS: u8 = 0;
const GET_INTERFACE: u8 = 10;
const SET_INTERFACE: u8 = 11;

/// The host volume's range and step in 1/256 dB, as the class counts it.
pub const VOLUME_MIN: i16 = -60 * 256;
pub const VOLUME_MAX: i16 = 0;
pub const VOLUME_RES: i16 = 128;
/// The class's "minus infinity".
pub const VOLUME_SILENT: i16 = i16::MIN;

/// The host's mute and volume.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Controls {
    pub mute: bool,
    pub volume: i16,
}

impl Controls {
    pub const DEFAULT: Controls = Controls {
        mute: false,
        volume: VOLUME_MAX,
    };

    /// The gain these ask for, Q16 (65536 is unity); 0 when muted.
    pub fn gain(&self) -> u32 {
        if self.mute { 0 } else { gain_q16(self.volume) }
    }
}

/// 2^(-i/16) in Q16, i from 0 to 16.
const POW2_DOWN: [u32; 17] = [
    65536, 62757, 60097, 57549, 55109, 52773, 50535, 48393, 46341, 44376, 42495, 40693, 38968,
    37316, 35734, 34219, 32768,
];
/// log2(10) / 20 / 256 in Q32: the exponent of 2 a 1/256 dB step makes.
const STEP_EXPONENT: u64 = 2_786_635;

/// A volume in 1/256 dB as a gain in Q16: 0 dB is 65536. Anything above 0
/// dB is 0 dB, and the class's minus infinity is 0.
pub fn gain_q16(volume: i16) -> u32 {
    if volume == VOLUME_SILENT {
        return 0;
    }
    if volume >= 0 {
        return 1 << 16;
    }
    let exponent = u64::from(volume.unsigned_abs()) * STEP_EXPONENT;
    let whole = (exponent >> 32) as u32;
    if whole >= 16 {
        return 0;
    }
    let part = (exponent & 0xFFFF_FFFF) as u32;
    let i = (part >> 28) as usize;
    let rest = u64::from(part & 0x0FFF_FFFF);
    let (hi, lo) = (POW2_DOWN[i], POW2_DOWN[i + 1]);
    let down = u64::from(hi) - ((u64::from(hi - lo) * rest) >> 28);
    (down >> whole) as u32
}

/// The feedback value: the samples per frame the host should send, as a
/// fixed-point number.
pub mod feedback {
    use crate::otg::Speed;

    /// `rate` per frame at `speed`, in the feedback's format: 10.14 for a
    /// 1 ms frame at full speed, 16.16 for a 125 us microframe at high
    /// speed (USB 2.0, 5.12.4.2). Rounded to the nearest.
    pub const fn nominal(rate: u32, speed: Speed) -> u32 {
        match speed {
            Speed::Full => ((rate as u64 * (1 << 14) + 500) / 1000) as u32,
            Speed::High => ((rate as u64 * (1 << 16) + 4000) / 8000) as u32,
        }
    }

    /// The value's bytes, little-endian: 3 at full speed, 4 at high
    /// speed. Returns how many.
    pub const fn encode(value: u32, speed: Speed, out: &mut [u8; 4]) -> usize {
        let bytes = value.to_le_bytes();
        let mut i = 0;
        while i < 4 {
            out[i] = bytes[i];
            i += 1;
        }
        match speed {
            Speed::Full => 3,
            Speed::High => 4,
        }
    }

    /// The samples per frame a value stands for, in 1/65536 (Q16) of a
    /// millisecond's worth, to compare the two formats.
    pub const fn per_millisecond_q16(value: u32, speed: Speed) -> u64 {
        match speed {
            Speed::Full => (value as u64) << 2,
            Speed::High => (value as u64) << 3,
        }
    }

    /// The value for a ring holding `fill` frames when it should hold
    /// `target`: the nominal rate, less a thousandth of a frame a
    /// millisecond for each frame the ring holds above the target (more
    /// when it holds fewer), and never more than a frame a millisecond
    /// either way. The host so slows as the ring fills, and settles where
    /// it is at the target; the loop's time constant is about a second.
    pub fn value(rate: u32, speed: Speed, fill: usize, target: usize) -> u32 {
        // Q16 frames per millisecond.
        let error = target as i64 - fill as i64;
        let nudge = (error * 64).clamp(-65_536, 65_536);
        let nominal = i64::from(nominal(rate, speed));
        let value = match speed {
            Speed::Full => nominal + (nudge >> 2),
            Speed::High => nominal + (nudge >> 3),
        };
        value.max(0) as u32
    }
}

/// What a host sent that the player could not use, and what it could not
/// keep up with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counters {
    /// Packets taken.
    pub packets: u32,
    /// Frames no packet arrived in while streaming.
    pub missed: u32,
    /// Packets that were not a whole number of frames.
    pub bad: u32,
    /// Feedback values sent.
    pub feedback: u32,
}

/// A ring of whole frames between the endpoint and the DAC, in the
/// caller's bytes.
///
/// An [`AudioRing::push`] that does not fit keeps what does and drops the
/// rest, and counts one overrun. [`AudioRing::pop_or_silence`] fills what
/// the ring cannot with zeros, and counts one underrun the first time that
/// happens since the ring last held enough.
pub struct AudioRing<'b> {
    buf: &'b mut [u8],
    head: usize,
    len: usize,
    frame: usize,
    starved: bool,
    pub underruns: u32,
    pub overruns: u32,
}

impl<'b> AudioRing<'b> {
    pub fn new(buf: &'b mut [u8]) -> Self {
        Self {
            buf,
            head: 0,
            len: 0,
            frame: 4,
            starved: false,
            underruns: 0,
            overruns: 0,
        }
    }

    /// Empties the ring for frames of `frame` bytes.
    pub fn format(&mut self, frame: usize) {
        assert!(frame > 0 && frame <= self.buf.len());
        self.frame = frame;
        self.clear();
    }

    pub fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
        self.starved = false;
    }

    pub fn frame_bytes(&self) -> usize {
        self.frame
    }

    /// Frames held.
    pub fn frames(&self) -> usize {
        self.len / self.frame
    }

    /// Frames the ring can hold.
    pub fn capacity(&self) -> usize {
        self.buf.len() / self.frame
    }

    pub fn free(&self) -> usize {
        self.capacity() - self.frames()
    }

    /// Takes the whole frames of `data` that fit; returns how many. A
    /// partial frame at the end is dropped.
    pub fn push(&mut self, data: &[u8]) -> usize {
        let offered = data.len() / self.frame;
        let taken = offered.min(self.free());
        if taken < offered {
            self.overruns += 1;
        }
        let bytes = taken * self.frame;
        let size = self.buf.len();
        let mut at = (self.head + self.len) % size;
        let mut left = &data[..bytes];
        while !left.is_empty() {
            let run = left.len().min(size - at);
            self.buf[at..at + run].copy_from_slice(&left[..run]);
            left = &left[run..];
            at = (at + run) % size;
        }
        self.len += bytes;
        taken
    }

    /// Moves up to `out.len() / frame` frames into `out`; returns how
    /// many it moved. No underrun is counted.
    pub fn pop(&mut self, out: &mut [u8]) -> usize {
        let taken = (out.len() / self.frame).min(self.frames());
        let bytes = taken * self.frame;
        let size = self.buf.len();
        let mut done = 0;
        while done < bytes {
            let run = (bytes - done).min(size - self.head);
            out[done..done + run].copy_from_slice(&self.buf[self.head..self.head + run]);
            self.head = (self.head + run) % size;
            done += run;
        }
        self.len -= bytes;
        if self.len == 0 {
            self.head = 0;
        }
        taken
    }

    /// Fills `out`, whole frames, with what the ring holds and zeros
    /// after it; returns the frames that were real. The first time the
    /// ring falls short it counts an underrun; it counts none again until
    /// a call finds the ring able to fill `out` whole.
    pub fn pop_or_silence(&mut self, out: &mut [u8]) -> usize {
        let wanted = out.len() / self.frame;
        let real = self.pop(out);
        out[real * self.frame..].fill(0);
        if real < wanted {
            self.starve();
        } else {
            self.recover();
        }
        real
    }

    /// The consumer found the ring short: one underrun per episode.
    pub fn starve(&mut self) {
        if !self.starved {
            self.underruns += 1;
            self.starved = true;
        }
    }

    /// The ring filled again: the next shortfall is a new underrun.
    pub fn recover(&mut self) {
        self.starved = false;
    }
}

/// Frames a gain ramp takes to cross its whole range.
pub const RAMP_FRAMES: u32 = 64;
const UNITY: u32 = 1 << 16;
/// The slope: the whole range in [`RAMP_FRAMES`] frames.
const STEP: u32 = UNITY / RAMP_FRAMES;

/// A gain that moves to its target in a straight line, a frame at a time,
/// so a mute, an unmute or a volume step is never a step in the samples.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fader {
    gain: u32,
    target: u32,
    step: u32,
}

impl Fader {
    /// Starts silent: a stream fades in.
    pub const fn new() -> Self {
        Self {
            gain: 0,
            target: 0,
            step: STEP,
        }
    }

    /// Moves to `target` at the usual slope.
    pub fn set_target(&mut self, target: u32) {
        self.target = target.min(UNITY);
        self.step = STEP;
    }

    /// Falls to silence within `frames` frames, whatever the gain now.
    pub fn fade_out_within(&mut self, frames: usize) {
        self.target = 0;
        let frames = frames.max(1) as u32;
        self.step = self.gain.div_ceil(frames).clamp(1, UNITY);
    }

    /// Jumps to silence: for when the samples before it are not coming.
    pub fn silence(&mut self) {
        self.gain = 0;
        self.target = 0;
        self.step = STEP;
    }

    pub fn gain(&self) -> u32 {
        self.gain
    }

    /// At its target.
    pub fn settled(&self) -> bool {
        self.gain == self.target
    }

    fn step(&mut self) -> u32 {
        if self.gain < self.target {
            self.gain = (self.gain + self.step).min(self.target);
        } else if self.gain > self.target {
            self.gain = self.gain.saturating_sub(self.step).max(self.target);
        }
        self.gain
    }

    /// Scales `pcm`, stereo frames of `bits`-bit little-endian samples.
    pub fn apply(&mut self, pcm: &mut [u8], bits: u8) {
        let size = usize::from(bits / 8);
        for frame in pcm.chunks_exact_mut(2 * size) {
            let gain = self.step();
            if gain == UNITY {
                continue;
            }
            for sample in frame.chunks_exact_mut(size) {
                let value = if size == 3 {
                    i32::from_le_bytes([0, sample[0], sample[1], sample[2]]) >> 8
                } else {
                    i32::from(i16::from_le_bytes([sample[0], sample[1]]))
                };
                let scaled = ((i64::from(value) * i64::from(gain)) >> 16) as i32;
                let bytes = scaled.to_le_bytes();
                sample.copy_from_slice(&bytes[..size]);
            }
        }
    }
}

impl Default for Fader {
    fn default() -> Self {
        Self::new()
    }
}

/// Where the stream stands between the ring and the DAC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    /// Waiting for the ring to fill, nothing sent on.
    Priming,
    Playing,
    /// The ring ran low: faded out and silent until it fills again.
    Starved,
}

/// Frames the ring holds, in milliseconds of the stream, before a stream
/// starts or restarts, and below which it fades out.
pub const PRIME_MS: usize = 6;
pub const LOW_MS: usize = 2;
/// How much of the ring the feedback aims for, in milliseconds.
pub const TARGET_MS: usize = 6;

/// What one [`Playout::pass`] knows of the stream and the DAC's side.
#[derive(Clone, Copy, Debug)]
pub struct Pass {
    pub bits: u8,
    pub rate: u32,
    pub controls: Controls,
    /// Frames the DAC side can take now.
    pub room: usize,
    /// Frames it holds already.
    pub staged: usize,
}

/// Takes frames from the ring to the DAC: starts the stream once the ring
/// has filled, applies the host's volume and mute and fades out into
/// silence before the ring runs dry.
pub struct Playout {
    pub flow: Flow,
    fader: Fader,
    /// Silence passed on while starved, in frames.
    pub silent_frames: u64,
}

impl Playout {
    pub const fn new() -> Self {
        Self {
            flow: Flow::Priming,
            fader: Fader::new(),
            silent_frames: 0,
        }
    }

    /// A stream begins again (an alternate setting, a new rate).
    pub fn restart(&mut self) {
        self.flow = Flow::Priming;
        self.fader.silence();
    }

    /// True while the stream is audible.
    pub fn live(&self) -> bool {
        self.flow == Flow::Playing
    }

    /// One pass. `out` (whole frames) is where the frames for the DAC go;
    /// the result is how many to send on: real ones, or zeros while the
    /// stream is faded out and the DAC would otherwise run dry. `process`
    /// runs on the real frames before the gain (the EQ).
    pub fn pass(
        &mut self,
        ring: &mut AudioRing<'_>,
        pass: &Pass,
        out: &mut [u8],
        mut process: impl FnMut(&mut [u8]),
    ) -> usize {
        let frame = ring.frame_bytes();
        let per_ms = (pass.rate / 1000) as usize;
        let room = pass.room.min(out.len() / frame);
        let held = ring.frames();
        match self.flow {
            Flow::Priming | Flow::Starved if held >= PRIME_MS * per_ms => {
                self.flow = Flow::Playing;
                ring.recover();
            }
            Flow::Playing if held < LOW_MS * per_ms => self.flow = Flow::Starved,
            _ => {}
        }
        match self.flow {
            Flow::Priming => 0,
            Flow::Playing => {
                self.fader.set_target(pass.controls.gain());
                let real = ring.pop(&mut out[..room * frame]);
                process(&mut out[..real * frame]);
                self.fader.apply(&mut out[..real * frame], pass.bits);
                real
            }
            Flow::Starved => {
                // What is left fades to nothing, over exactly the frames
                // that are left if they are the last; then zeros, enough
                // to keep the DAC fed for a few milliseconds.
                if held <= room {
                    self.fader.fade_out_within(held);
                } else {
                    self.fader.set_target(0);
                }
                let real = ring.pop(&mut out[..room * frame]);
                process(&mut out[..real * frame]);
                self.fader.apply(&mut out[..real * frame], pass.bits);
                if ring.frames() > 0 {
                    return real;
                }
                ring.starve();
                let keep = 4 * per_ms;
                let zeros = keep.saturating_sub(pass.staged + real).min(room - real);
                out[real * frame..(real + zeros) * frame].fill(0);
                self.silent_frames += zeros as u64;
                real + zeros
            }
        }
    }
}

impl Default for Playout {
    fn default() -> Self {
        Self::new()
    }
}

/// The class function: descriptors, requests and the isochronous
/// endpoints.
pub struct UsbAudio<'b> {
    pub ring: AudioRing<'b>,
    pub controls: Controls,
    pub counters: Counters,
    alt: u8,
    rate: u32,
    packet: [u8; MAX_PACKET],
    feedback: [u8; 4],
    feedback_len: usize,
    feedback_ok: bool,
    since_feedback: u16,
    /// The format or rate changed since [`UsbAudio::take_change`].
    changed: bool,
    last_packet: Option<u16>,
}

/// What the stream is: for the DAC and the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stream {
    pub rate: u32,
    pub bits: u8,
}

impl<'b> UsbAudio<'b> {
    pub fn new(ring: AudioRing<'b>) -> Self {
        Self {
            ring,
            controls: Controls::DEFAULT,
            counters: Counters::default(),
            alt: 0,
            rate: DEFAULT_RATE,
            packet: [0; MAX_PACKET],
            feedback: [0; 4],
            feedback_len: 0,
            feedback_ok: false,
            since_feedback: 0,
            changed: false,
            last_packet: None,
        }
    }

    /// The stream the host selected: `None` at alternate setting 0.
    pub fn stream(&self) -> Option<Stream> {
        bits_of(self.alt).map(|bits| Stream {
            rate: self.rate,
            bits,
        })
    }

    pub fn alt(&self) -> u8 {
        self.alt
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// The stream, once, after the host changed it (or ended it, `None`).
    pub fn take_change(&mut self) -> Option<Option<Stream>> {
        core::mem::take(&mut self.changed).then(|| self.stream())
    }

    /// Frames of the ring the feedback aims for.
    pub fn target_frames(&self) -> usize {
        TARGET_MS * (self.rate / 1000) as usize
    }

    fn stop_endpoints<B: Bus>(&mut self, usb: &mut Usb<B>) {
        usb.abort_iso_in(FEEDBACK_EP);
        usb.deactivate(FEEDBACK_EP);
        usb.deactivate(OUT_EP);
    }

    fn select<B: Bus>(&mut self, usb: &mut Usb<B>, alt: u8) -> bool {
        let Some(bits) = bits_of_or_idle(alt) else {
            return false;
        };
        if alt == self.alt {
            return true;
        }
        self.stop_endpoints(usb);
        self.alt = alt;
        self.last_packet = None;
        self.since_feedback = REFRESH_FRAMES;
        if let Some(bits) = bits {
            self.ring.format(2 * usize::from(bits / 8));
            usb.configure_iso_out(OUT_EP, out_packet(bits));
            if self.feedback_ok {
                usb.configure_iso_in(FEEDBACK_EP, feedback_packet(usb.speed()));
            }
        }
        self.changed = true;
        true
    }

    /// Sets the feedback endpoint's next packet from the ring's fill.
    fn refresh_feedback<B: Bus>(&mut self, usb: &mut Usb<B>, frame: u16) {
        let speed = usb.speed();
        let value = feedback::value(self.rate, speed, self.ring.frames(), self.target_frames());
        self.feedback_len = feedback::encode(value, speed, &mut self.feedback);
        let packet = self.feedback;
        if usb.send_iso_in(
            FEEDBACK_EP,
            &packet[..self.feedback_len],
            frame.wrapping_add(1),
        ) {
            self.counters.feedback += 1;
        }
    }

    fn feature_unit(&mut self, setup: &Setup, data: &mut [u8]) -> Result<usize, Stall> {
        let [channel, selector] = setup.value.to_le_bytes();
        let [interface, unit] = setup.index.to_le_bytes();
        if interface != CONTROL_INTERFACE || unit != FEATURE_UNIT || channel != 0 {
            return Err(Stall);
        }
        let want = usize::from(setup.length);
        match (selector, setup.request) {
            (MUTE_CONTROL, SET_CUR) if want == 1 && !data.is_empty() => {
                self.controls.mute = data[0] != 0;
                Ok(0)
            }
            (MUTE_CONTROL, GET_CUR) if want >= 1 => {
                data[0] = u8::from(self.controls.mute);
                Ok(1)
            }
            (VOLUME_CONTROL, SET_CUR) if want == 2 && data.len() >= 2 => {
                let value = i16::from_le_bytes([data[0], data[1]]);
                self.controls.volume = if value == VOLUME_SILENT {
                    VOLUME_SILENT
                } else {
                    value.clamp(VOLUME_MIN, VOLUME_MAX)
                };
                Ok(0)
            }
            (VOLUME_CONTROL, GET_CUR | GET_MIN | GET_MAX | GET_RES) if want >= 2 => {
                let value = match setup.request {
                    GET_CUR => self.controls.volume.max(VOLUME_MIN),
                    GET_MIN => VOLUME_MIN,
                    GET_MAX => VOLUME_MAX,
                    _ => VOLUME_RES,
                };
                data[..2].copy_from_slice(&value.to_le_bytes());
                Ok(2)
            }
            _ => Err(Stall),
        }
    }

    fn sampling_frequency(&mut self, setup: &Setup, data: &mut [u8]) -> Result<usize, Stall> {
        let [_, selector] = setup.value.to_le_bytes();
        let ours = setup.index as u8 == OUT_ADDRESS;
        if !ours || selector != SAMPLING_FREQ_CONTROL {
            return Err(Stall);
        }
        match setup.request {
            SET_CUR if setup.length == 3 && data.len() >= 3 => {
                let hz = u32::from_le_bytes([data[0], data[1], data[2], 0]);
                if !RATES.contains(&hz) {
                    return Err(Stall);
                }
                if hz != self.rate {
                    self.rate = hz;
                    self.last_packet = None;
                    if self.alt != 0 {
                        self.ring.clear();
                        self.changed = true;
                    }
                }
                Ok(0)
            }
            GET_CUR if setup.length >= 3 => {
                data[..3].copy_from_slice(&freq(self.rate));
                Ok(3)
            }
            _ => Err(Stall),
        }
    }

    fn take_packet(&mut self, len: usize, frame: u16) {
        let bytes = self.ring.frame_bytes();
        if len == 0 {
            return;
        }
        self.counters.packets += 1;
        if !len.is_multiple_of(bytes) {
            self.counters.bad += 1;
        }
        if let Some(last) = self.last_packet {
            let gap = frame.wrapping_sub(last) & 0x3FFF;
            if gap > 1 && gap < 0x2000 {
                self.counters.missed += u32::from(gap - 1);
            }
        }
        self.last_packet = Some(frame);
        let packet = self.packet;
        self.ring.push(&packet[..len.min(MAX_PACKET)]);
    }
}

/// The sample bits of streaming alternate setting `alt`, if it streams.
const fn bits_of(alt: u8) -> Option<u8> {
    match alt {
        1 => Some(16),
        2 => Some(24),
        _ => None,
    }
}

/// `Some(None)` for the idle alternate setting 0, `Some(Some(bits))` for a
/// streaming one, `None` for one that does not exist.
const fn bits_of_or_idle(alt: u8) -> Option<Option<u8>> {
    match alt {
        0 => Some(None),
        1 | 2 => Some(bits_of(alt)),
        _ => None,
    }
}

impl Function for UsbAudio<'_> {
    const FRAMES: bool = true;

    fn descriptor(&self, kind: u8, index: u8, speed: Speed) -> Option<&[u8]> {
        match (kind, index) {
            (DEVICE, 0) => Some(&DEVICE_DESCRIPTOR),
            (CONFIGURATION, 0) => Some(match speed {
                Speed::Full => &FULL_SPEED,
                Speed::High => &HIGH_SPEED,
            }),
            // Full speed only: no qualifier, and no other speed.
            (QUALIFIER | OTHER_SPEED, _) => None,
            (STRING, 0) => Some(&LANGUAGES),
            (STRING, 1) => Some(&MANUFACTURER),
            (STRING, 2) => Some(&PRODUCT_NAME),
            (STRING, 3) => Some(&SERIAL),
            _ => None,
        }
    }

    fn configure<B: Bus>(&mut self, usb: &mut Usb<B>, value: u8) -> bool {
        if value != 1 {
            return false;
        }
        self.alt = 0;
        self.changed = true;
        self.feedback_ok = usb.periodic_fifo();
        true
    }

    fn deconfigure(&mut self) {
        self.alt = 0;
        self.last_packet = None;
        self.changed = true;
    }

    fn request<B: Bus>(
        &mut self,
        usb: &mut Usb<B>,
        setup: &Setup,
        data: &mut [u8],
    ) -> Result<usize, Stall> {
        let interface = (setup.index as u8, setup.recipient());
        match (setup.kind(), setup.recipient()) {
            // Standard requests to an interface.
            (0, 1) => match setup.request {
                GET_STATUS if !data.is_empty() => {
                    data[..2].copy_from_slice(&[0, 0]);
                    Ok(2)
                }
                GET_INTERFACE if interface.0 == STREAM_INTERFACE => {
                    data[0] = self.alt;
                    Ok(1)
                }
                GET_INTERFACE if interface.0 == CONTROL_INTERFACE => {
                    data[0] = 0;
                    Ok(1)
                }
                SET_INTERFACE if interface.0 == STREAM_INTERFACE => {
                    if self.select(usb, setup.value as u8) {
                        Ok(0)
                    } else {
                        Err(Stall)
                    }
                }
                SET_INTERFACE if interface.0 == CONTROL_INTERFACE && setup.value == 0 => Ok(0),
                _ => Err(Stall),
            },
            // Class requests: the feature unit and the sampling frequency.
            (1, 1) => self.feature_unit(setup, data),
            (1, 2) => self.sampling_frequency(setup, data),
            _ => Err(Stall),
        }
    }

    fn in_data(&self, n: usize) -> &[u8] {
        match n {
            FEEDBACK_EP => &self.feedback[..self.feedback_len],
            _ => &[],
        }
    }

    fn out_buffer(&mut self, _n: usize) -> &mut [u8] {
        &mut self.packet
    }

    fn sent<B: Bus>(&mut self, _usb: &mut Usb<B>, _n: usize) {}

    fn received<B: Bus>(&mut self, usb: &mut Usb<B>, n: usize, len: usize) {
        if n != OUT_EP || self.alt == 0 {
            return;
        }
        let frame = usb.frame();
        self.take_packet(len, frame);
        // The next packet comes in the next frame.
        usb.arm_iso_out(OUT_EP, frame.wrapping_add(1));
    }

    fn halt_cleared<B: Bus>(&mut self, _usb: &mut Usb<B>, _address: u8) {}

    /// Each new frame: the OUT endpoint is armed for this frame (a frame
    /// that brought no packet leaves it armed for the wrong parity), and
    /// every [`REFRESH_FRAMES`] the feedback endpoint gets a new value for
    /// the next frame.
    fn frame<B: Bus>(&mut self, usb: &mut Usb<B>, frame: u16) {
        if self.alt == 0 {
            return;
        }
        usb.arm_iso_out(OUT_EP, frame);
        self.since_feedback += 1;
        if self.feedback_ok && self.since_feedback >= REFRESH_FRAMES {
            self.since_feedback = 0;
            self.refresh_feedback(usb, frame);
        }
    }
}

/// Endpoint kind for the audio endpoints, for tests and the screen.
pub const KIND: Kind = Kind::Isochronous;
