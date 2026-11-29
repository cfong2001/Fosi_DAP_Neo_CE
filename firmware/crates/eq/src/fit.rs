//! AutoEQ and custom curves to band gains, ported from CE's `eqfit.py`.
//!
//! The curve is sampled on a 1/12-octave grid from 20 Hz, held level above
//! 16 kHz, and fitted to the realised response of the band filters: a ridge
//! least-squares start, then greedy +-1 dB coordinate descent. Every step
//! keeps `eqfit.py`'s order of operations, so given the same band
//! responses the gains are the same.

use crate::design::{BANDS, design};
use crate::fmath;

pub const GRID_LEN: usize = 120;
/// The fit's sample rate, as in `eqfit.py`.
pub const FIT_RATE: f64 = 48000.0;
/// The fit holds the curve level above this frequency.
pub const TREBLE_HOLD: f64 = 16000.0;
const RIDGE: f64 = 0.1;
const SWEEPS: usize = 60;
const N: usize = BANDS.len();
/// One curve point: dB at a frequency in Hz.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub freq: f64,
    pub gain: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CurveError {
    /// A GraphicEQ line with fewer than two points.
    TooFewPoints,
    /// Neither a GraphicEQ line nor exactly 31 numbers.
    WrongCount,
    /// A number that does not parse or is not finite.
    BadNumber,
    /// More points than the output buffer holds.
    TooManyPoints,
}

/// Parses an AutoEQ GraphicEQ line (`GraphicEQ: 20 -0.2; 21 -0.2; ...`)
/// or 31 dB values at the ISO centres, separated by anything. GraphicEQ
/// points come back sorted by frequency.
pub fn parse_curve<'a>(text: &str, out: &'a mut [Point]) -> Result<&'a [Point], CurveError> {
    let number = |s: &str| {
        s.parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .ok_or(CurveError::BadNumber)
    };
    let mut count = 0;
    let mut push = |freq: f64, gain: f64| {
        *out.get_mut(count).ok_or(CurveError::TooManyPoints)? = Point { freq, gain };
        count += 1;
        Ok(())
    };
    if let Some(at) = text.find("GraphicEQ:") {
        let line = text[at + "GraphicEQ:".len()..]
            .split('\n')
            .next()
            .unwrap_or("");
        for pair in line.split(';') {
            let mut parts = pair.split_whitespace();
            if let (Some(f), Some(g), None) = (parts.next(), parts.next(), parts.next()) {
                push(number(f)?, number(g)?)?;
            }
        }
        if count < 2 {
            return Err(CurveError::TooFewPoints);
        }
        let points = &mut out[..count];
        points.sort_unstable_by(|a, b| a.freq.total_cmp(&b.freq).then(a.gain.total_cmp(&b.gain)));
        return Ok(points);
    }
    let mut bands = BANDS.iter();
    for gain in (Numbers {
        text: text.as_bytes(),
        at: 0,
    }) {
        let band = bands.next().ok_or(CurveError::WrongCount)?;
        push(band.centre_hz(), number(gain)?)?;
    }
    if count != N {
        return Err(CurveError::WrongCount);
    }
    Ok(&out[..count])
}

/// `eqfit.py`'s `[-+]?\d+(?:\.\d+)?`, matched left to right.
struct Numbers<'a> {
    text: &'a [u8],
    at: usize,
}

impl<'a> Iterator for Numbers<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<&'a str> {
        let t = self.text;
        let digits = |mut i: usize| {
            while t.get(i).is_some_and(u8::is_ascii_digit) {
                i += 1;
            }
            i
        };
        while self.at < t.len() {
            let start = self.at;
            let signed = usize::from(matches!(t[start], b'-' | b'+'));
            let int_end = digits(start + signed);
            if int_end == start + signed {
                self.at += 1;
                continue;
            }
            let mut end = int_end;
            if t.get(end) == Some(&b'.') && digits(end + 1) > end + 1 {
                end = digits(end + 1);
            }
            self.at = end;
            return core::str::from_utf8(&t[start..end]).ok();
        }
        None
    }
}

