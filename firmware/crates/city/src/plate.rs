//! The whole library as one city, a building for each song: thousands of low
//! blocks on a dark plate, in the colour of their neighborhood, and the
//! songs already heard alight among them.
//!
//! A lot is 16 bits, so the city of 10,000 songs is 20 KB. As on the street,
//! a ray a column goes from lot to lot and paints from the bottom of the
//! screen up, and the strips are drawn from the last to the first.

use crate::{Angle, FOCAL, HEIGHT, Rgb, STRIP, WIDTH, add, cos, hash, lit, mix, pack, sin};

/// A lot's side, in 1,024ths of a lot.
pub const LOT: i32 = 1_024;
/// A floor's height, and a window's width with its wall.
const FLOOR: i32 = 150;
const PANE: i32 = 146;
/// Shades of haze.
const HAZE: usize = 16;
/// Neighborhoods have one of 16 colours.
pub const HUES: usize = 16;

/// A song's building: its neighborhood's colour, whether it is alight, its
/// height from the song's length, its shape from the seed of its sound.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Lot(u16);

impl Lot {
    /// No building.
    pub const NONE: Lot = Lot(0);
    const ALIGHT: u16 = 1 << 7;

    pub const fn new(hue: u8, seconds: u32, seed: u8) -> Lot {
        // 1 to 7: a floor for every 50 seconds.
        let tall = seconds / 50 + 1;
        let tall = if tall > 7 { 7 } else { tall };
        Lot((hue as u16 & 15) << 3 | tall as u16 | (seed as u16) << 8)
    }

    #[must_use]
    pub const fn alight(self, on: bool) -> Lot {
        Lot(if on {
            self.0 | Self::ALIGHT
        } else {
            self.0 & !Self::ALIGHT
        })
    }

    const fn is_alight(self) -> bool {
        self.0 & Self::ALIGHT != 0
    }

    const fn hue(self) -> usize {
        (self.0 >> 3 & 15) as usize
    }

    const fn floors(self) -> i32 {
        (self.0 & 7) as i32 + 1
    }

    const fn seed(self) -> u32 {
        (self.0 >> 8) as u32
    }
}

/// The buildings' walls on their lots along x, from the lower corner: long
/// blocks, and houses with a yard to one side.
const ACROSS: [[(i32, i32); 4]; 2] = both([(0, LOT), (60, LOT), (0, 800), (150, 880)]);
/// And along z.
const DEEP: [[(i32, i32); 4]; 2] = both([(120, 860), (60, 640), (260, 930), (160, 740)]);

/// The walls as a ray meets them that goes up along the lot, and down.
const fn both(up: [(i32, i32); 4]) -> [[(i32, i32); 4]; 2] {
    let mut down = up;
    let mut i = 0;
    while i < 4 {
        down[i] = (LOT - up[i].1, LOT - up[i].0);
        i += 1;
    }
    [up, down]
}
/// The tallest there is: the one playing.
const TALLEST: i32 = 8 * FLOOR * 3 / 2;

/// A place on the plate, in lots.
pub type Spot = (i16, i16);

/// The city: rows of `wide` lots.
#[derive(Clone, Copy)]
pub struct City<'a> {
    pub wide: i32,
    pub lots: &'a [Lot],
    /// 0 to 256 of their height, while the city is built anew.
    pub rise: i32,
}

impl City<'_> {
    const fn long(&self) -> i32 {
        self.lots.len() as i32 / self.wide
    }

    #[inline(always)]
    fn at(&self, x: i32, z: i32) -> Lot {
        self.lots[(z * self.wide + x) as usize]
    }

    /// The height of the roof at `spot`.
    pub fn roof(&self, spot: Spot) -> i32 {
        self.at(i32::from(spot.0), i32::from(spot.1)).floors() * FLOOR
    }
}

/// Where the eye is, in 1,024ths of a lot.
#[derive(Clone, Copy, Debug, Default)]
pub struct Eye {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub yaw: Angle,
    /// The horizon's row: over the screen's middle, the eye looks down.
    pub horizon: i32,
}

