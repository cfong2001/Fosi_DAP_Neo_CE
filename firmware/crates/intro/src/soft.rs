//! What has no edges: the nebula, the sun's light, the air round a planet
//! and the clouds in it. It is worked out every four pixels, and runs on
//! between those places in 16ths of its own steps.

use super::flow::Flow;
use super::{COLS, HEIGHT, MID, Room, SPREAD, Shot, Tile, WIDTH, blend, hash, pack, root, spread};

/// The city's air from high up: `neo_city::town`.
pub(crate) const AIR: u16 = 0x7D5A;

/// Smooth noise, 0 to 255, that goes on without a seam.
type Noise = [[u8; 64]; 32];
static NOISE: Noise = noise();

const fn noise() -> Noise {
    /// Rounded, so that the squares it comes from do not show.
    const fn round(v: usize, one: usize) -> usize {
        (v * v * (3 * one - 2 * v)) / (one * one)
    }
    const fn at(shift: usize, x: usize, y: usize) -> usize {
        let (a, b) = (x % (64 >> shift), y % (32 >> shift));
        (hash((shift << 16 | a << 8 | b) as u32) & 255) as usize
    }
    let mut to = [[0; 64]; 32];
    let mut i = 0;
    while i < 64 * 32 {
        let (x, y) = (i % 64, i / 64);
        let (mut sum, mut shift) = (0, 3);
        while shift > 0 {
            let one = 1 << shift;
            let (a, b) = (x >> shift, y >> shift);
            let (u, v) = (round(x % one, one), round(y % one, one));
            let top = at(shift, a, b) * (one - u) + at(shift, a + 1, b) * u;
            let low = at(shift, a, b + 1) * (one - u) + at(shift, a + 1, b + 1) * u;
            // Each is half as fine as the next, and has more of it.
            let share = [0, 2, 3, 5][shift];
            sum += ((top * (one - v) + low * v) * share) >> (2 * shift);
            shift -= 1;
        }
        to[y][x] = (sum / 10) as u8;
        i += 1;
    }
    to
}

/// The noise at `u` and `v`, 256ths of its places.
#[inline(always)]
pub(crate) fn look(u: i32, v: i32) -> i32 {
    let (x, y) = ((u >> 8) as usize, (v >> 8) as usize);
    let (fu, fv) = (u & 255, v & 255);
    let (a, b) = (&NOISE[y & 31], &NOISE[y.wrapping_add(1) & 31]);
    let [x, z] = [x & 63, x.wrapping_add(1) & 63];
    let two = |r: &[u8; 64]| {
        let (a, b) = (i32::from(r[x]), i32::from(r[z]));
        (a << 8) + (b - a) * fu
    };
    let (a, b) = (two(a), two(b));
    ((a << 8) + (b - a) * fv) >> 16
}

/// Light round a place.
#[derive(Clone, Copy)]
pub(crate) struct Glow {
    /// 16ths of a pixel.
    at: [i32; 2],
    r: i32,
    /// How much of 256 there is of it; 0 for none.
    strong: i32,
    air: bool,
}

impl Glow {
    pub(crate) const NONE: Glow = Glow {
        at: [0; 2],
        r: 0,
        strong: 0,
        air: false,
    };

    pub(crate) const fn sun(at: [i32; 2], r: i32, strong: i32) -> Glow {
        Glow {
            at,
            r: if r < 16 { 1 } else { r >> 4 },
            strong,
            air: false,
        }
    }

    pub(crate) const fn air(at: [i32; 2], r: i32, strong: i32) -> Glow {
        Glow {
            at,
            r: r >> 4,
            strong,
            air: true,
        }
    }

    /// Adds its light at a place: red, green and blue, of 1,023.
    #[cfg_attr(all(target_os = "none", not(clippy)), optimize(size))]
    #[inline(never)]
    fn light(&self, x: i32, y: i32, to: &mut [i32; 3]) {
        let (dx, dy) = (x - (self.at[0] >> 4), y - (self.at[1] >> 4));
        if dx.abs().max(dy.abs()) > 700 {
            return;
        }
        let far = dx * dx + dy * dy;
        let (v, c) = if self.air {
            let wide = self.r / 5 + 3;
            let (r, end) = (self.r, self.r + wide);
            if far >= end * end || far < (r - wide) * (r - wide) {
                return;
            }
            let left = (wide - (root(far) - r).abs()) * 256 / wide;
            // More of it on the side of the sun.
            let side = (256 - (dx + dy) * 140 / end).clamp(40, 400);
            ((((left * left) >> 8) * side) >> 8, [90, 200, 420])
        } else {
            let r = self.r * self.r;
            ((r * 256 / (far + r / 4 + 1)).min(1_300), [1_000, 820, 600])
        };
        for (to, c) in to.iter_mut().zip(c) {
            *to += (((v * c) >> 8) * self.strong) >> 8;
        }
    }
}

