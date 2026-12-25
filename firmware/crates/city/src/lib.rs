//! The library as a street at night, in three dimensions: an album is a
//! building with its cover on the front, and the camera rides past them.
//!
//! No frame is held. [`View::new`] casts one ray for each of the screen's
//! 240 columns and notes what it meets: a front or the side of a building
//! in the first row, a building of the second row over it, and the skyline.
//! [`View::draw`] then fills any strip of rows from those notes, column by
//! column, and the wet road mirrors what stands on it. Whole numbers only.

#![no_std]

pub mod land;
mod ride;

pub use ride::{FLOOR_ROWS, Ride, Scene, floors_for, height_of, row_of_floor};

/// Pixels across the panel and down.
pub const WIDTH: usize = 240;
pub const HEIGHT: i32 = 320;

/// A length of the world, in 256ths of a floor of a building.
type Len = i32;
const fn floors(n: i32) -> Len {
    n * 256
}

/// From the street's middle to the fronts.
const FRONT: Len = floors(6);
/// The kerb, from the middle.
const KERB: Len = floors(9) / 2;
/// A building with the alley after it, along one side.
const LOT: Len = floors(12);
const WIDE: Len = floors(10);
/// How deep a building goes back from its front.
const DEEP: Len = floors(9);
/// The second row's fronts.
const BEHIND: Len = floors(26);
/// The cover on a front: from the left edge, from the ground, and its side.
const COVER_IN: Len = floors(1);
const COVER_UP: Len = floors(1);
const COVER: Len = floors(8);
/// Pixels to a unit of the view's depth: 65 degrees across.
const FOCAL: i32 = 190;
/// The horizon's row.
const HORIZON: i32 = 206;
/// Floors a pixel spans where the haze has taken all, 65,536ths.
const FAR: i32 = 40_000;

/// Whole turns are 65,536.
pub type Angle = i32;

/// The sine, 16,384ths, within 30 of it (Bhaskara's fraction).
pub fn sin(a: Angle) -> i32 {
    let half = a & 0x7FFF;
    let q = (half * (0x8000 - half)) >> 18;
    let v = (q << 18) / (5 * 4096 - 4 * q);
    if a & 0x8000 == 0 { v } else { -v }
}

pub fn cos(a: Angle) -> i32 {
    sin(a + 0x4000)
}

fn hash(mut x: u32) -> u32 {
    x = (x ^ x >> 15).wrapping_mul(0x2C1B_3C6D);
    x = (x ^ x >> 12).wrapping_mul(0x297A_2D39);
    x ^ x >> 15
}

/// A colour of 8 bits a part.
pub type Rgb = [u8; 3];

/// `a` with `t` of 256 of the way to `b`.
fn mix(a: Rgb, b: Rgb, t: i32) -> Rgb {
    core::array::from_fn(|i| {
        let (a, b) = (i32::from(a[i]), i32::from(b[i]));
        (a + ((b - a) * t >> 8)) as u8
    })
}

fn pack([r, g, b]: Rgb) -> u16 {
    u16::from(r >> 3) << 11 | u16::from(g >> 2) << 5 | u16::from(b >> 3)
}

/// A colour's parts with room between them: green at 21, red at 11, blue at 0.
const SPREAD: u32 = 0x07E0_F81F;

/// `c` with `a` of 32 of its light, and `add`, spread, on top.
#[inline(always)]
fn lit(c: u16, a: u32, add: u32) -> u16 {
    let s = (u32::from(c) | u32::from(c) << 16) & SPREAD;
    let v = ((s * a) >> 5 & SPREAD) + add;
    (v | v >> 16) as u16
}

/// `a` plus `b`, each part held at its most.
#[inline(always)]
fn add(a: u16, b: u16) -> u16 {
    let part = |shift: u32, most: u16| {
        let v = (a >> shift & most) + (b >> shift & most);
        (if v > most { most } else { v }) << shift
    };
    part(11, 31) | part(5, 63) | part(0, 31)
}

/// An album as the street needs it.
#[derive(Clone, Copy, Debug, Default)]
pub struct Album<'a> {
    /// Its cover in `neo_core::tile`'s blocks, `across` of them a side.
    pub cover: Option<(&'a [u8], usize)>,
    /// The colour of its lights.
    pub glow: Rgb,
    /// Floors: more songs, more floors.
    pub floors: u8,
    /// What the building's look is drawn from.
    pub seed: u32,
}

/// The street's albums by their place in the list.
pub trait Street {
    fn album(&self, i: i32) -> Option<Album<'_>>;
}

/// Where the eye is and what the sky does.
#[derive(Clone, Copy, Debug)]
pub struct Camera {
    pub x: Len,
    pub y: Len,
    pub z: Len,
    /// 0 looks along the street, a quarter turn to the right-hand fronts.
    pub yaw: Angle,
}

