//! One column of the screen: a ray goes out over the plan from lot to lot,
//! and what it meets is painted from the bottom of the screen up.

use crate::plate::{
    ALIGHT, BANDS, BAR, City, Coat, Eye, FAR, FLOOR, Grid, HAZE, LOT, Lot, PANE, Plate, STREET,
    Shine, Tile,
};
use crate::{COLS, FOCAL, HEIGHT, SPREAD, WAYS, WIDTH, faint, hash, lit, mix, pack, spread};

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

/// By column, then by row: which of two shades a pixel takes, 256ths.
const PATTERN: [u32; 4] = [0xF737C707, 0x77B74787, 0xD717E727, 0x579767A7];

/// How light the land is there, 256ths of 32: in wide patches, by three waves
/// that go up and down in straight lines, each another way.
#[inline(always)]
const fn tone(x: i32, z: i32) -> i32 {
    // Up to 63 and back.
    const fn wave(v: i32) -> i32 {
        (v ^ (v << 25 >> 31)) & 63
    }
    7_000 + 5 * (wave(3 * x + 5 * z) + wave(7 * x - 4 * z) + wave(z * 9 + x))
}

/// How bright a building is, of 32: no two neighbours are the same.
#[inline(always)]
const fn shade(x: i32, z: i32) -> u32 {
    27 + ((x * 5) ^ (z * 3)) as u32 % 6
}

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
    /// What the next column's has more along each.
    more: [i32; 2],
}

