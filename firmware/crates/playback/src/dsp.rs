//! The PCM path: a gain stage (EQ preamp and ReplayGain), then the 31 EQ
//! bands of `neo-eq`, in fixed point. The player designs it here and core 1
//! runs it (`core1/runtime/eq.c` and `eq_band.S`); [`Dsp`] is the model
//! core 1 must equal bit for bit, and the fake core 1 of the host tests.
//!
//! Samples run at 24-bit scale in an `i32` (16-bit input is shifted up 8),
//! so full scale is 2^23 and every stage saturates at 2^29: 36 dB of
//! headroom inside the chain, more than 31 bands at +12 dB can use. The
//! bands are Direct Form I biquads in Q2.30 that share their histories
//! (one band's output history is the next one's input history). Each
//! band feeds the remainders of its last two shifts back with weights 2
//! and -1 (second-order error feedback), which puts a double zero at DC
//! in the rounding noise, so the 20 Hz band's poles, almost on the unit
//! circle, amplify it to about one LSB instead of hundreds. [`Dsp::process`]
//! rounds the output to the stream's depth and saturates there; on core 1
//! the chain's output goes on through [`Limiter`] instead, a look-ahead
//! peak limiter with TPDF dither (`core1/runtime/limit.c`).
//!
//! The preamp keeps the EQ from clipping: [`Preamp::Auto`] attenuates by
//! the peak of the realised response of the bands
//! (`neo_eq::response::peak`), evaluated at every band centre and between
//! each pair. ReplayGain's clip protection
//! limits the gain so that the tagged peak stays at or below full scale.
//!
//! A [`Crossfeed`] may follow the bands on core 1: some of each channel's
//! low frequencies reach the other ear.
//!
//! A flat EQ with no preamp and no ReplayGain gain is the identity, and
//! [`Dsp::process`] then leaves the PCM untouched, bit for bit.
//!
//! A change within a stream crossfades ([`Dsp::change`]): the old chain
//! runs on beside the new one, the new one settles unheard for
//! [`FADE_WARM`] frames, then the output moves to it in a straight line
//! over `1 << FADE_SHIFT` frames. Both chains run all 31 bands in ISO
//! order, so a band keeps its state across the change.

use neo_eq::{BANDS, Biquad, COEFF_SHIFT, design, fixed, response};
use neo_link::Format;
use neo_link::abi::{
    CE_LIM_CEILING_16, CE_LIM_CEILING_24, CE_LIM_FRAMES_MAX, CE_LIM_RATE_DIV, CE_LIM_SEED,
    CE_XF_CORNER, CE_XF_SHIFT, CE_XF_STEP,
};

/// Gains are Q4.28: 1.0 is `1 << GAIN_SHIFT`, the largest just under 8.
pub const GAIN_SHIFT: u32 = 28;
pub const UNITY: i32 = 1 << GAIN_SHIFT;
/// Every stage saturates to `-LIMIT..LIMIT`.
pub const LIMIT: i32 = 1 << 29;
const MASK: i64 = (1 << COEFF_SHIFT) - 1;
const BANDS_N: usize = 31;

/// The preamp before the bands, in tenths of a dB.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preamp {
    /// Minus the peak of the bands' realised response, or 0 dB.
    Auto,
    Fixed(i16),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EqSettings {
    pub enabled: bool,
    /// Band gains in tenths of a dB, 20 Hz first.
    pub gains: [i16; BANDS_N],
    pub preamp: Preamp,
}