/// What the city shows of the listening.
#[derive(Clone, Copy)]
pub struct Shine<'a> {
    /// The neighborhoods' colours, and how much of 256 each has now.
    pub hues: &'a [Rgb; HUES],
    pub light: &'a [u8; HUES],
    /// The colour of the air far off.
    pub air: Rgb,
    /// The song playing, and the music's levels.
    pub now: Option<Spot>,
    pub levels: &'a [u8],
    /// The songs heard, the last one first: they glow, and a line runs
    /// through the last few.
    pub heard: &'a [Spot],
    /// How much of 256 of the line from the last song is there.
    pub line: i32,
    /// From this row on it is dimmed, for words.
    pub words: i32,
}

/// Songs back that the line goes through, and its points for each.
const HOPS: usize = 7;
const POINTS: usize = 20;
const GLOWS: usize = 40;

#[derive(Clone, Copy, Debug, Default)]
struct Glow {
    x: i16,
    y: i16,
    r: i16,
    color: u16,
}

/// A column's way over the plate.
#[derive(Clone, Copy, Debug, Default)]
struct Column {
    /// Rows from here down are drawn.
    row: i16,
    x: i16,
    z: i16,
    /// How far the ray has come, in rows' measure: see [`under`].
    at: i32,
    ray: Ray,
}

/// The colours of a building in one shade of haze.
#[derive(Clone, Copy, Debug, Default)]
struct Coat {
    roof: u16,
    /// The walls along x and along z.
    walls: [u16; 2],
    ground: u16,
}

pub struct Plate {
    columns: [Column; WIDTH],
    /// The coats, asleep and alight.
    coats: [[[Coat; HAZE]; HUES]; 2],
    glows: [Glow; GLOWS],
    glowing: usize,
    line: [[(i16, i16); POINTS + 1]; HOPS],
    hops: usize,
    /// One over how far the haze reaches.
    haze: u32,
    reach: i32,
}

impl Default for Plate {
    fn default() -> Self {
        Self::EMPTY
    }
}

/// How a column's ray runs: per unit of the measure, 65,536ths of a lot
/// along x and z, and the measure from one lot to the next along each.
#[derive(Clone, Copy, Debug, Default)]
struct Ray {
    d: [i32; 2],
    lot: [i32; 2],
}

impl Ray {
    fn new((s, c): (i32, i32), x: i32) -> Ray {
        let sx = x - WIDTH as i32 / 2;
        let d = [sx * c + FOCAL * s, FOCAL * c - sx * s].map(|d| if d == 0 { 1 } else { d });
        // A ray along a street never meets its walls: far is far enough.
        let lot = d.map(|d| ((LOT as u32) << 18).div_ceil(d.unsigned_abs()).min(1 << 20) as i32);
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
        (u64::from(far as u32) * self.lot[i] as u64 >> 10).min(1 << 26) as i32
    }

    #[inline(always)]
    fn at(&self, i: usize, step: i32) -> i32 {
        (i64::from(step) * i64::from(self.d[i]) >> 18) as i32
    }
}

/// Rows from the horizon to what is `d` under the eye.
#[inline(always)]
const fn under(d: i32, step: i32) -> i32 {
    d * 256 / step
}

impl Plate {
    pub const EMPTY: Plate = Plate {
        columns: [Column {
            row: 0,
            x: 0,
            z: 0,
            at: 0,
            ray: Ray {
                d: [0; 2],
                lot: [0; 2],
            },
        }; WIDTH],
        coats: [[[Coat {
            roof: 0,
            walls: [0; 2],
            ground: 0,
        }; HAZE]; HUES]; 2],
        glows: [Glow {
            x: 0,
            y: 0,
            r: 0,
            color: 0,
        }; GLOWS],
        glowing: 0,
        line: [[(0, 0); POINTS + 1]; HOPS],
        hops: 0,
        haze: 0,
        reach: 0,
    };

