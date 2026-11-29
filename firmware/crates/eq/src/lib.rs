//! The 31-band graphic EQ, ported from CE (`patches/eq_presets/`).
//!
//! Stock's EQ is 31 RBJ peaking biquads on the ISO third-octave centres,
//! 20 Hz to 20 kHz, with Q = 1/sqrt(2) up to 12.5 kHz and Q = 4.346 for the
//! 16 and 20 kHz bands (measured from stock's coefficient tables). Stock
//! ships those tables precomputed for five rates, in Q20 and Q13, and its
//! bands above Nyquist at low rates are garbage. [`design`] computes the
//! same filters for any rate in exact-to-Q30 integer arithmetic, so the
//! device and the host get bit-identical coefficients, gains take 0.1 dB
//! steps, and bands at or above Nyquist pass audio through.
//!
//! [`fit`] ports `eqfit.py`: it turns an AutoEQ GraphicEQ line or 31 dB
//! values into band gains by fitting the realised response of the band
//! filters on a 1/12-octave grid.

#![no_std]

mod design;
pub mod fit;
pub mod fixed;
pub mod fmath;

pub use design::{BANDS, Band, Biquad, COEFF_SHIFT, MAX_GAIN, design};
pub use fit::{CurveError, Fit, Point, Responses, Workspace, fit, parse_curve};