/// The curve at `freq`, interpolated linearly in log frequency and held
/// flat past either end. An empty curve is flat at 0 dB.
pub fn target_at(points: &[Point], freq: f64) -> f64 {
    let (Some(&first), Some(&last)) = (points.first(), points.last()) else {
        return 0.0;
    };
    if freq <= first.freq {
        return first.gain;
    }
    if freq >= last.freq {
        return last.gain;
    }
    for pair in points.windows(2) {
        let (p0, p1) = (pair[0], pair[1]);
        if p0.freq <= freq && freq <= p1.freq {
            if p0.freq == p1.freq {
                return p0.gain;
            }
            let t =
                (fmath::ln(freq) - fmath::ln(p0.freq)) / (fmath::ln(p1.freq) - fmath::ln(p0.freq));
            return p0.gain + t * (p1.gain - p0.gain);
        }
    }
    last.gain
}

/// The fit grid: 20 Hz times 2^(i/12), with the trig of each point at
/// [`FIT_RATE`].
pub struct Grid {
    pub freq: [f64; GRID_LEN],
    cos: [f64; GRID_LEN],
    sin: [f64; GRID_LEN],
}

impl Grid {
    pub fn new() -> Self {
        let mut grid = Grid {
            freq: [0.0; GRID_LEN],
            cos: [0.0; GRID_LEN],
            sin: [0.0; GRID_LEN],
        };
        for i in 0..GRID_LEN {
            let freq = 20.0 * fmath::exp(i as f64 / 12.0 * core::f64::consts::LN_2);
            let w = 2.0 * core::f64::consts::PI * freq / FIT_RATE;
            (grid.sin[i], grid.cos[i]) = fmath::sin_cos(w);
            grid.freq[i] = freq;
        }
        grid
    }

    /// `eqfit.py`'s `response_db` for `[b0, b1, b2, a1, a2]` (feedback
    /// terms added) at every grid point.
    pub fn response_db(&self, c: [f64; 5], out: &mut [f64; GRID_LEN]) {
        let [b0, b1, b2, a1, a2] = c;
        for (i, out) in out.iter_mut().enumerate() {
            let (zr, zi) = (self.cos[i], -self.sin[i]);
            let (z2r, z2i) = (zr * zr - zi * zi, 2.0 * zr * zi);
            let (nr, ni) = (b0 + b1 * zr + b2 * z2r, b1 * zi + b2 * z2i);
            let (dr, di) = (1.0 - a1 * zr - a2 * z2r, -a1 * zi - a2 * z2i);
            *out = 10.0 * fmath::log10((nr * nr + ni * ni) / (dr * dr + di * di));
        }
    }
}

impl Default for Grid {
    fn default() -> Self {
        Self::new()
    }
}

/// The realised response of one band at one whole-dB gain (-12..=12).
pub trait Responses {
    fn grid(&self) -> &Grid;
    fn fill(&mut self, band: usize, gain_db: i8, out: &mut [f64; GRID_LEN]);
}

/// Responses of this crate's own band filters at [`FIT_RATE`].
pub struct Designed {
    grid: Grid,
}

impl Designed {
    pub fn new() -> Self {
        Self { grid: Grid::new() }
    }
}

impl Default for Designed {
    fn default() -> Self {
        Self::new()
    }
}

impl Responses for Designed {
    fn grid(&self) -> &Grid {
        &self.grid
    }

    fn fill(&mut self, band: usize, gain_db: i8, out: &mut [f64; GRID_LEN]) {
        let biquad = design(&BANDS[band], i16::from(gain_db) * 10, FIT_RATE as u32);
        self.grid.response_db(biquad.to_f64(), out);
    }
}

/// The fit's scratch memory, about 31 KB: put it in a static on the device.
pub struct Workspace {
    bands: [[f64; GRID_LEN]; N],
    target: [f64; GRID_LEN],
    total: [f64; GRID_LEN],
    trial: [f64; GRID_LEN],
    other: [f64; GRID_LEN],
}

impl Workspace {
    pub const fn new() -> Self {
        Self {
            bands: [[0.0; GRID_LEN]; N],
            target: [0.0; GRID_LEN],
            total: [0.0; GRID_LEN],
            trial: [0.0; GRID_LEN],
            other: [0.0; GRID_LEN],
        }
    }
}

