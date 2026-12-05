//! The few f64 functions the fit needs, since `core` has no libm. Each is
//! within a few ulp of the correctly rounded result on the ranges the EQ
//! uses (tests/fmath.rs checks them against std).

// fdlibm's splits: the high parts have trailing zero bits, so k * HI is exact.
const LN2_HI: f64 = f64::from_bits(0x3fe6_2e42_fee0_0000);
const LN2_LO: f64 = f64::from_bits(0x3dea_39ef_3579_3c76);
const LN_10: f64 = core::f64::consts::LN_10;
const PIO2_HI: f64 = f64::from_bits(0x3ff9_21fb_5440_0000);
const PIO2_LO: f64 = f64::from_bits(0x3dd0_b461_1a62_6331);

/// Natural log of a positive finite `x`; NaN otherwise.
pub fn ln(x: f64) -> f64 {
    if !(x > 0.0 && x.is_finite()) {
        return f64::NAN;
    }
    let (mut x, mut e) = (x, 0i32);
    if x < f64::MIN_POSITIVE {
        x *= (1u64 << 54) as f64;
        e -= 54;
    }
    let bits = x.to_bits();
    e += ((bits >> 52) & 0x7ff) as i32 - 1023;
    let mut m = f64::from_bits((bits & 0x000f_ffff_ffff_ffff) | 0x3ff0_0000_0000_0000);
    if m > core::f64::consts::SQRT_2 {
        m *= 0.5;
        e += 1;
    }
    // ln m = 2 atanh(s), |s| < 0.172.
    let s = (m - 1.0) / (m + 1.0);
    let s2 = s * s;
    let mut sum = 0.0;
    for k in (1..=12).rev() {
        sum = s2 * (1.0 / f64::from(2 * k + 1) + sum);
    }
    let e = f64::from(e);
    e * LN2_HI + (e * LN2_LO + 2.0 * s * (1.0 + sum))
}

pub fn log10(x: f64) -> f64 {
    ln(x) / LN_10
}

/// e^x for |x| < 700.
pub fn exp(x: f64) -> f64 {
    let k = round_half_even(x / core::f64::consts::LN_2);
    let kf = k as f64;
    let r = (x - kf * LN2_HI) - kf * LN2_LO;
    let mut t = 1.0;
    for n in (1..=20).rev() {
        t = 1.0 + r * t / f64::from(n);
    }
    t * f64::from_bits(((k + 1023) as u64) << 52)
}

/// (sin x, cos x) for |x| < 1e6.
pub fn sin_cos(x: f64) -> (f64, f64) {
    let k = round_half_even(x / core::f64::consts::FRAC_PI_2);
    let kf = k as f64;
    let r = (x - kf * PIO2_HI) - kf * PIO2_LO;
    let r2 = r * r;
    let (mut s, mut c) = (1.0, 1.0);
    for n in (1..=11).rev() {
        let n = f64::from(n);
        s = 1.0 - r2 * s / ((2.0 * n) * (2.0 * n + 1.0));
        c = 1.0 - r2 * c / ((2.0 * n - 1.0) * (2.0 * n));
    }
    let s = r * s;
    match k & 3 {
        0 => (s, c),
        1 => (c, -s),
        2 => (-s, -c),
        _ => (-c, s),
    }
}

/// Square root of a non-negative finite `x`.
pub fn sqrt(x: f64) -> f64 {
    if !(x > 0.0 && x.is_finite()) {
        return if x == 0.0 { 0.0 } else { f64::NAN };
    }
    let mut y = f64::from_bits((x.to_bits() >> 1) + (1023u64 << 51));
    for _ in 0..6 {
        y = 0.5 * (y + x / y);
    }
    y
}

/// Rounds half to even, as Python's `round` does. Saturates past i64 and
/// gives 0 for NaN.
pub fn round_half_even(x: f64) -> i64 {
    if x.is_nan() || x.abs() >= (1u64 << 52) as f64 {
        return x as i64;
    }
    let t = x as i64;
    let frac = x - t as f64;
    let away = if x < 0.0 { -1 } else { 1 };
    if frac.abs() > 0.5 || (frac.abs() == 0.5 && t % 2 != 0) {
        t + away
    } else {
        t
    }
}
