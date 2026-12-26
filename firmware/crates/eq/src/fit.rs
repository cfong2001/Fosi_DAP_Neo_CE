//! AutoEQ and custom curves to band gains, ported from CE's `eqfit.py`.
//!
//! The curve is sampled on a 1/12-octave grid from 20 Hz, held level above
//! 16 kHz, and fitted to the realised response of the band filters: a ridge
//! least-squares start, then greedy +-1 dB descent. `eqfit.py` moves one
//! band at a time; this fit also moves adjacent pairs, so its error is
//! never higher on the CE fixtures and a fifth lower on average.

use crate::design::{BANDS, design};
use crate::fmath;

pub const GRID_LEN: usize = 120;
/// The fit's sample rate, as in `eqfit.py`.
pub const FIT_RATE: f64 = 48000.0;
/// The fit holds the curve level above this frequency.
pub const TREBLE_HOLD: f64 = 16000.0;
/// Found by search on synthetic curves; `eqfit.py` uses 0.1.
const RIDGE: f64 = 0.05;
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
            let mut parts = pair.split_ascii_whitespace();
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

/// One band's responses at its gain and the gains either side of it.
/// Moves change a gain by one dB, so these three are all the fit needs;
/// each is computed once and kept until the gain moves away from it.
#[derive(Clone, Copy)]
struct Slots {
    rows: [[f64; GRID_LEN]; 3],
    /// The gain each row holds; `EMPTY` before it is filled.
    gains: [i8; 3],
}

const EMPTY: i8 = i8::MIN;

impl Slots {
    const fn new() -> Self {
        Self {
            rows: [[0.0; GRID_LEN]; 3],
            gains: [EMPTY; 3],
        }
    }

    /// The row for `gain`, filled on a miss into a row whose gain is more
    /// than one dB from `current`.
    fn get(&mut self, band: usize, gain: i8, current: i8, responses: &mut impl Responses) -> usize {
        if let Some(at) = self.gains.iter().position(|&g| g == gain) {
            return at;
        }
        let at = self
            .gains
            .iter()
            .position(|&g| g == EMPTY || (i16::from(g) - i16::from(current)).abs() > 1)
            .unwrap_or(0);
        responses.fill(band, gain, &mut self.rows[at]);
        self.gains[at] = gain;
        at
    }
}

/// The fit's scratch memory, about 90 KB: on the device, borrow a buffer
/// that is idle while a curve loads.
pub struct Workspace {
    slots: [Slots; N],
    target: [f64; GRID_LEN],
    total: [f64; GRID_LEN],
    trial: [f64; GRID_LEN],
}

impl Workspace {
    pub const fn new() -> Self {
        Self {
            slots: [Slots::new(); N],
            target: [0.0; GRID_LEN],
            total: [0.0; GRID_LEN],
            trial: [0.0; GRID_LEN],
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

/// Fits `points`, sorted by frequency, to the band responses: a ridge
/// least-squares start, then first-improvement descent over two kinds of
/// move, band by band. A single move changes one band by one dB. A pair
/// move raises one band and lowers its upper neighbour by one dB each,
/// which shifts energy between them without changing the sum; single
/// moves alone stop at those ridges. On synthetic AutoEQ-style curves the
/// pair moves lower the mean error by a fifth, and the response cache
/// computes fewer band responses than `eqfit.py`'s fit.
pub fn fit(points: &[Point], responses: &mut impl Responses, work: &mut Workspace) -> Fit {
    let Workspace {
        slots,
        target,
        total,
        trial,
    } = work;
    for (t, &f) in target.iter_mut().zip(&responses.grid().freq) {
        *t = target_at(points, f.min(TREBLE_HOLD));
    }
    let mut gains = ridge_start(target, responses, slots);
    let mut cur = [0usize; N];
    for (b, s) in slots.iter_mut().enumerate() {
        s.gains = [EMPTY; 3];
        cur[b] = s.get(b, gains[b], gains[b], responses);
    }
    for (i, t) in total.iter_mut().enumerate() {
        *t = (0..N).fold(0.0, |sum, b| sum + slots[b].rows[cur[b]][i]);
    }
    let err = |tot: &[f64; GRID_LEN]| {
        target
            .iter()
            .zip(tot)
            .fold(0.0, |sum, (t, r)| sum + (t - r) * (t - r))
    };
    let mut best = err(total);
    let legal = |g: i8| (-12..=12).contains(&g);
    for _ in 0..SWEEPS {
        let mut changed = false;
        'band: for b in 0..N {
            for step in [1, -1] {
                let g = gains[b] + step;
                if !legal(g) {
                    continue;
                }
                let at = slots[b].get(b, g, gains[b], responses);
                let (old, new) = (&slots[b].rows[cur[b]], &slots[b].rows[at]);
                for i in 0..GRID_LEN {
                    trial[i] = total[i] - old[i] + new[i];
                }
                let e = err(trial);
                if e < best - 1e-9 {
                    (best, *total, gains[b], cur[b]) = (e, *trial, g, at);
                    changed = true;
                    continue 'band;
                }
            }
            if b + 1 == N {
                continue;
            }
            for step in [1, -1] {
                let (g0, g1) = (gains[b] + step, gains[b + 1] - step);
                if !legal(g0) || !legal(g1) {
                    continue;
                }
                let a0 = slots[b].get(b, g0, gains[b], responses);
                let a1 = slots[b + 1].get(b + 1, g1, gains[b + 1], responses);
                let (o0, n0) = (&slots[b].rows[cur[b]], &slots[b].rows[a0]);
                let (o1, n1) = (&slots[b + 1].rows[cur[b + 1]], &slots[b + 1].rows[a1]);
                for i in 0..GRID_LEN {
                    trial[i] = total[i] - o0[i] - o1[i] + n0[i] + n1[i];
                }
                let e = err(trial);
                if e < best - 1e-9 {
                    (best, *total) = (e, *trial);
                    (gains[b], cur[b], gains[b + 1], cur[b + 1]) = (g0, a0, g1, a1);
                    changed = true;
                    continue 'band;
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
    slots: &mut [Slots; N],
) -> [i8; N] {
    // Row 0 of each band's slots holds its slope; rows 1 and 2 the
    // +-12 dB responses it comes from.
    for (b, s) in slots.iter_mut().enumerate() {
        let [row, up, down] = &mut s.rows;
        responses.fill(b, 12, up);
        responses.fill(b, -12, down);
        for i in 0..GRID_LEN {
            row[i] = (up[i] - down[i]) / 24.0;
        }
    }
    let slope = |b: usize| &slots[b].rows[0];
    let mut m = [[0.0; N]; N];
    let mut v = [0.0; N];
    for a in 0..N {
        for (b, m) in m[a].iter_mut().enumerate() {
            let sum = (0..GRID_LEN).fold(0.0, |sum, i| sum + slope(a)[i] * slope(b)[i]);
            *m = if a == b { sum + RIDGE } else { sum };
        }
        v[a] = (0..GRID_LEN).fold(0.0, |sum, i| sum + slope(a)[i] * target[i]);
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
