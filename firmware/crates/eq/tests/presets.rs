//! The response curve against a float reference, the built-in presets'
//! gains and realised curves, the tone controls, and the custom bank.

use neo_eq::points::{self, NAMES, POINTS, TONE_CENTRES};
use neo_eq::presets::{self, Bank, Choice, PRESETS, SLOTS};
use neo_eq::response::{self, Point};
use neo_eq::{BANDS, MAX_GAIN, design};

const RATES: [u32; 4] = [32000, 44100, 48000, 96000];

/// The realised response of `gains` at `hz`, from the designed Q2.30
/// coefficients, in f64.
fn reference(gains: &[i16; 31], rate: u32, hz: f64) -> f64 {
    let w = 2.0 * std::f64::consts::PI * hz / f64::from(rate);
    let (zr, zi) = (w.cos(), -w.sin());
    let (z2r, z2i) = (zr * zr - zi * zi, 2.0 * zr * zi);
    let mut db = 0.0;
    for (band, &g) in BANDS.iter().zip(gains) {
        let [b0, b1, b2, a1, a2] = design(band, g, rate).to_f64();
        let (nr, ni) = (b0 + b1 * zr + b2 * z2r, b1 * zi + b2 * z2i);
        let (dr, di) = (1.0 - a1 * zr - a2 * z2r, -a1 * zi - a2 * z2i);
        db += 10.0 * ((nr * nr + ni * ni) / (dr * dr + di * di)).log10();
    }
    db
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

    fn gains(&mut self, spread: u64) -> [i16; 31] {
        core::array::from_fn(|_| (self.next() % (2 * spread + 1)) as i16 - spread as i16)
    }
}

fn grid(n: usize) -> Vec<u32> {
    let mut f = vec![0; n];
    response::log_spaced(&mut f);
    f
}

#[test]
fn log_spaced_spans_20_hz_to_20_khz() {
    let f = grid(97);
    assert_eq!(f[0], 200);
    assert_eq!(f[96], 200_000);
    for (i, &t) in f.iter().enumerate() {
        let want = 200.0 * 1000f64.powf(i as f64 / 96.0);
        assert!(
            (f64::from(t) - want).abs() <= 1.0,
            "{i}: {t} against {want}"
        );
    }
}

#[test]
fn curve_is_within_a_tenth_of_a_db_of_floats() {
    let mut rng = Rng(0x2545_F491_4F6C_DD1D);
    let freqs = grid(200);
    let mut out = vec![0; freqs.len()];
    let mut worst = 0f64;
    let mut cases: Vec<[i16; 31]> = vec![[MAX_GAIN; 31], [-MAX_GAIN; 31], [0; 31]];
    cases.extend((0..PRESETS).map(presets::gains));
    for spread in [10, 60, 120] {
        cases.extend((0..6).map(|_| rng.gains(spread)));
    }
    for gains in &cases {
        for rate in RATES {
            response::curve(gains, rate, &freqs, &mut out);
            for (&f, &mdb) in freqs.iter().zip(&out) {
                let hz = f64::from(f) / 10.0;
                let want = if 2.0 * hz >= f64::from(rate) {
                    0.0
                } else {
                    reference(gains, rate, hz)
                };
                let err = (f64::from(mdb) / 1000.0 - want).abs();
                worst = worst.max(err);
                assert!(
                    err < 0.1,
                    "{gains:?} at {rate} Hz, {hz} Hz: {mdb} mdB against {want}"
                );
            }
        }
    }
    eprintln!("worst curve error {worst:.5} dB");
}

#[test]
fn peak_is_the_highest_point_checked() {
    let gains = presets::gains(15);
    let peak = response::peak(&gains, 48000);
    let want = response::PEAK_POINTS
        .iter()
        .map(|&f| reference(&gains, 48000, f64::from(f) / 10.0))
        .fold(f64::MIN, f64::max);
    assert!(
        (f64::from(peak) / 1000.0 - want).abs() < 0.01,
        "{peak} against {want}"
    );
    assert_eq!(response::peak(&[0; 31], 48000), 0);
}

