//! One column of the screen: a ray goes out over the plan from lot to lot,
//! and what it meets is painted from the bottom of the screen up.

use crate::plate::{
    ACROSS, ALIGHT, BANDS, BAR, City, Coat, DEEP, Eye, FAR, FLOOR, Grid, HAZE, LOT, Lot, PANE,
    Plate, STREET, Shine, Tile,
};
use crate::{COLS, FOCAL, HEIGHT, WIDTH, faint, hash, lit, mix, pack, spread};

/// Nearer than this a building has its shape, its windows and its tiles.
const CLOSE: i32 = 15_000;

/// How high the 4 by 4 parts of a building are, two bits each: a yard, half
/// of it, three quarters, or all. Eight for houses, then eight for towers.
const SHAPES: [u32; 16] = [
    shape([0o3333, 0o3003, 0o3003, 0o3333]),
    shape([0o3333, 0o3333, 0o1100, 0o1100]),
    shape([0o2222, 0o3333, 0o3333, 0o2222]),
    shape([0o3300, 0o3300, 0o3322, 0o3322]),
    shape([0o3003, 0o3333, 0o3333, 0o3003]),
    shape([0o3311, 0o3311, 0o1111, 0o0011]),
    shape([0o1331, 0o1331, 0o1331, 0o1331]),
    shape([0o3333, 0o3000, 0o3000, 0o2222]),
    shape([0o1111, 0o1331, 0o1331, 0o1111]),
    shape([0o2222, 0o2332, 0o2332, 0o2222]),
    shape([0o3311, 0o3311, 0o1111, 0o1111]),
    shape([0o3322, 0o3322, 0o1122, 0o1122]),
    shape([0o3113, 0o3113, 0o3113, 0o3113]),
    shape([0o1111, 0o1333, 0o1333, 0o1333]),
    shape([0o2222, 0o3333, 0o3333, 0o1111]),
    shape([0o3332, 0o3331, 0o3311, 0o2111]),
];

/// A pane by day: half the wall's light, and some of the sky's blue.
#[inline(always)]
const fn glass_of(wall: u16) -> u16 {
    lit(wall, 14) + (2 << 5 | 5)
}

/// Rows of parts, a digit each.
const fn shape(rows: [u32; 4]) -> u32 {
    let mut of = 0;
    let mut i = 0;
    while i < 16 {
        of |= (rows[i / 4] >> (3 * (i % 4)) & 3) << (2 * i);
        i += 1;
    }
    of
}

/// How a column's ray runs: per unit of the measure, 65,536ths of a lot
/// along x and z, and the measure from one lot to the next along each.
#[derive(Clone, Copy)]
pub(crate) struct Ray {
    d: [i32; 2],
    lot: [i32; 2],
}

impl Ray {
    #[inline(always)]
    fn new([s, c]: [i32; 2], x: i32) -> Ray {
        let sx = x - WIDTH as i32 / 2;
        let d = [sx * c + FOCAL * s, FOCAL * c - sx * s].map(|d| if d == 0 { 1 } else { d });
        // A ray along a street never meets its walls: far is far enough.
        let lot = d.map(|d| ((LOT as u32) << 18).div_ceil(d.unsigned_abs()).min(1 << 19) as i32);
        Ray { d, lot }
    }

    /// The measure where the ray has gone `far` along x or z.
    #[inline(always)]
    fn to(&self, i: usize, far: i32) -> i32 {
        let far = if self.d[i] < 0 { -far } else { far };
        // Behind the eye counts as at it.
        if far <= 0 {
            return 0;
        }
        ((u64::from(far as u32) * self.lot[i] as u64) >> 10).min(1 << 25) as i32
    }

    #[inline(always)]
    fn at(&self, i: usize, step: i32) -> i32 {
        ((i64::from(step) * i64::from(self.d[i])) >> 18) as i32
    }
}

/// Rows from the horizon to what is `d` under the eye.
#[inline(always)]
const fn under(d: i32, step: i32) -> i32 {
    d * 256 / step
}

