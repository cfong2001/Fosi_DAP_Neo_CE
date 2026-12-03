//! Band filter design: RBJ peaking biquads in Q30.

use crate::fixed::{self, ONE};

/// Coefficients are Q2.30: 1.0 is `1 << COEFF_SHIFT`.
pub const COEFF_SHIFT: u32 = 30;
/// Largest band gain, in tenths of a dB. At 12 dB every coefficient stays
/// below 2 in magnitude, so Q2.30 holds it.
pub const MAX_GAIN: i16 = 120;

/// One EQ band.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Band {
    /// Centre frequency in tenths of a hertz.
    pub centre: u32,
    /// round(2^60 / (2 Q)).
    inv_2q: i128,
}

impl Band {
    pub fn centre_hz(&self) -> f64 {
        f64::from(self.centre) / 10.0
    }

    pub fn q(&self) -> f64 {
        (1u64 << 60) as f64 / (2.0 * self.inv_2q as f64)
    }
}

/// Q = 1/sqrt(2): 2^60 * sqrt(2) / 2.
const WIDE: i128 = 815_238_614_083_298_888;
/// Q = 4.346: 2^60 * 1000 / 8692.
const NARROW: i128 = 132_641_682_536_452_712;

const fn band(centre: u32, inv_2q: i128) -> Band {
    Band { centre, inv_2q }
}

/// The ISO third-octave centres, 20 Hz to 20 kHz.
pub const BANDS: [Band; 31] = [
    band(200, WIDE),
    band(250, WIDE),
    band(315, WIDE),
    band(400, WIDE),
    band(500, WIDE),
    band(630, WIDE),
    band(800, WIDE),
    band(1000, WIDE),
    band(1250, WIDE),
    band(1600, WIDE),
    band(2000, WIDE),
    band(2500, WIDE),
    band(3150, WIDE),
    band(4000, WIDE),
    band(5000, WIDE),
    band(6300, WIDE),
    band(8000, WIDE),
    band(10000, WIDE),
    band(12500, WIDE),
    band(16000, WIDE),
    band(20000, WIDE),
    band(25000, WIDE),
    band(31500, WIDE),
    band(40000, WIDE),
    band(50000, WIDE),
    band(63000, WIDE),
    band(80000, WIDE),
    band(100_000, WIDE),
    band(125_000, WIDE),
    band(160_000, NARROW),
    band(200_000, NARROW),
];

/// A biquad in Q2.30 for
/// `y[n] = b0 x[n] + b1 x[n-1] + b2 x[n-2] + a1 y[n-1] + a2 y[n-2]`,
/// the sign convention of stock's tables (feedback terms added).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Biquad {
    pub b0: i32,
    pub b1: i32,
    pub b2: i32,
    pub a1: i32,
    pub a2: i32,
}

impl Biquad {
    pub const IDENTITY: Biquad = Biquad {
        b0: 1 << COEFF_SHIFT,
        b1: 0,
        b2: 0,
        a1: 0,
        a2: 0,
    };

    /// `[b0, b1, b2, a1, a2]` as reals.
    pub fn to_f64(self) -> [f64; 5] {
        let scale = (1u64 << COEFF_SHIFT) as f64;
        [self.b0, self.b1, self.b2, self.a1, self.a2].map(|c| f64::from(c) / scale)
    }
}

/// The analogue prototype of one designed band, Q60: everything its
/// response and its coefficients come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Params {
    /// cos w0.
    pub cos: i128,
    /// sin w0 / (2 Q).
    pub alpha: i128,
    /// A = 10^(gain / 40 dB).
    pub a: i128,
}

/// The parameters of `band` at `gain` tenths of a dB (clamped to
/// +-[`MAX_GAIN`]) and sample rate `rate` in Hz, or `None` for a flat band,
/// a band at or above Nyquist and a zero rate, which pass audio through.
pub fn params(band: &Band, gain: i16, rate: u32) -> Option<Params> {
    let gain = gain.clamp(-MAX_GAIN, MAX_GAIN);
    if gain == 0 || u64::from(band.centre) * 2 >= u64::from(rate) * 10 {
        return None;
    }
    let w0 = fixed::TWO_PI * i128::from(band.centre) / (i128::from(rate) * 10);
    let (sin, cos) = fixed::sin_cos(w0);
    // A = 10^(gain / 40 dB), with gain in tenths.
    let a = fixed::exp(fixed::LN_10 * i128::from(gain) / 400);
    let alpha = fixed::mul(sin, band.inv_2q);
    Some(Params { cos, alpha, a })
}

/// The peaking filter for `band` at `gain` tenths of a dB (clamped to
/// +-[`MAX_GAIN`]) and sample rate `rate` in Hz. A flat band, a band at or
/// above Nyquist and a zero rate give [`Biquad::IDENTITY`].
pub fn design(band: &Band, gain: i16, rate: u32) -> Biquad {
    params(band, gain, rate).map_or(Biquad::IDENTITY, |p| biquad(&p))
}

/// The RBJ peaking biquad for `p`.
pub fn biquad(p: &Params) -> Biquad {
    let Params { cos, alpha, a } = *p;
    let alpha_a = fixed::mul(alpha, a);
    let alpha_over_a = fixed::div(alpha, a);
    let a0 = ONE + alpha_over_a;
    let q30 = |v: i128| {
        let v = fixed::div(v, a0);
        ((v + (1 << 29)) >> 30) as i32
    };
    let b1 = q30(-2 * cos);
    Biquad {
        b0: q30(ONE + alpha_a),
        b1,
        b2: q30(ONE - alpha_a),
        a1: -b1,
        a2: q30(alpha_over_a - ONE),
    }
}
