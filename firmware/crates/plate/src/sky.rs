//! The sky and the sea under it. The sky is blue, paler to the horizon, with flat clouds that drift.
//!
//! The clouds are squares on a level sheet over the eye. Along a row of the
//! screen the way over that sheet is straight, so a pixel costs two sums and
//! a look at one bit.

use crate::plate::{DITHER, Eye, Shine, Tile};
use crate::{COLS, FOCAL, HEIGHT, Rgb, WIDTH, cos, hash, mix, pack, sin};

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

/// The most rows with clouds: the horizon is never lower than this.
const ROWS: usize = 96;

#[derive(Clone, Copy)]
struct Row {
    blue: [u16; 4],
    cloud: [u16; 4],
    /// The place on the sheet at the first column, and the way to the next,
    /// 65,536ths of a square.
    at: [i32; 2],
    way: [i32; 2],
}

/// The sky of a frame, by its rows.
pub(crate) struct Sky {
    rows: [Row; ROWS],
    /// How many of them have clouds.
    high: usize,
    /// Under those the air, by the rows' and the columns' place in fours.
    air: [[u16; 4]; 4],
    /// The deep sea's colours.
    pub(crate) sea: [[u16; 4]; HEIGHT as usize],
}

/// A pattern hides the steps between the panel's shades.
#[inline(always)]
fn four(c: Rgb, y: usize) -> [u16; 4] {
    core::array::from_fn(|x| {
        let n = (DITHER[y & 3][x] >> 2) as u8;
        pack(c.map(|v| v.saturating_add(n)))
    })
}

impl Sky {
    pub(crate) const EMPTY: Sky = Sky {
        rows: [Row {
            blue: [0; 4],
            cloud: [0; 4],
            at: [0; 2],
            way: [0; 2],
        }; ROWS],
        high: 0,
        air: [[0; 4]; 4],
        sea: [[0; 4]; HEIGHT as usize],
    };

    /// Starts a frame. The land and the sea are lost in the air at `reach`,
    /// in rows' measure.
    pub(crate) fn turn(&mut self, eye: &Eye, shine: &Shine, reach: i32) {
        let (air, run) = (shine.air, shine.run);
        let (s, c) = (sin(eye.yaw) >> 4, cos(eye.yaw) >> 4);
        self.high = (eye.horizon - LOW).clamp(0, ROWS as i32) as usize;
        for (y, row) in self.rows[..self.high].iter_mut().enumerate() {
            let up = eye.horizon - y as i32;
            let blue = mix(air, BLUE, (up * 2).min(256));
            // They come out of the haze, and one sees through them a little.
            let cloud = mix(blue, WHITE, ((up - LOW) * 6).clamp(0, 200));
            let half = WIDTH as i32 / 2;
            let far = |d: i32| d * (HIGH * 16) / up;
            *row = Row {
                blue: four(blue, y),
                cloud: four(cloud, y),
                at: [
                    far(FOCAL * s - half * c) + (eye.x << 3) + (run << 9) as i32,
                    far(FOCAL * c + half * s) + (eye.z << 3),
                ],
                way: [far(c), far(-s)],
            };
        }
        for (y, air) in self.air.iter_mut().enumerate() {
            *air = four(mix(shine.air, BLUE, 2), y);
        }
        let all = (reach >> 8).max(1);
        for (y, sea) in self.sea.iter_mut().enumerate() {
            // How far off the sea is in this row, of 256.
            let far = eye.y * 256 / (y as i32 - eye.horizon).max(1);
            let far = (far / all).min(256);
            *sea = four(mix(SEA, air, far * far >> 8), y);
        }
    }

    /// Fills each column of the tile from `left` on down to its row in
    /// `ends`.
    #[inline(always)]
    pub(crate) fn fill(&self, ends: &[i32; COLS], left: usize, out: &mut Tile) {
        let most = ends.iter().copied().max().unwrap_or(0) as usize;
        let least = ends.iter().copied().min().unwrap_or(0) as usize;
        for (y, to) in out.iter_mut().enumerate().take(most) {
            let Some(row) = self.rows[..self.high].get(y) else {
                part(y, self.air[y & 3], least, ends, to);
                continue;
            };
            let at = |k: usize, x: usize| row.at[k].wrapping_add(row.way[k] * x as i32);
            let cloudy =
                |a: i32, b: i32| CLOUDS[(b >> 16 & 63) as usize] >> (a >> 16 & 63) & 1 != 0;
            let (a, b) = (at(0, left), at(1, left));
            let (c, d) = (at(0, left + COLS - 1), at(1, left + COLS - 1));
            let first = cloudy(a, b);
            // The same square at both ends, or four alike: one colour.
            let near = (c >> 16).abs_diff(a >> 16) <= 1 && (d >> 16).abs_diff(b >> 16) <= 1;
            if near && cloudy(c, d) == first && cloudy(a, d) == first && cloudy(c, b) == first {
                part(y, if first { row.cloud } else { row.blue }, least, ends, to);
                continue;
            }
            let (mut a, mut b) = (a, b);
            for (x, (p, &end)) in to.iter_mut().zip(ends).enumerate() {
                if (y as i32) < end {
                    let c = if cloudy(a, b) { &row.cloud } else { &row.blue };
                    *p = c[x & 3];
                }
                a = a.wrapping_add(row.way[0]);
                b = b.wrapping_add(row.way[1]);
            }
        }
    }
}

/// Row `y` in one pattern, whole while it is over `least`.
#[inline(always)]
fn part(y: usize, c: [u16; 4], least: usize, ends: &[i32; COLS], to: &mut [u16; COLS]) {
    if y < least {
        for four in to.as_chunks_mut::<4>().0 {
            *four = c;
        }
    } else {
        for (x, (p, &end)) in to.iter_mut().zip(ends).enumerate() {
            if (y as i32) < end {
                *p = c[x & 3];
            }
        }
    }
}