/// What a column is drawn with.
struct Run<'o, 'l> {
    out: &'o mut Tile,
    /// The screen's column.
    x: usize,
    /// Rows from here down are drawn.
    row: i32,
    /// The next row up with a glint on it, if there is water, and the state
    /// that says where the one after is.
    glint: (i32, u32),
    plate: &'l Plate,
    city: &'l City<'l>,
    eye: &'l Eye,
    shine: &'l Shine<'l>,
    ray: Ray,
    on: [i32; 2],
}

/// Where a ray is: its lot or block, of which grid, and how far it has come,
/// in rows' measure: see [`under`].
struct Place {
    x: i32,
    z: i32,
    level: u32,
    at: i32,
}

/// A wall close by: `along` it from its lot's corner, `step` off.
struct Face {
    lot: Lot,
    c: u16,
    step: i32,
    along: i32,
    tall: i32,
    now: bool,
}

/// Draws column `x` of the screen up to the sky: how many rows that leaves.
#[inline(always)]
pub(crate) fn column(
    plate: &Plate,
    (city, eye, shine): (&City, &Eye, &Shine),
    x: usize,
    out: &mut Tile,
) -> i32 {
    let ray = Ray::new(plate.turn, x as i32);
    let mut run = Run {
        out,
        x,
        row: HEIGHT,
        glint: (HEIGHT, hash(x as u32 >> 2 ^ (shine.run >> 3) << 17)),
        plate,
        city,
        eye,
        shine,
        ray,
        on: ray.d.map(|d| if d < 0 { -1 } else { 1 }),
    };
    let mut place = Place {
        x: (eye.x + ray.at(0, plate.from)) >> 10,
        z: (eye.z + ray.at(1, plate.from)) >> 10,
        level: 0,
        at: plate.from,
    };
    while run.row > 0 && place.at < plate.reach {
        // The finest grid that this far off asks for and that has the
        // place; off the world it counts in units.
        let level = place.level;
        let (x, z) = (place.x << level, place.z << level);
        let off = city.off(x, z);
        let fit = if off {
            0
        } else {
            let least = (place.at / FAR).min(2) as usize;
            let has = |&l: &usize| l == 2 || city.grids[l].has(x >> l, z >> l);
            (least..3).find(has).unwrap_or(2) as u32
        };
        if fit > level {
            (place.x, place.z) = (place.x >> (fit - level), place.z >> (fit - level));
        } else if fit < level {
            let (x, z) = run.near(&place);
            (place.x, place.z) = (x >> fit, z >> fit);
        }
        place.level = fit;
        if off {
            run.outside(&mut place);
        } else {
            run.walk(&mut place);
        }
    }
    run.row.max(0)
}

impl Run<'_, '_> {
    /// Paints from row `a` up to the last one drawn, and is there.
    #[inline(never)]
    fn fill(&mut self, a: i32, c: u16) {
        let from = a.max(0);
        self.paint(from, self.row, c);
        self.row = a;
    }

    #[inline(always)]
    fn paint(&mut self, a: i32, b: i32, c: u16) {
        let x = self.x % COLS;
        if let Some(rows) = self.out.get_mut(a as usize..b as usize) {
            for r in rows {
                r[x] = c;
            }
        }
    }