#[derive(Clone, Copy, Debug)]
pub struct Light<'a> {
    pub sky: Sky,
    /// The music's bars, low to high, 0 to 255. Empty in silence.
    pub levels: &'a [u8],
    /// The building whose windows show them, or with [`ALL`] every one's.
    pub playing: Option<i32>,
    /// The building whose floors carry its songs' names, and the height of
    /// the one lit.
    pub names: Option<(i32, Len)>,
    /// The road is dimmed from this row down, for words on it.
    pub words: i32,
    pub now: u32,
}

/// Every building shows the music.
pub const ALL: i32 = -1;

/// An hour of the day's colours.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sky {
    pub high: Rgb,
    pub low: Rgb,
    pub haze: Rgb,
    /// Light on the walls, of 256.
    pub walls: u16,
    /// Of 256 windows, how many are lit.
    pub windows: u16,
    pub stars: bool,
}

pub const NIGHT: Sky = Sky {
    high: [6, 8, 24],
    low: [58, 34, 92],
    haze: [46, 30, 78],
    walls: 90,
    windows: 96,
    stars: true,
};
pub const DUSK: Sky = Sky {
    high: [28, 24, 78],
    low: [255, 122, 84],
    haze: [168, 80, 96],
    walls: 150,
    windows: 70,
    stars: false,
};
pub const DAWN: Sky = Sky {
    high: [60, 96, 170],
    low: [255, 196, 150],
    haze: [206, 168, 170],
    walls: 230,
    windows: 26,
    stars: false,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum What {
    #[default]
    Nothing,
    Front,
    Side,
    Behind,
}

/// A wall a column's ray meets.
#[derive(Clone, Copy, Debug, Default)]
struct Wall {
    what: What,
    /// The album, or the building of the second row.
    who: i32,
    /// Along the wall.
    u: Len,
    /// Floors a pixel spans, 65,536ths.
    step: i32,
    /// The rows of its roof and its foot.
    top: i16,
    foot: i16,
}

/// What a column's ray meets.
#[derive(Clone, Copy, Debug, Default)]
struct Column {
    near: Wall,
    behind: Wall,
    /// The kerb's row, and the skyline's.
    kerb: i16,
    skyline: i16,
    /// The place in the skyline, for its windows and the stars.
    around: i32,
}

/// Lights that hang in the street: lamps and cars.
#[derive(Clone, Copy, Debug, Default)]
struct Glow {
    x: i16,
    y: i16,
    r: i16,
    color: u16,
    /// A lamp's post goes down to here.
    post: i16,
    /// The row it mirrors about.
    foot: i16,
}

const GLOWS: usize = 24;
/// Rows a strip may have.
pub const STRIP: usize = 40;

pub struct View {
    columns: [Column; WIDTH],
    glows: [Glow; GLOWS],
    lights: usize,
}

const fn rows(d: Len, step: i32) -> i32 {
    // 256ths of a floor over 65,536ths of a floor a pixel.
    let v = d * 256 / step;
    if v > 2_000 {
        2_000
    } else if v < -2_000 {
        -2_000
    } else {
        v
    }
}

/// The height of the roof at `u` along a front `wide` long: flat, stepped,
/// a crown, or with a mast.
fn roof(seed: u32, tall: Len, wide: Len, u: Len) -> Len {
    let edge = u.min(wide - u);
    match seed >> 5 & 3 {
        0 => tall,
        1 if edge < wide / 5 => tall - floors(3),
        1 => tall,
        2 if edge < wide / 8 => tall - floors(5),
        2 if edge < wide / 4 => tall - floors(2),
        2 if edge > wide / 2 - 24 => tall + floors(4),
        2 => tall,
        _ if edge < wide / 6 => tall - floors(1),
        _ if edge > wide / 2 - 16 => tall + floors(3),
        _ => tall,
    }
}

impl Default for View {
    fn default() -> Self {
        Self::EMPTY
    }
}

impl View {
    pub const EMPTY: View = View {
        columns: [Column {
            near: Wall::NONE,
            behind: Wall::NONE,
            kerb: 0,
            skyline: 0,
            around: 0,
        }; WIDTH],
        glows: [Glow {
            x: 0,
            y: 0,
            r: 0,
            color: 0,
            post: 0,
            foot: 0,
        }; GLOWS],
        lights: 0,
    };

    /// Casts the frame's rays.
    pub fn cast(&mut self, street: &impl Street, cam: Camera, light: &Light) {
        // 1,024ths.
        let (s, c) = (sin(cam.yaw) >> 4, cos(cam.yaw) >> 4);
        for (x, column) in self.columns.iter_mut().enumerate() {
            let sx = x as i32 - WIDTH as i32 / 2;
            let (dx, dz) = (sx * c + FOCAL * s, FOCAL * c - sx * s);
            *column = Self::ray(street, cam, dx, dz);
            // Angles near enough: 65,536 / (2 pi FOCAL) a pixel.
            column.around = (cam.yaw & 0xFFFF) / 55 + x as i32;
            let block = column.around.rem_euclid(1192) >> 4;
            let h = hash(block as u32 ^ 0x51AB);
            let notch = i32::from(h >> 8 & 3 == 0 && column.around & 15 > 9) * 7;
            column.skyline = (HORIZON - 14 - (h & 31) as i32 - notch) as i16;
        }
        self.hang(cam, light, (s, c));
    }

    fn ray(street: &impl Street, cam: Camera, dx: i32, dz: i32) -> Column {
        let mut col = Column {
            kerb: HORIZON as i16,
            ..Column::default()
        };
        let side = if dx < 0 { -1 } else { 1 };
        let out = dx.abs().max(1);
        // From the eye to the plane `d` out from the street's middle, in
        // floors a pixel.
        let to = |d: Len| (((d - side * cam.x) as u32) << 18) / out as u32;
        let along = |step: i32| cam.z + ((i64::from(step) * i64::from(dz)) >> 18) as i32;
        let place = |w: &mut Wall, tall: Len| {
            w.top = (HORIZON - rows(tall - cam.y, w.step)) as i16;
            w.foot = (HORIZON + rows(cam.y, w.step)) as i16;
        };
        let kerb = to(KERB);
        if kerb < FAR as u32 {
            col.kerb = (HORIZON + rows(cam.y, kerb as i32)) as i16;
        }
        let step = to(FRONT);
        // The side's albums are the even or the odd ones.
        let odd = i32::from(side > 0);
        let start = odd * (LOT / 2);
        if step < FAR as u32 {
            let z = along(step as i32) - start;
            let (lot, u) = (z.div_euclid(LOT), z.rem_euclid(LOT));
            let who = 2 * lot + odd;
            if u < WIDE {
                if let Some(a) = street.album(who) {
                    col.near = Wall {
                        what: What::Front,
                        who,
                        // Read from left to right on both sides.
                        u: if side > 0 { WIDE - 1 - u } else { u },
                        step: step as i32,
                        ..Wall::default()
                    };
                    place(&mut col.near, roof(a.seed, a.height(), WIDE, u));
                }
            } else if dz != 0 {
                // Into the alley: the next building's side, or the last's.
                let (who, wall) = if dz > 0 {
                    (who + 2, (lot + 1) * LOT + start)
                } else {
                    (who, lot * LOT + WIDE + start)
                };
                let step = ((i64::from(wall - cam.z) << 18) / i64::from(dz)) as i32;
                let x = ((i64::from(step) * i64::from(out)) >> 18) as i32 + side * cam.x;
                let u = x - FRONT;
                if step > 0
                    && step < FAR
                    && (0..DEEP).contains(&u)
                    && let Some(a) = street.album(who)
                {
                    col.near = Wall {
                        what: What::Side,
                        who,
                        u,
                        step,
                        ..Wall::default()
                    };
                    let edge = roof(a.seed, a.height(), WIDE, 0);
                    place(&mut col.near, edge);
                }
            }
        }
        let step = to(BEHIND);
        if step < FAR as u32 {
            let z = along(step as i32);
            let lot = floors(14);
            let (who, u) = (z.div_euclid(lot) * 2 + odd, z.rem_euclid(lot));
            let seed = hash(who as u32 ^ 0x9E37);
            if u < floors(13) {
                col.behind = Wall {
                    what: What::Behind,
                    who,
                    u,
                    step: step as i32,
                    ..Wall::default()
                };
                let tall = floors(14 + (seed & 15) as i32);
                place(&mut col.behind, roof(seed, tall, floors(13), u));
            }
        }
        col
    }

    /// Places the lamps and the cars.
    fn hang(&mut self, cam: Camera, light: &Light, (s, c): (i32, i32)) {
        let mut n = 0;
        let mut put = |x: Len, y: Len, z: Len, size: Len, color: Rgb, post: bool| {
            let (rx, rz) = (x - cam.x, z - cam.z);
            let depth = (rx * s + rz * c) >> 10;
            if depth < 300 || depth > floors(70) || n == GLOWS {
                return;
            }
            let across = (rx * c - rz * s) >> 10;
            let px = 120 + across * FOCAL / depth;
            if !(-30..270).contains(&px) {
                return;
            }
            let fade = 256 - depth * 256 / floors(76);
            self.glows[n] = Glow {
                x: px as i16,
                y: (HORIZON - (y - cam.y) * FOCAL / depth) as i16,
                r: (size * FOCAL / depth).clamp(1, 26) as i16,
                color: pack(color.map(|v| (i32::from(v) * fade >> 8) as u8)),
                post: if post {
                    (HORIZON + cam.y * FOCAL / depth) as i16
                } else {
                    0
                },
                foot: (HORIZON + cam.y * FOCAL / depth) as i16,
            };
            n += 1;
        };
        // Cars, ahead and behind, each way in its lane.
        for i in 0..5 {
            let t = (light.now & 0xFF_FFFF) as i32;
            let ring = floors(96);
            for (lane, way) in [(floors(3) / 2, 1), (-floors(3) / 2, -1)] {
                let at = i * ring / 5 + (hash(i as u32 + 7) & 1023) as i32 + way * t;
                let z = cam.z + (at - cam.z).rem_euclid(ring) - ring / 2;
                // Tail lights of those that go our way.
                let ahead = (z - cam.z) * way > 0;
                let color = if ahead { [255, 30, 24] } else { [255, 240, 200] };
                for wing in [-90, 90] {
                    put(lane + wing, 170, z, 84, color, false);
                }
            }
        }
        // Lamps by the alleys.
        let first = (cam.z - floors(20)).div_euclid(LOT);
        for k in first..first + 6 {
            for (side, start) in [(-1, 0), (1, LOT / 2)] {
                let z = k * LOT + WIDE + (LOT - WIDE) / 2 + start;
                put(side * (KERB + 90), floors(5), z, 300, [255, 176, 92], true);
            }
        }
        self.lights = n;
    }

    /// Fills columns `from..to` of the rows from `top` on, `stride` pixels a
    /// row, whose first is column 0.
    pub fn draw(
        &self,
        street: &impl Street,
        light: &Light,
        top: i32,
        (from, to): (usize, usize),
        out: &mut [u16],
        stride: usize,
    ) {
        let rows = out.len() / stride;
        debug_assert!(rows <= STRIP);
        let mut run = Run {
            out,
            stride,
            x: 0,
            top,
            end: top + rows as i32,
            light,
            sky: [[0; 4]; STRIP],
            far: [[0; 2]; STRIP],
            road: [[0; 3]; STRIP],
            slide: [0; STRIP],
            coats: [Coat::NONE; 2],
        };
        for k in 0..rows {
            run.line(k, top + k as i32);
        }
        for (x, col) in self.columns.iter().enumerate().take(to).skip(from) {
            run.x = x;
            run.column(street, col);
        }
        let Run { end, out, .. } = run;
        for g in &self.glows[..self.lights] {
            g.draw(top, end, (from, to), out, stride);
        }
        for (row, y) in out.chunks_mut(stride).zip(top..) {
            if y >= light.words {
                // Half the light, by way of a few rows of three quarters.
                let some = y < light.words + 8;
                for p in &mut row[from..to] {
                    let half = *p >> 1 & 0x7BEF;
                    *p = if some { half + (half >> 1 & 0x7BEF) } else { half };
                }
            }
        }
    }
}

impl Album<'_> {
    fn height(&self) -> Len {
        floors(i32::from(self.floors).max(12))
    }
}