impl EqSettings {
    pub const FLAT: EqSettings = EqSettings {
        enabled: false,
        gains: [0; BANDS_N],
        preamp: Preamp::Auto,
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RgMode {
    Off,
    /// Track gain, else album gain.
    Track,
    /// Album gain, else track gain.
    Album,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RgSettings {
    pub mode: RgMode,
    /// Added to the tagged gain, in tenths of a dB.
    pub preamp: i16,
    /// Limit the gain so the tagged peak does not pass full scale.
    pub clip_protect: bool,
}

impl RgSettings {
    pub const OFF: RgSettings = RgSettings {
        mode: RgMode::Off,
        preamp: 0,
        clip_protect: true,
    };
}

/// A track's ReplayGain tags: gains in thousandths of a dB, peaks in
/// millionths of full scale, as `neo-tags` reads them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReplayGain {
    pub track_gain: Option<i32>,
    pub track_peak: Option<u32>,
    pub album_gain: Option<i32>,
    pub album_peak: Option<u32>,
}

/// A gain factor in Q60 fixed point (`neo_eq::fixed`): 1.0 is [`ONE`].
/// Everything here is integer, so the device needs no soft float and
/// every build computes the same gains.
pub type Factor = i128;
pub const ONE: Factor = fixed::ONE;
/// A product of Q60 values too large for `fixed::mul`, at 30 fraction
/// bits a side.
fn mul_wide(a: i128, b: i128) -> i128 {
    (a >> 30) * (b >> 30)
}

/// `10^(db / 20)` for `db` in thousandths of a dB, within +-60 dB:
/// e^y as (e^(y/8))^8, so `fixed::exp` stays inside its |y| <= 1.
fn linear(milli_db: i32) -> Factor {
    let y = fixed::LN_10 * i128::from(milli_db.clamp(-60_000, 60_000)) / 160_000;
    let mut e = fixed::exp(y);
    for _ in 0..3 {
        // Full precision while the square stays inside i128 (below 8).
        e = if e < 1 << 63 {
            fixed::mul(e, e)
        } else {
            mul_wide(e, e)
        };
    }
    e
}

/// The product of two factors.
pub fn times(a: Factor, b: Factor) -> Factor {
    fixed::mul(a, b)
}

/// The ReplayGain factor for one track.
pub fn replay_gain(settings: RgSettings, tags: ReplayGain) -> Factor {
    let (gain, peak) = match settings.mode {
        RgMode::Off => return ONE,
        RgMode::Track => match tags.track_gain {
            Some(g) => (g, tags.track_peak),
            None => (tags.album_gain.unwrap_or(0), tags.album_peak),
        },
        RgMode::Album => match tags.album_gain {
            Some(g) => (g, tags.album_peak),
            None => (tags.track_gain.unwrap_or(0), tags.track_peak),
        },
    };
    let factor = linear(gain.saturating_add(i32::from(settings.preamp) * 100));
    match peak {
        Some(p) if settings.clip_protect && p > 0 => {
            let ceiling = (1_000_000i128 << 60) / i128::from(p);
            factor.min(ceiling)
        }
        _ => factor,
    }
}

/// A factor as Q4.28, rounded, within `0..=i32::MAX`.
pub fn to_q28(factor: Factor) -> i32 {
    let q = (factor + (1 << 31)) >> 32;
    q.clamp(0, i128::from(i32::MAX)) as i32
}

/// Thousandths of a dB the auto preamp takes beyond the peak: the most
/// `neo_eq::response` can be under it, 31 bands at 0.07 each.
const PEAK_MARGIN: i32 = 3;

/// The designed EQ for one rate: a filter per ISO band, in band order and
/// the identity where a band is flat, and the preamp factor. Core 1 runs
/// all 31 bands or none ([`Design::active`]), so a band keeps its place
/// and its filter state as the curve changes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Design {
    pub bands: [Biquad; BANDS_N],
    /// [`BANDS_N`], or 0 when the EQ is off or flat.
    pub active: usize,
    pub preamp: Factor,
    /// What `bands` were designed for.
    gains: [i16; BANDS_N],
    rate: u32,
}

impl Design {
    /// No bands and no preamp.
    pub const FLAT: Design = Design {
        bands: [Biquad::IDENTITY; BANDS_N],
        active: 0,
        preamp: ONE,
        gains: [0; BANDS_N],
        rate: 0,
    };

    pub fn new(eq: &EqSettings, rate: u32) -> Design {
        let mut d = Design::FLAT;
        d.update(eq, rate);
        d
    }