    /// From lot to lot of one grid, as long as it has them.
    #[inline(always)]
    fn walk(&mut self, place: &mut Place) {
        let (plate, city, eye, shine) = (self.plate, self.city, self.eye, self.shine);
        let (ray, on, horizon) = (self.ray, self.on, eye.horizon);
        let half = place.level;
        // Where these lots begin, and how many there are along each.
        let Grid { lots, from, span } = city.grids[half as usize];
        let (ox, oz) = (i32::from(from.0), i32::from(from.1));
        let (wide, long) = (span, lots.len() as i32 / span);
        // Coarser than it should be, it is left as soon as the finer grid
        // begins.
        let soon = half > 0 && place.at < FAR * half as i32;
        let limit = if half == 2 {
            plate.reach
        } else {
            plate.reach.min(FAR * (half as i32 + 1))
        };
        // Where the ray leaves the lot, along each.
        let far = |i: usize, v: i32, eye: i32| {
            ray.to(i, (((v + i32::from(on[i] > 0)) * LOT) << half) - eye)
        };
        let (mut x, mut z) = (place.x, place.z);
        let (mut ex, mut ez) = (far(0, x, eye.x), far(1, z, eye.z));
        let (lx, lz) = (ray.lot[0] << half, ray.lot[1] << half);
        let mut at = place.at;
        let mut i = (z - oz) * wide + x - ox;
        let next = on[1] * wide;
        // The music's rows count in lots.
        let lots_in = half + city.scale;
        let (nx, nz) = shine.now.unwrap_or((i16::MIN, i16::MIN));
        let (nx, nz) = (i32::from(nx) >> lots_in, i32::from(nz) >> lots_in);
        let waves = shine.now.is_some();
        // Before the song they jump less, or it would be behind them.
        let off = |n: i32, eye: i32| ((n << (10 + half)) - eye).abs();
        let least = off(nx, eye.x).max(off(nz, eye.z)).max(LOT);
        let near = (FOCAL << 16) / least;
        loop {
            let out = ex.min(ez).max(at + 1);
            let lot = lots[i as usize];
            let mut tall = plate.talls[lot.up() as usize & 63];
            let (mut up, mut playing) = (0, false);
            if waves && lot.floors() > 0 {
                let (band, ago) = ((x - nx).abs() << lots_in, (z - nz).abs() << lots_in);
                let row = (ago as u32 >> STREET) as usize;
                if (band as usize) < BANDS && row < shine.wave.len() {
                    // Two bands take turns, so that neighbours jump apart.
                    let own = band as usize ^ (lot.seed() & 1) as usize;
                    let less = ((at.min(2 * least) * near) >> 16).min(256);
                    let v = (i32::from(shine.wave[row][own]) * less >> 8) * less >> 8;
                    tall = (tall * 3 >> 2) + ((v * BAR) >> (8 + city.scale));
                    up = ((v as usize + 40) >> 6).min(ALIGHT);
                    playing = lot.is_alight() && band | ago == 0;
                }
            }
            // Most are wholly behind the ones before: their far edge, at
            // the roof's height, is under the row reached. No division.
            let over = eye.y - tall;
            // Far off, both are too much for 32 bits: an eighth will do.
            let hidden = over > 0 && over << 5 >= (self.row - horizon) * (out >> 3);
            if !hidden || playing {
                let k = ((at as u32 * plate.haze) >> 20).min(HAZE as u32 - 1) as usize;
                let (inx, inz) = (ex - lx, ez - lz);
                if lot.is_land() {
                    let coat = &plate.land[lot.kind()][k];
                    if tall > 0 {
                        // A block of land fills its lot.
                        let step = inx.max(inz).max(200);
                        let brow = horizon + under(over, step);
                        if brow < self.row {
                            self.fill(brow, coat.walls[usize::from(inx > inz)]);
                        }
                    }
                    if over > 0 {
                        let back = horizon + under(over, out);
                        if back < self.row {
                            if lot == Lot::land(Lot::SHALLOW, 0) {
                                self.water(back, k, Some(coat.roof));
                            } else {
                                self.fill(back, coat.roof);
                            }
                        }
                    }
                } else if lot.floors() > 0 {
                    let coat = if lot.is_alight() { ALIGHT } else { up };
                    let coat = &plate.coats[coat][lot.hue()][k];
                    if half == 0 && inx.max(inz) < CLOSE && !playing {
                        self.parts(
                            (x, z),
                            lot,
                            (coat, self.yard(lot, coat, k)),
                            [inx, inz],
                            tall,
                        );
                    } else {
                        let shape = lot.shape();
                        let (ax, bx) = ACROSS[usize::from(on[0] < 0)][shape[0]];
                        let (az, bz) = DEEP[usize::from(on[1] < 0)][shape[1]];
                        let (qx, qz) = (lx >> 2, lz >> 2);
                        let leaves = (inx + ((qx * bx) >> 8)).min(inz + ((qz * bz) >> 8));
                        let (ax, az) = (inx + ((qx * ax) >> 8), inz + ((qz * az) >> 8));
                        let side = usize::from(ax > az);
                        let step = ax.max(az);
                        if step >= 200 && step < leaves {
                            if playing {
                                let low = [x * LOT - eye.x, z * LOT - eye.z][side];
                                self.playing(lot, coat, (step, leaves), tall, side, low);
                            } else {
                                let foot = horizon + under(eye.y, step);
                                if foot < self.row {
                                    self.fill(foot, self.yard(lot, coat, k));
                                }
                                // No two neighbours in the same shade.
                                let own = 27 + (lot.seed() ^ lot.seed() >> 3) % 6;
                                let brow = horizon + under(over, step);
                                if brow < self.row {
                                    self.fill(brow, lit(coat.walls[side], own));
                                }
                                if over > 0 {
                                    let back = horizon + under(over, leaves);
                                    if back < self.row {
                                        self.fill(back, lit(coat.roof, own));
                                    }
                                }
                            }
                        }
                    }
                    let end = horizon + under(eye.y, out);
                    if end < self.row {
                        self.fill(end, self.yard(lot, coat, k));
                    }
                } else {
                    let end = horizon + under(eye.y, out);
                    if end < self.row {
                        if lot == Lot::WATER {
                            self.water(end, k, None);
                        } else if lot == Lot::GROUND {
                            self.fill(end, plate.coats[0][0][k].ground);
                        } else {
                            // How far into the lot the ray meets its lights.
                            let lane = if lot.seed() & 1 != 0 {
                                [(190, 834), (420, 604)]
                            } else {
                                [(420, 604), (190, 834)]
                            };
                            let (qx, qz) = (lx >> 2, lz >> 2);
                            let near =
                                (inx + ((qx * lane[0].0) >> 8)).max(inz + ((qz * lane[1].0) >> 8));
                            let far =
                                (inx + ((qx * lane[0].1) >> 8)).min(inz + ((qz * lane[1].1) >> 8));
                            self.road(lot, end, (near, far), k);
                        }
                    }
                }
                if self.row <= 0 {
                    break;
                }
            }
            at = out;
            let off = if ex < ez {
                x += on[0];
                i += on[0];
                ex += lx;
                (x - ox) as u32 >= wide as u32
            } else {
                z += on[1];
                i += next;
                ez += lz;
                (z - oz) as u32 >= long as u32
            };
            if off || at >= limit {
                break;
            }
            if soon
                && (at >= FAR * half as i32 || city.grids[half as usize - 1].has(x << 1, z << 1))
            {
                break;
            }
        }
        (place.x, place.z, place.at) = (x, z, at);
    }

