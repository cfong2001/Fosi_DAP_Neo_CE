//! A song as a land to fly over: along it runs time, a row of ground each
//! quarter of a second, and the louder the song the higher the mountains.
//! The low notes raise the left bank and the high ones the right. Where it
//! is quiet the land sinks and the water stands open. Its colours are the
//! cover's.
//!
//! The land is a height map, walked for each column from the eye outward,
//! so rows come from the bottom of the screen up. A strip leaves off where
//! the one above it goes on, and nothing is worked out twice or kept but
//! 240 places to go on from. So strips are drawn from the last to the first.

use crate::{HEIGHT, Len, Rgb, STRIP, Sky, WIDTH, add, cos, hash, lit, mix, pack, sin};

/// Cells of the land across, and rows of it ahead of the eye.
const ACROSS: usize = 64;
const AHEAD: usize = 128;
/// Milliseconds of the song a row of ground stands for.
pub const ROW_MS: u32 = 250;
/// The horizon's row, and a pixel's part of the view.
const HORIZON: i32 = 128;
const FOCAL: i32 = 200;
/// Heights are 16ths of a cell. The water's:
const WATER: i32 = 26;
/// How far the water's rows may slide to a side.
const EDGE: usize = 24;
/// Steps of the walk outward.
const STEPS: usize = 76;

/// How loud a row of the song is: all of it, its low and its high notes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Loud {
    pub all: u8,
    pub low: u8,
    pub high: u8,
}

pub trait Song {
    /// Row `at` of the song; silence before it and after.
    fn loud(&self, at: i32) -> Loud;
    fn seed(&self) -> u32;
}

/// A cover's colours as a land and its sky.
#[derive(Clone, Copy, Debug)]
pub struct Look {
    pub sky: Sky,
    pub foot: Rgb,
    pub slope: Rgb,
    pub peak: Rgb,
    pub sun: Rgb,
}

