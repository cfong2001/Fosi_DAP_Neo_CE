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
//! circle, amplify it to about one LSB instead of hundreds. The output rounds to the stream's
//! depth and saturates there.
//!
//! The preamp keeps the EQ from clipping: [`Preamp::Auto`] attenuates by
//! the peak of the realised response of the designed bands, evaluated at
//! every band centre and between each pair. ReplayGain's clip protection
//! limits the gain so that the tagged peak stays at or below full scale.
//!
//! A flat EQ with no preamp and no ReplayGain gain is the identity, and
//! [`Dsp::process`] then leaves the PCM untouched, bit for bit.

use neo_eq::{BANDS, Biquad, COEFF_SHIFT, design, fixed};
use neo_link::Format;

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

fn isqrt(n: u64) -> u64 {
    if n < 2 {
        return n;
    }
    let mut x = 1u64 << (64 - n.leading_zeros()).div_ceil(2);
    loop {
        let y = (x + n / x) / 2;
        if y >= x {
            return x;
        }
        x = y;
    }
}

/// The largest power gain of a cascade (Q60), at every band centre below
/// Nyquist and the geometric midpoint of each pair of neighbours (1/6
/// octave apart), where the peaks of these bands lie.
pub fn peak_power(bands: &[Biquad], rate: u32) -> Factor {
    // |H|^2 of each band as quadratics in cos w: numerator n0 + n1 cos w
    // + n2 cos 2w over 1 + a1^2 + a2^2 + d1 cos w + d2 cos 2w.
    let mut forms = [[0i128; 6]; BANDS_N];
    let m = fixed::mul;
    for (form, band) in forms.iter_mut().zip(bands) {
        let [b0, b1, b2, a1, a2] = [band.b0, band.b1, band.b2, band.a1, band.a2]
            .map(|c| i128::from(c) << (60 - COEFF_SHIFT));
        *form = [
            m(b0, b0) + m(b1, b1) + m(b2, b2),
            2 * (m(b0, b1) + m(b1, b2)),
            2 * m(b0, b2),
            ONE + m(a1, a1) + m(a2, a2),
            2 * (m(a1, a2) - a1),
            -2 * a2,
        ];
    }
    let forms = &forms[..bands.len()];
    let mut peak: Factor = 0;
    for (i, band) in BANDS.iter().enumerate() {
        let next = BANDS
            .get(i + 1)
            .map(|b| isqrt(u64::from(band.centre) * u64::from(b.centre)) as u32);
        for centre in [Some(band.centre), next].into_iter().flatten() {
            // Tenths of a hertz against the rate: below Nyquist only.
            if u64::from(centre) >= u64::from(rate) * 5 {
                continue;
            }
            let w = fixed::TWO_PI * i128::from(centre) / (i128::from(rate) * 10);
            let (_, cos) = fixed::sin_cos(w);
            let cos2 = 2 * m(cos, cos) - ONE;
            let mut power = ONE;
            for f in forms {
                let num = f[0] + m(f[1], cos) + m(f[2], cos2);
                let den = f[3] + m(f[4], cos) + m(f[5], cos2);
                power = mul_wide(power, fixed::div(num, den)).min(1 << 100);
            }
            peak = peak.max(power);
        }
    }
    peak
}

/// A factor as Q4.28, rounded, within `0..=i32::MAX`.
pub fn to_q28(factor: Factor) -> i32 {
    let q = (factor + (1 << 31)) >> 32;
    q.clamp(0, i128::from(i32::MAX)) as i32
}

/// The designed EQ for one rate: its active bands, in order, and the
/// preamp factor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Design {
    pub bands: [Biquad; BANDS_N],
    pub active: usize,
    pub preamp: Factor,
}

impl Design {
    /// No bands and no preamp.
    pub const FLAT: Design = Design {
        bands: [Biquad::IDENTITY; BANDS_N],
        active: 0,
        preamp: ONE,
    };