    /// Redesigns for `eq` at `rate`: only the bands whose gain changed,
    /// all of them when the rate did, and the preamp. The result is
    /// [`Design::new`]'s bit for bit, which is `update` from
    /// [`Design::FLAT`].
    pub fn update(&mut self, eq: &EqSettings, rate: u32) {
        let all = rate != self.rate;
        for (b, band) in BANDS.iter().enumerate() {
            if all || eq.gains[b] != self.gains[b] {
                self.bands[b] = design(band, eq.gains[b], rate);
            }
        }
        self.gains = eq.gains;
        self.rate = rate;
        let any = self.bands.iter().any(|b| *b != Biquad::IDENTITY);
        self.active = if eq.enabled && any { BANDS_N } else { 0 };
        self.preamp = match eq.preamp {
            _ if !eq.enabled => ONE,
            Preamp::Fixed(tenths) => linear(i32::from(tenths) * 100),
            Preamp::Auto if self.active == 0 => ONE,
            Preamp::Auto => {
                // The realised response's highest point, taken off, and
                // PEAK_MARGIN for the error of its log table.
                let peak = response::peak(&eq.gains, rate);
                if peak > 0 {
                    linear(-peak - PEAK_MARGIN)
                } else {
                    ONE
                }
            }
        };
    }
}

/// One band's state on one channel: its last two outputs and the
/// remainders of its last two shifts.
#[derive(Clone, Copy, Default)]
struct State {
    y1: i32,
    y2: i32,
    e1: i32,
    e2: i32,
}

const QUIET: State = State {
    y1: 0,
    y2: 0,
    e1: 0,
    e2: 0,
};

/// Frames a change within a segment runs unheard before its crossfade
/// unless the change asks for more or fewer (`CE_EQ_FADE_WARM`).
pub const FADE_WARM: u32 = 256;
/// The crossfade lasts `1 << FADE_SHIFT` frames (`CE_EQ_FADE_SHIFT`).
pub const FADE_SHIFT: u32 = 10;

/// A gain stage and its bands, with their state for two channels.
#[derive(Clone, Copy)]
struct Chain {
    bands: [Biquad; BANDS_N],
    active: usize,
    gain: i32,
    /// Per channel: the first band's last two inputs.
    input: [[i32; 2]; 2],
    /// Per channel and band. A band's outputs are the next one's inputs.
    state: [[State; BANDS_N]; 2],
}

impl Chain {
    const fn new() -> Self {
        Chain {
            bands: [Biquad::IDENTITY; BANDS_N],
            active: 0,
            gain: UNITY,
            input: [[0; 2]; 2],
            state: [[QUIET; BANDS_N]; 2],
        }
    }

    /// Bands `from` to `to` start running: their output history is the
    /// input history, as if they had passed the signal.
    fn warm(&mut self, from: usize, to: usize) {
        for ch in 0..2 {
            let [x1, x2] = self.input[ch];
            for st in &mut self.state[ch][from..to] {
                *st = State {
                    y1: x1,
                    y2: x2,
                    e1: 0,
                    e2: 0,
                };
            }
        }
    }

    /// One sample of channel `ch` at 24-bit scale through the chain.
    #[inline(always)]
    fn sample(&mut self, ch: usize, x: i32) -> i32 {
        let mut x = if self.gain == UNITY {
            x
        } else {
            let scaled =
                (i64::from(x) * i64::from(self.gain) + (1 << (GAIN_SHIFT - 1))) >> GAIN_SHIFT;
            saturate(scaled)
        };
        let input = &mut self.input[ch];
        let (mut x1, mut x2) = (input[0], input[1]);
        *input = [x, x1];
        for (band, st) in self.bands[..self.active]
            .iter()
            .zip(self.state[ch].iter_mut())
        {
            // Both remainders are below 2^30, so this fits an i32.
            let feedback = 2 * st.e1 - st.e2;
            let acc = i64::from(band.b0) * i64::from(x)
                + i64::from(band.b1) * i64::from(x1)
                + i64::from(band.b2) * i64::from(x2)
                + i64::from(band.a1) * i64::from(st.y1)
                + i64::from(band.a2) * i64::from(st.y2)
                + i64::from(feedback);
            let y = saturate(acc >> COEFF_SHIFT);
            (st.e2, st.e1) = (st.e1, (acc & MASK) as i32);
            (x1, x2) = (st.y1, st.y2);
            (st.y2, st.y1) = (st.y1, y);
            x = y;
        }
        x
    }
}

/// How much of each channel the other ear hears.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cross {
    #[default]
    Off,
    /// 9.5 dB under the channel itself at low frequencies.
    Light,
    /// 6 dB under.
    Medium,
    /// 4.5 dB under.
    Strong,
}