impl Look {
    /// From the cover's mean colour, of its upper and its lower half, and
    /// its liveliest.
    pub fn of(upper: Rgb, lower: Rgb, glow: Rgb) -> Look {
        let low = mix(glow, [255, 214, 170], 110);
        let high = mix(mix(upper, glow, 60), [4, 6, 26], 170);
        Look {
            sky: Sky {
                high,
                low,
                haze: low,
                walls: 0,
                windows: 0,
                stars: true,
            },
            foot: mix(mix(lower, glow, 40), [6, 8, 22], 190),
            slope: mix(mix(lower, glow, 110), [40, 30, 60], 70),
            peak: mix(glow, [255, 250, 244], 190),
            sun: mix(glow, [255, 246, 220], 170),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Eye {
    /// From the middle of the valley, 256ths of a cell.
    pub x: Len,
    /// Over the water.
    pub y: Len,
    /// Along the song, 256ths of a row.
    pub z: Len,
    pub yaw: i32,
    /// Rows the horizon leans over the screen's width.
    pub lean: i32,
}

/// Where a column goes on in the next strip up.
#[derive(Clone, Copy, Debug, Default)]
struct Walk {
    /// Rows from here down are drawn, and up to `to` they are known.
    row: i16,
    to: i16,
    step: u8,
    water: bool,
    /// The colour at `row` as red and blue, and green, 8 bits and 8 of
    /// fraction, and its change a row.
    rb: u32,
    g: u32,
    drb: u32,
    dg: u32,
    /// The colour at `to`.
    end: Tint,
}

/// A step of the walk: how far, 256ths of a cell, the pixels of a 256th of
/// a cell there, 65,536ths, and the haze, of 256.
#[derive(Clone, Copy)]
struct Pace {
    far: i32,
    size: i32,
    haze: i32,
}

const PACES: [Pace; STEPS] = {
    let mut all = [Pace {
        far: 0,
        size: 0,
        haze: 0,
    }; STEPS];
    let (mut i, mut far) = (0, 640);
    while i < STEPS {
        let t = far * 256 / (118 * 256);
        all[i] = Pace {
            far,
            size: FOCAL * 65_536 / far,
            haze: if t > 256 { 256 } else { t * t / 256 },
        };
        far += far / 17 + 20;
        i += 1;
    }
    all
};

pub struct Land {
    /// Heights, and the light on each cell, by row of the song.
    ground: [[[u8; 2]; ACROSS]; AHEAD],
    rows: [i32; AHEAD],
    seed: u32,
    walks: [Walk; WIDTH],
    /// The land's top in each column in the last frame, and its colour, for
    /// the water to mirror.
    crest: [(i16, u16); WIDTH + 2 * EDGE],
}

/// The thresholds of a 4 x 4 ordered dither, 16ths of a step.
const D: [[u32; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];

/// A colour as red over blue, 16 bits apart, and green, 8 bits each, so
/// that one product works on two parts.
#[derive(Clone, Copy, Debug, Default)]
struct Tint {
    rb: u32,
    g: u32,
}

impl Tint {
    /// The dither has its room over 247.
    fn of(c: Rgb) -> Tint {
        let c = c.map(|v| u32::from(v.min(247)));
        Tint {
            rb: c[0] << 16 | c[2],
            g: c[1],
        }
    }

    /// `k` of 256 of the light.
    #[inline(always)]
    fn dim(self, k: u32) -> Tint {
        Tint {
            rb: self.rb * k >> 8 & 0x00FF_00FF,
            g: self.g * k >> 8,
        }
    }

    #[inline(always)]
    fn plus(self, o: Tint) -> Tint {
        Tint {
            rb: self.rb + o.rb,
            g: self.g + o.g,
        }
    }

    fn pixel(self) -> u16 {
        (self.rb >> 19 << 11 | self.g >> 2 << 5 | self.rb >> 3 & 31) as u16
    }
}

/// Steps of the land's colour from the water up.
const SHADES: usize = 58;

/// A value that varies smoothly with place, 0 to 255: random at every 4th
/// cell each way, and between them a blend.
fn rough(seed: u32, x: i32, z: i32, size: i32) -> i32 {
    let of = |x: i32, z: i32| (hash(seed ^ (x as u32) << 16 ^ z as u32 & 0xFFFF) & 255) as i32;
    let (cx, cz) = (x.div_euclid(size), z.div_euclid(size));
    let ease = |v: i32| {
        let t = v.rem_euclid(size) * 256 / size;
        (t * t >> 8) * (768 - 2 * t) >> 8
    };
    let (fx, fz) = (ease(x), ease(z));
    let a = of(cx, cz) * (256 - fx) + of(cx + 1, cz) * fx;
    let b = of(cx, cz + 1) * (256 - fx) + of(cx + 1, cz + 1) * fx;
    (a * (256 - fz) + b * fz) >> 16
}

impl Default for Land {
    fn default() -> Self {
        Self::EMPTY
    }
}

impl Land {
    pub const EMPTY: Land = Land {
        ground: [[[0; 2]; ACROSS]; AHEAD],
        rows: [i32::MIN; AHEAD],
        seed: 0,
        walks: [Walk {
            row: 0,
            to: 0,
            step: 0,
            water: false,
            rb: 0,
            g: 0,
            drb: 0,
            dg: 0,
            end: Tint { rb: 0, g: 0 },
        }; WIDTH],
        crest: [(HORIZON as i16, 0); WIDTH + 2 * EDGE],
    };

    /// Makes the rows of ground the eye at `z` can see that are not there.
    pub fn grow(&mut self, song: &impl Song, z: Len) {
        if self.seed != song.seed() {
            (self.seed, self.rows) = (song.seed(), [i32::MIN; AHEAD]);
        }
        let first = z >> 8;
        for at in first..first + AHEAD as i32 {
            let slot = at.rem_euclid(AHEAD as i32) as usize;
            if self.rows[slot] != at {
                self.rows[slot] = at;
                Self::raise(&mut self.ground[slot], song, at);
            }
        }
    }

    fn raise(row: &mut [[u8; 2]; ACROSS], song: &impl Song, at: i32) {
        // The mountains stand on four seconds of the song, and each beat
        // is a ridge across them.
        let mut slow = [0i32; 2];
        for k in -8..8 {
            let l = song.loud(at + k);
            let all = i32::from(l.all);
            slow[0] += all + i32::from(l.low);
            slow[1] += all + i32::from(l.high);
        }
        let now = song.loud(at);
        let quick = [i32::from(now.low), i32::from(now.high)];
        let seed = song.seed();
        let mut last = 0;
        for (x, cell) in row.iter_mut().enumerate() {
            let x = x as i32 - ACROSS as i32 / 2;
            let bank = usize::from(x > 0);
            let loud = slow[bank] / 32;
            // The river winds.
            let bend = (rough(seed ^ 5, 0, at, 24) - 128) / 32;
            let off = ((x - bend).abs() - 3).max(0);
            let rise = off.min(13) * 20;
            let big = rough(seed, x, at, 9);
            let small = rough(seed ^ 9, x, at, 3);
            let steep = loud * loud >> 8;
            let mountain = steep * (big + 40) / 256 * rise / 256;
            let stone = small * (loud + 40) / 256 * (rise + 30) / 256 / 4;
            let ridge = (quick[bank] - loud).max(0) * rise / 256 / 4;
            let h = (6 + big / 9 + mountain * 7 / 8 + stone + ridge).min(255);
            // Light from the left, and off the slopes.
            let light = (168 + (h - last) * 9).clamp(84, 255);
            last = h;
            *cell = [h as u8, light as u8];
        }
    }

    /// The four cells round a place, and how far it is between them.
    #[inline(always)]
    fn cells(&self, x: i32, z: i32) -> ([[u8; 2]; 4], i32, i32) {
        // Beyond its edge the land turns back, as in a mirror.
        let c = (x >> 8) + ACROSS as i32 / 2;
        let turned = |c: i32| {
            let back = -(c >> ACROSS.trailing_zeros() & 1);
            ((c ^ back) & (ACROSS as i32 - 1)) as usize
        };
        let (x0, x1) = (turned(c), turned(c + 1));
        let r0 = &self.ground[(z >> 8) as usize & (AHEAD - 1)];
        let r1 = &self.ground[((z >> 8) + 1) as usize & (AHEAD - 1)];
        ([r0[x0], r0[x1], r1[x0], r1[x1]], x & 255, z & 255)
    }

    /// Between the cells' values: heights (0) or light (1), 256ths.
    #[inline(always)]
    fn between(c: &[[u8; 2]; 4], i: usize, fx: i32, fz: i32) -> i32 {
        let v = |k: usize| i32::from(c[k][i]);
        let near = (v(0) << 8) + (v(1) - v(0)) * fx;
        let far = (v(2) << 8) + (v(3) - v(2)) * fx;
        near + ((far - near) >> 8) * fz
    }

    /// Starts a frame, whose strips follow from the last to the first.
    pub fn start(&mut self) {
        for w in &mut self.walks {
            *w = Walk {
                row: HEIGHT as i16,
                to: HEIGHT as i16,
                ..Walk::default()
            };
        }
    }

    /// Draws the strip from row `top`. `beat` of 255 swells the sun.
    pub fn draw(&mut self, eye: Eye, look: &Look, now: u32, beat: u8, top: i32, out: &mut [u16]) {
        let rows = out.len() / WIDTH;
        let (s, c) = (sin(eye.yaw), cos(eye.yaw));
        let mut sky = [[0u16; 4]; STRIP];
        let mut mirror = [[0u16; 4]; STRIP];
        // The water by row: how far it slides, the row it mirrors, and half
        // the width of the sun's road over it.
        let mut wet = [(0usize, 0i32, 0i32); STRIP];
        for k in 0..rows {
            let y = top + k as i32;
            sky[k] = look.sky.over(y, HORIZON);
            let up = (2 * HORIZON - y).max(0);
            mirror[k] = look.sky.over(up, HORIZON).map(|c| lit(c, 20, 0));
            let slide = (hash((y as u32 >> 1) ^ (now / 90) << 9) & 7) as i32 - 3;
            let deep = (y - HORIZON).max(1);
            let aside = EDGE as i32 + slide * (1 + deep / 40);
            wet[k] = (aside as usize, 2 * HORIZON - y + slide, deep / 5 + 5);
        }
        // The sun stands where the song goes.
        let sun_x = 120 - eye.yaw * 8 / 256 * 5 / 4;
        let sun_y = HORIZON - 26;
        let sun = pack(look.sun);
        let spark = pack(look.sun.map(|v| v >> 1));
        let reach = 64 + i32::from(beat) / 8;
        let fall = (64 << 16) / (reach * reach);
        // The land's colours by height, and the haze's.
        let shades: [Tint; SHADES] = core::array::from_fn(|i| {
            let up = i as i32 * 4;
            Tint::of(if up < 70 {
                mix(look.foot, look.slope, up * 256 / 70)
            } else {
                mix(look.slope, look.peak, ((up - 70) * 4).min(256))
            })
        });
        let haze = Tint::of(look.sky.haze);
        for x in 0..WIDTH {
            let mut w = self.walks[x];
            let sx = x as i32 - 120;
            let tilt = eye.lean * sx / 240;
            // 4,096ths of a cell a cell of distance.
            let dx = (sx * c / FOCAL + s) >> 2;
            let dz = (c - sx * s / FOCAL) >> 2;
            loop {
                // What is known already.
                let to = i32::from(w.to).max(top);
                let from = i32::from(w.row);
                if to >= from {
                    // Nothing left over from the strip below.
                } else if w.water {
                    let off = (x as i32 - sun_x).abs();
                    let (a, b) = ((to - top) as usize, (from - top) as usize);
                    let column = out[a * WIDTH + x..].iter_mut().step_by(WIDTH);
                    for ((p, four), (k, &(aside, up, road))) in
                        column.zip(&mirror[a..b]).zip((a..).zip(&wet[a..b]))
                    {
                        let (crest, color) = self.crest[x + aside];
                        let up = up + 2 * tilt;
                        *p = if up > i32::from(crest) {
                            color
                        } else {
                            four[x & 3]
                        };
                        // The sun's road over the water.
                        if off < road {
                            let y = (top + k as i32) as u32;
                            if hash((x as u32 >> 1) ^ y << 8 ^ (now / 120) << 18) & 7 < 3 {
                                *p = add(*p, spark);
                            }
                        }
                    }
                } else {
                    for y in (to..from).rev() {
                        let d = D[(y & 3) as usize][x & 3];
                        let v = w.rb + d * 0x0080_0080;
                        let g = w.g + (15 - d) * 64;
                        out[(y - top) as usize * WIDTH + x] =
                            (v >> 27 << 11 | g >> 10 << 5 | v >> 11 & 31) as u16;
                        w.rb = w.rb.wrapping_add(w.drb);
                        w.g = w.g.wrapping_add(w.dg);
                    }
                }
                w.row = to.min(from) as i16;
                if i32::from(w.row) <= top || usize::from(w.step) >= STEPS {
                    break;
                }
                // On outward until something stands over what is drawn.
                while usize::from(w.step) < STEPS {
                    let p = PACES[usize::from(w.step)];
                    w.step += 1;
                    let px = eye.x + (p.far * dx >> 12);
                    let pz = eye.z + (p.far * dz >> 12);
                    let (cells, fx, fz) = self.cells(px, pz);
                    let h = Self::between(&cells, 0, fx, fz);
                    let water = h < WATER * 256;
                    let h = h.max(WATER * 256);
                    let over = eye.y + WATER * 16 - (h >> 4);
                    let y = HORIZON + tilt + (over * p.size >> 16);
                    // Hidden; under the screen, the colour goes on from it.
                    let first = i32::from(w.row) == HEIGHT;
                    if y >= i32::from(w.row) && (!first || water) {
                        continue;
                    }
                    let color = if water {
                        Tint::default()
                    } else {
                        let light = Self::between(&cells, 1, fx, fz) >> 8;
                        let k = (light * (256 - p.haze)) as u32 >> 8;
                        let shade = shades[((h >> 8) - WATER) as usize >> 2];
                        shade.dim(k).plus(haze.dim(p.haze as u32))
                    };
                    let rows = i32::from(w.row) - y;
                    if rows <= 0 {
                        w.end = color;
                        continue;
                    }
                    w.to = y.max(0) as i16;
                    // From the last colour, unless there is no room to.
                    let from = if w.water || rows < 3 { color } else { w.end };
                    (w.rb, w.g) = (from.rb << 8, from.g << 8);
                    (w.drb, w.dg) = (0, 0);
                    if rows >= 3 {
                        let part = |a: u32, b: u32| ((b as i32 - a as i32) << 8) / rows;
                        let red = part(from.rb >> 16, color.rb >> 16);
                        let blue = part(from.rb & 0xFFFF, color.rb & 0xFFFF);
                        w.drb = ((red << 16) + blue) as u32;
                        w.dg = part(from.g, color.g) as u32;
                    }
                    (w.water, w.end) = (water, color);
                    break;
                }
                if i32::from(w.to) == i32::from(w.row) {
                    break;
                }
            }
            if usize::from(w.step) >= STEPS && i32::from(w.row) > top {
                // The sky over it.
                let end = (i32::from(w.row).min(top + rows as i32) - top) as usize;
                let ox = (x as i32 - sun_x).abs();
                let column = out[x..].iter_mut().step_by(WIDTH);
                for ((p, four), y) in column.zip(&sky[..end]).zip(top..) {
                    *p = four[x & 3];
                    if ox >= reach {
                        continue;
                    }
                    let oy = y - sun_y;
                    let d = ox * ox + oy * oy;
                    if d < 22 * 22 {
                        *p = sun;
                    } else if d < reach * reach {
                        // Falling off as the square, 256ths of 32.
                        let a = (reach * reach - d) * fall >> 16;
                        let a = (a * a) as u32 + D[(y & 3) as usize][x & 3] * 16;
                        *p = add(*p, lit(sun, a >> 8, 0));
                    }
                }
                if w.step != 255 {
                    self.crest[x + EDGE] = (w.row, w.end.dim(128).pixel());
                    w.step = 255;
                }
                w.row = top as i16;
            }
            self.walks[x] = w;
        }
    }
}
