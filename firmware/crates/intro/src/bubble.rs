//! The name in bubbles. Its lines are blown up to tubes of film that bend
//! the light of the gas behind them, have the colours of soap, and shake as
//! the [`flow`](super::flow) in them does.
//!
//! What a tube's surface is like in a place depends on the way to the middle
//! of its line, which [`shape`] works out once for every second pixel. From
//! there on it is a few steps a pixel: the way, between four of those places;
//! the slope, which is the way itself; and what one sees there.

use super::flow::Flow;
use super::name::STROKES;
use super::soft::look;
use super::{COLS, HEIGHT, MID, SPREAD, Tile, blend, cos, root, spread};

/// The places, two pixels from one to the next.
pub(crate) const WIDE: usize = 120;
pub(crate) const TALL: usize = 88;
/// The way from the middle of the nearest line, 64 where its bubble ends, and
/// how long it is: midway between two lines the ways alone would be none.
pub(crate) type Shape = [[[i8; 3]; WIDE]; TALL];

/// Every line that is near has a say in a place's way, by the sixth power of
/// how near it is: where two meet, one runs into the other, as films do.
#[inline(never)]
pub(crate) fn shape(to: &mut Shape) {
    for (y, row) in to.iter_mut().enumerate() {
        for (x, to) in row.iter_mut().enumerate() {
            let px = (x as i32 - WIDE as i32 / 2) * 32 + 16;
            let py = (y as i32 - TALL as i32 / 2) * 32 + 16;
            let (mut sum, mut all, mut least) = ([0_i64; 2], 0_i64, i32::MAX);
            for s in &STROKES {
                let ([a, b, c, d], thick) = (s.ends.map(i32::from), i32::from(s.thick));
                let out =
                    |v: i32, a: i32, b: i32| v < a.min(b) - 2 * thick || v > a.max(b) + 2 * thick;
                if out(px, a, c) || out(py, b, d) {
                    continue;
                }
                let (dx, dy) = (c - a, d - b);
                let long = (dx * dx + dy * dy).max(1);
                let on = ((px - a) * dx + (py - b) * dy).clamp(0, long);
                let t = (on << 9) / long;
                let way = [px - a - ((dx * t) >> 9), py - b - ((dy * t) >> 9)];
                let way = way.map(|v| v * 64 / thick);
                let far = way[0] * way[0] + way[1] * way[1];
                least = least.min(far);
                let near = i64::from((1 << 20) / (far + 16));
                let near = (near * near * near) >> 12;
                sum[0] += near * i64::from(way[0]);
                sum[1] += near * i64::from(way[1]);
                all += near;
            }
            *to = [0, 127, 127];
            if all == 0 {
                continue;
            }
            // As words: the player divides those itself.
            let by = (42 - all.leading_zeros().min(42)) as i32;
            let way = sum.map(|v| (v >> by) as i32 / (all >> by) as i32);
            let own = root(way[0] * way[0] + way[1] * way[1]).max(1);
            let least = root(least);
            // Lines on two sides cancel out: it is as far from both.
            let far = own.max(least * 7 / 5 - own).min(127);
            *to = [way[0] * far / own, way[1] * far / own, far].map(|v| v as i8);
        }
    }
    for y in 1..TALL - 1 {
        for x in 1..WIDE - 1 {
            let round = [to[y][x - 1], to[y][x + 1], to[y - 1][x], to[y + 1][x]];
            if to[y][x][2] < 100 && round.iter().all(|v| v[2] < 100) {
                to[y][x] = [0, 1, 2].map(|k| {
                    let sum: i32 = round.iter().map(|v| i32::from(v[k])).sum();
                    ((sum + 4 * i32::from(to[y][x][k]) + 4) >> 3) as i8
                });
            }
        }
    }
}

/// The name at a moment.
#[derive(Clone, Copy)]
pub(crate) struct Bubble {
    /// How much of 32 there is of it; 0 for none.
    pub(crate) strong: u32,
    /// One over how far it is blown up, 256ths.
    pub(crate) thin: i32,
    /// Places to a pixel, 256ths.
    pub(crate) step: i32,
    /// How far its film has run, and how much it shakes, of 16.
    pub(crate) time: i32,
    pub(crate) shakes: i32,
}

/// The film's colours: light of each wavelength, a little more of it each
/// time the film is a wave thicker, and all of them in step at first.
static FILM: [u32; 64] = {
    let mut to = [0; 64];
    let mut i = 0;
    while i < 64 {
        let a = i as i32 * 0x400;
        let r = 17 + ((cos(a) * 14) >> 12);
        let g = 30 + ((cos(a + 0x5000) * 29) >> 12);
        let b = 20 + ((cos(a + 0xB000) * 11) >> 12);
        to[i] = (g as u32) << 21 | (r as u32) << 11 | b as u32;
        i += 1;
    }
    to
};

/// How much of 256 a surface faces the eye, by 64ths of the square of its
/// slope.
static FACES: [u8; 64] = {
    let mut to = [0; 64];
    let mut i = 0;
    while i < 64 {
        to[i] = root(((64 - i as i32) << 10) - 1) as u8;
        i += 1;
    }
    to
};

