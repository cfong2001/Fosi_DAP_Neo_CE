//! The PCM path on core 0: a gain stage (EQ preamp and ReplayGain), then
//! the 31 EQ bands of `neo-eq`, in fixed point.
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
//! the peak of the realised response of the designed bands, evaluated on a
//! 1/12-octave grid and at every band centre. ReplayGain's clip protection
//! limits the gain so that the tagged peak stays at or below full scale.
//!
//! A flat EQ with no preamp and no ReplayGain gain is the identity, and
//! [`Dsp::process`] then leaves the PCM untouched, bit for bit.

use neo_eq::{BANDS, Biquad, COEFF_SHIFT, design, fmath};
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

/// `10^(db / 20)` for `db` in thousandths of a dB.
fn linear(milli_db: i32) -> f64 {
    fmath::exp(f64::from(milli_db) * (core::f64::consts::LN_10 / 20_000.0))
}

/// The ReplayGain factor for one track, as a real.
pub fn replay_gain(settings: RgSettings, tags: ReplayGain) -> f64 {
    let (gain, peak) = match settings.mode {
        RgMode::Off => return 1.0,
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
            let ceiling = 1_000_000.0 / f64::from(p);
            if factor > ceiling { ceiling } else { factor }
        }
        _ => factor,
    }
}

/// The largest power gain of a cascade, over a 1/12-octave grid from
/// 20 Hz to Nyquist and every band centre below it.
pub fn peak_power(bands: &[Biquad], rate: u32) -> f64 {
    let nyquist = f64::from(rate) / 2.0;
    let mut peak: f64 = 0.0;
    let mut at = |freq: f64| {
        let (_, cos) = fmath::sin_cos(2.0 * core::f64::consts::PI * freq / f64::from(rate));
        let cos2 = 2.0 * cos * cos - 1.0;
        let mut power = 1.0;
        for band in bands {
            let [b0, b1, b2, a1, a2] = band.to_f64();
            let num = b0 * b0
                + b1 * b1
                + b2 * b2
                + 2.0 * (b0 * b1 + b1 * b2) * cos
                + 2.0 * b0 * b2 * cos2;
            let den = 1.0 + a1 * a1 + a2 * a2 + 2.0 * (a1 * a2 - a1) * cos - 2.0 * a2 * cos2;
            power *= num / den;
        }
        if power > peak {
            peak = power;
        }
    };
    let mut i = 0;
    loop {
        let freq = 20.0 * fmath::exp(f64::from(i) / 12.0 * core::f64::consts::LN_2);
        if freq >= nyquist {
            break;
        }
        at(freq);
        i += 1;
    }
    for band in &BANDS {
        if band.centre_hz() < nyquist {
            at(band.centre_hz());
        }
    }
    peak
}

/// A real gain as Q4.28, rounded, within `0..=i32::MAX`.
pub fn to_q28(factor: f64) -> i32 {
    let q = fmath::round_half_even(factor * f64::from(UNITY));
    q.clamp(0, i64::from(i32::MAX)) as i32
}

/// The designed EQ for one rate: its active bands, in order, and the
/// preamp factor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Design {
    pub bands: [Biquad; BANDS_N],
    pub active: usize,
    pub preamp: f64,
}

impl Design {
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
            _ if !eq.enabled => 1.0,
            Preamp::Fixed(tenths) => linear(i32::from(tenths) * 100),
            Preamp::Auto if active == 0 => 1.0,
            Preamp::Auto => {
                let peak = peak_power(&bands[..active], rate);
                if peak > 1.0 {
                    1.0 / fmath::sqrt(peak)
                } else {
                    1.0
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

/// The filter chain and its state for two channels.
pub struct Dsp {
    bands: [Biquad; BANDS_N],
    active: usize,
    gain: i32,
    /// Per channel: the first band's input history, then each band's
    /// output history, two samples each.
    history: [[i32; 2 + 2 * BANDS_N]; 2],
    /// Per channel and band: the remainders of the last two shifts.
    error: [[[i32; 2]; BANDS_N]; 2],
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
            history: [[0; 2 + 2 * BANDS_N]; 2],
            error: [[[0; 2]; BANDS_N]; 2],
        }
    }

    /// Takes a design's bands; the gain is set apart, per track.
    pub fn set_bands(&mut self, design: &Design) {
        self.bands = design.bands;
        self.active = design.active;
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
        self.history = [[0; 2 + 2 * BANDS_N]; 2];
        self.error = [[[0; 2]; BANDS_N]; 2];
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
                if bytes == 2 {
                    let y = ((y + 128) >> 8).clamp(i32::from(i16::MIN), i32::from(i16::MAX));
                    sample.copy_from_slice(&(y as i16).to_le_bytes());
                } else {
                    let y = y.clamp(-(1 << 23), (1 << 23) - 1);
                    sample.copy_from_slice(&y.to_le_bytes()[..3]);
                }
            }
        }
    }

    /// One sample of channel `ch` at 24-bit scale through the chain.
    fn sample(&mut self, ch: usize, x: i32) -> i32 {
        let mut x = if self.gain == UNITY {
            x
        } else {
            let scaled =
                (i64::from(x) * i64::from(self.gain) + (1 << (GAIN_SHIFT - 1))) >> GAIN_SHIFT;
            saturate(scaled)
        };
        let history = &mut self.history[ch];
        let error = &mut self.error[ch];
        let (mut x1, mut x2) = (history[0], history[1]);
        history[0] = x;
        history[1] = x1;
        for ((band, pair), e) in self.bands[..self.active]
            .iter()
            .zip(history[2..].chunks_exact_mut(2))
            .zip(error.iter_mut())
        {
            let (y1, y2) = (pair[0], pair[1]);
            let acc = i64::from(band.b0) * i64::from(x)
                + i64::from(band.b1) * i64::from(x1)
                + i64::from(band.b2) * i64::from(x2)
                + i64::from(band.a1) * i64::from(y1)
                + i64::from(band.a2) * i64::from(y2)
                + 2 * i64::from(e[0])
                - i64::from(e[1]);
            let y = saturate(acc >> COEFF_SHIFT);
            *e = [(acc & MASK) as i32, e[0]];
            pair[0] = y;
            pair[1] = y1;
            (x, x1, x2) = (y, y1, y2);
        }
        x
    }
}

fn saturate(v: i64) -> i32 {
    v.clamp(-i64::from(LIMIT), i64::from(LIMIT) - 1) as i32
}
