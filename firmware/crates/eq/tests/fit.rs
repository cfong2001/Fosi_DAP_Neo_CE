//! The fit must do at least as well as eqfit.py. With stock's 48 kHz band
//! responses its error is never above eqfit.py's on any fixture case; with
//! this crate's own filters it stays within 0.06 dB of eqfit.py's and is
//! lower on average.
//! `tools/gen_fixture.py --check` keeps the fixtures current.

mod common;

use neo_eq::fit::{Designed, GRID_LEN, Grid, Point, Responses, Workspace, fit, parse_curve};

const CASES: &str = include_str!("fit_cases.txt");

struct Stock {
    grid: Grid,
}

impl Responses for Stock {
    fn grid(&self) -> &Grid {
        &self.grid
    }
    fn fill(&mut self, band: usize, gain_db: i8, out: &mut [f64; GRID_LEN]) {
        let c = common::stock(4, band, (gain_db + 12) as usize);
        self.grid.response_db(c, out);
    }
}

struct Case {
    name: String,
    curve: String,
    gains: Vec<i8>,
    rms: f64,
}

fn cases() -> Vec<Case> {
    let mut out = Vec::new();
    let mut lines = CASES.lines().filter(|l| !l.starts_with('#'));
    while let Some(name) = lines.next() {
        let mut field = |key: &str| lines.next().unwrap().strip_prefix(key).unwrap().to_string();
        out.push(Case {
            name: name.strip_prefix("case ").unwrap().to_string(),
            curve: field("curve "),
            gains: field("gains ")
                .split(' ')
                .map(|g| g.parse().unwrap())
                .collect(),
            rms: field("rms ").parse().unwrap(),
        });
        // eqfit.py's peak; the fit's own gains set its peak now.
        field("peak ");
    }
    out
}

/// Counts the band responses a fit computes, the cost on the device.
struct Counting<R> {
    inner: R,
    fills: usize,
}

impl<R: Responses> Responses for Counting<R> {
    fn grid(&self) -> &Grid {
        self.inner.grid()
    }
    fn fill(&mut self, band: usize, gain_db: i8, out: &mut [f64; GRID_LEN]) {
        self.fills += 1;
        self.inner.fill(band, gain_db, out);
    }
}

#[test]
fn stock_bands_fit_at_least_as_well_as_eqfit() {
    let mut stock = Counting {
        inner: Stock { grid: Grid::new() },
        fills: 0,
    };
    let mut work = Box::new(Workspace::new());
    let mut points = [Point {
        freq: 0.0,
        gain: 0.0,
    }; 512];
    let all = cases();
    let (mut sum, mut most, mut total) = (0.0, 0, 0);
    for case in &all {
        let curve = parse_curve(&case.curve, &mut points).unwrap();
        stock.fills = 0;
        let got = fit(curve, &mut stock, &mut work);
        most = most.max(stock.fills);
        total += stock.fills;
        assert!(
            got.rms_db <= case.rms + 1e-9,
            "{}: rms {} vs eqfit {}",
            case.name,
            got.rms_db,
            case.rms
        );
        assert!(got.gains.iter().all(|g| (-12..=12).contains(g)));
        sum += got.rms_db - case.rms;
    }
    assert_eq!(all.len(), 23);
    let mean = sum / all.len() as f64;
    assert!(mean < -0.05, "pair moves gained too little: {mean}");
    // eqfit.py computes one band response per move it tries: 9627 over
    // these cases, 1665 at most in one. The cache computes each once.
    assert!(total < 6000, "{total} band responses in all");
    assert!(most < 700, "{most} band responses in one fit");
    println!("stock bands: rms vs eqfit mean {mean:+.4} dB, at most {most} band responses");
}

#[test]
fn designed_bands_fit_as_well_as_stock() {
    // The exact filters differ from stock's rounded ones, so equal-error
    // gain sets can trade places; the error must not get meaningfully worse.
    let mut designed = Designed::new();
    let mut work = Box::new(Workspace::new());
    let mut points = [Point {
        freq: 0.0,
        gain: 0.0,
    }; 512];
    let (mut worst, mut sum, mut moved) = (f64::MIN, 0.0, 0);
    let all = cases();
    for case in &all {
        let curve = parse_curve(&case.curve, &mut points).unwrap();
        let got = fit(curve, &mut designed, &mut work);
        let delta = got.rms_db - case.rms;
        assert!(
            delta < 0.06,
            "{}: rms {} vs eqfit {}",
            case.name,
            got.rms_db,
            case.rms
        );
        worst = worst.max(delta);
        sum += delta;
        moved += got
            .gains
            .iter()
            .zip(&case.gains)
            .filter(|(a, b)| a != b)
            .count();
    }
    let mean = sum / all.len() as f64;
    assert!(mean < 0.0, "designed bands fit worse on average: {mean}");
    println!(
        "designed bands: rms vs eqfit worst {worst:+.4} dB, mean {mean:+.4} dB, {moved} of {} gains differ",
        31 * all.len()
    );
}

#[test]
fn hd600_matches_ce_readme() {
    // README: "fits at 0.92 dB rms".
    let case = cases().into_iter().find(|c| c.name == "HD 600").unwrap();
    assert!((case.rms - 0.92).abs() < 0.005);
}

#[test]
fn parse_errors() {
    use neo_eq::CurveError;
    let mut points = [Point {
        freq: 0.0,
        gain: 0.0,
    }; 40];
    assert_eq!(
        parse_curve("GraphicEQ: 20 1", &mut points),
        Err(CurveError::TooFewPoints)
    );
    assert_eq!(
        parse_curve("1 2 3", &mut points),
        Err(CurveError::WrongCount)
    );
    assert_eq!(
        parse_curve(&"1 ".repeat(32), &mut points),
        Err(CurveError::WrongCount)
    );
    assert_eq!(
        parse_curve("GraphicEQ: 20 x; 30 1", &mut points),
        Err(CurveError::BadNumber)
    );
    assert_eq!(
        parse_curve("GraphicEQ: 20 inf; 30 1", &mut points),
        Err(CurveError::BadNumber)
    );
    let mut few = [Point {
        freq: 0.0,
        gain: 0.0,
    }; 2];
    assert_eq!(
        parse_curve("GraphicEQ: 1 1; 2 2; 3 3", &mut few),
        Err(CurveError::TooManyPoints)
    );
    // eqfit.py's number pattern: "1.2.3" is 1.2 then 3, "-" alone is no number.
    let text = format!("1.2.3 - {}", "0 ".repeat(29));
    let curve = parse_curve(&text, &mut points).unwrap();
    assert_eq!(
        (curve[0].gain, curve[1].gain, curve[2].freq),
        (1.2, 3.0, 31.5)
    );
}
