//! The band design against the exact RBJ formula and against stock's
//! coefficient tables (tests/stock_coeffs.bin).

mod common;

use std::f64::consts::PI;

use neo_eq::{BANDS, Biquad, COEFF_SHIFT, MAX_GAIN, design};

const RATES: [u32; 13] = [
    8000, 11025, 16000, 22050, 32000, 44100, 48000, 88200, 96000, 176400, 192000, 352800, 384000,
];

/// RBJ's peaking EQ in f64, `[b0, b1, b2, a1, a2]` with feedback added.
fn exact(f0: f64, q: f64, gain_db: f64, rate: f64) -> [f64; 5] {
    let a = 10f64.powf(gain_db / 40.0);
    let w = 2.0 * PI * f0 / rate;
    let alpha = w.sin() / (2.0 * q);
    let a0 = 1.0 + alpha / a;
    [
        (1.0 + alpha * a) / a0,
        -2.0 * w.cos() / a0,
        (1.0 - alpha * a) / a0,
        2.0 * w.cos() / a0,
        -(1.0 - alpha / a) / a0,
    ]
}

fn response_db(c: [f64; 5], f: f64, rate: f64) -> f64 {
    let [b0, b1, b2, a1, a2] = c;
    let w = 2.0 * PI * f / rate;
    let (zr, zi) = (w.cos(), -w.sin());
    let (z2r, z2i) = (zr * zr - zi * zi, 2.0 * zr * zi);
    let (nr, ni) = (b0 + b1 * zr + b2 * z2r, b1 * zi + b2 * z2i);
    let (dr, di) = (1.0 - a1 * zr - a2 * z2r, -a1 * zi - a2 * z2i);
    10.0 * ((nr * nr + ni * ni) / (dr * dr + di * di)).log10()
}

fn grid() -> impl Iterator<Item = f64> {
    (0..120).map(|i| 20.0 * 2f64.powf(f64::from(i) / 12.0))
}

#[test]
fn equals_exact_rbj_to_two_lsb_at_every_rate() {
    let scale = f64::from(1u32 << COEFF_SHIFT);
    let (mut worst_lsb, mut worst_centre, mut checked) = (0.0f64, 0.0f64, 0);
    for rate in RATES {
        for band in &BANDS {
            for gain in -MAX_GAIN..=MAX_GAIN {
                let got = design(band, gain, rate);
                if gain == 0 || band.centre_hz() * 2.0 >= f64::from(rate) {
                    assert_eq!(got, Biquad::IDENTITY);
                    continue;
                }
                let want = exact(
                    band.centre_hz(),
                    band.q(),
                    f64::from(gain) / 10.0,
                    f64::from(rate),
                );
                for (g, w) in got.to_f64().iter().zip(want) {
                    worst_lsb = worst_lsb.max((g - w).abs() * scale);
                }
                let centre = response_db(got.to_f64(), band.centre_hz(), f64::from(rate));
                worst_centre = worst_centre.max((centre - f64::from(gain) / 10.0).abs());
                checked += 1;
            }
        }
    }
    println!(
        "{checked} filters: worst coefficient error {worst_lsb:.2} LSB, centre gain {worst_centre:.2e} dB"
    );
    assert!(worst_lsb <= 2.0, "{worst_lsb}");
    assert!(worst_centre < 1e-3, "{worst_centre}");
}

#[test]
fn every_filter_is_stable() {
    // Denominator 1 - a1 z^-1 - a2 z^-2: stable when |a2| < 1 and |a1| < 1 - a2.
    let one = 1i64 << COEFF_SHIFT;
    for rate in RATES {
        for band in &BANDS {
            for gain in -MAX_GAIN..=MAX_GAIN {
                let c = design(band, gain, rate);
                let (a1, a2) = (i64::from(c.a1), i64::from(c.a2));
                assert!(
                    a2.abs() < one && a1.abs() < one - a2,
                    "{} Hz {gain} {rate}",
                    band.centre_hz()
                );
            }
        }
    }
}

#[test]
fn gains_clamp_and_odd_rates_pass_through() {
    let band = &BANDS[17];
    assert_eq!(design(band, 500, 48000), design(band, MAX_GAIN, 48000));
    assert_eq!(design(band, -500, 48000), design(band, -MAX_GAIN, 48000));
    assert_eq!(design(band, 60, 0), Biquad::IDENTITY);
    assert_eq!(
        design(&BANDS[30], 60, 40000),
        Biquad::IDENTITY,
        "20 kHz at Nyquist"
    );
    assert_ne!(design(&BANDS[30], 60, 40001), Biquad::IDENTITY);
}

/// Stock's tables are the same filters, rounded: Q20 for bands 0-9 and Q13
/// for 10-30. Where alpha is tiny next to that step (20-31.5 Hz in Q20,
/// 200-315 Hz in Q13) stock's response bends, most on the 200 Hz skirt near
/// 20 Hz. Elsewhere the two agree closely.
#[test]
fn matches_stock_tables_within_their_rounding() {
    const COARSE: [usize; 6] = [0, 1, 2, 10, 11, 12];
    let (mut all, mut centres, mut fine_centres, mut treble) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    let mut checked = 0;
    for (set, &rate) in common::RATES.iter().enumerate() {
        let fs = f64::from(rate);
        for (b, band) in BANDS.iter().enumerate() {
            if band.centre_hz() >= fs / 2.0 {
                continue;
            }
            for g in 0..25 {
                let ours = design(band, (g as i16 - 12) * 10, rate).to_f64();
                let stock = common::stock(set, b, g);
                let at = |f: f64| (response_db(ours, f, fs) - response_db(stock, f, fs)).abs();
                let centre = at(band.centre_hz());
                centres = centres.max(centre);
                if !COARSE.contains(&b) {
                    fine_centres = fine_centres.max(centre);
                }
                for d in grid().filter(|&f| f < fs / 2.0).map(at) {
                    all = all.max(d);
                    if b >= 20 {
                        treble = treble.max(d);
                    }
                }
                checked += 1;
            }
        }
    }
    println!(
        "{checked} stock filters: worst {all:.3} dB anywhere, {centres:.3} dB at centres, \
         {fine_centres:.4} dB at centres outside 20-31.5 and 200-315 Hz, {treble:.4} dB anywhere for bands from 2 kHz"
    );
    assert_eq!(checked, 25 * (25 + 28 + 29 + 31 + 31));
    assert!(all < 1.75, "{all}");
    assert!(centres < 0.45, "{centres}");
    assert!(fine_centres < 0.03, "{fine_centres}");
    assert!(treble < 0.02, "{treble}");
}

#[test]
fn stock_top_bands_are_narrow() {
    // With the wide Q the 16 and 20 kHz bands would miss stock by over 1 dB.
    let fs = 48000.0;
    let mut worst = 0.0f64;
    for b in [29, 30] {
        let wide = exact(
            BANDS[b].centre_hz(),
            std::f64::consts::FRAC_1_SQRT_2,
            12.0,
            fs,
        );
        let stock = common::stock(4, b, 24);
        for f in grid().filter(|&f| f < fs / 2.0) {
            worst = worst.max((response_db(wide, f, fs) - response_db(stock, f, fs)).abs());
        }
    }
    assert!(worst > 1.0, "{worst}");
    assert!(
        (BANDS[29].q() - 4.346).abs() < 1e-9
            && (BANDS[0].q() - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-12
    );
}