    /// What is round a building: most low ones have a lawn.
    #[inline(always)]
    fn yard(&self, lot: Lot, coat: &Coat, k: usize) -> u16 {
        if lot.floors() <= Lot::LOW && lot.seed() & 3 != 3 {
            self.plate.land[Lot::GRASS as usize][k].roof
        } else {
            coat.ground
        }
    }

    /// A building close by, of 4 by 4 parts whose heights its seed picks:
    /// nothing of them is stored. It is at `x` and `z`, and the ray comes to
    /// its lot along each at `lot_at`.
    #[cfg_attr(all(target_os = "none", not(clippy)), optimize(size))]
    #[inline(never)]
    fn parts(
        &mut self,
        (x, z): (i32, i32),
        lot: Lot,
        (coat, yard): (&Coat, u16),
        lot_at: [i32; 2],
        tall: i32,
    ) {
        let (eye, horizon, lots) = (self.eye, self.eye.horizon, self.ray.lot);
        let low = [x * LOT - eye.x, z * LOT - eye.z];
        let sides = lot.shape();
        let sides = [
            ACROSS[usize::from(self.on[0] < 0)][sides[0]],
            DEEP[usize::from(self.on[1] < 0)][sides[1]],
        ];
        // Where it comes to the building, along each, and leaves it.
        let from = [0, 1].map(|i| lot_at[i] + (((lots[i] >> 2) * sides[i].0) >> 8));
        let to = [0, 1].map(|i| lot_at[i] + (((lots[i] >> 2) * sides[i].1) >> 8));
        let mut side = usize::from(from[0] > from[1]);
        let mut at = from[0].max(from[1]);
        let end = to[0].min(to[1]);
        if at < 200 {
            return;
        }
        let seed = lot.seed();
        let own = 27 + (seed ^ seed >> 3) % 6;
        let tower = lot.floors() > Lot::LOW;
        let shape = SHAPES[(seed & 7) as usize | usize::from(tower) << 3];
        // Seen from the other side, or built the other way round.
        let turn = [0, 1].map(|i| if self.on[i] < 0 { 3 } else { 0 } ^ ((seed >> (3 + i) & 1) * 3));
        let part = [0, 1].map(|i| ((to[i] - from[i]) >> 2).max(1));
        // Which part along each, and where the ray leaves it.
        let mut n = [0; 2];
        let mut next = [from[0] + part[0], from[1] + part[1]];
        for i in 0..2 {
            while next[i] <= at && n[i] < 3 {
                next[i] += part[i];
                n[i] += 1;
            }
        }
        while at < end && self.row > 0 {
            let out = next[0].min(next[1]).min(end);
            let (x, z) = (n[0] ^ turn[0], n[1] ^ turn[1]);
            let high = (shape >> (z * 8 + x * 2) & 3) as i32;
            if high > 0 {
                let tall = (tall * (high + 1)) >> 2;
                let over = eye.y - tall;
                let foot = horizon + under(eye.y, at);
                if foot < self.row {
                    self.fill(foot, yard);
                }
                let brow = horizon + under(over, at);
                if brow < self.row {
                    let face = Face {
                        lot,
                        c: lit(coat.walls[side], own),
                        step: at,
                        along: self.ray.at(side, at) - low[side],
                        tall,
                        now: false,
                    };
                    self.wall(&face, brow);
                }
                if over > 0 {
                    let back = horizon + under(over, out);
                    if back < self.row {
                        self.tiles(lot, lit(coat.roof, own), back, over, low);
                    }
                }
            }
            at = out;
            let i = usize::from(next[1] < next[0]);
            side = 1 - i;
            next[i] += part[i];
            n[i] += 1;
            if n[i] > 3 {
                break;
            }
        }
    }