impl Cross {
    pub const ALL: [Cross; 4] = [Cross::Off, Cross::Light, Cross::Medium, Cross::Strong];

    /// The strength core 1 takes, Q16: the share of the low-passed side
    /// taken off. At low frequencies `k` leaves an ear `1 - k / 2` of its
    /// own channel and `k / 2` of the other.
    pub fn level(self) -> u32 {
        match self {
            Cross::Off => 0,
            Cross::Light => 32_888,
            Cross::Medium => 43_760,
            Cross::Strong => 48_929,
        }
    }
}

/// The crossfeed core 1 runs after the bands (`core1/runtime/eq.c`, which
/// must equal it bit for bit): the side, half of left less right, through
/// a one-pole low-pass at 700 Hz, times the strength, off the left and
/// onto the right. So the sum of the channels is as it was, mono passes as
/// given, and what crosses is late by the low-pass's 0.2 ms, about what
/// the way round a head takes. The strength moves a step a frame, so a
/// change makes no click.
#[derive(Clone, Copy, Default)]
pub struct Crossfeed {
    want: i32,
    level: i32,
    side: i32,
    rest: i32,
}

impl Crossfeed {
    /// Nothing asked for and nothing left of what was.
    pub fn idle(&self) -> bool {
        self.want | self.level == 0
    }

    /// The low-pass's coefficient at `rate`, Q16.
    fn corner(rate: u32) -> i32 {
        ((CE_XF_CORNER << CE_XF_SHIFT) / (rate + CE_XF_CORNER)) as i32
    }

    fn frame(&mut self, [left, right]: [i32; 2], corner: i32) -> [i32; 2] {
        if self.idle() {
            *self = Crossfeed::default();
            return [left, right];
        }
        let step = CE_XF_STEP as i32;
        self.level += (self.want - self.level).clamp(-step, step);
        let gap = ((left - right) >> 1) - self.side;
        let acc = i64::from(gap) * i64::from(corner) + i64::from(self.rest);
        self.side += (acc >> CE_XF_SHIFT) as i32;
        self.rest = (acc & ((1 << CE_XF_SHIFT) - 1)) as i32;
        let cross = ((i64::from(self.side) * i64::from(self.level)) >> CE_XF_SHIFT) as i32;
        [left - cross, right + cross].map(|v| v.clamp(-LIMIT, LIMIT - 1))
    }
}

/// The filter chain and its state for two channels, and while a change
/// crossfades, the chain it replaces.
pub struct Dsp {
    chain: Chain,
    old: Chain,
    /// Frames into a crossfade, or `None`.
    fade: Option<u32>,
    /// The crossfade's frames before the output moves.
    warm: u32,
    /// After the bands, in [`Dsp::filter`] only: core 0's own use of the
    /// chain, a USB session, has none.
    crossfeed: Crossfeed,
}

impl Default for Dsp {
    fn default() -> Self {
        Self::new()
    }
}

impl Dsp {
    pub const fn new() -> Self {
        Dsp {
            chain: Chain::new(),
            old: Chain::new(),
            fade: None,
            warm: FADE_WARM,
            crossfeed: Crossfeed {
                want: 0,
                level: 0,
                side: 0,
                rest: 0,
            },
        }
    }

    /// Takes a design's bands; the gain is set apart, per track. As core 1
    /// at a segment's first parameters, so with no crossfade.
    pub fn set_bands(&mut self, design: &Design) {
        let had = self.chain.active;
        self.chain.bands = design.bands;
        self.chain.active = design.active;
        if self.chain.active > had {
            self.chain.warm(had, self.chain.active);
        }
    }

    /// The bands, `[b0, b1, b2, a1, a2]` each, as the link carries them;
    /// with no crossfade.
    pub fn set_coefs(&mut self, bands: &[[i32; 5]]) {
        let had = self.chain.active;
        self.chain.active = bands.len().min(BANDS_N);
        for (b, &[b0, b1, b2, a1, a2]) in self.chain.bands.iter_mut().zip(bands) {
            *b = Biquad { b0, b1, b2, a1, a2 };
        }
        if self.chain.active > had {
            self.chain.warm(had, self.chain.active);
        }
    }

