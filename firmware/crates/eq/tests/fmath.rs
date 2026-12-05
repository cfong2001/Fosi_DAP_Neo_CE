//! The fit's f64 helpers against std, on the ranges the EQ uses.

use neo_eq::fmath;

fn ulps(a: f64, b: f64) -> f64 {
    ((a - b) / (b.abs().max(f64::MIN_POSITIVE) * f64::EPSILON)).abs()
}

#[test]
fn close_to_std() {
    let mut x = 1e-3;
    while x < 1e7 {
        assert!(
            ulps(fmath::ln(x), x.ln()) < 4.0 || (fmath::ln(x) - x.ln()).abs() < 1e-15,
            "ln {x}"
        );
        assert!(
            ulps(fmath::log10(x), x.log10()) < 4.0 || (fmath::log10(x) - x.log10()).abs() < 1e-15,
            "log10 {x}"
        );
        assert!(ulps(fmath::sqrt(x), x.sqrt()) < 2.0, "sqrt {x}");
        x *= 1.0137;
    }
    let mut x = -30.0;
    while x < 30.0 {
        assert!(ulps(fmath::exp(x), x.exp()) < 4.0, "exp {x}");
        let (s, c) = fmath::sin_cos(x);
        assert!(
            (s - x.sin()).abs() < 4e-16 && (c - x.cos()).abs() < 4e-16,
            "sin_cos {x}"
        );
        x += 0.00731;
    }
    assert!(fmath::ln(0.0).is_nan() && fmath::ln(-1.0).is_nan());
}

#[test]
fn rounds_half_to_even_like_python() {
    for (x, want) in [
        (0.5, 0),
        (1.5, 2),
        (2.5, 2),
        (-0.5, 0),
        (-1.5, -2),
        (-2.5, -2),
        (2.4999, 2),
        (-2.6, -3),
        (7.0, 7),
    ] {
        assert_eq!(fmath::round_half_even(x), want, "{x}");
    }
}