impl Wall {
    const NONE: Wall = Wall {
        what: What::Nothing,
        who: 0,
        u: 0,
        step: 0,
        top: 0,
        foot: 0,
    };
}

impl Sky {
    /// Row `y`'s colour in the four columns of an ordered dither.
    fn row(&self, y: i32) -> [u16; 4] {
        self.over(y, HORIZON)
    }

    /// The same with the horizon elsewhere.
    fn over(&self, y: i32, horizon: i32) -> [u16; 4] {
        const D: [[u32; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
        let t = (y * 256 / horizon).clamp(0, 256) as u32;
        // Most of the low colour is near the horizon.
        let t = t * t >> 8;
        let line = D[(y & 3) as usize];
        core::array::from_fn(|x| {
            let part = |i: usize| {
                u32::from(self.high[i]) * (256 - t) + u32::from(self.low[i]) * t
            };
            let (r, g, b) = (part(0), part(1), part(2));
            let up = |v: u32, d: u32, bits: u32| {
                let v = v + ((d << 8) >> (bits - 4));
                (if v > 0xFFFF { 0xFFFF } else { v }) >> (16 - bits)
            };
            // Steps of 8 for red and blue, 4 for green.
            (up(r, line[x], 5) << 11 | up(g, 15 - line[x], 6) << 5 | up(b, line[x], 5)) as u16
        })
    }
}

/// A strip being drawn, a column at a time.
struct Run<'o, 'l> {
    out: &'o mut [u16],
    stride: usize,
    /// The column.
    x: usize,
    top: i32,
    end: i32,
    light: &'o Light<'l>,
    /// Each row's sky, in the four columns of its dither.
    sky: [[u16; 4]; STRIP],
    /// The skyline and its windows.
    far: [[u16; 2]; STRIP],
    /// The road, the pavement in the dark and by a building.
    road: [[u16; 3]; STRIP],
    /// How far the ripples slide each row of the road.
    slide: [i8; STRIP],
    /// The last paint mixed for the first row and for the second: the
    /// columns side by side mostly share it.
    coats: [Coat; 2],
}

/// What a wall is painted with, its haze already in.
#[derive(Clone, Copy)]
struct Coat {
    of: (What, i32, i32),
    wall: u16,
    trim: u16,
    lamp: [u16; 2],
    dark: u16,
    bright: u16,
    /// Light left of the picture, of 32, and the haze to add, spread.
    keep: u32,
    haze: u32,
}

impl Coat {
    const NONE: Coat = Coat {
        of: (What::Nothing, 0, 0),
        wall: 0,
        trim: 0,
        lamp: [0; 2],
        dark: 0,
        bright: 0,
        keep: 0,
        haze: 0,
    };

    fn mix(of: (What, i32, i32), sky: &Sky, seed: u32, glow: Rgb) -> Coat {
        const STONE: [Rgb; 4] = [[70, 62, 78], [92, 70, 66], [58, 68, 84], [84, 80, 84]];
        const LAMPS: [[Rgb; 2]; 4] = [
            [[255, 206, 128], [214, 150, 84]],
            [[255, 226, 170], [150, 190, 230]],
            [[255, 190, 104], [240, 226, 190]],
            [[196, 222, 255], [255, 206, 128]],
        ];
        let (what, _, far) = of;
        let far = 256 - ((256 - far) * (256 - far) >> 8);
        let far = if what == What::Behind { far.max(90) } else { far };
        let shade = i32::from(sky.walls) * if what == What::Side { 5 } else { 8 } / 8;
        let stone = mix([0; 3], STONE[(seed >> 3 & 3) as usize], shade);
        let hazed = |c: Rgb| pack(mix(c, sky.haze, far));
        let haze = pack(sky.haze.map(|v| (i32::from(v) * far >> 8) as u8));
        Coat {
            of,
            wall: hazed(stone),
            trim: hazed(mix(stone, glow, 200)),
            lamp: LAMPS[(seed >> 9 & 3) as usize].map(hazed),
            dark: hazed(mix(stone, [10, 12, 30], 150)),
            bright: hazed(mix(glow, [255; 3], 90)),
            keep: (256 - far) as u32 >> 3,
            haze: (u32::from(haze) | u32::from(haze) << 16) & SPREAD,
        }
    }
}

/// A wall ready to be painted: where on it a column runs and in what.
struct Face<'a> {
    coat: Coat,
    seed: u32,
    front: bool,
    cover: Option<(&'a [u8], usize)>,
    /// Along the wall.
    u: Len,
    /// The windows up to this floor show the music.
    lit_to: i32,
    /// The floors of songs, and the one that is lit.
    names: Option<i32>,
    roof: Len,
}

/// How a column passes a pane: beside it, through it, or too far to say.
#[derive(PartialEq, Eq, Clone, Copy)]
enum Pane {
    Wall,
    Glass,
    Haze,
}

impl Face<'_> {
    fn pane(&self, step: i32) -> Pane {
        if step > 14_000 {
            Pane::Haze
        } else if (48..208).contains(&(self.u & 255)) {
            Pane::Glass
        } else {
            Pane::Wall
        }
    }

    /// The light in the window of `floor`, or of the pair of floors.
    #[inline]
    fn window(&self, floor: i32, windows: u16, haze: bool) -> u16 {
        let across = self.u >> 8;
        let across = if haze { across >> 1 } else { across };
        if let Some(at) = self.names
            && floor >= FIRST
        {
            // Names stand on the wall between its outer windows.
            return match (across, (floor - at) >> 1 == 0) {
                (0 | 9, true) => self.coat.bright,
                (0 | 9, false) => self.coat.dark,
                _ => self.coat.wall,
            };
        }
        let r = hash(self.seed ^ (floor as u32) << 8 ^ across as u32);
        if floor < self.lit_to && !haze {
            self.coat.bright
        } else if r & 255 < u32::from(windows) {
            self.coat.lamp[(r >> 8 & 1) as usize]
        } else if haze {
            self.coat.wall
        } else {
            self.coat.dark
        }
    }

    /// The four pixels, top to bottom, of the cover's column `tx` in the
    /// block that holds row `ty`, with the haze in.
    #[inline]
    fn block(&self, (tile, across): (&[u8], usize), tx: usize, ty: usize, keep: u32) -> [u16; 4] {
        let at = (ty / 4 * across + tx / 4) * 8;
        let Some(b) = tile.get(at..at + 8) else {
            return [0; 4];
        };
        let four = neo_core::tile::colours_of(b);
        let shift = 2 * (tx % 4);
        core::array::from_fn(|i| lit(four[usize::from(b[4 + i]) >> shift & 3], keep, self.coat.haze))
    }

    /// The colour at height `up`, for the road, which shows it broken.
    /// `last` is the window looked up before.
    fn at(&self, u: Len, up: Len, windows: u16, last: &mut (i32, u16)) -> (u16, bool) {
        if self.front && up < COVER_UP + COVER + FRAME {
            if let Some((tile, across)) = self.cover
                && (COVER_UP..COVER_UP + COVER).contains(&up)
            {
                let side = across as i32 * 4;
                let u = (u - COVER_IN).clamp(0, COVER - 1);
                let (tx, ty) = (u * side / COVER, side - 1 - (up - COVER_UP) * side / COVER);
                let (tx, ty) = (tx as usize, ty as usize);
                let b = &tile[(ty / 4 * across + tx / 4) * 8..][..8];
                let four = neo_core::tile::colours_of(b);
                let c = four[usize::from(b[4 + ty % 4]) >> (2 * (tx % 4)) & 3];
                return (lit(c, 14, 0), true);
            }
            let around = (COVER_IN - FRAME..COVER_IN + COVER + FRAME).contains(&u);
            let lit = around && up > COVER_UP - FRAME;
            (if lit { self.coat.bright } else { self.coat.wall }, false)
        } else if (up & 255) > 200 || !(48..208).contains(&(u & 255)) {
            (self.coat.wall, false)
        } else {
            if last.0 != up >> 8 {
                *last = (up >> 8, self.window(up >> 8, windows, false));
            }
            (last.1, false)
        }
    }
}

/// The lit frame round a cover.
const FRAME: Len = 60;

impl Run<'_, '_> {
    /// Works out row `y`'s own colours.
    fn line(&mut self, k: usize, y: i32) {
        let sky = &self.light.sky;
        if y < HORIZON {
            self.sky[k] = sky.row(y);
            // The haze lies thicker toward the ground.
            let t = (y - (HORIZON - 52)).clamp(0, 52) * 3;
            let base = mix(sky.haze, [0; 3], 110);
            self.far[k] = [base, [226, 170, 110]].map(|c| pack(mix(c, sky.haze, t)));
        }
        if y < HORIZON {
            return;
        }
        self.slide[k] = (hash((y as u32 >> 1) + (self.light.now >> 6 << 9)) & 7) as i8 - 3;
        let t = (256 - (y - HORIZON) * 5).clamp(0, 220);
        self.road[k] = [[14, 14, 22], [34, 32, 42], [54, 50, 62]].map(|c| pack(mix(c, sky.haze, t)));
    }