    /// Starts a frame.
    pub fn start(&mut self, city: &City, eye: &Eye, shine: &Shine) {
        // From higher up one sees further.
        let reach = (22 * LOT + eye.y * 2).min(130 * LOT);
        self.reach = reach * 256 / FOCAL;
        self.haze = ((HAZE as u32) << 20) / self.reach.unsigned_abs();
        for (h, &hue) in shine.hues.iter().enumerate() {
            let light = i32::from(shine.light[h]);
            for k in 0..HAZE {
                // The haze takes the far half, most of it at the end.
                let far = (k * k * 256 / (HAZE * HAZE)) as i32;
                let coat = |v: i32| pack(mix(mix([0; 3], hue, v), shine.air, far));
                self.coats[0][h][k] = Coat {
                    roof: coat(light),
                    walls: [coat(light * 5 / 8), coat(light * 3 / 8)],
                    ground: coat(light / 9),
                };
                // Alight it hardly fades, and the roof is nearly white.
                let coat = |v: i32| pack(mix(mix(hue, [255; 3], v), shine.air, far * 2 / 5));
                self.coats[1][h][k] = Coat {
                    roof: coat(105),
                    walls: [coat(40), coat(0)],
                    ground: self.coats[0][h][k].ground,
                };
            }
        }
        // Nothing before this comes up into the picture.
        let from = (eye.y - TALLEST).max(0) * 256 / (HEIGHT - eye.horizon).max(1);
        let from = from.max(200);
        let turn = (sin(eye.yaw) >> 4, cos(eye.yaw) >> 4);
        for (x, col) in self.columns.iter_mut().enumerate() {
            let ray = Ray::new(turn, x as i32);
            *col = Column {
                row: HEIGHT as i16,
                x: (eye.x + ray.at(0, from)).div_euclid(LOT) as i16,
                z: (eye.z + ray.at(1, from)).div_euclid(LOT) as i16,
                at: from,
                ray,
            };
        }
        self.hang(city, eye, shine);
    }

    /// Places the glows and the line.
    fn hang(&mut self, city: &City, eye: &Eye, shine: &Shine) {
        let (s, c) = (sin(eye.yaw) >> 4, cos(eye.yaw) >> 4);
        // A place's column and row, and the pixels a lot has there.
        let see = |x: i32, y: i32, z: i32| {
            let (x, z) = (x - eye.x, z - eye.z);
            let depth = (z >> 2) * c + (x >> 2) * s >> 8;
            (depth > 300).then(|| {
                let across = (x >> 2) * c - (z >> 2) * s >> 8;
                (
                    (WIDTH as i32 / 2 + across * FOCAL / depth).clamp(-2_000, 2_000),
                    (eye.horizon + (eye.y - y) * FOCAL / depth).clamp(-2_000, 2_000),
                    LOT * FOCAL / depth,
                )
            })
        };
        let middle = |spot: Spot| {
            (
                i32::from(spot.0) * LOT + LOT / 2,
                i32::from(spot.1) * LOT + LOT / 2,
            )
        };
        let mut n = 0;
        for &spot in shine.heard {
            let now = shine.now == Some(spot);
            let (x, z) = middle(spot);
            let Some((x, y, size)) = see(x, city.roof(spot) * 3 / 4 * city.rise >> 8, z) else {
                continue;
            };
            let beat = i32::from(shine.levels.get(2).copied().unwrap_or(0));
            let r = if now {
                (size * 2 + 9) * (200 + beat / 2) >> 8
            } else {
                size + 2
            };
            let r = r.min(62);
            if n == GLOWS
                || r < 4
                || !(-r..WIDTH as i32 + r).contains(&x)
                || !(-r..HEIGHT + r).contains(&y)
            {
                continue;
            }
            let hue = shine.hues[city.at(i32::from(spot.0), i32::from(spot.1)).hue()];
            let color = if now {
                mix(hue, [255; 3], 100)
            } else {
                mix([0; 3], hue, 190)
            };
            self.glows[n] = Glow {
                x: x as i16,
                y: y as i16,
                r: r as i16,
                color: pack(color),
            };
            n += 1;
        }
        self.glowing = n;
        // The line leaps from roof to roof.
        self.hops = 0;
        for two in shine.heard.windows(2).take(HOPS) {
            let ((tx, tz), (fx, fz)) = (middle(two[0]), middle(two[1]));
            let (dx, dz) = (tx - fx, tz - fz);
            let high = (dx.abs().max(dz.abs()) / 5).min(9 * LOT);
            for (i, p) in self.line[self.hops].iter_mut().enumerate() {
                let i = i as i32;
                let n = POINTS as i32;
                let up = 500 + high * 4 * i / n * (n - i) / n;
                *p = see(fx + dx / n * i, up, fz + dz / n * i)
                    .map_or((i16::MIN, 0), |(x, y, _)| (x as i16, y as i16));
            }
            self.hops += 1;
        }
    }