    /// The crossfeed's strength ([`Cross::level`]), which it moves to a
    /// step a frame.
    pub fn set_crossfeed(&mut self, level: u32) {
        self.crossfeed.want = level.min(1 << CE_XF_SHIFT) as i32;
    }

    /// The gain stage, Q4.28.
    pub fn set_gain(&mut self, gain: i32) {
        self.chain.gain = gain;
    }

    /// A change within a segment, as core 1 takes it: a crossfade from
    /// the chain heard to `bands` and `gain`, which settle unheard for
    /// `warm` frames first (0 for [`FADE_WARM`]). A change while the last
    /// one settles replaces it. False during the crossfade itself (core 1
    /// takes the change once it ends); true, and nothing more, for the
    /// parameters heard.
    pub fn change(&mut self, bands: &[[i32; 5]], gain: i32, warm: u32) -> bool {
        if self.fade.is_some_and(|t| t >= self.warm) {
            return false;
        }
        if self.fade.take().is_some() {
            // Back to what plays, the settling chain dropped.
            self.chain = self.old;
        }
        let n = bands.len().min(BANDS_N);
        let same = gain == self.chain.gain
            && n == self.chain.active
            && bands
                .iter()
                .zip(&self.chain.bands)
                .all(|(&[b0, b1, b2, a1, a2], b)| *b == Biquad { b0, b1, b2, a1, a2 });
        if same {
            return true;
        }
        self.old = self.chain;
        self.fade = Some(0);
        self.warm = if warm == 0 { FADE_WARM } else { warm };
        self.set_coefs(bands);
        self.set_gain(gain);
        true
    }

    /// A crossfade runs.
    pub fn fading(&self) -> bool {
        self.fade.is_some()
    }

    pub fn gain(&self) -> i32 {
        self.chain.gain
    }

    pub fn active(&self) -> usize {
        self.chain.active
    }

    /// Nothing to do: PCM passes bit for bit.
    pub fn is_identity(&self) -> bool {
        self.fade.is_none() && self.chain.active == 0 && self.chain.gain == UNITY
    }

    /// Forgets the past signal, as after a seek or a new start; the
    /// crossfeed starts at the strength last set.
    pub fn reset(&mut self) {
        self.chain.input = [[0; 2]; 2];
        self.chain.state = [[QUIET; BANDS_N]; 2];
        let want = self.crossfeed.want;
        self.crossfeed = Crossfeed {
            want,
            level: want,
            ..Crossfeed::default()
        };
    }

    /// Filters interleaved PCM in place: 16-bit or packed 24-bit little
    /// endian, one or two channels (more pass untouched). Identity keeps
    /// the input history following the signal, as core 1's bypass does.
    #[inline(never)]
    pub fn process(&mut self, pcm: &mut [u8], format: Format) {
        if format.channels > 2 {
            return;
        }
        let channels = usize::from(format.channels);
        let bytes = usize::from(format.bits / 8);
        let read = |sample: &[u8]| {
            if bytes == 2 {
                i32::from(i16::from_le_bytes([sample[0], sample[1]])) << 8
            } else {
                i32::from_le_bytes([0, sample[0], sample[1], sample[2]]) >> 8
            }
        };
        if self.is_identity() {
            self.follow(pcm, format);
            return;
        }
        for frame in pcm.chunks_exact_mut(bytes * channels) {
            for (ch, sample) in frame.chunks_exact_mut(bytes).enumerate() {
                let x = read(sample);
                let mut y = self.chain.sample(ch, x);
                if let Some(t) = self.fade {
                    let old = self.old.sample(ch, x);
                    y = mix(old, y, t, self.warm);
                }
                // Byte stores: a two- or three-byte copy would be a call.
                if bytes == 2 {
                    let y = ((y + 128) >> 8).clamp(i32::from(i16::MIN), i32::from(i16::MAX));
                    sample[0] = y as u8;
                    sample[1] = (y >> 8) as u8;
                } else {
                    let y = y.clamp(-(1 << 23), (1 << 23) - 1);
                    sample[0] = y as u8;
                    sample[1] = (y >> 8) as u8;
                    sample[2] = (y >> 16) as u8;
                }
            }
            if let Some(t) = self.fade {
                self.fade = (t + 1 < self.warm + (1 << FADE_SHIFT)).then_some(t + 1);
            }
        }
    }
}