    /// The strip's pixels of rows `a..b`: the first row, its pixel, and how
    /// many.
    #[inline]
    fn part(&self, a: i32, b: i32) -> Option<(i32, usize, usize)> {
        let (a, b) = (a.max(self.top), b.min(self.end));
        (a < b).then(|| {
            let k = (a - self.top) as usize;
            (a, k * self.stride + self.x, (b - a) as usize)
        })
    }

    /// Rows `a..b` in one colour.
    #[inline]
    fn fill(&mut self, a: i32, b: i32, c: u16) {
        if let Some((_, at, n)) = self.part(a, b) {
            for p in self.out[at..].iter_mut().step_by(self.stride).take(n) {
                *p = c;
            }
        }
    }

    fn column(&mut self, street: &impl Street, col: &Column) {
        let near = (col.near.what != What::Nothing).then_some(&col.near);
        let behind = (col.behind.what != What::Nothing).then_some(&col.behind);
        let near_top = near.map_or(HORIZON, |w| i32::from(w.top));
        let behind_top = behind.map_or(HORIZON, |w| i32::from(w.top)).min(near_top);
        let line = i32::from(col.skyline).min(behind_top);
        if let Some((y, at, n)) = self.part(0, line) {
            let x = self.x & 3;
            let k = (y - self.top) as usize;
            let to = self.out[at..].iter_mut().step_by(self.stride);
            for (p, four) in to.zip(&self.sky[k..k + n]) {
                *p = four[x];
            }
            if self.light.sky.stars {
                let h = hash(col.around as u32 ^ 0x77);
                let star = (h & 255) as i32;
                if h >> 8 & 7 == 0 && star >= y && star < y + n as i32 {
                    let v = 90 + (h >> 11 & 127) as u8;
                    let at = (star - self.top) as usize * self.stride + self.x;
                    self.out[at] = pack([v, v, v.saturating_add(30)]);
                }
            }
        }
        if let Some((y, at, n)) = self.part(line, behind_top.min(HORIZON)) {
            let some = u32::from(self.light.sky.windows) / 2;
            let k = (y - self.top) as usize;
            let odd = col.around & 1 != 0;
            let to = self.out[at..].iter_mut().step_by(self.stride);
            for ((p, two), y) in to.zip(&self.far[k..k + n]).zip(y..) {
                let lamp = !odd
                    && y & 1 == 0
                    && hash((col.around >> 1) as u32 ^ (y as u32 >> 1) << 12) & 255 < some;
                *p = two[usize::from(lamp)];
            }
        }
        if let Some(w) = behind
            && self.part(behind_top, near_top.min(i32::from(w.foot))).is_some()
        {
            let face = self.face(street, w);
            self.wall(&face, w, near_top.min(i32::from(w.foot)));
        }
        let foot = near.or(behind).map_or(HORIZON, |w| i32::from(w.foot)).max(HORIZON);
        let kerb = i32::from(col.kerb).max(foot);
        if self.end > foot {
            let paved = if near.is_some() { 2 } else { 1 };
            self.ground(foot, kerb, paved);
            self.fill(kerb, kerb + 2, pack([96, 90, 104]));
        }
        let Some(w) = near else {
            self.ground(kerb + 2, HEIGHT, 0);
            return;
        };
        let face = self.face(street, w);
        self.wall(&face, w, foot);
        self.wet(&face, w, kerb + 2);
    }