    /// Draws the strip of rows from `top` on: the lowest strip first.
    pub fn draw(&mut self, city: &City, eye: &Eye, shine: &Shine, top: i32, out: &mut [u16]) {
        let end = top + (out.len() / WIDTH) as i32;
        debug_assert!(end - top <= STRIP as i32);
        // The air and the night over it, by rows; a pattern hides the steps
        // between so few dark shades.
        let mut sky = [[0; 4]; STRIP];
        for (four, y) in sky.iter_mut().zip(top..end) {
            let up = (eye.horizon - y).clamp(0, 52) * 5;
            let c = mix(shine.air, [5, 5, 9], up.min(256));
            *four = core::array::from_fn(|x| {
                let n = (DITHER[(y & 3) as usize][x] >> 2) as u8;
                pack(c.map(|v| v.saturating_add(n)))
            });
        }
        for x in 0..WIDTH {
            let mut col = self.columns[x];
            let mut run = Run {
                out: &mut *out,
                x,
                top,
                end,
                city,
                eye,
                shine,
                plate: self,
                ray: col.ray,
                sky: &sky,
            };
            run.column(&mut col);
            self.columns[x] = col;
        }
        for (k, hop) in self.line[..self.hops].iter().enumerate() {
            let shown = if k == 0 { shine.line } else { 256 };
            let c = pack(mix([0; 3], [150, 130, 120], 256 - 34 * k as i32));
            trace(hop, shown, c, top, end, out);
        }
        for g in &self.glows[..self.glowing] {
            g.draw(top, end, out);
        }
        for (row, y) in out.chunks_mut(WIDTH).zip(top..) {
            if y >= shine.words {
                let some = y < shine.words + 8;
                for p in row {
                    let half = *p >> 1 & 0x7BEF;
                    let most = half >> 1 & 0x7BEF;
                    *p = if some {
                        half + most
                    } else {
                        most + (most >> 1 & 0x7BEF)
                    };
                }
            }
        }
    }
}

/// A hop's line up to `shown` of 256 of it.
fn trace(hop: &[(i16, i16)], shown: i32, c: u16, top: i32, end: i32, out: &mut [u16]) {
    let most = shown as usize * POINTS / 256;
    for two in hop[..=most.min(POINTS)].windows(2) {
        let [(ax, ay), (bx, by)] = [two[0], two[1]].map(|(x, y)| (i32::from(x), i32::from(y)));
        if ax == i32::from(i16::MIN)
            || bx == i32::from(i16::MIN)
            || ay.max(by) < top
            || ay.min(by) >= end
        {
            continue;
        }
        let n = (bx - ax).abs().max((by - ay).abs()).max(1);
        if n > 600 {
            continue;
        }
        let (dx, dy) = ((bx - ax) * 65_536 / n, (by - ay) * 65_536 / n);
        for i in 0..n {
            let (x, y) = (ax + (dx * i >> 16), ay + (dy * i >> 16));
            if (0..WIDTH as i32).contains(&x) && (top..end).contains(&y) {
                let p = &mut out[(y - top) as usize * WIDTH + x as usize];
                *p = add(*p, c);
            }
        }
    }
}

const DITHER: [[i32; 4]; 4] = [
    [0, 16, 4, 20],
    [24, 8, 28, 12],
    [6, 22, 2, 18],
    [30, 14, 26, 10],
];

impl Glow {
    fn draw(&self, top: i32, end: i32, out: &mut [u16]) {
        let (cx, cy, r) = (i32::from(self.x), i32::from(self.y), i32::from(self.r));
        let all = 256 * 4_096 / (r * r);
        for y in (cy - r).max(top)..(cy + r).min(end) {
            let left = r * r - (y - cy) * (y - cy);
            let row = &mut out[(y - top) as usize * WIDTH..][..WIDTH];
            let from = (cx - r).max(0);
            for (p, x) in row[from as usize..].iter_mut().zip(from..cx + r) {
                let near = left - (x - cx) * (x - cx);
                if near > 0 {
                    // Bright in the middle, falling off as its square.
                    let a = near * all >> 12;
                    // Of 512; the pattern hides the steps between.
                    let a = a * a >> 7;
                    let step = DITHER[(y & 3) as usize][(x & 3) as usize];
                    *p = add(*p, lit(self.color, (a + step >> 5) as u32, 0));
                }
            }
        }
    }
}

