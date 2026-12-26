//! The sky and the sea under it. The sky is blue, paler to the horizon, with
//! flat clouds that drift.
//!
//! The clouds are squares on a level sheet over the eye. Along a row of the
//! screen the way over that sheet is straight, so a pixel costs two sums and
//! a look at one bit.

use crate::plate::{Eye, Shine, Tile};
use crate::sea::{FLAT, Waves};
use crate::{COLS, FOCAL, HEIGHT, Rgb, WIDTH, Wide, cos, hash, sin};

/// Straight up, and what the clouds are lit with.
const BLUE: Rgb = [22, 74, 168];
const WHITE: Rgb = [232, 240, 250];
const SEA: Rgb = [20, 76, 134];
/// Squares from the eye up to the clouds.
const HIGH: i32 = 9;
/// Rows over the horizon where the clouds begin to show.
const LOW: i32 = 7;

/// A bit for each square of the sheet, which repeats.
static CLOUDS: [u32; 64] = clouds();

const fn clouds() -> [u32; 64] {
    let mut rows = [0; 64];
    let mut i = 0;
    while i < 32 * 64 {
        let (x, z) = (i % 32, i / 32);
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
            ((x >> shift) + right) % (32 >> shift),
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
#[repr(C)]
struct Row {
    blue: [u16; 4],
    cloud: [u16; 4],
    /// The place on the sheet at the first column, and the way to the next,
    /// 65,536ths of a square.
    at: [i32; 2],
    way: [i32; 2],
}

/// The sky of a frame, by its rows.
#[repr(C)]
pub(crate) struct Sky {
    rows: [Row; ROWS],
    /// How many of them have clouds.
    high: usize,
    /// What the rest was made from.
    key: [i32; 4],
    /// Under those the air, by the rows' and the columns' place in fours.
    air: [[u16; 4]; 4],
    /// The deep sea's colours for two rows each, by how light a place is: from
    /// a trough to what glitters. The fourth is the water at rest.
    pub(crate) sea: [[u16; 8]; HEIGHT as usize / 2],
    /// How far off the sea is in each row, 16ths of the rows' measure.
    pub(crate) far: [u16; HEIGHT as usize],
    pub(crate) waves: Waves,
    /// How far the two of them that make the sea are shifted, and how much
    /// of 16 there is of the second.
    pub(crate) swell: ([u32; 2], i32),
}

/// The pattern of [`crate::plate::DITHER`], a quarter as strong.
static STEPS: [[u8; 4]; 4] = [[0, 4, 1, 5], [6, 2, 7, 3], [1, 5, 0, 4], [7, 3, 6, 2]];

/// A colour for four columns: a pattern hides the steps between the panel's
/// shades.
#[cfg_attr(all(target_os = "none", not(clippy)), optimize(size))]
#[inline(never)]
fn four(c: Wide, y: usize, to: &mut [u16; 4]) {
    for (to, step) in to.iter_mut().zip(&STEPS[y & 3]) {
        let n = u32::from(*step);
        // No part comes near its most: the brightest is the clouds' 250.
        let c = Wide {
            rb: c.rb + (n << 16 | n),
            g: c.g + n,
        };
        *to = c.pack();
    }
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
        key: [0; 4],
        air: [[0; 4]; 4],
        sea: [[0; 8]; HEIGHT as usize / 2],
        far: [0; HEIGHT as usize],
        waves: FLAT,
        swell: ([18, 19], 0),
    };

    /// Starts a frame. The land and the sea are lost in the air at `reach`,
    /// in rows' measure.
    #[cfg_attr(all(target_os = "none", not(clippy)), optimize(size))]
    pub(crate) fn turn(&mut self, eye: &Eye, shine: &Shine, reach: i32) {
        let air = Wide::new(shine.air);
        let [deep, white, sea] = [BLUE, WHITE, SEA].map(Wide::new);
        let (s, c) = (sin(eye.yaw) >> 4, cos(eye.yaw) >> 4);
        self.high = (eye.horizon - LOW).clamp(0, ROWS as i32) as usize;
        for (y, row) in self.rows[..self.high].iter_mut().enumerate() {
            let up = eye.horizon - y as i32;
            let blue = air.to(deep, (up * 2).min(256) as u32);
            // They come out of the haze, and one sees through them a little.
            let cloud = blue.to(white, ((up - LOW) * 6).clamp(0, 200) as u32);
            let half = WIDTH as i32 / 2;
            let far = |d: i32| d * (HIGH * 16) / up;
            four(blue, y, &mut row.blue);
            four(cloud, y, &mut row.cloud);
            row.at = [
                far(FOCAL * s - half * c) + (eye.x << 3) + (shine.run << 9) as i32,
                far(FOCAL * c + half * s) + (eye.z << 3),
            ];
            row.way = [far(c), far(-s)];
        }
        // By its height, so that a wave is some pixels long from anywhere.
        let high = ((eye.y >> 6) as u32).max(850);
        let whole = (high / 850).ilog2();
        let part = ((high >> whole) * 16 / 850) as i32 - 16;
        self.swell = if whole.is_multiple_of(2) {
            ([18 + whole, 19 + whole], part)
        } else {
            ([19 + whole, 18 + whole], 16 - part)
        };
        // The air and the sea stay as they are while the eye does.
        let key = [eye.y, eye.horizon, reach, (air.rb << 8 ^ air.g) as i32];
        if self.key == key {
            return;
        }
        self.key = key;
        for (y, to) in self.air.iter_mut().enumerate() {
            four(air.to(deep, 2), y, to);
        }
        let all = (reach >> 8).max(1);
        let far = |y: usize| eye.y * 256 / (y as i32 - eye.horizon).max(1);
        for (y, to) in self.far.iter_mut().enumerate() {
            *to = (far(y) >> 4).min(0xFFFF) as u16;
        }
        for (y, to) in self.sea.iter_mut().enumerate() {
            // How far off the sea is in these rows, of 256, and how much of
            // its waves one sees from there.
            let far = (far(2 * y + 1) / all).min(256);
            let near = (256 - far) as u32;
            let sea = sea.to(air, ((far * far) >> 8) as u32);
            let (dark, light) = (Wide::new([4, 34, 76]), Wide::new([150, 200, 230]));
            *to = [
                (dark, 104),
                (dark, 66),
                (dark, 30),
                (sea, 0),
                (light, 26),
                (light, 54),
                (light, 88),
                (white, 150),
            ]
            .map(|(to, t)| sea.to(to, (t * near) >> 8).pack());
        }
    }

    /// The wind over the sea as far off as `far`: `d` is where that is for
    /// each step of it, from `from`.
    #[inline(never)]
    pub(crate) fn gust(&self, far: u32, d: [u32; 2], from: [u32; 2]) -> i32 {
        let [u, v] = [0, 1].map(|i| (d[i].wrapping_mul(far).wrapping_add(from[i]) >> 12) as i32);
        let (u, v) = ((u >> 2) + (v >> 3), (v >> 2) - (u >> 3));
        let (fu, fv) = (u & 255, v & 255);
        let at = |x: i32, z: i32| i32::from(self.waves[z as usize & 31][x as usize & 31]);
        let row = |z| at(u >> 8, z) * (256 - fu) + at((u >> 8) + 1, z) * fu;
        (row(v >> 8) * (256 - fv) + row((v >> 8) + 1) * fv) >> 6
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
                |a: i32, b: i32| CLOUDS[(b >> 16 & 63) as usize] >> (a >> 16 & 31) & 1 != 0;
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