    /// The building that plays stands out: higher, white, and it shows what
    /// stands behind it nothing of its lot.
    #[cfg_attr(all(target_os = "none", not(clippy)), optimize(size))]
    #[inline(never)]
    fn playing(
        &mut self,
        lot: Lot,
        coat: &Coat,
        (step, leaves): (i32, i32),
        tall: i32,
        side: usize,
        low: i32,
    ) {
        let tall = (tall * 3 / 2).max((8 * FLOOR) >> self.city.scale);
        let (over, horizon) = (self.eye.y - tall, self.eye.horizon);
        let foot = horizon + under(self.eye.y, step);
        if foot < self.row {
            self.fill(foot, coat.ground);
        }
        let brow = horizon + under(over, step);
        if brow < self.row {
            if step < 26_000 {
                let face = Face {
                    lot,
                    c: 0xFFFF,
                    step,
                    along: self.ray.at(side, step) - low,
                    tall,
                    now: true,
                };
                self.wall(&face, brow);
            } else {
                self.fill(brow, 0xFFFF);
            }
        }
        if over > 0 {
            let back = horizon + under(over, leaves);
            if back < self.row {
                self.fill(back, 0xFFFF);
            }
        }
    }

    /// The unit a column is in, when its place is a block of them.
    #[cfg_attr(all(target_os = "none", not(clippy)), optimize(size))]
    #[inline(never)]
    fn near(&self, place: &Place) -> (i32, i32) {
        let unit = |i: usize, v: i32, eye: i32, low: i32, high: i32| {
            let v = v << place.level;
            if v < low {
                low - 1
            } else if v >= high {
                high
            } else {
                let at = (self.ray.at(i, place.at) + eye) >> 10;
                at.clamp(v, v + (1 << place.level) - 1)
            }
        };
        let (low, high) = (self.city.low, self.city.high);
        (
            unit(0, place.x, self.eye.x, low.0, high.0),
            unit(1, place.z, self.eye.z, low.1, high.1),
        )
    }