    fn ground(&mut self, a: i32, b: i32, which: usize) {
        if let Some((y, at, n)) = self.part(a, b) {
            let k = (y - self.top) as usize;
            let to = self.out[at..].iter_mut().step_by(self.stride);
            for (p, three) in to.zip(&self.road[k..k + n]) {
                *p = three[which];
            }
        }
    }

    fn face<'a>(&mut self, street: &'a impl Street, w: &Wall) -> Face<'a> {
        let album = match w.what {
            What::Behind => None,
            _ => street.album(w.who),
        };
        let seed = album.map_or_else(|| hash(w.who as u32 ^ 0x9E37), |a| a.seed);
        // 32 steps of haze.
        let of = (w.what, w.who, (w.step * 32 / FAR).min(32) * 8);
        let last = &mut self.coats[usize::from(w.what == What::Behind)];
        if last.of != of {
            let glow = album.map_or([120, 90, 160], |a| a.glow);
            *last = Coat::mix(of, &self.light.sky, seed, glow);
        }
        let front = w.what == What::Front;
        let bars = self.light.levels;
        let lit_to = if front && [Some(w.who), Some(ALL)].contains(&self.light.playing) && !bars.is_empty() {
            let i = ((w.u >> 8) as usize * bars.len() / 10).min(bars.len() - 1);
            let tall = album.map_or(0, |a| a.height()) / 256;
            FIRST + i32::from(bars[i]) * (tall - FIRST) / 256
        } else {
            0
        };
        Face {
            coat: *last,
            seed,
            front,
            cover: album
                .and_then(|a| a.cover)
                .filter(|_| front && (COVER_IN..COVER_IN + COVER).contains(&w.u)),
            u: w.u,
            lit_to,
            names: self
                .light
                .names
                .filter(|&(who, _)| front && who == w.who)
                .map(|(_, at)| at >> 8),
            roof: (i32::from(w.foot) - i32::from(w.top)) * w.step >> 8,
        }
    }

    /// A wall down to row `to`.
    fn wall(&mut self, f: &Face, w: &Wall, to: i32) {
        let (step, foot, top) = (w.step, i32::from(w.foot), i32::from(w.top));
        if self.part(top, to).is_none() {
            return;
        }
        // The row where height `up` is.
        let row = |up: Len| (foot - (up * 256 + step / 2) / step).max(top);
        let sign = if f.front { row(COVER_UP + COVER + FRAME) } else { to };
        if f.front && !(28..WIDE - 28).contains(&f.u) {
            self.fill(top, sign, f.coat.trim);
        } else {
            self.fill(top, top + 2, f.coat.trim);
            self.windows(f, w, top + 2, sign.min(to));
        }
        if !f.front {
            return;
        }
        let framed = (COVER_IN - FRAME..COVER_IN + COVER + FRAME).contains(&f.u);
        let (a, b) = (row(COVER_UP + COVER), row(COVER_UP));
        let under = row(COVER_UP - FRAME);
        let edge = if framed { f.coat.bright } else { f.coat.wall };
        match f.cover {
            Some(cover) => {
                self.fill(sign, a, edge);
                self.cover(f, cover, a, b);
                self.fill(b, under, edge);
            }
            None => self.fill(sign, under, edge),
        }
        self.fill(under, to, f.coat.wall);
    }

    /// The cover's column between its rows `a..b`.
    fn cover(&mut self, f: &Face, cover: (&[u8], usize), a: i32, b: i32) {
        let Some((y, at, n)) = self.part(a, b) else {
            return;
        };
        let side = cover.1 as i32 * 4;
        let tx = ((f.u - COVER_IN) * side / COVER) as usize;
        // Rows of the picture, 65,536ths.
        let step = (side << 16) / (b - a);
        let mut v = (y - a) * step + step / 2;
        let (mut block, mut four) = (i32::MAX, [0; 4]);
        for p in self.out[at..].iter_mut().step_by(self.stride).take(n) {
            if v >> 18 != block {
                block = v >> 18;
                four = f.block(cover, tx, block as usize * 4, f.coat.keep);
            }
            *p = four[(v >> 16 & 3) as usize];
            v += step;
        }
    }

    /// The windows between rows `a..b`.
    fn windows(&mut self, f: &Face, w: &Wall, a: i32, b: i32) {
        let pane = f.pane(w.step);
        if pane == Pane::Wall {
            return self.fill(a, b, f.coat.wall);
        }
        let Some((y, at, n)) = self.part(a, b) else {
            return;
        };
        let windows = self.light.sky.windows;
        // The height, 65,536ths of a floor, or of two in the haze.
        let haze = pane == Pane::Haze;
        let less = u32::from(haze);
        let mut h = ((i32::from(w.foot) - y) * w.step) as u32 >> less;
        let step = w.step as u32 >> less;
        let (mut floor, mut lamp) = (u32::MAX, 0);
        for p in self.out[at..].iter_mut().step_by(self.stride).take(n) {
            if h >> 16 != floor {
                floor = h >> 16;
                lamp = f.window(floor as i32, windows, haze);
            }
            let glass = haze || (h & 0xFFFF).wrapping_sub(14_000) < 41_000;
            *p = if glass { lamp } else { f.coat.wall };
            h = h.wrapping_sub(step);
        }
    }

    /// The road from row `a` down, with the wall's picture in it: two rows
    /// at a time, each pair slid a little by the ripples.
    fn wet(&mut self, f: &Face, w: &Wall, a: i32) {
        let foot = i32::from(w.foot);
        let dry = (2 * foot - i32::from(w.top)).min(HEIGHT);
        self.ground(dry.max(a), HEIGHT, 0);
        let Some((y, mut at, n)) = self.part(a, dry) else {
            return;
        };
        let windows = self.light.sky.windows;
        let end = y + n as i32;
        let mut y = y;
        let mut last = (i32::MAX, 0);
        while y < end {
            let deep = y - foot;
            let slide = i32::from(self.slide[(y - self.top) as usize]);
            let up = (deep + slide) * w.step >> 8;
            let mut c = 0;
            if (0..f.roof).contains(&up) {
                let u = f.u + slide * deep.min(40);
                let (v, cover) = f.at(u, up, windows, &mut last);
                let a = if cover { 32 } else { 13 };
                c = lit(v, (a - (deep.min(96) * a >> 7)) as u32, 0);
            }
            let rows = (2 - (y & 1)).min(end - y);
            for _ in 0..rows {
                let k = (y - self.top) as usize;
                self.out[at] = if c == 0 { self.road[k][0] } else { add(self.road[k][0], c) };
                at += self.stride;
                y += 1;
            }
        }
    }
}