/// The steps between the panel's shades, for each part.
const fn steps() -> [[u32; 4]; 4] {
    let of = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
    let mut to = [[0; 4]; 4];
    let mut i = 0;
    while i < 16 {
        let v: u32 = of[i / 4][i % 4];
        to[i / 4][i % 4] = v << 22 | v << 12 | v << 1;
        i += 1;
    }
    to
}
static STEPS: [[u32; 4]; 4] = steps();

/// The places on a tile's right side, which are the next one's left.
pub(crate) type Edge = [u32; HEIGHT / 4 + 1];
/// A place that was not worked out, as its tile was hidden. No colour is this.
pub(crate) const UNKNOWN: u32 = u32::MAX;

/// The gas at every place of the screen, while there is room for it.
pub(crate) type Gas = [[u32; WIDTH / 4 + 1]; HEIGHT / 4 + 1];

/// Runs `corner` every four pixels and `each` for every row of four between:
/// for its row, its four, its first value and what each has more than the one
/// before. Values are whole 16ths. They may have a part in every bit, so a
/// difference is of the fourths, not a fourth of the difference.
#[inline(always)]
fn over(
    left: usize,
    edge: &mut Edge,
    mut corner: impl FnMut(i32, i32) -> u32,
    mut each: impl FnMut(usize, usize, u32, u32),
) {
    let mut row = |y: usize| -> [u32; COLS / 4 + 1] {
        let edge = &mut edge[y / 4];
        let to = core::array::from_fn(|i| {
            if i == 0 && left > 0 && *edge != UNKNOWN {
                *edge
            } else {
                corner((left + 4 * i) as i32, y as i32)
            }
        });
        *edge = to[COLS / 4];
        to
    };
    let mut above = row(0);
    for y in (0..HEIGHT).step_by(4) {
        let below = row(y + 4);
        for i in 0..COLS / 4 {
            let (mut a, mut b) = (above[i], above[i + 1]);
            // A fourth of a fourth is whole as well.
            let by = |to: u32, from: u32| (to >> 2).wrapping_sub(from >> 2);
            let (da, db) = (by(below[i], a), by(below[i + 1], b));
            for y in y..y + 4 {
                each(y, i, a, by(b, a));
                a = a.wrapping_add(da);
                b = b.wrapping_add(db);
            }
        }
        above = below;
    }
}

/// Colours of the nebula's layers, of 1,023 where it is thick.
const HUES: [[i32; 3]; 4] = [
    [420, 90, 620],
    [30, 300, 520],
    [640, 150, 330],
    [90, 170, 700],
];

/// How much of 256 of the clouds is not yet gone.
const fn left_of(air: i32) -> i32 {
    if air < 256 { 256 } else { 512 - air }
}

/// How thick the gas is there.
#[inline(never)]
fn thick([u, v]: [i32; 2], at: [i32; 2]) -> i32 {
    let big = look(u + at[0], v + at[1]);
    big + look(u * 3 - v + at[1], v * 3 + u - at[0]) / 2 - 172
}

/// A layer of the nebula.
#[derive(Clone, Copy)]
pub(crate) struct Layer {
    /// Where in the noise it is, and how much of it a pixel is.
    at: [i32; 2],
    scale: i32,
    /// How much of 256 one sees of it, and its colour.
    share: i32,
    hue: usize,
}

impl Layer {
    pub(crate) const NONE: Layer = Layer {
        at: [0; 2],
        scale: 0,
        share: 0,
        hue: 0,
    };

    /// The two there are after so much of the way, in a space so `wide`.
    pub(crate) fn two(travel: i32, wide: i32) -> [Layer; 2] {
        let v = (travel + 9_000) * 256 / 1_100;
        let (whole, part) = (v >> 8, v & 255);
        [0, 1].map(|i| {
            let own = hash((whole + i) as u32);
            Layer {
                at: [(own & 0x3FFF) as i32, (own >> 14 & 0x1FFF) as i32],
                scale: ((30 << i) * (512 - part) * 8) / wide.max(400),
                share: if i == 0 { 256 - part } else { part },
                hue: (whole + i) as usize,
            }
        })
    }
}