impl Dsp {
    /// The identity's work: the input history follows the PCM, as core
    /// 1's bypass keeps it.
    pub fn follow(&mut self, pcm: &[u8], format: Format) {
        if format.channels > 2 {
            return;
        }
        let channels = usize::from(format.channels);
        let bytes = usize::from(format.bits / 8);
        let read = |sample: &[u8]| {
            if bytes == 2 {
                i32::from(i16::from_le_bytes([sample[0], sample[1]])) << 8
            } else {
                i32::from_le_bytes([0, sample[0], sample[1], sample[2]]) >> 8
            }
        };
        let frames = pcm.len() / (bytes * channels);
        if frames >= 2 {
            for ch in 0..channels {
                let at = |f: usize| read(&pcm[(f * channels + ch) * bytes..]);
                self.chain.input[ch] = [at(frames - 1), at(frames - 2)];
            }
        }
    }

    /// The chain's output for interleaved PCM at 24-bit scale, a frame at
    /// a time (the right channel 0 for mono), before any rounding: what
    /// core 1 hands its [`Limiter`]. The chain runs even when it is the
    /// identity, as core 1's does once the limiter is not at unity gain.
    pub fn filter(&mut self, pcm: &[u8], format: Format, mut emit: impl FnMut([i32; 2])) {
        let channels = usize::from(format.channels.min(2));
        let bytes = usize::from(format.bits / 8);
        let corner = Crossfeed::corner(format.rate);
        for frame in pcm.chunks_exact(bytes * usize::from(format.channels)) {
            let mut y = [0; 2];
            for (ch, sample) in frame.chunks_exact(bytes).take(channels).enumerate() {
                let x = if bytes == 2 {
                    i32::from(i16::from_le_bytes([sample[0], sample[1]])) << 8
                } else {
                    i32::from_le_bytes([0, sample[0], sample[1], sample[2]]) >> 8
                };
                y[ch] = self.chain.sample(ch, x);
                if let Some(t) = self.fade {
                    let old = self.old.sample(ch, x);
                    y[ch] = mix(old, y[ch], t, self.warm);
                }
            }
            if let Some(t) = self.fade {
                self.fade = (t + 1 < self.warm + (1 << FADE_SHIFT)).then_some(t + 1);
            }
            if channels == 2 {
                y = self.crossfeed.frame(y, corner);
            }
            emit(y);
        }
    }
}

/// The limiter's unity gain, Q30.
pub const LIM_ONE: i32 = 1 << 30;

/// Core 1's last stage for a filtered stream (`core1/runtime/limit.c`,
/// which must equal it bit for bit): a look-ahead peak limiter, then TPDF
/// dither and rounding to the stream's depth.
///
/// Each frame goes into a line [`Limiter::look`] frames long (2 ms, at
/// most 256 frames: 1.33 ms at 192 kHz) and the frame from that many
/// frames before comes out, times the gain (Q30). A frame whose larger
/// channel is over the ceiling (one LSB of the output depth under full
/// scale, the room the dither needs) lowers the gain the limiter heads
/// for to ceiling / peak, and the gain falls to it in a straight line
/// within the look-ahead, so it is there when that frame leaves. It holds
/// until the look-ahead after the last frame over the ceiling, then rises
/// by 1/2^11 to 1/2^13 of its distance from unity a frame (about 45 ms at
/// every rate) and snaps to unity once that step is under one. Both
/// channels take the same gain, and a signal under the ceiling leaves
/// the line as it came.
///
/// The dither is the sum of two uniform values of one LSB of the output
/// depth each, from a xorshift32 generator stepped once a sample; the
/// generator and the gain start afresh at a segment from silence
/// (`CE_EQ_RESET`, [`Limiter::reset`]) and run on otherwise, across
/// tracks and program reloads.
#[derive(Clone)]
pub struct Limiter {
    gain: i32,
    seed: u32,
    floor: i32,
    step: i32,
    hold: u32,
    fill: u32,
    at: usize,
    look: u32,
    release: u32,
    line: [[i32; 2]; CE_LIM_FRAMES_MAX as usize],
    /// Samples the final saturation changed: none while the limiter
    /// does its work.
    pub clamped: u32,
    /// The lowest gain so far, Q30.
    pub lowest: i32,
}