    /// Water up to row `a`, the deep sea without a colour of its own, and
    /// what glints on it.
    #[cfg_attr(all(target_os = "none", not(clippy)), optimize(size))]
    #[inline(never)]
    fn water(&mut self, a: i32, k: usize, color: Option<u16>) {
        let from = a.max(0);
        let to = self.row;
        if let Some(c) = color {
            self.paint(from, to, c);
        } else {
            let (x, dither) = (self.x % COLS, self.x & 3);
            let rows = from as usize..to as usize;
            if let (Some(out), Some(sea)) =
                (self.out.get_mut(rows.clone()), self.plate.sky.sea.get(rows))
            {
                for (r, sea) in out.iter_mut().zip(sea) {
                    r[x] = sea[dither];
                }
            }
        }
        // Four columns have one each 64 rows or so.
        let (mut y, mut h) = self.glint;
        while y >= to {
            y -= 1 + (h & 127) as i32;
            h = h.rotate_right(7).wrapping_mul(0x2C1B_3C6D);
        }
        while y >= from {
            self.paint(y, y + 1, self.plate.flats[k].roof);
            y -= 1 + (h & 127) as i32;
            h = h.rotate_right(7).wrapping_mul(0x2C1B_3C6D);
        }
        self.glint = (y, h);
        self.row = a;
    }

    /// A road up to row `a`, its light between `near` and `far`.
    #[cfg_attr(all(target_os = "none", not(clippy)), optimize(size))]
    #[inline(never)]
    fn road(&mut self, lot: Lot, a: i32, (near, far): (i32, i32), k: usize) {
        let row = self.row;
        self.fill(a, self.plate.flats[k].walls[0]);
        if near < far && near > 200 {
            let eye = self.eye;
            let coat = &self.plate.flats[k];
            let light = match (self.shine.run >> 2).wrapping_sub(lot.hue() as u32) & 7 {
                0 => coat.ground,
                1 | 2 => coat.walls[1],
                _ => return,
            };
            let to = eye.horizon + under(eye.y, near);
            // A light far off is still a row high.
            let from = (eye.horizon + under(eye.y, far)).min(to - 1);
            let (from, to) = (from.max(a).max(0), to.min(row));
            if from < to {
                self.paint(from, to, light);
            }
        }
    }

    /// A wall up to its `brow`: darker toward its foot, and with its
    /// windows.
    #[inline(never)]
    fn wall(&mut self, face: &Face, brow: i32) {
        let foot = self.row;
        let &Face {
            lot,
            c,
            step,
            along,
            tall,
            now,
        } = face;
        let pane = along / PANE;
        // Windows one by one, in bands from corner to corner, or in strips
        // from the street to the roof.
        let kind = if now { 0 } else { lot.seed() >> 4 };
        let glass =
            (kind == 2 || (26..120).contains(&(along - pane * PANE))) && (now || step < 14_000);
        let floors = tall / FLOOR;
        let hue = lot.hue();
        let (c, bright, dark, up, some) = if now {
            // It shows the music: a column of windows a level.
            let level = self.shine.levels.get((pane as usize * 3 + 1) % 24);
            let up = (i32::from(level.copied().unwrap_or(0)) * (floors + 1)) >> 8;
            let hue = self.shine.hues[hue];
            let of = |v: i32| pack(mix([0; 3], hue, v));
            (of(150), 0xFFFF, of(70), up, 0)
        } else {
            // Lamps where it was heard, else the sky in some of the panes.
            let (pane, some) = if lot.is_alight() {
                (self.plate.panes[hue], 9)
            } else {
                (self.plate.flats[0].roof, 1)
            };
            (c, pane, glass_of(c), 0, some)
        };
        let seed = lot.seed() << 12 ^ (pane as u32 & 63) << 6;
        // How high up the wall the row is, and how dark: both by the row,
        // from the lowest one up.
        let less = 9 * 256 / (foot - brow).max(1);
        let y = foot - 1;
        let mut shade = (23 * 256 + less) as u32;
        let mut high = (self.eye.y << 8) - (y - self.eye.horizon) * step;
        // What the wall is from here up to where it is something else.
        let mut floor = (high >> 8).div_euclid(FLOOR);
        let mut base = (floor * FLOOR) << 8;
        let mut until = i32::MAX;
        let mut window = None;
        let mut turn = |high: i32| {
            // Past a floor's top: the next one.
            while high >= base + (FLOOR << 8) {
                floor += 1;
                base += FLOOR << 8;
            }
            let of = high - base;
            if of >= 118 << 8 && kind != 3 {
                return (None, base + (FLOOR << 8));
            }
            let lamp = if now {
                floor < up
            } else {
                hash(seed ^ floor as u32) & 15 < some
            };
            let pane = if lamp { bright } else { dark };
            if !(0..floors).contains(&floor) {
                (None, base + (FLOOR << 8))
            } else if of < 40 << 8 && (kind != 3 || floor == 0) {
                (None, base + (40 << 8))
            } else {
                (
                    Some(pane),
                    base + (if kind == 3 { FLOOR } else { 118 } << 8),
                )
            }
        };
        if glass {
            (window, until) = turn(high);
        }
        let s = spread(c);
        let x = self.x % COLS;
        let rows = brow.max(0) as usize..self.row as usize;
        for r in self.out.get_mut(rows).unwrap_or_default().iter_mut().rev() {
            if high >= until {
                (window, until) = turn(high);
            }
            r[x] = match window {
                Some(c) => c,
                None => faint(s, shade >> 8),
            };
            high += step;
            shade = shade.wrapping_add_signed(less);
        }
        self.row = brow;
    }

