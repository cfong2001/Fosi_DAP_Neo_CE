//! Q60 fixed point in i128: products and quotients of values below 4 stay
//! far inside i128. Every operation floors, so results are deterministic
//! on every target.

pub const ONE: i128 = 1 << 60;
/// round(2 pi * 2^60).
pub const TWO_PI: i128 = 7_244_019_458_077_122_842;
const PI: i128 = TWO_PI / 2;
const HALF_PI: i128 = TWO_PI / 4;
const QUARTER_PI: i128 = TWO_PI / 8;
/// round(ln 10 * 2^60).
pub const LN_10: i128 = 2_654_699_869_899_991_814;

pub fn mul(a: i128, b: i128) -> i128 {
    (a * b) >> 60
}

pub fn div(a: i128, b: i128) -> i128 {
    (a << 60) / b
}

/// (sin x, cos x) for 0 <= x <= pi, Q60 in and out.
#[inline(never)]
pub fn sin_cos(x: i128) -> (i128, i128) {
    let (x, negate_cos) = if x > HALF_PI {
        (PI - x, true)
    } else {
        (x, false)
    };
    let (x, swap) = if x > QUARTER_PI {
        (HALF_PI - x, true)
    } else {
        (x, false)
    };
    let x2 = mul(x, x);
    // Horner forms of the Taylor series, accurate to 2^-60 for |x| <= pi/4.
    let (mut s, mut c) = (ONE, ONE);
    for k in (1..=11i128).rev() {
        s = ONE - mul(x2, s) / ((2 * k) * (2 * k + 1));
        c = ONE - mul(x2, c) / ((2 * k - 1) * (2 * k));
    }
    let s = mul(x, s);
    let (s, c) = if swap { (c, s) } else { (s, c) };
    (s, if negate_cos { -c } else { c })
}

/// e^y for |y| <= 1, Q60 in and out.
#[inline(never)]
pub fn exp(y: i128) -> i128 {
    let mut t = ONE;
    for k in (1..=26i128).rev() {
        t = ONE + mul(y, t) / k;
    }
    t
}