/// The gas as it is through the film: from the dark, over its own colours to
/// the light.
static GAS: [u32; 32] = {
    let mut to = [0; 32];
    let mut i = 0;
    while i < 32 {
        let v = i as i32;
        let r = if v < 12 {
            3 + v / 3
        } else {
            7 + (v - 12) * 6 / 5
        };
        let g = if v < 16 { 3 + v / 2 } else { 11 + (v - 16) * 3 };
        let b = if v < 10 {
            9 + v * 2
        } else {
            29 + (v - 10) / 10
        };
        to[i] = (g as u32) << 21 | (min(r, 31) as u32) << 11 | min(b, 31) as u32;
        i += 1;
    }
    to
};

const fn min(a: i32, b: i32) -> i32 {
    if a < b { a } else { b }
}

/// The ways are kept in one word, with so much added to each.
const LIFT: i32 = 512;
/// How far from its line a bubble can be, 8ths.
const NEAR: u32 = 72 * 8;

impl Bubble {
    pub(crate) const NONE: Bubble = Bubble {
        strong: 0,
        thin: 0,
        step: 0,
        time: 0,
        shakes: 0,
    };

    /// How much of 127 of the light round it there is at a pixel.
    #[inline(always)]
    pub(crate) fn glow(&self, shape: &Shape, x: i32, y: i32) -> i32 {
        let at = |v: i32, mid: i32, half: usize| (((v - mid) * self.step) >> 8) + half as i32;
        let [x, y] = [at(x, MID[0], WIDE / 2), at(y, MID[1], TALL / 2)];
        let Some(&[_, _, far]) = shape.get(y as usize).and_then(|r| r.get(x as usize)) else {
            return 0;
        };
        127 - i32::from(far)
    }

    #[inline(never)]
    pub(crate) fn draw(&self, shape: &Shape, flow: &Flow, left: usize, out: &mut Tile) {
        // Where the tile's first column is, 256ths of a place.
        let at = |v: usize, mid: i32, half: usize| {
            ((2 * v as i32 + 1 - 2 * mid) * self.step / 2) + (half as i32 * 256) - 128
        };
        let across = at(left, MID[0], WIDE / 2);
        let first = across >> 8;
        for y in 0..HEIGHT {
            let down = at(y, MID[1], TALL / 2);
            let (row, part) = (down >> 8, (down >> 5 & 7) as u32);
            if row < 0 || row >= TALL as i32 - 1 {
                continue;
            }
            // The places of this row between the two they are kept in.
            let (above, below) = (&shape[row as usize], &shape[row as usize + 1]);
            let stir = &flow[(row + (self.time >> 6)) as usize & 31];
            let mut fars = [127 * 8; 8];
            let ways: [u32; 8] = core::array::from_fn(|n| {
                let i = first + n as i32;
                let Some((a, b)) = above.get(i as usize).zip(below.get(i as usize)) else {
                    return (LIFT as u32) << 19 | ((LIFT + 127) as u32) << 3;
                };
                let s = &stir[(i - (self.time >> 5)) as usize & 31];
                let part = part as i32;
                let between = |k: usize| i32::from(a[k]) * (8 - part) + i32::from(b[k]) * part;
                fars[n] = between(2) as u32;
                let [x, y] = [0, 1].map(|k| between(k) + ((i32::from(s[k]) * self.shakes) >> 5));
                ((x + 8 * LIFT) as u32) << 16 | (y + 8 * LIFT) as u32
            });
            if fars.iter().all(|&f| f > NEAR) {
                continue;
            }
            for x in 0..COLS {
                let u = across - (first << 8) + x as i32 * self.step;
                let (i, part) = ((u >> 8) as usize, (u >> 5 & 7) as u32);
                if fars[i & 7] * (8 - part) + fars[(i + 1) & 7] * part > 8 * NEAR {
                    continue;
                }
                let way = ways[i & 7] * (8 - part) + ways[(i + 1) & 7] * part;
                // 4,096 is where the bubble ends.
                let one = |v: u32| ((v as i32 - 64 * LIFT) * self.thin) >> 8;
                let (nx, ny) = (one(way >> 16), one(way & 0xFFFF));
                if nx.abs().max(ny.abs()) >= 4_096 {
                    continue;
                }
                let far = (nx * nx + ny * ny) >> 12;
                if far >= 4_096 {
                    continue;
                }
                let faces = i32::from(FACES[(far >> 6) as usize]);
                // The gas behind it, bent as a drop bends it.
                let px = (left + x) as i32;
                let gas = look(
                    px * 14 + ((nx * 30) >> 8) + self.time,
                    y as i32 * 14 + ((ny * 30) >> 8) - self.time / 2,
                );
                let gas = GAS[((gas - 62).max(0) as usize >> 2).min(31)];
                // The film, thinner at the top, has more to say where one
                // looks along it.
                let thick = (far >> 5) + ((ny - nx / 2) >> 7) + (y as i32 >> 1) - (self.time >> 3);
                let film = FILM[thick as usize & 63];
                let c = blend(film, gas, (9 + ((far * 20) >> 12)) as u32);
                // A lamp over one's left shoulder, and its light off the far
                // wall.
                let lit = ((faces * 150) >> 8) - ((nx * 135 + ny * 158) >> 12);
                let c = if lit > 214 {
                    blend(SPREAD, c, ((lit - 214) * 5 / 4).min(30) as u32)
                } else if lit < -88 {
                    blend(spread(0xBFFF), c, ((-88 - lit) / 6).min(14) as u32)
                } else {
                    c
                };
                // Its edge, over a pixel.
                let edge = ((((4_096 - far) >> 5) as u32).min(32) * self.strong) >> 5;
                let p = &mut out[y][x];
                *p = super::pack(blend(c, spread(*p), edge));
            }
        }
    }
}