struct Run<'o, 'l> {
    out: &'o mut [u16],
    x: usize,
    top: i32,
    end: i32,
    city: &'l City<'l>,
    eye: &'l Eye,
    shine: &'l Shine<'l>,
    plate: &'l Plate,
    ray: Ray,
    sky: &'l [[u16; 4]; STRIP],
}

impl Run<'_, '_> {
    /// The strip's part of rows `a..b` of the column: its first row, the
    /// place of its pixel, and how many.
    #[inline(always)]
    fn part(&self, a: i32, b: i32) -> (i32, usize, i32) {
        let (a, b) = (a.max(self.top), b.min(self.end));
        (a, ((a - self.top) * WIDTH as i32) as usize + self.x, b - a)
    }

    #[inline(always)]
    fn fill(&mut self, a: i32, b: i32, c: u16) {
        let (_, mut at, mut n) = self.part(a, b);
        while n > 0 {
            self.out[at] = c;
            at += WIDTH;
            n -= 1;
        }
    }

    fn column(&mut self, col: &mut Column) {
        let (eye, city, top) = (self.eye, self.city, self.top);
        let (wide, long) = (city.wide, city.long());
        let on = self.ray.d.map(|d| if d < 0 { -1 } else { 1 });
        while i32::from(col.row) > top {
            if col.at >= self.plate.reach {
                self.beyond(i32::from(col.row));
                return;
            }
            let (mut x, mut z) = (i32::from(col.x), i32::from(col.z));
            if x as u32 >= wide as u32 || z as u32 >= long as u32 {
                self.outside(col, i32::from(col.row), on);
                continue;
            }
            // Where the ray leaves the lot, along each.
            let far =
                |i: usize, v: i32, eye: i32| self.ray.to(i, (v + i32::from(on[i] > 0)) * LOT - eye);
            let (mut ex, mut ez) = (far(0, x, eye.x), far(1, z, eye.z));
            let (lx, lz) = (self.ray.lot[0], self.ray.lot[1]);
            let (mut at, mut row) = (col.at, i32::from(col.row));
            let mut i = z * wide + x;
            let next = on[1] * wide;
            let shapes = [
                &ACROSS[usize::from(on[0] < 0)],
                &DEEP[usize::from(on[1] < 0)],
            ];
            // From lot to lot, as long as it is on the plate.
            loop {
                let out = ex.min(ez).max(at + 1);
                let lot = city.lots[i as usize];
                let (step, leaves, tall, across);
                if lot.0 & 7 == 0 {
                    (step, leaves, tall, across) = (0, 0, 0, false);
                } else {
                    let (ax, bx) = shapes[0][usize::from(lot.0 >> 8 & 3)];
                    let (az, bz) = shapes[1][usize::from(lot.0 >> 10 & 3)];
                    let (inx, inz) = (ex - lx, ez - lz);
                    let (ax, az) = (inx + (lx * ax >> 10), inz + (lz * az >> 10));
                    across = ax > az;
                    step = ax.max(az);
                    leaves = (inx + (lx * bx >> 10)).min(inz + (lz * bz >> 10));
                    tall = lot.floors() * city.rise * FLOOR >> 8;
                }
                let end = eye.horizon + under(eye.y, out);
                let built = step >= 200 && step < leaves;
                // The highest row of it; most are behind others.
                let peak = if built {
                    let over = eye.y - tall;
                    (eye.horizon + under(over, if over > 0 { leaves } else { step })).min(end)
                } else {
                    end
                };
                let playing = lot.is_alight() && self.shine.now == Some((x as i16, z as i16));
                if peak < row || playing {
                    let k = (at as u32 * self.plate.haze >> 20).min(HAZE as u32 - 1) as usize;
                    let coat = self.plate.coats[usize::from(lot.is_alight())][lot.hue()][k];
                    let reached = if built {
                        // The one playing stands out.
                        let tall = if playing { tall * 3 / 2 } else { tall };
                        self.building(
                            lot,
                            &coat,
                            row,
                            (step, leaves),
                            (end, tall),
                            across,
                            playing,
                            (x, z),
                        )
                    } else {
                        self.fill(end, row, coat.ground);
                        end
                    };
                    if reached < top {
                        // The next strip goes on with it.
                        *col = Column {
                            row: top as i16,
                            x: x as i16,
                            z: z as i16,
                            at,
                            ..*col
                        };
                        return;
                    }
                    row = reached.min(row);
                }
                at = out;
                let off;
                if ex < ez {
                    x += on[0];
                    i += on[0];
                    ex += lx;
                    off = x as u32 >= wide as u32;
                } else {
                    z += on[1];
                    i += next;
                    ez += lz;
                    off = z as u32 >= long as u32;
                }
                if off || at >= self.plate.reach || row <= top {
                    break;
                }
            }
            *col = Column {
                row: row as i16,
                x: x as i16,
                z: z as i16,
                at,
                ..*col
            };
        }
    }