impl Default for Limiter {
    fn default() -> Self {
        Self::new()
    }
}

impl Limiter {
    pub const fn new() -> Self {
        Limiter {
            gain: LIM_ONE,
            seed: CE_LIM_SEED,
            floor: LIM_ONE,
            step: 0,
            hold: 0,
            fill: 0,
            at: 0,
            look: 1,
            release: 11,
            line: [[0; 2]; CE_LIM_FRAMES_MAX as usize],
            clamped: 0,
            lowest: LIM_ONE,
        }
    }

    /// A segment from silence: unity gain, the generator seeded, the
    /// line empty.
    pub fn reset(&mut self) {
        let look = self.look;
        let release = self.release;
        *self = Limiter {
            clamped: self.clamped,
            ..Limiter::new()
        };
        (self.look, self.release) = (look, release);
    }

    /// A stream at `rate`, in a program whose line holds `frames`
    /// ([`CE_LIM_FRAMES_MAX`] in all but mp4's 128 and wma's 96).
    pub fn open(&mut self, rate: u32, frames: u32) {
        let look = (rate / CE_LIM_RATE_DIV).min(frames).max(1);
        if look != self.look {
            (self.fill, self.at) = (0, 0);
        }
        self.look = look;
        self.release = match rate {
            ..=48_000 => 11,
            48_001..=96_000 => 12,
            _ => 13,
        };
    }

    /// Frames of look-ahead.
    pub fn look(&self) -> u32 {
        self.look
    }

    /// The gain, Q30.
    pub fn gain(&self) -> i32 {
        self.gain
    }

    /// At unity gain: core 1 may bypass once the line is out.
    pub fn idle(&self) -> bool {
        self.gain == LIM_ONE
    }

    /// Frames in the line.
    pub fn held(&self) -> u32 {
        self.fill
    }

    /// One frame at 24-bit scale in; the frame that leaves the line, at
    /// the output depth, or `None` while the line fills.
    pub fn push(&mut self, x: [i32; 2], format: Format) -> Option<[i32; 2]> {
        let valid = self.fill == self.look;
        if !valid {
            self.fill += 1;
        }
        self.frame(x, format, valid)
    }

    /// Every frame the line holds, out with no new input; then it is
    /// empty, as at the end of a filtered stream on core 1.
    pub fn flush(&mut self, format: Format, mut emit: impl FnMut([i32; 2])) {
        let held = self.fill;
        if held == 0 {
            return;
        }
        for i in 0..self.look {
            if let Some(y) = self.frame([0, 0], format, i >= self.look - held) {
                emit(y);
            }
        }
        (self.fill, self.at, self.floor, self.step, self.hold) = (0, 0, self.gain, 0, 0);
    }

    fn frame(&mut self, x: [i32; 2], format: Format, valid: bool) -> Option<[i32; 2]> {
        let stereo = format.channels == 2;
        let c = if format.bits == 16 {
            CE_LIM_CEILING_16
        } else {
            CE_LIM_CEILING_24
        };
        let x = [x[0], if stereo { x[1] } else { 0 }];
        let p = x[0].unsigned_abs().max(x[1].unsigned_abs());
        if p > c {
            if i64::from(p) * i64::from(self.floor) > i64::from(c) << 30 {
                let r = ratio(c, p);
                let need = ((self.gain - r) as u32).div_ceil(self.look) as i32;
                self.step = self.step.max(need);
                self.floor = r;
            }
            self.hold = self.look + 1;
        }
        if self.gain > self.floor {
            self.gain -= self.step;
            if self.gain <= self.floor {
                (self.gain, self.step) = (self.floor, 0);
            }
        } else if self.hold > 0 {
            self.hold -= 1;
        } else if self.gain < LIM_ONE {
            let up = (LIM_ONE - self.gain) >> self.release;
            self.gain = if up > 0 { self.gain + up } else { LIM_ONE };
            self.floor = self.gain;
        }
        self.lowest = self.lowest.min(self.gain);
        let y = core::mem::replace(&mut self.line[self.at], x);
        self.at = if self.at + 1 == self.look as usize {
            0
        } else {
            self.at + 1
        };
        if !valid {
            return None;
        }
        let a = self.out(y[0], format.bits);
        let b = if stereo {
            self.out(y[1], format.bits)
        } else {
            0
        };
        Some([a, b])
    }