#[test]
fn presets_are_in_range_and_realise_their_curves() {
    assert_eq!(NAMES.len(), POINTS.len());
    let fine: Vec<f64> = (0..=120)
        .map(|i| 20.0 * 2f64.powf(f64::from(i) / 12.0))
        .collect();
    for (i, name) in NAMES.iter().enumerate() {
        let gains = presets::gains(i);
        assert!(
            gains.iter().all(|g| g.abs() <= MAX_GAIN),
            "{name} {gains:?}"
        );
        for rate in [44100, 48000, 96000] {
            let mut sq = 0.0;
            let mut n = 0;
            for &hz in fine.iter().filter(|&&hz| 2.0 * hz < f64::from(rate)) {
                let r = reference(&gains, rate, hz);
                assert!(
                    r.abs() <= 12.0,
                    "{name} realises {r:.2} dB at {hz:.0} Hz, {rate} Hz"
                );
                if hz <= 16000.0 {
                    let t = points::interpolate(POINTS[i], hz);
                    sq += (r - t) * (r - t);
                    n += 1;
                }
            }
            let rms = (sq / f64::from(n)).sqrt();
            assert!(
                rms < 0.5,
                "{name} at {rate} Hz: {rms:.2} dB RMS from its curve"
            );
        }
        // The preamp keeps the peak from clipping.
        let peak = response::peak(&gains, 44100);
        assert!(peak < 12_000, "{name} peak {peak}");
    }
}

#[test]
fn interpolation_meets_its_points_and_never_overshoots() {
    for p in POINTS {
        for &(hz, db) in p {
            assert!((points::interpolate(p, f64::from(hz)) - f64::from(db)).abs() < 1e-9);
        }
        for pair in p.windows(2) {
            let (lo, hi) = (pair[0].1.min(pair[1].1), pair[0].1.max(pair[1].1));
            for k in 1..20 {
                let hz = f64::from(pair[0].0)
                    * (f64::from(pair[1].0) / f64::from(pair[0].0)).powf(f64::from(k) / 20.0);
                let v = points::interpolate(p, hz);
                assert!(
                    f64::from(lo) - 1e-9 <= v && v <= f64::from(hi) + 1e-9,
                    "{v} outside {lo}..{hi}"
                );
            }
        }
    }
}

#[test]
fn tone_weights_sum_to_one() {
    for i in 0..=300 {
        let hz = 20.0 * 1000f64.powf(f64::from(i) / 300.0);
        let sum: f64 = (0..5).map(|s| points::tone_weight(s, hz)).sum();
        assert!((sum - 1.0).abs() < 1e-12, "{hz}: {sum}");
    }
    for (s, &c) in TONE_CENTRES.iter().enumerate() {
        assert!((points::tone_weight(s, f64::from(c)) - 1.0).abs() < 1e-12);
    }
    assert_eq!(points::tone_weight(0, 20.0), 1.0);
    assert_eq!(points::tone_weight(4, 20000.0), 1.0);
}

#[test]
fn a_tone_control_moves_its_own_frequency() {
    for (s, &c) in TONE_CENTRES.iter().enumerate() {
        let mut gains = [0; 31];
        presets::tone(&mut gains, s, 60);
        for (t, &other) in TONE_CENTRES.iter().enumerate() {
            let r = reference(&gains, 48000, f64::from(other));
            let want = if t == s { 6.0 } else { 0.0 };
            assert!(
                (r - want).abs() < 0.6,
                "control {s} at {c} Hz: {r:.2} dB at {other} Hz"
            );
        }
        // A move and its opposite cancel.
        presets::tone(&mut gains, s, -60);
        assert_eq!(gains, [0; 31]);
    }
    let mut gains = [MAX_GAIN; 31];
    presets::tone(&mut gains, 4, 120);
    assert!(gains.iter().all(|g| g.abs() <= MAX_GAIN));
}

