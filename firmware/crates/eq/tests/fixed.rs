//! The short paths of `neo_eq::fixed` against the i128 expressions they
//! stand for, bit for bit: the reference here is the code they replaced.

use neo_eq::fixed::{self, ONE};

fn ref_mul(a: i128, b: i128) -> i128 {
    (a * b) >> 60
}

fn ref_div(a: i128, b: i128) -> i128 {
    (a << 60) / b
}

const TWO_PI: i128 = fixed::TWO_PI;

fn ref_sin_cos(x: i128) -> (i128, i128) {
    let (pi, half, quarter) = (TWO_PI / 2, TWO_PI / 4, TWO_PI / 8);
    let (x, negate_cos) = if x > half { (pi - x, true) } else { (x, false) };
    let (x, swap) = if x > quarter {
        (half - x, true)
    } else {
        (x, false)
    };
    let x2 = ref_mul(x, x);
    let (mut s, mut c) = (ONE, ONE);
    for k in (1..=11i128).rev() {
        s = ONE - ref_mul(x2, s) / ((2 * k) * (2 * k + 1));
        c = ONE - ref_mul(x2, c) / ((2 * k - 1) * (2 * k));
    }
    let s = ref_mul(x, s);
    let (s, c) = if swap { (c, s) } else { (s, c) };
    (s, if negate_cos { -c } else { c })
}

fn ref_exp(y: i128) -> i128 {
    let mut t = ONE;
    for k in (1..=26i128).rev() {
        t = ONE + ref_mul(y, t) / k;
    }
    t
}

/// A xorshift stream, so the cases are the same on every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// A signed value of up to `bits` bits, its length spread evenly.
    fn signed(&mut self, bits: u32) -> i128 {
        let len = (self.next() % u64::from(bits)) as u32 + 1;
        let v = i128::from(self.next() >> (64 - len.min(64)));
        if self.next() & 1 == 1 { -v } else { v }
    }
}

#[test]
fn mul_and_div_equal_the_i128_expressions() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for _ in 0..200_000 {
        let (a, b) = (rng.signed(63), rng.signed(63));
        assert_eq!(fixed::mul(a, b), ref_mul(a, b), "mul {a} {b}");
        if b != 0 {
            assert_eq!(fixed::div(a, b), ref_div(a, b), "div {a} {b}");
        }
    }
    // Past the short paths, and their edges, all inside i128.
    for (a, b) in [
        (1i128 << 66, 3i128 << 50),
        (-(1i128 << 65), 1i128 << 60),
        (ONE, 1i128 << 64),
        ((1i128 << 63) - 1, (1i128 << 64) - 1),
        (-((1i128 << 63) - 1), 1),
        (1, -((1i128 << 64) - 1)),
    ] {
        assert_eq!(fixed::mul(a, b), ref_mul(a, b), "mul {a} {b}");
        assert_eq!(fixed::div(a, b), ref_div(a, b), "div {a} {b}");
    }
}

#[test]
fn sin_cos_and_exp_equal_the_i128_series() {
    let steps = 20_000i128;
    for i in 0..=steps {
        let x = TWO_PI / 2 * i / steps;
        assert_eq!(fixed::sin_cos(x), ref_sin_cos(x), "sin_cos {x}");
        let y = 2 * ONE * i / steps - ONE;
        assert_eq!(fixed::exp(y), ref_exp(y), "exp {y}");
    }
    let mut rng = Rng(12345);
    for _ in 0..20_000 {
        let x = (rng.next() as i128) % (TWO_PI / 2);
        assert_eq!(fixed::sin_cos(x.abs()), ref_sin_cos(x.abs()));
        let y = (rng.next() as i128) % ONE;
        assert_eq!(fixed::exp(y), ref_exp(y));
    }
}