impl Default for Workspace {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fit {
    /// Whole dB per band, -12..=12.
    pub gains: [i8; N],
    /// RMS error of the realised response against the curve on the grid.
    pub rms_db: f64,
    /// The realised response's highest point; above 0 dB can clip.
    pub peak_db: f64,
}

/// Fits `points`, sorted by frequency, to the band responses.
pub fn fit(points: &[Point], responses: &mut impl Responses, work: &mut Workspace) -> Fit {
    let Workspace {
        bands,
        target,
        total,
        trial,
        other,
    } = work;
    for (t, &f) in target.iter_mut().zip(&responses.grid().freq) {
        *t = target_at(points, f.min(TREBLE_HOLD));
    }
    let mut gains = ridge_start(target, responses, bands, trial, other);
    for (b, row) in bands.iter_mut().enumerate() {
        responses.fill(b, gains[b], row);
    }
    for (i, t) in total.iter_mut().enumerate() {
        *t = bands.iter().fold(0.0, |sum, row| sum + row[i]);
    }
    let err = |tot: &[f64; GRID_LEN]| {
        target
            .iter()
            .zip(tot)
            .fold(0.0, |sum, (t, r)| sum + (t - r) * (t - r))
    };
    let mut best = err(total);
    for _ in 0..SWEEPS {
        let mut changed = false;
        for b in 0..N {
            for step in [1, -1] {
                let g = gains[b] + step;
                if !(-12..=12).contains(&g) {
                    continue;
                }
                responses.fill(b, g, other);
                for i in 0..GRID_LEN {
                    trial[i] = total[i] - bands[b][i] + other[i];
                }
                let e = err(trial);
                if e < best - 1e-9 {
                    best = e;
                    *total = *trial;
                    bands[b] = *other;
                    gains[b] = g;
                    changed = true;
                    break;
                }
            }
        }
        if !changed {
            break;
        }
    }
    Fit {
        gains,
        rms_db: fmath::sqrt(best / GRID_LEN as f64),
        peak_db: total.iter().copied().fold(f64::NEG_INFINITY, f64::max),
    }
}

/// Least-squares gains with a small ridge penalty, from each band's per-dB
/// slope ((+12 dB response - -12 dB response) / 24). Gaussian elimination
/// with partial pivoting, in `eqfit.py`'s order.
fn ridge_start(
    target: &[f64; GRID_LEN],
    responses: &mut impl Responses,
    slope: &mut [[f64; GRID_LEN]; N],
    up: &mut [f64; GRID_LEN],
    down: &mut [f64; GRID_LEN],
) -> [i8; N] {
    for (b, row) in slope.iter_mut().enumerate() {
        responses.fill(b, 12, up);
        responses.fill(b, -12, down);
        for i in 0..GRID_LEN {
            row[i] = (up[i] - down[i]) / 24.0;
        }
    }
    let mut m = [[0.0; N]; N];
    let mut v = [0.0; N];
    for a in 0..N {
        for b in 0..N {
            let sum = (0..GRID_LEN).fold(0.0, |sum, i| sum + slope[a][i] * slope[b][i]);
            m[a][b] = if a == b { sum + RIDGE } else { sum };
        }
        v[a] = (0..GRID_LEN).fold(0.0, |sum, i| sum + slope[a][i] * target[i]);
    }
    for c in 0..N {
        let mut p = c;
        for r in c + 1..N {
            if m[r][c].abs() > m[p][c].abs() {
                p = r;
            }
        }
        m.swap(c, p);
        v.swap(c, p);
        let pivot = m[c];
        for r in 0..N {
            if r != c {
                let f = m[r][c] / pivot[c];
                for (x, p) in m[r][c..].iter_mut().zip(&pivot[c..]) {
                    *x -= f * p;
                }
                v[r] -= f * v[c];
            }
        }
    }
    core::array::from_fn(|c| fmath::round_half_even(v[c] / m[c][c]).clamp(-12, 12) as i8)
}