#[test]
fn the_bank_names_and_finds_presets() {
    let mut bank = Bank::EMPTY;
    let rock = presets::gains(11);
    assert_eq!(bank.choose(true, &rock, None), Choice::BuiltIn(11));
    assert_eq!(bank.choose(false, &rock, None), Choice::Off);
    assert_eq!(bank.choose(true, &[3; 31], None), Choice::Card);
    let mut edited = rock;
    edited[4] += 5;
    let slot = bank.add(Choice::BuiltIn(11), &edited).unwrap();
    assert_eq!(bank.name(Choice::Custom(slot)), Some("Rock edit"));
    assert_eq!(bank.choose(true, &edited, None), Choice::Custom(slot));
    let again = bank.add(Choice::BuiltIn(11), &rock).unwrap();
    assert_eq!(bank.name(Choice::Custom(again)), Some("Rock edit 2"));
    // Same gains as the built-in: the file's name picks.
    assert_eq!(bank.choose(true, &rock, Some("Rock")), Choice::BuiltIn(11));
    assert_eq!(
        bank.choose(true, &rock, Some("Rock edit 2")),
        Choice::Custom(again)
    );
    let c = bank.add(Choice::Off, &[1; 31]).unwrap();
    assert_eq!(bank.name(Choice::Custom(c)), Some("Custom 1"));
    while bank.add(Choice::Card, &[2; 31]).is_some() {}
    assert_eq!(bank.len(), SLOTS);
    assert_eq!(bank.name(Choice::Custom(7)), Some("Custom 6"));
    assert_eq!(presets::Name::new("a:b\nc").as_str(), "a b c");
    assert_eq!(presets::Name::new(&"é".repeat(20)).as_str().len(), 24);
}

#[test]
fn points_check() {
    let p = Point::new(10_000, 48000);
    assert!(p.is_some());
    assert!(Point::new(240_000, 48000).is_none());
}

#[test]
fn the_graph_is_the_curve_and_its_peak() {
    let gains = presets::gains(8);
    for rate in [32000, 44100, 96000] {
        let mut g = [0; response::GRAPH];
        let peak = response::graph(&gains, rate, &mut g);
        assert_eq!(peak, response::peak(&gains, rate));
        let mut freqs: Vec<u32> = response::PEAK_POINTS.to_vec();
        freqs.extend(TONE_CENTRES.iter().map(|&c| c * 10));
        let mut mdb = vec![0; freqs.len()];
        response::curve(&gains, rate, &freqs, &mut mdb);
        for (a, b) in g.iter().zip(&mdb) {
            assert!((i32::from(*a) * 100 - b).abs() <= 50, "{a} against {b}");
        }
    }
}

#[test]
fn rows_choices_and_edits() {
    let mut bank = Bank::EMPTY;
    let card = [7; 31];
    assert_eq!(bank.choice(0, false), Some(Choice::Off));
    assert_eq!(bank.choice(1, false), Some(Choice::BuiltIn(0)));
    assert_eq!(bank.choice(PRESETS, false), Some(Choice::BuiltIn(15)));
    assert_eq!(bank.choice(PRESETS + 1, false), None);
    assert_eq!(bank.choice(PRESETS + 1, true), Some(Choice::Card));
    // The first edit of a built-in makes a preset; later ones change it.
    let mut g = presets::gains(2);
    g[20] += 5;
    let c = bank.edit(Choice::BuiltIn(2), &g);
    assert_eq!(c, Choice::Custom(0));
    g[21] += 5;
    assert_eq!(bank.edit(c, &g), c);
    assert_eq!(bank.gains(c, &card), g);
    assert_eq!(bank.name(c), Some("Treble boost edit"));
    bank.add(Choice::Off, &[1; 31]);
    bank.add(Choice::Off, &[2; 31]);
    bank.remove(1);
    // Rows follow the filled slots in order.
    assert_eq!(bank.choice(PRESETS + 1, true), Some(Choice::Custom(0)));
    assert_eq!(bank.choice(PRESETS + 2, true), Some(Choice::Custom(2)));
    assert_eq!(bank.choice(PRESETS + 3, true), Some(Choice::Card));
    for row in 0..PRESETS + 4 {
        if let Some(c) = bank.choice(row, true) {
            assert_eq!(bank.row(c), row);
        }
    }
    assert_eq!(bank.gains(Choice::Card, &card), card);
    assert_eq!(bank.gains(Choice::Off, &card), [0; 31]);
    // Every slot taken: an edit stays the card's curve.
    while bank.add(Choice::Off, &[3; 31]).is_some() {}
    assert_eq!(bank.edit(Choice::BuiltIn(0), &[4; 31]), Choice::Card);
}