    fn out(&mut self, x: i32, bits: u8) -> i32 {
        let v = ((i64::from(x) * i64::from(self.gain)) >> 22) as i32;
        let mut r = self.seed;
        r ^= r << 13;
        r ^= r >> 17;
        r ^= r << 5;
        self.seed = r;
        let (y, hi) = if bits == 16 {
            let d = (r >> 16) as i32 + (r & 0xFFFF) as i32 - 0xFFFF;
            ((v + d + 0x8000) >> 16, i32::from(i16::MAX))
        } else {
            let d = (r >> 24) as i32 + (r >> 16 & 0xFF) as i32 - 0xFF;
            ((v + d + 0x80) >> 8, (1 << 23) - 1)
        };
        let s = y.clamp(-hi - 1, hi);
        if s != y {
            self.clamped += 1;
        }
        s
    }

    /// Core 1's PCM for `pcm` in steady settings: bypassed bit for bit
    /// while `dsp` is the identity and the gain is unity (the line out
    /// first), else the chain and this stage. `end` flushes the line, as
    /// at a stream's end.
    pub fn run(
        &mut self,
        dsp: &mut Dsp,
        pcm: &[u8],
        format: Format,
        end: bool,
        out: &mut impl FnMut(&[u8]),
    ) {
        let mut put = |y: [i32; 2]| {
            let mut b = [0u8; 6];
            let size = usize::from(format.bits / 8);
            for (ch, v) in y.iter().take(usize::from(format.channels)).enumerate() {
                b[ch * size..ch * size + size].copy_from_slice(&v.to_le_bytes()[..size]);
            }
            out(&b[..size * usize::from(format.channels)]);
        };
        let crossfeed = format.channels == 2 && !dsp.crossfeed.idle();
        if dsp.is_identity() && !crossfeed && self.idle() {
            self.flush(format, &mut put);
            // The bypass: the bytes as they are, the input history following.
            dsp.follow(pcm, format);
            out(pcm);
            return;
        }
        let mut lim = core::mem::take(self);
        dsp.filter(pcm, format, |x| {
            if let Some(y) = lim.push(x, format) {
                put(y);
            }
        });
        if end {
            lim.flush(format, &mut put);
        }
        *self = lim;
    }
}

/// A gain in Q30 under `c * 2^30 / p` for `c < 2^23 < p <= 2^29`, within
/// 2^-16 of it, in 32-bit divisions as core 1 makes it.
fn ratio(c: u32, p: u32) -> i32 {
    let (n, d) = (c << 8, (p >> 6) + 1);
    let q1 = n / d;
    let q2 = ((n - q1 * d) << 8) / d;
    ((q1 << 16) + (q2 << 8)) as i32
}

/// Frame `t` of a crossfade from `old` to `new`: none of `new` for
/// `warm` frames, then a straight line to all of it.
fn mix(old: i32, new: i32, t: u32, warm: u32) -> i32 {
    let r: i64 = if t < warm {
        0
    } else if t - warm >= 1 << FADE_SHIFT {
        1 << 16
    } else {
        i64::from(t - warm) << (16 - FADE_SHIFT)
    };
    old + ((i64::from(new - old) * r) >> 16) as i32
}

/// Clamps to `-LIMIT..LIMIT`: an `i32` clamp (one `ssat`) when `v` fits.
fn saturate(v: i64) -> i32 {
    let low = v as i32;
    if i64::from(low) == v {
        low.clamp(-LIMIT, LIMIT - 1)
    } else if v < 0 {
        -LIMIT
    } else {
        LIMIT - 1
    }
}
