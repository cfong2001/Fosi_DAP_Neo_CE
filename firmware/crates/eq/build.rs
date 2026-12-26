//! Generates the EQ's tables from `src/points.rs`, with this crate's own
//! band design, so the firmware carries numbers and no float code:
//!
//! - `LOG2`, log2(1 + i/128) in Q30, for `response.rs`;
//! - `PRESET_GAINS`, each built-in preset's band gains in tenths of a dB;
//! - `TONE`, each tone control's band gains per dB, Q12.
//!
//! The 31 bands overlap: at Q 0.707 a third of an octave apart, +1 dB on
//! every band realises about +6.7 dB at 1 kHz. So a curve's value at each
//! centre is not its band gains. Like `fit.rs`, this fits the gains to the
//! realised response on the 1/12-octave grid, at 44.1, 48 and 96 kHz at
//! once (near Nyquist the same gains sound different at each): ridge least
//! squares on each band's per-dB slope, then three corrections that take
//! the design's own nonlinearity out, in tenths of a dB.

#![allow(dead_code)]

use std::fmt::Write as _;
use std::path::PathBuf;
use std::{env, fs};

#[path = "src/design.rs"]
mod design;
#[path = "src/fixed.rs"]
mod fixed;
#[path = "src/fmath.rs"]
mod fmath;
#[path = "src/points.rs"]
mod points;

use design::{BANDS, MAX_GAIN, design};

const N: usize = 31;
/// The rates fitted together, and the 1/12-octave grid from 20 Hz each
/// is sampled on.
const RATES: [u32; 3] = [44100, 48000, 96000];
const STEPS: usize = 120;
const GRID_LEN: usize = RATES.len() * STEPS;
/// The curve is held level above this, as `fit.rs` does.
const TREBLE_HOLD: f64 = 16000.0;

fn grid_freq(i: usize) -> f64 {
    20.0 * 2f64.powf((i % STEPS) as f64 / 12.0)
}
/// The ridge `fit.rs` uses.
const RIDGE: f64 = 0.05;

struct Fitter {
    /// Per band, dB per dB of gain at each grid point.
    slope: Vec<[f64; GRID_LEN]>,
    /// The normal equations, factored by Gaussian elimination on demand.
    normal: Vec<[f64; N]>,
}

impl Fitter {
    fn new() -> Self {
        let mut fitter = Fitter {
            slope: Vec::new(),
            normal: Vec::new(),
        };
        for b in 0..N {
            let up = fitter.response(b, 60);
            let down = fitter.response(b, -60);
            fitter
                .slope
                .push(core::array::from_fn(|i| (up[i] - down[i]) / 12.0));
        }
        for a in 0..N {
            fitter.normal.push(core::array::from_fn(|b| {
                let dot: f64 = (0..GRID_LEN)
                    .map(|i| fitter.slope[a][i] * fitter.slope[b][i])
                    .sum();
                if a == b { dot + RIDGE } else { dot }
            }));
        }
        fitter
    }

    fn response(&self, band: usize, tenths: i16) -> [f64; GRID_LEN] {
        core::array::from_fn(|i| {
            let rate = RATES[i / STEPS];
            let [b0, b1, b2, a1, a2] = design(&BANDS[band], tenths, rate).to_f64();
            let w = 2.0 * std::f64::consts::PI * grid_freq(i) / f64::from(rate);
            let (zr, zi) = (w.cos(), -w.sin());
            let (z2r, z2i) = (zr * zr - zi * zi, 2.0 * zr * zi);
            let (nr, ni) = (b0 + b1 * zr + b2 * z2r, b1 * zi + b2 * z2i);
            let (dr, di) = (1.0 - a1 * zr - a2 * z2r, -a1 * zi - a2 * z2i);
            10.0 * ((nr * nr + ni * ni) / (dr * dr + di * di)).log10()
        })
    }

    fn realised(&self, gains: &[i16; N]) -> [f64; GRID_LEN] {
        let mut total = [0.0; GRID_LEN];
        for (b, &g) in gains.iter().enumerate() {
            for (t, r) in total.iter_mut().zip(self.response(b, g)) {
                *t += r;
            }
        }
        total
    }

