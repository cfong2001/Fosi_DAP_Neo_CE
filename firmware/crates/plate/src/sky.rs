//! The sky and the sea under it. The sky is blue, paler to the horizon, with flat clouds that drift.
//!
//! The clouds are squares on a level sheet over the eye. Along a row of the
//! screen the way over that sheet is straight, so a pixel costs two sums and
//! a look at one bit.

use crate::plate::{DITHER, Eye, Shine};
use crate::{FOCAL, Rgb, STRIP, WIDTH, cos, hash, mix, pack, sin};

/// Straight up, and what the clouds are lit with.
const BLUE: Rgb = [22, 74, 168];
const WHITE: Rgb = [232, 240, 250];
const SEA: Rgb = [20, 76, 134];
/// Squares from the eye up to the clouds.
const HIGH: i32 = 9;
/// Rows over the horizon where the clouds begin to show.
const LOW: i32 = 7;

/// A bit for each square of the sheet, which repeats.
static CLOUDS: [u64; 64] = clouds();

const fn clouds() -> [u64; 64] {
    let mut rows = [0; 64];
    let mut i = 0;
    while i < 64 * 64 {
        let (x, z) = (i % 64, i / 64);
        // Smooth noise of two sizes.
        let sum = noise(x, z, 3) * 3 + noise(x, z, 2) * 2;
        if sum > 5 * 134 {
            rows[z as usize] |= 1 << x;
        }
        i += 1;
    }
    rows
}

/// Noise, 0 to 255, with a value of its own every `1 << shift` squares.
const fn noise(x: u32, z: u32, shift: u32) -> u32 {
    let one = 1 << shift;
    let (u, v) = (x % one, z % one);
    let mut sum = 0;
    let mut i = 0;
    while i < 4 {
        let (right, down) = (i & 1, i >> 1);
        let (a, b) = (
            ((x >> shift) + right) % (64 >> shift),
            ((z >> shift) + down) % (64 >> shift),
        );
        let share = if right == 1 { u } else { one - u } * if down == 1 { v } else { one - v };
        sum += (hash(shift << 16 ^ a << 8 ^ b) & 255) * share;
        i += 1;
    }
    sum >> (2 * shift)
}

#[derive(Clone, Copy, Default)]
struct Row {
    blue: [u16; 4],
    cloud: [u16; 4],
    sea: [u16; 4],
    /// The place on the sheet at the first column, and the way to the next,
    /// 65,536ths of a square.
    at: [i32; 2],
    way: [i32; 2],
}

/// The sky of a strip.
pub struct Sky([Row; STRIP]);

impl Sky {
    /// The land and the sea are lost in the air at `reach`, in rows' measure.
    #[inline(always)]
    pub fn new(eye: &Eye, shine: &Shine, reach: i32, top: i32, end: i32) -> Sky {
        let (air, run) = (shine.air, shine.run);
        let mut rows = [Row::default(); STRIP];
        let (s, c) = (sin(eye.yaw) >> 4, cos(eye.yaw) >> 4);
        for (row, y) in rows.iter_mut().zip(top..end) {
            let up = (eye.horizon - y).max(1);
            let blue = mix(air, BLUE, (up * 2).min(256));
            // They come out of the haze, and one sees through them a little.
            let cloud = mix(blue, WHITE, ((up - LOW) * 6).clamp(0, 200));
            // How far off the sea is in this row, of 256.
            let far = eye.y * 256 / (y - eye.horizon).max(1);
            let far = (far / (reach >> 8).max(1)).min(256);
            let sea = mix(SEA, air, far * far >> 8);
            // A pattern hides the steps between the panel's shades.
            let four = |c: Rgb| {
                core::array::from_fn(|x| {
                    let n = (DITHER[(y & 3) as usize][x] >> 2) as u8;
                    pack(c.map(|v| v.saturating_add(n)))
                })
            };
            let half = WIDTH as i32 / 2;
            let far = |d: i32| d * (HIGH * 16) / up;
            *row = Row {
                blue: four(blue),
                cloud: four(cloud),
                sea: four(sea),
                at: [
                    far(FOCAL * s - half * c) + (eye.x << 3) + (run << 9) as i32,
                    far(FOCAL * c + half * s) + (eye.z << 3),
                ],
                way: [far(c), far(-s)],
            };
        }
        Sky(rows)
    }

    /// The deep sea's pixel at column `x` of the strip's row `i`.
    #[inline(always)]
    pub fn sea(&self, i: usize, x: usize) -> u16 {
        self.0[i].sea[x & 3]
    }

    /// The sky's pixel at column `x` of the strip's row `i`.
    #[inline(always)]
    pub fn at(&self, i: usize, x: usize) -> u16 {
        let row = &self.0[i];
        let [a, b] = [0, 1].map(|k| row.at[k].wrapping_add(row.way[k] * x as i32) >> 16);
        let cloudy = CLOUDS[(b & 63) as usize] >> (a & 63) & 1 != 0;
        if cloudy {
            row.cloud[x & 3]
        } else {
            row.blue[x & 3]
        }
    }
}