    /// A building between `step` and `leaves`, and its lot's ground up to
    /// row `end`: the row it all reaches up to.
    #[allow(clippy::too_many_arguments)]
    fn building(
        &mut self,
        lot: Lot,
        coat: &Coat,
        row: i32,
        (step, leaves): (i32, i32),
        (end, tall): (i32, i32),
        across: bool,
        now: bool,
        (x, z): (i32, i32),
    ) -> i32 {
        let eye = self.eye;
        let over = eye.y - tall;
        let foot = (eye.horizon + under(eye.y, step)).min(row);
        let brow = eye.horizon + under(over, step);
        let back = if over > 0 {
            eye.horizon + under(over, leaves)
        } else {
            brow
        };
        self.fill(foot, row, coat.ground);
        let near = step < 11_000;
        let low = [x * LOT - eye.x, z * LOT - eye.z];
        if brow < foot.min(self.end) {
            let c = if now {
                0xFFFF
            } else {
                coat.walls[usize::from(across)]
            };
            if near {
                let i = usize::from(across);
                let along = self.ray.at(i, step) - low[i];
                self.wall(lot, c, (brow, foot), step, along, now);
            } else {
                self.fill(brow, foot, c);
            }
        }
        if back < brow.min(self.end) {
            let c = if now { 0xFFFF } else { coat.roof };
            if near && !now {
                self.tiles(lot, c, (back, brow.min(row)), tall, low);
            } else {
                self.fill(back, brow.min(row), c);
            }
        }
        let behind = back.min(brow);
        self.fill(end, behind.min(row), coat.ground);
        behind.min(end)
    }

    /// A wall close by: darker toward its foot, and with its windows.
    fn wall(
        &mut self,
        lot: Lot,
        c: u16,
        (brow, foot): (i32, i32),
        step: i32,
        along: i32,
        now: bool,
    ) {
        let seed = lot.seed();
        let pane = along / PANE;
        let glass = (26..120).contains(&(along - pane * PANE));
        let hue = self.shine.hues[lot.hue()];
        let light = pack(mix(hue, [255, 220, 160], 70));
        let some = if lot.is_alight() { 11 } else { 4 };
        let floors = if now {
            lot.floors() * 3 / 2
        } else {
            lot.floors()
        };
        // The one playing shows the music: a column of windows a level.
        let level = self.shine.levels.get((pane as usize * 3 + 1) % 24).copied();
        let up = i32::from(level.unwrap_or(0)) * (floors + 1) >> 8;
        let dark = if now { pack(mix([0; 3], hue, 150)) } else { c };
        let (y, mut at, n) = self.part(brow, foot);
        // How high up the wall the row is, and how dark: both by the row.
        let mut high = (self.eye.y << 8) - (y - self.eye.horizon) * step;
        let less = 17 * 256 / (foot - brow).max(1);
        let mut shade = 15 * 256 + (foot - y) * less;
        let glass = glass && step < 9_500;
        // The floor the row is on, and whether its window is lit.
        let mut floor = high.div_euclid(FLOOR << 8);
        let on = |floor: i32| {
            let h = hash(seed << 12 ^ (pane as u32 & 63) << 6 ^ floor as u32) & 15;
            glass && (0..floors).contains(&floor) && if now { floor < up } else { h < some }
        };
        let mut lamp = on(floor);
        let mut base = (floor * FLOOR) << 8;
        for _ in 0..n {
            if high < base {
                floor -= 1;
                base -= FLOOR << 8;
                lamp = on(floor);
            }
            self.out[at] = if lamp && (40 << 8..118 << 8).contains(&(high - base)) {
                if now { 0xFFFF } else { light }
            } else {
                lit(dark, (shade >> 8) as u32, 0)
            };
            at += WIDTH;
            high -= step;
            shade -= less;
        }
    }