    /// Ridge least-squares gains in dB for `target` on the grid.
    fn solve(&self, target: &[f64; GRID_LEN]) -> [f64; N] {
        let mut m = self.normal.clone();
        let mut v: Vec<f64> = (0..N)
            .map(|a| (0..GRID_LEN).map(|i| self.slope[a][i] * target[i]).sum())
            .collect();
        for c in 0..N {
            let p = (c..N)
                .max_by(|&x, &y| m[x][c].abs().total_cmp(&m[y][c].abs()))
                .unwrap();
            m.swap(c, p);
            v.swap(c, p);
            let pivot = m[c];
            for r in 0..N {
                if r != c {
                    let f = m[r][c] / pivot[c];
                    for k in c..N {
                        m[r][k] -= f * pivot[k];
                    }
                    v[r] -= f * v[c];
                }
            }
        }
        core::array::from_fn(|c| v[c] / m[c][c])
    }

    /// Band gains in tenths that realise `target`.
    fn fit(&self, target: &[f64; GRID_LEN]) -> [i16; N] {
        let tenths = |g: &[f64; N]| -> [i16; N] {
            core::array::from_fn(|b| ((g[b] * 10.0).round() as i16).clamp(-MAX_GAIN, MAX_GAIN))
        };
        let mut g = self.solve(target);
        for _ in 0..3 {
            let realised = self.realised(&tenths(&g));
            let rest: [f64; GRID_LEN] = core::array::from_fn(|i| target[i] - realised[i]);
            let step = self.solve(&rest);
            for b in 0..N {
                g[b] += step[b];
            }
        }
        tenths(&g)
    }
}

fn main() {
    for file in ["design.rs", "fixed.rs", "fmath.rs", "points.rs"] {
        println!("cargo:rerun-if-changed=src/{file}");
    }
    let mut out = String::new();

    out.push_str("/// log2(1 + i/128) in Q30, i = 0..=128.\n");
    out.push_str("pub(crate) static LOG2: [u32; 129] = [");
    for i in 0..=128 {
        let v = (1.0 + f64::from(i) / 128.0).log2() * f64::from(1u32 << 30);
        write!(out, "{},", v.round() as u64).unwrap();
    }
    out.push_str("];\n");

    let fitter = Fitter::new();
    let target = |f: &dyn Fn(f64) -> f64| -> [f64; GRID_LEN] {
        core::array::from_fn(|i| f(grid_freq(i).min(TREBLE_HOLD)))
    };

    out.push_str("/// The built-in presets' band gains, tenths of a dB.\n");
    writeln!(
        out,
        "pub(crate) static PRESET_GAINS: [[i8; 31]; {}] = [",
        points::POINTS.len()
    )
    .unwrap();
    for (name, p) in points::NAMES.iter().zip(points::POINTS) {
        let gains = fitter.fit(&target(&|hz| points::interpolate(p, hz)));
        let realised = fitter.realised(&gains);
        let peak = realised.iter().fold(0f64, |m, v| m.max(v.abs()));
        assert!(peak <= 12.0, "{name} realises {peak} dB");
        write!(out, "    [").unwrap();
        for g in gains {
            let g = i8::try_from(g).expect("a preset gain within 12.7 dB");
            write!(out, "{g},").unwrap();
        }
        writeln!(out, "], // {name}").unwrap();
    }
    out.push_str("];\n");

    out.push_str("/// Each tone control's band gains for +1 dB, Q12.\n");
    out.push_str("pub(crate) static TONE: [[i16; 31]; 5] = [\n");
    for s in 0..points::TONE_CENTRES.len() {
        // Fitted at 6 dB, where the design is as linear as at 1, and
        // scaled down: the rounding to tenths stays out of it.
        let t = target(&|hz| 6.0 * points::tone_weight(s, hz));
        let g = fitter.solve(&t);
        write!(out, "    [").unwrap();
        for v in g {
            write!(out, "{},", (v / 6.0 * 4096.0).round() as i16).unwrap();
        }
        writeln!(out, "], // {}", points::TONE_NAMES[s]).unwrap();
    }
    out.push_str("];\n");

    let path = PathBuf::from(env::var("OUT_DIR").unwrap()).join("tables.rs");
    fs::write(path, out).expect("write tables.rs");
}