/// The first floor over the cover.
pub const FIRST: i32 = (COVER_UP + COVER) / 256 + 1;

impl Glow {
    fn draw(&self, top: i32, end: i32, (from, to): (usize, usize), out: &mut [u16], stride: usize) {
        let (cx, cy, r) = (i32::from(self.x), i32::from(self.y), i32::from(self.r));
        let mut dot = |x: i32, y: i32, c: u16, whole: bool| {
            if (from as i32..to as i32).contains(&x) && (top..end).contains(&y) {
                let p = &mut out[(y - top) as usize * stride + x as usize];
                *p = if whole { c } else { add(*p, c) };
            }
        };
        if self.post > 0 {
            let w = (r / 14).max(1);
            for y in cy.max(top)..i32::from(self.post).min(end) {
                for x in cx - w / 2..cx - w / 2 + w {
                    dot(x, y, pack([26, 24, 34]), true);
                }
            }
        }
        // The light, and under it its long picture in the wet road.
        let foot = i32::from(self.foot);
        let mirror = 2 * foot - cy;
        for y in (cy - r).max(top)..(mirror + 3 * r).min(end) {
            let (dy, dim) = if y <= cy + r {
                (y - cy, 0)
            } else if y > foot && y > mirror - 3 * r {
                ((y - mirror) / 3, 1)
            } else {
                continue;
            };
            for x in (cx - r).max(from as i32)..=(cx + r).min(to as i32 - 1) {
                let d = (x - cx) * (x - cx) + dy * dy;
                let near = r * r - d;
                if near > 0 {
                    // Bright in the middle, falling off as its square.
                    let a = near * 32 / (r * r);
                    let a = (a * a >> 5) >> dim;
                    let core = d * 14 < r * r && dim == 0;
                    dot(x, y, if core { 0xFFFF } else { lit(self.color, a as u32, 0) }, false);
                }
            }
        }
    }
}