    /// A roof close by, of tiles in slightly different shades.
    fn tiles(&mut self, lot: Lot, c: u16, (a, b): (i32, i32), tall: i32, low: [i32; 2]) {
        let (ray, over) = (self.ray, self.eye.y - tall);
        let horizon = self.eye.horizon;
        let seed = lot.seed() << 10;
        let shades = [24, 27, 29, 32].map(|a| lit(c, a, 0));
        let (y, mut at, n) = self.part(a, b);
        let (mut last, mut c) = ((8, 8), c);
        for y in y..y + n {
            // Near enough that 32 bits do.
            let half = over * 128 / (y - horizon).max(1);
            let u = ((half * ray.d[0] >> 17) - low[0]) as u32 >> 7 & 7;
            let v = ((half * ray.d[1] >> 17) - low[1]) as u32 >> 7 & 7;
            if (u, v) != last {
                last = (u, v);
                c = shades[(hash(seed ^ u << 5 ^ v) & 3) as usize];
            }
            self.out[at] = c;
            at += WIDTH;
        }
    }

    /// Off the plate: dark ground, with a line each 8 lots.
    fn outside(&mut self, col: &mut Column, row: i32, on: [i32; 2]) {
        let (eye, ray, city) = (self.eye, self.ray, self.city);
        let (x, z) = (i32::from(col.x), i32::from(col.z));
        let (bx, bz) = (x >> 3, z >> 3);
        // The next edge along each: of 8 lots, or of the plate before it.
        let next = |v: i32, b: i32, on: i32, most: i32| {
            if on > 0 {
                let e = (b + 1) << 3;
                if v < 0 {
                    e.min(0)
                } else if v < most {
                    e.min(most)
                } else {
                    e
                }
            } else {
                let e = b << 3;
                if v >= most {
                    e.max(most)
                } else if v >= 0 {
                    e.max(0)
                } else {
                    e
                }
            }
        };
        let nx = next(x, bx, on[0], city.wide);
        let nz = next(z, bz, on[1], city.long());
        let (ex, ez) = (ray.to(0, nx * LOT - eye.x), ray.to(1, nz * LOT - eye.z));
        let out = ex.min(ez).max(col.at + 1);
        let end = eye.horizon + under(eye.y, out);
        // Where the ray is then, for the lot it comes into: before the edge
        // it has not met.
        let within = |v: i32, from: i32, edge: i32, on: i32| {
            if on > 0 {
                v.clamp(from, edge - 1)
            } else {
                v.clamp(edge, from)
            }
        };
        let to = if ex < ez {
            let z = (ray.at(1, ex) + eye.z).div_euclid(LOT);
            (
                if on[0] > 0 { nx } else { nx - 1 },
                within(z, i32::from(col.z), nz, on[1]),
            )
        } else {
            let x = (ray.at(0, ez) + eye.x).div_euclid(LOT);
            (
                within(x, i32::from(col.x), nx, on[0]),
                if on[1] > 0 { nz } else { nz - 1 },
            )
        };
        let k = ((col.at as u32 * self.plate.haze) >> 20).min(HAZE as u32 - 1) as i32;
        let haze = k * k;
        let edge = (0..=city.wide).contains(&if ex < ez { nx } else { to.0 })
            && (0..=city.long()).contains(&if ex < ez { to.1 } else { nz })
            && if ex < ez {
                nx == 0 || nx == city.wide
            } else {
                nz == 0 || nz == city.long()
            };
        let line = if edge { [130, 140, 175] } else { [24, 26, 36] };
        let air = self.shine.air;
        self.fill(end + 1, row, pack(mix([8, 8, 13], air, haze)));
        if end < row {
            self.fill(end, end + 1, pack(mix(line, air, haze)));
        }
        if end < self.top {
            col.row = self.top as i16;
            return;
        }
        col.row = end.min(row) as i16;
        col.at = out;
        (col.x, col.z) = (to.0 as i16, to.1 as i16);
    }

    /// Past what the haze lets through: the air, and the night over it.
    fn beyond(&mut self, row: i32) {
        let (y, mut at, n) = self.part(0, row);
        for y in y..y + n {
            self.out[at] = self.sky[(y - self.top) as usize][self.x & 3];
            at += WIDTH;
        }
    }
}
