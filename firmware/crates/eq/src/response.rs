//! The realised response of the bands: what a curve sounds like, in
//! integers, so the device draws it and the auto preamp limits it with
//! the same numbers on every build.
//!
//! An RBJ peaking band's power gain has a closed form. With c = cos w,
//! s = sin w and k = cos w0,
//!
//! |H(w)|^2 = ((c - k)^2 + alpha^2 A^2 s^2) / ((c - k)^2 + alpha^2 s^2 / A^2),
//!
//! since b0 + b2 = a0 + a2 = 2, b1 = a1 = -2k, b0 - b2 = 2 alpha A and
//! a0 - a2 = 2 alpha / A. Each term is a Q60 u64 here, and the dB of the
//! ratio is the difference of two base-2 logs from a 129-entry table, so
//! one band at one point costs a few 32-bit multiplies and no division.
//! The response is that of the band's analogue parameters, which the
//! designed Q2.30 coefficients match to far below 0.01 dB.

use crate::design::{BANDS, Params, params};
use crate::fixed::{self, ONE, mul_u60};

use crate::tables::LOG2;

/// 10 log10(2) * 1000 * 2^16: milli-dB per unit of log2 power, Q16.
const MDB_PER_LOG2: i64 = 197_283_018;

/// One band's response terms, Q60.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape {
    /// cos w0.
    k: i64,
    /// alpha^2 A^2.
    boost: u64,
    /// alpha^2 / A^2.
    cut: u64,
}

impl Shape {
    pub fn new(p: &Params) -> Shape {
        let alpha = p.alpha as u64;
        let a2 = fixed::mul(p.a, p.a);
        let alpha2 = mul_u60(alpha, alpha);
        Shape {
            k: p.cos as i64,
            boost: mul_u60(alpha2, a2 as u64),
            cut: fixed::div(i128::from(alpha2), a2) as u64,
        }
    }

    /// log2 of the power gain at `at`, Q30.
    pub fn log2_power(&self, at: &Point) -> i64 {
        let d = (at.cos - self.k).unsigned_abs();
        let d2 = mul_u60(d, d);
        let num = d2 + mul_u60(self.boost, at.sin2);
        let den = d2 + mul_u60(self.cut, at.sin2);
        log2(num) - log2(den)
    }
}

/// A frequency at one rate: cos w and sin^2 w, Q60.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Point {
    cos: i64,
    sin2: u64,
}

impl Point {
    /// `tenths` of a hertz at `rate`; `None` at or above Nyquist.
    pub fn new(tenths: u32, rate: u32) -> Option<Point> {
        if u64::from(tenths) * 2 >= u64::from(rate) * 10 || tenths == 0 {
            return None;
        }
        let w = fixed::div_u64(
            fixed::TWO_PI as u128 * u128::from(tenths),
            u64::from(rate) * 10,
        ) as i128;
        let (sin, cos) = fixed::sin_cos(w);
        Some(Point {
            cos: cos as i64,
            sin2: mul_u60(sin as u64, sin as u64),
        })
    }
}

/// log2 of a nonzero Q60 `x`, Q30, plus 60: the offsets cancel in a ratio.
/// The table holds log2(1 + i/128); between entries the error of the
/// straight line is below 1.2e-5, 3.5e-5 dB.
fn log2(x: u64) -> i64 {
    if x == 0 {
        return 0;
    }
    let lz = x.leading_zeros();
    let m = x << lz;
    let i = ((m >> 56) & 127) as usize;
    let t = (m >> 24) as u32;
    let (lo, hi) = (LOG2[i], LOG2[i + 1]);
    let frac = lo + ((u64::from(hi - lo) * u64::from(t)) >> 32) as u32;
    (i64::from(63 - lz) << 30) + i64::from(frac)
}

/// A sum of log2 powers, Q30, in thousandths of a dB.
pub fn to_mdb(log2_q30: i64) -> i32 {
    // Q30 to Q20 first, so the product stays inside an i64.
    (((log2_q30 >> 10) * MDB_PER_LOG2) >> 36) as i32
}

/// The shapes of `gains` at `rate`, a flat band or one past Nyquist as
/// `None`.
pub fn shapes(gains: &[i16; 31], rate: u32) -> [Option<Shape>; 31] {
    core::array::from_fn(|b| params(&BANDS[b], gains[b], rate).map(|p| Shape::new(&p)))
}

/// The realised response of `shapes` at `at`, thousandths of a dB.
pub fn at(shapes: &[Option<Shape>; 31], at: &Point) -> i32 {
    to_mdb(shapes.iter().flatten().map(|s| s.log2_power(at)).sum())
}

