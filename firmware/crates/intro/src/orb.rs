//! Planets: a ball's face from its rows and columns, with land and sea out of
//! the noise, lit from one side.

use super::soft::look;
use super::{COLS, HEIGHT, Tile, blend, pack, root, spread};

#[derive(Clone, Copy)]
pub(crate) struct Orb {
    /// 16ths of a pixel, as its size is.
    pub(crate) at: [i32; 2],
    pub(crate) r: i32,
    kind: usize,
    /// How far it has turned, 256ths of a place of the noise.
    turn: i32,
    /// How much of 256 of its light it has.
    dawn: i32,
}

/// The colours from the deep up to the peaks, for each kind.
static COLOURS: [[u16; 16]; 5] = [
    [
        0x0A2F, 0x0A50, 0x0A71, 0x0A92, 0x12B3, 0x1AF5, 0x2B96, 0x4BC8, 0x4BC7, 0x4386, 0x3B65,
        0x4B86, 0x6C08, 0x8C4C, 0xBDB5, 0xF7DF,
    ],
    [
        0x6a49, 0x6a49, 0x728a, 0x7acb, 0x830c, 0x830c, 0x8b4d, 0x938d, 0x938d, 0x9bce, 0xa40f,
        0xa40f, 0xac50, 0xb491, 0xbcd2, 0xc513,
    ],
    [
        0x8a03, 0x9224, 0x9a45, 0xa286, 0xaaa6, 0xb2c7, 0xbb08, 0xbb29, 0xc34a, 0xc36a, 0xcb8b,
        0xcbac, 0xd3ed, 0xdc2e, 0xe490, 0xf5b5,
    ],
    [
        0x8b2b, 0x934b, 0x9b8c, 0xa3cd, 0xb42e, 0xbc6f, 0xccd0, 0xd532, 0xdd73, 0xddb4, 0xe5f6,
        0xe637, 0xee78, 0xeeb9, 0xf6fa, 0xff3b,
    ],
    [
        0x2b54, 0x2b75, 0x3395, 0x3bb6, 0x43d6, 0x4bf7, 0x5438, 0x5c58, 0x6479, 0x6c99, 0x74ba,
        0x7cda, 0x84fb, 0x8d1b, 0x9d5c, 0xadbd,
    ],
];

/// A place on its face: where in the noise, how light it is and how much of
/// its air one looks through, 65,536ths of a step.
#[derive(Clone, Copy)]
struct Place {
    u: i32,
    v: i32,
    light: i32,
    rim: i32,
}

/// How high the ground is there.
#[inline(never)]
fn high_at(u: i32, v: i32) -> i32 {
    let (u, v) = (u >> 8, v >> 8);
    look(u, v) * 3 + look(u * 5 + v, v * 5 - u)
}

impl Orb {
    pub(crate) const NONE: Orb = Orb {
        at: [0; 2],
        r: 0,
        kind: 0,
        turn: 0,
        dawn: 0,
    };

    pub(crate) const fn new(at: [i32; 2], r: i32, kind: usize, time: i32, dawn: i32) -> Orb {
        Orb {
            at,
            r,
            kind,
            turn: time / 5 + kind as i32 * 3_000,
            dawn,
        }
    }

    /// Whether it hides the whole of the tile from `left` on.
    pub(crate) fn fills(&self, left: i32) -> bool {
        let far = |v: i32, at: i32, end: i32| (v - at).abs().max((v + end - at).abs());
        let dx = far(left, self.at[0], COLS as i32 * 16);
        let dy = far(0, self.at[1], HEIGHT as i32 * 16);
        let r = self.r - 32;
        r > dx && dx * dx + dy * dy < r * r
    }

    /// The place `dx` and `dy` from its middle, 4,096ths of its size.
    #[inline(never)]
    fn place(&self, dx: i32, dy: i32) -> Place {
        let far = ((dx * dx + dy * dy) >> 12).min(4_096);
        let two = (far * far) >> 12;
        let four = (two * two) >> 12;
        // The face turns away to its edge: as far as an angle goes on, and
        // how much of it still looks here.
        let wide = 4_096 + ((far * 700) >> 12) + ((two * 1_640) >> 12);
        let here = 4_096 - far / 2 - two / 10 - (four * 2 / 5);
        let (u, v) = ((dx * wide) >> 12, (dy * wide) >> 12);
        let (across, up) = if self.kind == 3 { (1, 5) } else { (5, 5) };
        let light = -(dx * 11 + dy * 8 - here * 7) * 3;
        Place {
            u: (((u * across) >> 3) + self.turn) << 8,
            v: ((v * up) >> 3) << 8,
            light: ((light.clamp(4_000, 65_000)) * self.dawn) >> 2,
            rim: (four * light.clamp(8_000, 40_000)) >> 4,
        }
    }

