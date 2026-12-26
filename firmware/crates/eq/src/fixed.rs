//! Q60 fixed point in i128: products and quotients of values below 4 stay
//! far inside i128. Every operation floors (a quotient truncates toward
//! zero, as `/` does), so results are deterministic on every target.
//!
//! The Cortex-M3 has no 64-bit multiply-high and no 64-bit divide, and a
//! general i128 product or quotient is a long library routine there. So
//! each operation takes a short path for the operands the EQ actually
//! uses, built from 32-bit multiplies and divides, and gives the same
//! result as the i128 expression it documents (`tests/fixed.rs` checks
//! them against it).

pub const ONE: i128 = 1 << 60;
/// round(2 pi * 2^60).
pub const TWO_PI: i128 = 7_244_019_458_077_122_842;
const PI: i128 = TWO_PI / 2;
const HALF_PI: i128 = TWO_PI / 4;
const QUARTER_PI: i128 = TWO_PI / 8;
/// round(ln 10 * 2^60).
pub const LN_10: i128 = 2_654_699_869_899_991_814;

const LOW: u64 = 0xFFFF_FFFF;

/// The full product of two u64s, as (high, low) words, from four 32-bit
/// multiplies.
#[inline(always)]
pub const fn wide(x: u64, y: u64) -> (u64, u64) {
    let (x0, x1) = (x & LOW, x >> 32);
    let (y0, y1) = (y & LOW, y >> 32);
    let p00 = x0 * y0;
    let p01 = x0 * y1;
    let p10 = x1 * y0;
    let p11 = x1 * y1;
    let mid = (p00 >> 32) + (p01 & LOW) + (p10 & LOW);
    let lo = (mid << 32) | (p00 & LOW);
    let hi = p11 + (p01 >> 32) + (p10 >> 32) + (mid >> 32);
    (hi, lo)
}

/// `(x * y) >> 60` for u64s whose product is below 2^124.
#[inline(always)]
pub const fn mul_u60(x: u64, y: u64) -> u64 {
    let (hi, lo) = wide(x, y);
    (hi << 4) | (lo >> 60)
}

/// `(a * b) >> 60`, flooring.
pub fn mul(a: i128, b: i128) -> i128 {
    let (ua, ub) = (a.unsigned_abs(), b.unsigned_abs());
    if ua >> 63 != 0 || ub >> 63 != 0 {
        return (a * b) >> 60;
    }
    let (hi, lo) = wide(ua as u64, ub as u64);
    let q = (u128::from(hi) << 4) | u128::from(lo >> 60);
    if (a < 0) == (b < 0) {
        q as i128
    } else {
        // Floor of a negative product: one more when bits fall off.
        let rest = lo & ((1 << 60) - 1);
        -(q as i128) - i128::from(rest != 0)
    }
}

/// `(a << 60) / b`, truncating toward zero.
pub fn div(a: i128, b: i128) -> i128 {
    let (ua, ub) = (a.unsigned_abs(), b.unsigned_abs());
    if ua >> 63 != 0 || ub >> 64 != 0 || ub == 0 {
        return (a << 60) / b;
    }
    let q = div_u64(ua << 60, ub as u64) as i128;
    if (a < 0) == (b < 0) { q } else { -q }
}

/// `n / d` for any `d` below 2^64: the high word by one library division,
/// then the low word a bit at a time, 64 shift-and-subtract steps on two
/// 32-bit words each.
pub fn div_u64(n: u128, d: u64) -> u128 {
    let (hi, lo) = ((n >> 64) as u64, n as u64);
    let (qh, mut r) = if hi == 0 { (0, 0) } else { (hi / d, hi % d) };
    let mut ql = 0u64;
    let mut i = 64;
    while i > 0 {
        i -= 1;
        let carry = r >> 63;
        r = (r << 1) | ((lo >> i) & 1);
        ql <<= 1;
        if carry != 0 || r >= d {
            r = r.wrapping_sub(d);
            ql |= 1;
        }
    }
    (u128::from(qh) << 64) | u128::from(ql)
}

/// `v / d` for `d` below 2^16, from three 32-bit divides.
#[inline(always)]
const fn div_small(v: u64, d: u32) -> u64 {
    let d = d as u64;
    let (vh, vl) = (v >> 32, v & LOW);
    let (qh, r) = (vh / d, vh % d);
    let m = (r << 16) | (vl >> 16);
    let (qm, r) = (m / d, m % d);
    let l = (r << 16) | (vl & 0xFFFF);
    (qh << 32) | (qm << 16) | (l / d)
}

/// (sin x, cos x) for 0 <= x <= pi, Q60 in and out.
///
/// Horner forms of the Taylor series, accurate to 2^-60 for |x| <= pi/4,
/// on u64s: every term there is positive and below 2^61.
#[inline(never)]
pub const fn sin_cos(x: i128) -> (i128, i128) {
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
    let one = ONE as u64;
    let x = x as u64;
    let x2 = mul_u60(x, x);
    let (mut s, mut c) = (one, one);
    let mut k = 11u32;
    while k >= 1 {
        s = one - div_small(mul_u60(x2, s), (2 * k) * (2 * k + 1));
        c = one - div_small(mul_u60(x2, c), (2 * k - 1) * (2 * k));
        k -= 1;
    }
    let s = mul_u60(x, s) as i128;
    let c = c as i128;
    let (s, c) = if swap { (c, s) } else { (s, c) };
    (s, if negate_cos { -c } else { c })
}

/// e^y for |y| <= 1, Q60 in and out.
#[inline(never)]
pub const fn exp(y: i128) -> i128 {
    let negative = y < 0;
    let m = y.unsigned_abs() as u64;
    let mut t = ONE;
    let mut k = 26u32;
    while k >= 1 {
        // mul(y, t) / k, as the i128 expression floors and truncates.
        let (hi, lo) = wide(m, t as u64);
        let p = (hi << 4) | (lo >> 60);
        let term = if negative {
            let p = p + (lo & ((1 << 60) - 1) != 0) as u64;
            -(div_small(p, k) as i128)
        } else {
            div_small(p, k) as i128
        };
        t = ONE + term;
        k -= 1;
    }
    t
}