    pub fn new(eq: &EqSettings, rate: u32) -> Design {
        let mut bands = [Biquad::IDENTITY; BANDS_N];
        let mut active = 0;
        if eq.enabled {
            for (band, &gain) in BANDS.iter().zip(&eq.gains) {
                let b = design(band, gain, rate);
                if b != Biquad::IDENTITY {
                    bands[active] = b;
                    active += 1;
                }
            }
        }
        let preamp = match eq.preamp {
            _ if !eq.enabled => ONE,
            Preamp::Fixed(tenths) => linear(i32::from(tenths) * 100),
            Preamp::Auto if active == 0 => ONE,
            Preamp::Auto => {
                let peak = peak_power(&bands[..active], rate);
                if peak > ONE {
                    // sqrt of a Q60 x is sqrt(x) * 2^30 in Q60; x is taken
                    // to 2^80 (60 dB) at most, 16 bits down to fit a u64.
                    let x = (peak.min((1 << 80) - 1) >> 16) as u64;
                    fixed::div(ONE, i128::from(isqrt(x)) << 38)
                } else {
                    ONE
                }
            }
        };
        Design {
            bands,
            active,
            preamp,
        }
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

/// The filter chain and its state for two channels.
pub struct Dsp {
    bands: [Biquad; BANDS_N],
    active: usize,
    gain: i32,
    /// Per channel: the first band's last two inputs.
    input: [[i32; 2]; 2],
    /// Per channel and band. A band's outputs are the next one's inputs.
    state: [[State; BANDS_N]; 2],
}

impl Default for Dsp {
    fn default() -> Self {
        Self::new()
    }
}

impl Dsp {
    pub const fn new() -> Self {
        Dsp {
            bands: [Biquad::IDENTITY; BANDS_N],
            active: 0,
            gain: UNITY,
            input: [[0; 2]; 2],
            state: [[QUIET; BANDS_N]; 2],
        }
    }

    /// Takes a design's bands; the gain is set apart, per track.
    pub fn set_bands(&mut self, design: &Design) {
        self.bands = design.bands;
        self.active = design.active;
    }

    /// The bands, `[b0, b1, b2, a1, a2]` each, as the link carries them.
    pub fn set_coefs(&mut self, bands: &[[i32; 5]]) {
        self.active = bands.len().min(BANDS_N);
        for (b, &[b0, b1, b2, a1, a2]) in self.bands.iter_mut().zip(bands) {
            *b = Biquad { b0, b1, b2, a1, a2 };
        }
    }

    /// The gain stage, Q4.28.
    pub fn set_gain(&mut self, gain: i32) {
        self.gain = gain;
    }

    pub fn gain(&self) -> i32 {
        self.gain
    }

    pub fn active(&self) -> usize {
        self.active
    }

    /// Nothing to do: PCM passes bit for bit.
    pub fn is_identity(&self) -> bool {
        self.active == 0 && self.gain == UNITY
    }

    /// Forgets the past signal, as after a seek or a new start.
    pub fn reset(&mut self) {
        self.input = [[0; 2]; 2];
        self.state = [[QUIET; BANDS_N]; 2];
    }

    /// Filters interleaved PCM in place: 16-bit or packed 24-bit little
    /// endian, one or two channels (more pass untouched).
    #[inline(never)]
    pub fn process(&mut self, pcm: &mut [u8], format: Format) {
        if self.is_identity() || format.channels > 2 {
            return;
        }
        let channels = usize::from(format.channels);
        let bytes = usize::from(format.bits / 8);
        for frame in pcm.chunks_exact_mut(bytes * channels) {
            for (ch, sample) in frame.chunks_exact_mut(bytes).enumerate() {
                let x = if bytes == 2 {
                    i32::from(i16::from_le_bytes([sample[0], sample[1]])) << 8
                } else {
                    i32::from_le_bytes([0, sample[0], sample[1], sample[2]]) >> 8
                };
                let y = self.sample(ch, x);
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