impl Ray {
    #[inline(always)]
    fn new([s, c]: [i32; 2], x: i32) -> Ray {
        let sx = x - WIDTH as i32 / 2;
        let d = [sx * c + FOCAL * s, FOCAL * c - sx * s].map(|d| if d == 0 { 1 } else { d });
        // A ray along a street never meets its walls: far is far enough.
        let lot = d.map(|d| ((LOT as u32) << 18).div_ceil(d.unsigned_abs()).min(1 << 19) as i32);
        Ray {
            d,
            lot,
            more: [c, -s],
        }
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

/// How fast an edge moves over the screen that a ray meets where it has gone
/// some way along a direction in which it runs `d`, and the next column's ray
/// `more`: 4,096ths of its rows from the horizon.
#[inline(always)]
fn lean(d: i32, more: i32) -> i32 {
    ((more << 12) / d).clamp(-1 << 18, 1 << 18)
}

/// Half a street's width, and half a line's on it and that line's length.
const STREET_HALF: i32 = 290;
const LINE: [i32; 2] = [200, 26];

/// A box turned some way, as a ray meets it: along the way it faces and
/// across it.
#[derive(Clone, Copy)]
struct Turned {
    /// How the ray runs along each, as [`Ray::d`], and how each edge leans.
    d: [i32; 2],
    lean: [i32; 2],
    /// Where the box begins from the eye.
    low: [i32; 2],
    /// The measure where the ray comes to it, and leaves it.
    from: [i32; 2],
    to: [i32; 2],
}

impl Turned {
    /// The box is `mid` from the eye.
    #[inline(never)]
    fn new(ray: &Ray, way: usize, mid: [i32; 2], half: [i32; 2]) -> Turned {
        let mut of = Turned {
            d: [0; 2],
            lean: [0; 2],
            low: [0; 2],
            from: [0; 2],
            to: [0; 2],
        };
        for i in 0..2 {
            let [c, s] = WAYS[(way + 8 * i) & 15];
            let d = (ray.d[0] * c + ray.d[1] * s) >> 8;
            let at = (mid[0] * c + mid[1] * s) >> 8;
            let lot = (((LOT as u32) << 18) / d.unsigned_abs().max(1)).min(1 << 19);
            let near = if d < 0 { -at } else { at } - half[i];
            let to = |far: i32| {
                let far = far.max(0) as u32;
                ((u64::from(far) * u64::from(lot)) >> 10).min(1 << 25) as i32
            };
            of.d[i] = d;
            let more = (ray.more[0] * c + ray.more[1] * s) >> 8;
            of.lean[i] = lean(if d == 0 { 1 } else { d }, more);
            of.low[i] = at - half[i];
            (of.from[i], of.to[i]) = (to(near), to(near + 2 * half[i]));
        }
        of
    }

    /// The wall the ray comes to: along which way it goes, and the measure.
    #[inline(always)]
    fn meets(&self) -> (usize, i32) {
        let side = usize::from(self.from[0] > self.from[1]);
        (side, self.from[0].max(self.from[1]))
    }

    /// The side by which it leaves, and the measure there.
    #[inline(always)]
    fn leaves(&self) -> (usize, i32) {
        let side = usize::from(self.to[1] < self.to[0]);
        (side, self.to[0].min(self.to[1]))
    }

    /// How far along `side` from its corner the ray is.
    #[inline(always)]
    fn along(&self, side: usize, step: i32) -> i32 {
        ((i64::from(step) * i64::from(self.d[side])) >> 18) as i32 - self.low[side]
    }
}

/// How much of 32 of the sun a wall has that goes along `side` of a box that
/// faces `way`: the sun is low in the west.
#[inline(always)]
const fn sun(way: usize, side: usize) -> u32 {
    let square = WAYS[(way + 8 * (1 - side)) & 15][0];
    20 + ((12 * square.unsigned_abs()) >> 8)
}

/// Eighths of a row from the horizon to what is `d` under the eye.
#[inline(always)]
const fn under(d: i32, step: i32) -> i32 {
    d * (256 * 8) / step
}

/// The spread colours `a` and `b`: so many 32nds of `a`.
#[inline(always)]
const fn blend(a: u32, b: u32, t: u32) -> u16 {
    faint(((a * t + b * (32 - t)) >> 5) & SPREAD, 32)
}

/// `v` in 128ths, from 0 to 7: an instruction on the player.
#[inline(always)]
fn eighth(v: i32) -> usize {
    #[cfg(target_arch = "arm")]
    {
        let to: usize;
        // SAFETY: from register to register, and what it does to the flag Q
        // no one reads.
        unsafe {
            core::arch::asm!("usat {to}, #3, {v}, asr #7", v = in(reg) v, to = lateout(reg) to,
                options(pure, nomem, nostack, preserves_flags));
            // SAFETY: three bits.
            core::hint::assert_unchecked(to < 8);
        }
        to
    }
    #[cfg(not(target_arch = "arm"))]
    {
        (v >> 7).clamp(0, 7) as usize
    }
}

/// What a column is drawn with.
struct Run<'o, 'l> {
    out: &'o mut Tile,
    /// The tile's column.
    x: usize,
    /// Rows from here down are drawn, and the edge there.
    row: i32,
    edge: Edge,
    /// The colour of the last ground that was no street.
    side: u16,
    plate: &'l Plate,
    city: &'l City<'l>,
    eye: &'l Eye,
    shine: &'l Shine<'l>,
    ray: Ray,
    on: [i32; 2],
}

/// The upper end of what a column has drawn.
#[derive(Clone, Copy, Default)]
pub(crate) struct Edge {
    /// Eighths of a row.
    pub(crate) at: i32,
    /// 4,096ths of its rows from the horizon that it goes down or up to the
    /// next column: see [`lean`].
    lean: i32,
    /// The rows of what is under it.
    under: i32,
}

/// An edge that goes less than so much, 256ths of a row, to the next column is level: it stays
/// sharp, as the upright ones do.
const LEVEL: i32 = 10;

/// Smooths a slanted edge in column `x` of a tile, with `over` rows above it: each
/// pixel on it has a share of both sides, over as many rows as it crosses in
/// a column. False without one: both sides are alike.
#[inline(always)]
pub(crate) fn smooth(out: &mut Tile, x: usize, edge: Edge, over: i32, horizon: i32) -> bool {
    let row = (edge.at + 4) >> 3;
    if row <= 0 || row >= HEIGHT {
        return true;
    }
    let (a, b) = (out[row as usize][x], out[row as usize - 1][x]);
    if a == b {
        return false;
    }
    // In 256ths of a row.
    let lean = ((((edge.at >> 3) - horizon).clamp(-512, 512) * edge.lean) >> 4).abs();
    if lean < LEVEL {
        return true;
    }
    let (a, b) = (spread(a), spread(b));
    let wide = (lean >> 5).min(8 * over.min(edge.under)).max(8);
    let share = 32 * 256 / wide;
    let mut y = ((edge.at - wide / 2) >> 3).max(0);
    let end = ((edge.at + wide / 2 + 7) >> 3).min(HEIGHT);
    while y < end {
        let p = &mut out[y as usize][x];
        let t = ((((y * 8 + 4 - edge.at) * share) >> 8) + 16).clamp(0, 32) as u32;
        *p = if y < row {
            blend(a, spread(*p), t)
        } else {
            blend(spread(*p), b, t)
        };
        y += 1;
    }
    true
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
) -> (i32, Edge) {
    let ray = Ray::new(plate.turn, x as i32);
    let mut run = Run {
        out,
        x: x % COLS,
        row: HEIGHT,
        edge: Edge {
            at: 8 * HEIGHT,
            lean: 0,
            under: 0,
        },
        side: plate.coats[0][0][0].ground,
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
    (run.row.max(0), run.edge)
}

impl Run<'_, '_> {
    /// The tile's column, which no index into a row has to be checked for.
    #[inline(always)]
    fn col(&self) -> usize {
        // SAFETY: `column` made it a remainder of COLS, and nothing sets it.
        unsafe { core::hint::assert_unchecked(self.x < COLS) };
        self.x
    }

    /// Paints from row `a` up to the last one drawn, and is there.
    #[inline(never)]
    fn fill(&mut self, a: i32, lean: i32, c: u16) {
        let from = ((a + 4) >> 3).max(0);
        self.paint(from, self.row, c);
        self.done(a, lean);
    }

    /// The same with its light, 256ths of 32, `light` at the row `a` and
    /// `more` more in each row down. The panel has a few shades of each
    /// colour: a pattern of two mixes those between.
    #[inline(never)]
    fn shaded(&mut self, a: i32, lean: i32, c: u16, (light, more): (i32, i32)) {
        let from = ((a + 4) >> 3).max(0);
        if from >= self.row {
            return self.done(a, lean);
        }
        let (s, x) = (spread(c), self.col());
        // Four rows of the pattern, the first one's lowest.
        let mut steps = PATTERN[x & 3].rotate_right(8 * (from as u32 & 3));
        let mut light = light + more * (from - ((a + 4) >> 3));
        if let Some(mut rows) = self.out.get_mut(from as usize..self.row.max(0) as usize) {
            if more == 0 && rows.len() > 4 {
                // Four colours, over and over.
                let [a, b, c, d] =
                    [0, 8, 16, 24].map(|n| faint(s, (light as u32 + (steps >> n & 0xFF)) >> 8));
                let (fours, rest) = rows.as_chunks_mut::<4>();
                for [p, q, r, s] in fours {
                    (p[x], q[x], r[x], s[x]) = (a, b, c, d);
                }
                rows = rest;
            }
            for r in rows {
                r[x] = faint(s, (light as u32 + (steps & 0xFF)) >> 8);
                steps = steps.rotate_right(8);
                light += more;
            }
        }
        self.done(a, lean);
    }

    /// A plain wall: darker toward its foot.
    #[inline(always)]
    fn upright(&mut self, a: i32, lean: i32, c: u16) {
        let rows = (self.row - ((a + 4) >> 3)).max(1);
        self.shaded(a, lean, c, (31 * 256, -(8 * 256) / rows));
    }

    /// All is drawn up to `a`: the edge under it can be smoothed.
    #[inline(never)]
    fn done(&mut self, a: i32, lean: i32) {
        let row = (a + 4) >> 3;
        let rows = self.row - row;
        if rows > 0 {
            let new = self.shine.coarse
                || smooth(self.out, self.col(), self.edge, rows, self.eye.horizon);
            self.edge.under = if new { rows } else { self.edge.under + rows };
        }
        (self.edge.at, self.edge.lean) = (a, lean);
        self.row = row;
    }

    #[inline(always)]
    fn paint(&mut self, a: i32, b: i32, c: u16) {
        let x = self.col();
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
        let (ray, on, horizon) = (self.ray, self.on, 8 * eye.horizon);
        let leans = [0, 1].map(|i| lean(ray.d[i], ray.more[i]));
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
        // Near enough for what is smaller than a lot.
        let lines = lots_in == 0;
        let mid = |x: i32, z: i32| {
            let of = |v: i32, eye: i32| (((2 * v + 1) * LOT / 2) << half) - eye;
            [of(x, eye.x), of(z, eye.z)]
        };
        loop {
            let mut out = ex.min(ez).max(at + 1);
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
                    let v = (((i32::from(shine.wave[row][own]) * less) >> 8) * less) >> 8;
                    tall = ((tall * 3) >> 2) + ((v * BAR) >> (8 + city.scale));
                    up = ((v as usize + 40) >> 6).min(ALIGHT);
                    playing = lot.is_alight() && band | ago == 0;
                }
            }
            // Most are wholly behind the ones before: their far edge, at
            // the roof's height, is under the row reached. No division.
            let mut over = eye.y - tall;
            // Far off, both are too much for 32 bits: an eighth will do.
            let hidden = over > 0 && over << 5 >= (self.row - eye.horizon) * (out >> 3);
            if !hidden || playing {
                let k = ((at as u32 * plate.haze) >> 20).min(HAZE as u32 - 1) as usize;
                let (inx, inz) = (ex - lx, ez - lz);
                let leaves = leans[usize::from(ex >= ez)];
                let grass = plate.land[Lot::GRASS as usize][k].roof;
                if lot.is_land() {
                    let coat = &plate.land[lot.kind()][k];
                    // Masts are in the finest grid alone.
                    let tree = lot.is_mast()
                        || lines
                            && matches!(lot.up(), 1 | 2)
                            && lot.kind() != Lot::FIELD.into()
                            && lot.kind() != Lot::WHEAT.into()
                            && inx.max(inz) < 2 * CLOSE;
                    // Hills are lit from the west.
                    let roof = if tree { grass } else { coat.roof };
                    let ground = if tall > 0 && !lot.is_hall() && !tree && x > ox {
                        let west = lots[i as usize - 1];
                        let west = if west.is_land() { west.up() } else { 0 };
                        lit(roof, (29 + (lot.up() - west).clamp(-3, 3)) as u32)
                    } else {
                        roof
                    };
                    if tree {
                        self.tree((x, z), lot, tall, k);
                        over = eye.y;
                    } else if tall > 0 {
                        // A block of land fills its lot.
                        let step = inx.max(inz).max(200);
                        let brow = horizon + under(over, step);
                        if brow < self.edge.at {
                            let side = usize::from(inx > inz);
                            let c = if lot.is_hall() {
                                coat.walls[side]
                            } else {
                                lit(ground, 27)
                            };
                            if lines && lot.is_hall() {
                                // Columns, and the beam on them.
                                let eye = [eye.x, eye.z][side];
                                let foot = horizon + under(over + FLOOR, step);
                                if foot < self.edge.at {
                                    let dark = c - (c >> 2 & 0x39E7);
                                    let on = (self.ray.at(side, step) + eye) & 128 != 0;
                                    let c = if on { coat.roof } else { dark };
                                    self.fill(foot, leans[1 - side], c);
                                }
                            }
                            self.upright(brow, leans[1 - side], c);
                        }
                    }
                    if over > 0 {
                        let back = horizon + under(over, out);
                        if back < self.edge.at {
                            if lot == Lot::land(Lot::SHALLOW, 0) {
                                self.water(back, leaves, Some(coat.roof));
                            } else {
                                self.side = ground;
                                self.shaded(back, leaves, ground, (tone(x, z), 0));
                            }
                        }
                    }
                } else if lot.floors() > 0 {
                    let coat = if lot.is_alight() { ALIGHT } else { up };
                    let coat = &plate.coats[coat][lot.hue()][k];
                    let yard = self.yard(lot, coat, k);
                    let size = lot.half().map(|v| v << half);
                    let of = Turned::new(&ray, lot.faces(), mid(x, z), size);
                    let (side, step) = of.meets();
                    if step >= 200 && step < of.leaves().1 {
                        if playing {
                            // It stands out, higher and white.
                            let tall = (tall * 3 / 2).max((8 * FLOOR) >> city.scale);
                            let windows = (step < 26_000).then_some(lot);
                            self.slab(&of, tall, [coat.ground, 0xFFFF, 0xFFFF], windows);
                        } else if half == 0 && step < CLOSE {
                            self.parts(lot, (coat, yard), &of, tall);
                        } else {
                            let own = shade(x, z);
                            let wall = lit(coat.walls[0], (own * sun(lot.faces(), side)) >> 5);
                            self.slab(&of, tall, [yard, wall, lit(coat.roof, own)], None);
                        }
                    }
                    let end = horizon + under(eye.y, out);
                    if end < self.edge.at {
                        self.side = yard;
                        self.fill(end, leaves, yard);
                    }
                } else if lot == Lot::WATER {
                    // As much of the sea as follows, at once.
                    while !soon && out < limit {
                        let along = ex < ez;
                        let (more, off) = if along {
                            (on[0], (x + on[0] - ox) as u32 >= wide as u32)
                        } else {
                            (next, (z + on[1] - oz) as u32 >= long as u32)
                        };
                        if off || lots[(i + more) as usize] != Lot::WATER {
                            break;
                        }
                        i += more;
                        if along {
                            x += on[0];
                            ex += lx;
                        } else {
                            z += on[1];
                            ez += lz;
                        }
                        out = ex.min(ez).max(out + 1);
                    }
                    let end = horizon + under(eye.y, out);
                    if end < self.edge.at {
                        self.water(end, leans[usize::from(ex >= ez)], None);
                    }
                } else {
                    let end = horizon + under(eye.y, out);
                    if end < self.edge.at {
                        if lot == Lot::GROUND {
                            self.fill(end, leaves, plate.coats[0][0][k].ground);
                        } else {
                            self.road(lot, (x, z), mid(x, z), (at, out, leaves), (lines, k));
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
        if lot.floors() <= Lot::LOW && lot.design() & 3 != 3 {
            self.plate.land[Lot::GRASS as usize][k].roof
        } else {
            coat.ground
        }
    }

    /// A tree or a mast on its lawn, from where the ray comes to it.
    #[cfg_attr(all(target_os = "none", not(clippy)), optimize(size))]
    #[inline(never)]
    fn tree(&mut self, (x, z): (i32, i32), lot: Lot, tall: i32, k: usize) {
        let (eye, coat) = (self.eye, &self.plate.land[lot.kind()][k]);
        let mut h = hash((x << 16 ^ z) as u32);
        let (mut size, mut tall) = (210 + (h & 127) as i32, tall + (h >> 8 & 127) as i32 + FLOOR);
        if lot.up() > 31 {
            (h, size, tall) = (0x8080_0000, 36, tall - (h >> 8 & 127) as i32);
        }
        let off = |v: i32, h: u32| v + (h & 255) as i32 - 128;
        let mid = [
            off(x * LOT + LOT / 2 - eye.x, h >> 16),
            off(z * LOT + LOT / 2 - eye.z, h >> 24),
        ];
        let of = Turned::new(&self.ray, (h >> 4 & 15) as usize, mid, [size; 2]);
        let (side, step) = of.meets();
        if step >= 200 && step < of.to[0].min(of.to[1]) {
            let lawn = self.plate.land[Lot::GRASS as usize][k].roof;
            self.slab(&of, tall, [lawn, coat.walls[side], coat.roof], None);
        }
    }

    /// A box `tall` units high that the ray meets: the ground up to it, its
    /// wall and its roof, plain or with the windows of `lot`, which plays.
    #[inline(never)]
    fn slab(&mut self, of: &Turned, tall: i32, c: [u16; 3], plays: Option<Lot>) {
        let (eye, horizon) = (self.eye, 8 * self.eye.horizon);
        let (side, step) = of.meets();
        let lean = of.lean[1 - side];
        let over = eye.y - tall;
        let foot = horizon + under(eye.y, step);
        if foot < self.edge.at {
            self.fill(foot, lean, c[0]);
        }
        let brow = horizon + under(over, step);
        if brow < self.edge.at {
            if let Some(lot) = plays {
                let face = Face {
                    lot,
                    c: c[1],
                    step,
                    along: of.along(side, step),
                    tall,
                    now: true,
                };
                self.wall(&face, brow, lean);
            } else {
                self.upright(brow, lean, c[1]);
            }
        }
        if over > 0 {
            let (side, step) = of.leaves();
            let back = horizon + under(over, step);
            if back < self.edge.at {
                self.fill(back, of.lean[side], c[2]);
            }
        }
    }

    /// A building close by, of 4 by 4 parts whose heights its design picks:
    /// nothing of them is stored.
    #[cfg_attr(all(target_os = "none", not(clippy)), optimize(size))]
    #[inline(never)]
    fn parts(&mut self, lot: Lot, (coat, yard): (&Coat, u16), of: &Turned, tall: i32) {
        let (eye, horizon) = (self.eye, 8 * self.eye.horizon);
        let &Turned {
            low,
            from,
            to,
            d,
            lean,
        } = of;
        let (mut side, mut at) = of.meets();
        let end = to[0].min(to[1]);
        let own = shade((low[0] + eye.x) >> 10, (low[1] + eye.z) >> 10);
        let own = 27 + (lot.design() + own) % 6;
        let tower = lot.floors() > Lot::LOW;
        let shape = SHAPES[lot.design() as usize | usize::from(tower) << 3];
        // Seen from the other side.
        let turn = d.map(|d| if d < 0 { 3 } else { 0 });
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
                if foot < self.edge.at {
                    self.fill(foot, lean[1 - side], yard);
                }
                let brow = horizon + under(over, at);
                if brow < self.edge.at {
                    let light = (own * sun(lot.faces(), side)) >> 5;
                    let face = Face {
                        lot,
                        c: lit(coat.walls[0], light),
                        step: at,
                        along: of.along(side, at),
                        tall,
                        now: false,
                    };
                    self.wall(&face, brow, lean[1 - side]);
                }
                if over > 0 {
                    let back = horizon + under(over, out);
                    if back < self.edge.at {
                        let leaves = lean[usize::from(next[1] < next[0])];
                        self.tiles(lot, lit(coat.roof, own), (back, leaves), over, of);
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

    /// Water up to row `a`, the deep sea without a colour of its own, with
    /// its waves.
    #[inline(never)]
    fn water(&mut self, a: i32, lean: i32, color: Option<u16>) {
        let from = ((a + 4) >> 3).max(0);
        let rows = from as usize..self.row.max(0) as usize;
        let x = self.col();
        if rows.is_empty() {
            return self.done(a, lean);
        }
        let sky = &self.plate.sky;
        let near = color.map(|c| {
            let c = spread(c);
            // Toward black under the water's own shade, and toward white.
            let to = [(0, 26), (0, 28), (0, 30), (0, 32)];
            let white = [(SPREAD, 30), (SPREAD, 28), (SPREAD, 25), (SPREAD, 16)];
            let [[a, b, c1, d], [e, f, g, h]] =
                [to, white].map(|four| four.map(|(to, t)| blend(c, to, t)));
            [a, b, c1, d, e, f, g, h]
        });
        // Two of the field, each on its own way and half as fine as the one
        // before it: as the eye goes up, one comes in as the other goes, and
        // where one begins anew the other does not. A place of the first is
        // half a lot. The top five bits are the place, so a sum that runs
        // over begins the field anew by itself.
        let ([one, two], much) = sky.swell;
        let d = self.ray.d.map(|d| (d >> 5) as u32);
        let from_eye = [self.eye.x, self.eye.z].map(|v| (v as u32) << 9);
        // 26 and 19 of 32 are a turn by 36 degrees.
        let turned = |[u, v]: [u32; 2]| {
            let by = |a: u32, b: u32| a.wrapping_mul(26).wrapping_add(b.wrapping_mul(19));
            [by(u, v.wrapping_neg()), by(v, u)]
        };
        let up = |v: u32| v << (27 - one);
        let up_two = |v: u32| {
            if two < 22 {
                v << (22 - two)
            } else {
                v >> (two - 22)
            }
        };
        let ([dx, dz], [x0, z0]) = (d.map(up), from_eye.map(up));
        let ([dx2, dz2], [x2, z2]) = (turned(d).map(up_two), turned(from_eye).map(up_two));
        let last = HEIGHT as usize - 1;
        // The wind comes in gusts, eight waves wide: they are looked at every
        // sixteen rows, and push the waves about. Finer ones would push each
        // column its own way.
        let wide = [dx, dz].map(|d| (d as i32 >> 8) as u32);
        let from_far = [self.eye.x, self.eye.z].map(|v| (v as u32) << (28 - one));
        let gust = |y: usize| sky.gust(sky.far[y.min(last)].into(), wide, from_far);
        let waves = sky.waves.as_flattened();
        let at = |u: u32, v: u32| i32::from(waves[(u >> 27 | v >> 27 << 5) as usize & 1_023]);
        // How high the water is there, 128 to a shade.
        let high = |y: usize, wind: i32| {
            let far = u32::from(sky.far[y.min(last)]);
            let to = |d: u32, from: u32| d.wrapping_mul(far).wrapping_add(from);
            let blown = (wind as u32) << 13;
            let a = at(to(dx, x0).wrapping_add(blown), to(dz, z0));
            let b = at(to(dx2, x2).wrapping_add(blown), to(dz2, z2));
            (a << 4) + (b - a) * much + (wind >> 8) - 96
        };
        // The pattern, as what a row has more than the one before it.
        let steps = PATTERN[x & 3];
        let step = |n: usize| (steps >> (8 * (n & 3)) & 0xFF) as i32 / 2 - 64;
        let steps = [
            step(0) - step(3),
            step(1) - step(0),
            step(2) - step(1),
            step(3) - step(2),
        ];
        // The waves of every fourth row, and straight on between them.
        let start = from as usize & !3;
        let mut wind = gust(start & !15);
        let mut next = gust((start & !15) + 16);
        let mut more = (next - wind) >> 2;
        wind += more * (start as i32 >> 2 & 3);
        let (mut end, mut now) = (start, 0);
        loop {
            let then = high(end, wind);
            if end > start {
                let y = end - 4;
                let by = (then - now) >> 2;
                let mut v = now + step(3);
                let shades = |y: usize| {
                    near.as_ref()
                        .unwrap_or(&sky.sea[y / 2 % (HEIGHT as usize / 2)])
                };
                if y >= rows.start && end <= rows.end {
                    let Some(four) = self.out[y..].first_chunk_mut::<4>() else {
                        break;
                    };
                    let (one, two) = (shades(y), shades(y + 2));
                    let a = v + by + steps[0];
                    let b = a + by + steps[1];
                    let c = b + by + steps[2];
                    let d = c + by + steps[3];
                    four[0][x] = one[eighth(a)];
                    four[1][x] = one[eighth(b)];
                    four[2][x] = two[eighth(c)];
                    four[3][x] = two[eighth(d)];
                } else {
                    for (i, step) in steps.into_iter().enumerate() {
                        v += by + step;
                        if rows.contains(&(y + i)) {
                            self.out[y + i][x] = shades(y + i)[eighth(v)];
                        }
                    }
                }
                if end >= rows.end {
                    break;
                }
                if end & 15 == 0 {
                    wind = next;
                    next = gust(end + 16);
                    more = (next - wind) >> 2;
                }
            }
            now = then;
            wind += more;
            end += 4;
        }
        self.done(a, lean);
    }

    /// A street through the lot at `x` and `z`, which the ray is on from
    /// `at` to `out`: a strip that goes the street's way, its line, and beside
    /// it the ground that was there before.
    #[cfg_attr(all(target_os = "none", not(clippy)), optimize(size))]
    #[inline(never)]
    fn road(
        &mut self,
        lot: Lot,
        (x, z): (i32, i32),
        mid: [i32; 2],
        (at, out, leaves): (i32, i32, i32),
        (lines, k): (bool, usize),
    ) {
        let (eye, horizon) = (self.eye, 8 * self.eye.horizon);
        let flat = &self.plate.flats[k];
        let (row, side) = (self.row, self.side);
        let to = |step: i32| horizon + under(eye.y, step.clamp(at, out).max(1));
        let end = to(out);
        if !lines {
            let c = if lot.is_street() { flat.walls[0] } else { side };
            return self.fill(end, leaves, c);
        }
        let (way, off) = lot.runs();
        // Square to its way, a quarter turn on.
        let [c, s] = WAYS[way];
        let mid = [mid[0] - s * off / 4, mid[1] + c * off / 4];
        let of = Turned::new(&self.ray, way, mid, [LOT, STREET_HALF]);
        for (step, lean, c) in [
            (of.from[1], of.lean[1], side),
            (of.to[1], of.lean[1], flat.walls[0]),
            (out, leaves, side),
        ] {
            let a = to(step);
            if a < self.edge.at {
                self.fill(a, lean, c);
            }
        }
        let of = Turned::new(&self.ray, way, mid, LINE);
        let (_, near) = of.meets();
        let far = of.to[0].min(of.to[1]);
        if near < far && far > at && near < out {
            // Someone drives here at night.
            let light = (self.shine.run >> 2).wrapping_sub((x + z) as u32) & 7 == 0;
            let c = if light { flat.ground } else { flat.walls[1] };
            let [foot, far, end] = [to(near), to(far), end].map(|v| (v + 4) >> 3);
            let (a, b) = (far.min(foot - 1).max(end).max(0), foot.min(row));
            if a < b {
                self.paint(a, b, c);
            }
        }
    }

    /// A wall up to its `brow`: darker toward its foot, and with its
    /// windows.
    #[cfg_attr(all(target_os = "none", not(clippy)), optimize(size))]
    #[inline(never)]
    fn wall(&mut self, face: &Face, top: i32, lean: i32) {
        let (foot, brow) = (self.row, (top + 4) >> 3);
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
        let kind = if now { 0 } else { lot.design() >> 1 };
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
        let x = self.col();
        // The lowest row's step first.
        let mut steps = PATTERN[x & 3].rotate_left(8 * (3 - (y as u32 & 3)));
        let rows = brow.max(0) as usize..foot as usize;
        for r in self.out.get_mut(rows).unwrap_or_default().iter_mut().rev() {
            if high >= until {
                (window, until) = turn(high);
            }
            r[x] = match window {
                Some(c) => c,
                None => faint(s, (shade + (steps >> 24)) >> 8),
            };
            high += step;
            steps = steps.rotate_left(8);
            shade = shade.wrapping_add_signed(less);
        }
        self.done(top, lean);
    }

    /// A roof close by up to row `a`, `over` under the eye, of tiles in
    /// slightly different shades.
    #[inline(never)]
    fn tiles(&mut self, lot: Lot, c: u16, (a, lean): (i32, i32), over: i32, of: &Turned) {
        let seed = lot.seed() << 10;
        let shades = [27, 28, 29, 30].map(|a| lit(c, a));
        let (d, low) = (of.d, of.low);
        let (mut last, mut c) = (64, c);
        let from = ((a + 4) >> 3).max(0);
        let x = self.col();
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
        self.done(a, lean);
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
        let end = 8 * eye.horizon + under(eye.y, out);
        if end < self.edge.at {
            self.water(end, 0, None);
        }
        (place.x, place.z, place.at) = (to[0], to[1], out);
    }
}