/// The response curve: the realised dB of `gains` at `rate`, in
/// thousandths, at each of `freqs` (tenths of a hertz); 0 at and above
/// Nyquist.
pub fn curve(gains: &[i16; 31], rate: u32, freqs: &[u32], out: &mut [i32]) {
    let shapes = shapes(gains, rate);
    for (o, &f) in out.iter_mut().zip(freqs) {
        *o = Point::new(f, rate).map_or(0, |p| at(&shapes, &p));
    }
}

/// `n` frequencies, tenths of a hertz, evenly spaced in log frequency from
/// 20 Hz to 20 kHz: the points a drawn curve takes.
pub fn log_spaced(out: &mut [u32]) {
    let n = out.len();
    for (i, o) in out.iter_mut().enumerate() {
        // 200 tenths * 10^(3 i / (n - 1)): a whole power of ten times
        // e^(y ln 10) for the fraction y, as (e^(y ln 10 / 4))^4.
        let (whole, part) = if n > 1 {
            (3 * i / (n - 1), (3 * i % (n - 1)) as i128)
        } else {
            (0, 0)
        };
        let y = if n > 1 {
            fixed::LN_10 * part / (n as i128 - 1)
        } else {
            0
        };
        let mut e = fixed::exp(y / 4);
        for _ in 0..2 {
            e = fixed::mul(e, e);
        }
        *o = ((e * 200 * 10i128.pow(whole as u32) + ONE / 2) >> 60) as u32;
    }
}

/// The points the auto preamp checks: every band centre and the geometric
/// midpoint of each pair of neighbours, where these bands peak, in tenths
/// of a hertz.
pub static PEAK_POINTS: [u32; 61] = peak_points();

const fn peak_points() -> [u32; 61] {
    let mut out = [0u32; 61];
    let mut i = 0;
    while i < 31 {
        out[2 * i] = BANDS[i].centre;
        if i + 1 < 31 {
            out[2 * i + 1] = isqrt(BANDS[i].centre as u64 * BANDS[i + 1].centre as u64) as u32;
        }
        i += 1;
    }
    out
}

const fn isqrt(n: u64) -> u64 {
    let mut x = n;
    let mut y = x.div_ceil(2);
    if n < 2 {
        return n;
    }
    while y < x {
        x = y;
        y = (x + n / x) / 2;
    }
    x
}

/// The highest point of the realised response of `gains` at `rate` over
/// [`PEAK_POINTS`] below Nyquist, thousandths of a dB.
pub fn peak(gains: &[i16; 31], rate: u32) -> i32 {
    let shapes = shapes(gains, rate);
    let mut peak = i32::MIN;
    for &f in &PEAK_POINTS {
        if let Some(p) = Point::new(f, rate) {
            peak = peak.max(at(&shapes, &p));
        }
    }
    peak
}

/// The automatic preamp for a response whose highest point is `peak`
/// thousandths of a dB, in tenths: the peak taken off with the player's 3
/// thousandths of margin, to the nearest tenth; none for a peak at or
/// below 0 dB.
pub fn auto_preamp(peak: i32) -> i16 {
    if peak > 0 {
        (-(peak + 3 + 50) / 100) as i16
    } else {
        0
    }
}

/// Points on the EQ screens' graph: [`PEAK_POINTS`], about a sixth of an
/// octave apart, then the five tone controls' centres.
pub const GRAPH: usize = PEAK_POINTS.len() + crate::points::TONE_CENTRES.len();

/// What the EQ screens draw for `gains` at `rate`: the realised response
/// at the [`GRAPH`] points in tenths of a dB (0 at and above Nyquist),
/// and the highest of the first 61 in thousandths, as [`peak`] has it.
pub fn graph(gains: &[i16; 31], rate: u32, out: &mut [i16; GRAPH]) -> i32 {
    let shapes = shapes(gains, rate);
    let mut peak = i32::MIN;
    let tones = crate::points::TONE_CENTRES.map(|hz| hz * 10);
    for (i, (o, &f)) in out
        .iter_mut()
        .zip(PEAK_POINTS.iter().chain(&tones))
        .enumerate()
    {
        let mdb = Point::new(f, rate).map(|p| at(&shapes, &p));
        if i < PEAK_POINTS.len() {
            peak = peak.max(mdb.unwrap_or(i32::MIN));
        }
        let mdb = mdb.unwrap_or(0);
        *o = ((mdb + if mdb < 0 { -50 } else { 50 }) / 100) as i16;
    }
    peak
}