impl Shot {
    /// The nebula, thick where two waves of the noise meet: layers that come
    /// nearer without an end, each in for the one before.
    #[inline(always)]
    fn nebula(&self, flow: &Flow, x: i32, y: i32, to: &mut [i32; 3]) {
        let (dx, dy) = (x - MID[0], y - MID[1]);
        let far = dx * dx + dy * dy;
        let cloud = ((self.front - far) >> 5).min(self.cloud);
        if cloud <= 0 {
            return;
        }
        // As it bursts it is thicker, and shells of each colour run out.
        let more = (self.cloud - 256).max(0) >> 2;
        let shell = far * 768 / self.front;
        // What stirs it, every four pixels a place of the field.
        let [du, dv] = if self.stirs > 0 {
            let s = flow[(y >> 2) as usize & 31][(x >> 2) as usize & 31];
            s.map(|v| (i32::from(v) * self.stirs) >> 7)
        } else {
            [0; 2]
        };
        for &Layer {
            at,
            scale,
            share,
            hue,
        } in &self.layers
        {
            let thick = thick([dx * scale + du, dy * scale + dv], at) + more;
            if thick <= 0 {
                continue;
            }
            let thick = ((thick * thick / 24 + thick).min(320) * share) >> 8;
            // The gas bends the shells.
            let shell = shell + ((thick * more) >> 5);
            let [c, d] = [0, 1].map(|i| &HUES[(hue + (shell >> 8) as usize + i) & 3]);
            for (to, (c, d)) in to.iter_mut().zip(c.iter().zip(d)) {
                let c = c + (((d - c) * (shell & 255)) >> 8);
                *to += (thick * c) >> 8;
            }
        }
        for to in to {
            *to = (*to * cloud) >> 8;
        }
    }

    #[inline(always)]
    pub(crate) fn soft(&self, room: &mut Room, left: usize, edge: &mut Edge, out: &mut Tile) {
        let Room {
            flow, shape, gas, ..
        } = room;
        let new = |x: i32, y: i32| {
            let mut c = [0; 3];
            if self.cloud > 0 {
                self.nebula(flow, x, y, &mut c);
            }
            if self.bubble.strong > 0 {
                let v = (self.bubble.glow(shape, x, y) * self.bubble.strong as i32) >> 5;
                for (to, by) in c.iter_mut().zip([1, 2, 4]) {
                    *to += v * by;
                }
            }
            for g in self.glows.iter().filter(|g| g.strong > 0) {
                g.light(x, y, &mut c);
            }
            // Space is not quite black, but for the screen it begins as.
            let blue = (44 * self.wide) >> 12;
            let [r, g, b] = [c[0] + 12, c[1] + 14, c[2] + blue].map(|v| (v >> 4).min(61) as u32);
            // With room for 16ths under each, and the panel's shades of them all
            // in one place: five of red's and blue's bits, six of green's.
            (g << 22 | r << 11 | b) << 4
        };
        // It hardly changes from frame to frame: every other place is as it
        // was, those that were new the last time.
        let turn = self.turn;
        let corner = |x: i32, y: i32| {
            if turn == 0 {
                return new(x, y);
            }
            let kept = &mut gas[y as usize / 4][x as usize / 4];
            if turn == 1 || (x / 4 + y / 4) as u32 & 1 == turn & 1 {
                *kept = new(x, y);
            }
            *kept
        };
        over(left, edge, corner, |y, i, mut v, more| {
            for (p, step) in out[y].as_chunks_mut::<4>().0[i]
                .iter_mut()
                .zip(&STEPS[y & 3])
            {
                *p = pack((v + step) >> 5 & SPREAD);
                v = v.wrapping_add(more);
            }
        });
    }

    /// The clouds the eye falls through, until there is air alone.
    #[cfg_attr(all(target_os = "none", not(clippy)), optimize(size))]
    #[inline(never)]
    pub(crate) fn clouds(&self, left: usize, edge: &mut Edge, out: &mut Tile) {
        // They come nearer as one falls.
        let scale = 14 + left_of(self.air) / 6;
        let (air, white) = (spread(AIR), SPREAD);
        let corner = |x: i32, y: i32| {
            let (dx, dy) = (x - MID[0], y - MID[1]);
            let n = (thick([dx * scale, dy * scale], [3_000, 900]) + 172) * 2 / 3;
            // How much of 32 it hides, and how white it is.
            let over = (((self.air * 3 + n * 2 - 330).max(0) * self.air) >> 11).min(32);
            let bright = (((n - 84).clamp(0, 110) * left_of(self.air)) >> 9).min(32);
            ((over as u32) << 16 | bright as u32) << 4
        };
        over(left, edge, corner, |y, i, mut v, more| {
            for p in &mut out[y].as_chunks_mut::<4>().0[i] {
                let (hides, bright) = (v >> 20, v >> 4 & 63);
                *p = pack(blend(blend(white, air, bright), spread(*p), hides));
                v = v.wrapping_add(more);
            }
        });
    }
}