    /// A roof close by up to row `a`, `over` under the eye, of tiles in
    /// slightly different shades.
    #[inline(never)]
    fn tiles(&mut self, lot: Lot, c: u16, a: i32, over: i32, low: [i32; 2]) {
        let seed = lot.seed() << 10;
        let shades = [27, 28, 29, 30].map(|a| lit(c, a));
        let d = self.ray.d;
        let (mut last, mut c) = (64, c);
        let from = a.max(0);
        let x = self.x % COLS;
        let rows = from as usize..self.row as usize;
        let over = over * 32;
        for (y, r) in (from - self.eye.horizon..).zip(self.out.get_mut(rows).unwrap_or_default()) {
            // Near enough that 32 bits do.
            let half = over / y.max(1);
            let u = (((half * d[0]) >> 15) - low[0]) as u32 >> 7 & 7;
            let v = (((half * d[1]) >> 15) - low[1]) as u32 >> 7 & 7;
            let tile = u << 5 | v;
            if tile != last {
                last = tile;
                c = shades[(hash(seed ^ tile) & 3) as usize];
            }
            r[x] = c;
        }
        self.row = a;
    }

    /// Off the world: the sea, up to where the ray meets the world or is
    /// lost.
    #[cfg_attr(all(target_os = "none", not(clippy)), optimize(size))]
    #[inline(never)]
    fn outside(&mut self, place: &mut Place) {
        let (eye, ray, city, on) = (self.eye, self.ray, self.city, self.on);
        let reach = self.plate.reach;
        let (v, o) = ([place.x, place.z], [eye.x, eye.z]);
        let (low, high) = ([city.low.0, city.low.1], [city.high.0, city.high.1]);
        // Where it crosses the edge it has to along each, and the lot there.
        let mut cross = [(0, None); 2];
        for i in 0..2 {
            let (line, lot) = if v[i] < low[i] && on[i] > 0 {
                (low[i], low[i])
            } else if v[i] >= high[i] && on[i] < 0 {
                (high[i], high[i] - 1)
            } else if v[i] < low[i] || v[i] >= high[i] {
                // It only goes further away.
                cross[i] = (reach, None);
                continue;
            } else {
                continue;
            };
            cross[i] = (ray.to(i, line * LOT - o[i]), Some(lot));
        }
        let out = cross[0].0.max(cross[1].0).max(place.at + 1).min(reach);
        // The one it crossed first it has gone on along since.
        let to = [0, 1].map(|i| {
            let v = (ray.at(i, out) + o[i]) >> 10;
            match cross[i] {
                (at, Some(lot)) if at < out => {
                    if on[i] > 0 {
                        v.max(lot)
                    } else {
                        v.min(lot)
                    }
                }
                (_, Some(lot)) => lot,
                _ => v,
            }
        });
        let end = eye.horizon + under(eye.y, out);
        if end < self.row {
            let k = ((place.at as u32 * self.plate.haze) >> 20).min(HAZE as u32 - 1) as usize;
            self.water(end, k, None);
        }
        (place.x, place.z, place.at) = (to[0], to[1], out);
    }
}