    #[inline(never)]
    pub(crate) fn draw(&self, left: i32, out: &mut Tile) {
        let r = self.r;
        let one = (4_096 << 10) / r;
        let scale = |d: i32| (d * one) >> 10;
        // So many rows run on from place to place.
        let hop = if r > 60 * 16 {
            8
        } else if r > 14 * 16 {
            4
        } else {
            2
        };
        // From close by its ground is as even: worked out every few rows.
        let every = if r > 125 * 16 {
            4
        } else if r > 60 * 16 {
            2
        } else {
            1
        };
        let colours = &COLOURS[self.kind];
        let air = spread(if self.kind == 0 { 0x8E1F } else { 0xFFFF });
        // It runs down each column.
        #[allow(clippy::needless_range_loop)]
        for x in 0..COLS {
            let dx = left + x as i32 * 16 + 8 - self.at[0];
            let half = |dx: i32| {
                let left = r * r - dx * dx;
                if left > 0 { root(left) } else { 0 }
            };
            // How high it is at this column's two sides: its edge runs over
            // the rows between.
            let (a, b) = (half(dx - 8), half(dx + 8));
            let (low, high) = (a.min(b), a.max(b).max(half(dx)));
            if high == 0 {
                continue;
            }
            let wide = (high - low).max(16);
            let top = (self.at[1] - high) >> 4;
            let end = ((self.at[1] + high + 15) >> 4).min(HEIGHT as i32);
            let across = scale(dx);
            let place = |y: i32| self.place(across, scale(y * 16 + 8 - self.at[1]));
            let mut y = top.max(0);
            if y >= end {
                continue;
            }
            // Falling, two columns are as one inside its edge.
            let inner = if r > 100 * 16 && x & 1 != 0 {
                low >> 4
            } else {
                0
            };
            let (first, last) = ((self.at[1] >> 4) - inner, (self.at[1] >> 4) + inner);
            let mut from = place(y);
            let mut then = if every > 1 {
                high_at(from.u, from.v)
            } else {
                0
            };
            let mut ground = then;
            while y < end {
                if (first..last).contains(&y) {
                    let last = last.min(end);
                    for row in &mut out[y as usize..last as usize] {
                        row[x] = row[x - 1];
                    }
                    y = last;
                    from = place(y);
                    then = high_at(from.u, from.v);
                    continue;
                }
                let to = place(y + hop);
                let by = |a: i32, b: i32| (b - a) / hop;
                let more = Place {
                    u: by(from.u, to.u),
                    v: by(from.v, to.v),
                    light: by(from.light, to.light),
                    rim: by(from.rim, to.rim),
                };
                let mut rise = 0;
                for (i, y) in (y..(y + hop).min(end)).enumerate() {
                    if i & (every - 1) == 0 {
                        if every == 1 {
                            ground = high_at(from.u, from.v);
                        } else {
                            let n = every as i32;
                            let next = high_at(from.u + more.u * n, from.v + more.v * n);
                            (ground, rise) = (then, (next - then) / n);
                            then = next;
                        }
                    }
                    let c = spread(colours[((ground - 270) >> 5).clamp(0, 15) as usize]);
                    ground += rise;
                    let c = (c * (from.light >> 17).clamp(0, 32) as u32) >> 5 & super::SPREAD;
                    let c = blend(air, c, (from.rim >> 20).clamp(0, 24) as u32);
                    let p = &mut out[y as usize][x];
                    // How far inside its edge the row is.
                    let inside = high - (y * 16 + 8 - self.at[1]).abs();
                    *p = pack(if inside < wide {
                        blend(c, spread(*p), (inside * 32 / wide).clamp(0, 32) as u32)
                    } else {
                        c
                    });
                    from.u += more.u;
                    from.v += more.v;
                    from.light += more.light;
                    from.rim += more.rim;
                }
                from = to;
                y += hop;
            }
        }
    }
}
