//! The library as a city, in three dimensions: an album is a building with
//! its cover on the front and on the roof, and a neighborhood is an avenue
//! of them. The camera flies over it and rides down its streets.
//!
//! The city is a plan of square lots. For each of the screen's 240 columns
//! a ray goes out over the plan from lot to lot, and what it meets is
//! painted from the bottom of the screen up: ground, a wall, its roof, and
//! whatever stands taller behind. A strip leaves off where the one above it
//! goes on, so nothing is held but each column's place, and strips are
//! drawn from the last to the first. Whole numbers only.

#![no_std]

pub mod fly;
pub mod land;
pub mod plate;
mod ride;

pub use ride::{Door, FLOOR_ROWS, Ride, Scene, floors_for, height_of, row_of_floor};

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
/// The cover on a front: from the left edge, from the ground, and its side.
const COVER_IN: Len = floors(1);
const COVER_UP: Len = floors(1);
const COVER: Len = floors(8);
/// Pixels to a unit of the view's depth: 65 degrees across.
const FOCAL: i32 = 190;
/// The horizon's row.
const HORIZON: i32 = 206;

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
pub fn add(a: u16, b: u16) -> u16 {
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
    /// Its height: more songs, more floors.
    pub tall: Len,
    /// What the building's look is drawn from.
    pub seed: u32,
}

/// What stands on a lot of the plan.
#[derive(Clone, Copy, Debug)]
pub enum Lot<'a> {
    /// A building, its front to the avenue on its right or its left, or
    /// among others.
    Building(Album<'a>, Stands),
    /// An avenue, in the light of its neighborhood.
    Avenue(Rgb),
    Ground,
    Water,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stands {
    Left,
    Right,
    Among,
}

/// The city by lots: `x` across, `z` ahead.
pub trait Plan {
    fn lot(&self, x: i32, z: i32) -> Lot<'_>;
    /// Whether the road runs on through row `z`, for its lamps and cars.
    fn road(&self, x: i32, z: i32) -> bool;
}

/// Where the eye is and what the sky does.
#[derive(Clone, Copy, Debug)]
pub struct Camera {
    pub x: Len,
    pub y: Len,
    pub z: Len,
    /// 0 looks along the street, a quarter turn to the right-hand fronts.
    pub yaw: Angle,
    /// The horizon's row: over the screen's middle, the eye looks down.
    pub horizon: i32,
    /// Floors a pixel spans where the haze has taken all, 65,536ths.
    pub reach: i32,
    /// The avenue the lamps and cars are on.
    pub avenue: i32,
}

#[derive(Clone, Copy, Debug)]
pub struct Light<'a> {
    pub sky: Sky,
    /// The music's bars, low to high, 0 to 255. Empty in silence.
    pub levels: &'a [u8],
    /// The lot whose windows show them, or with [`ALL`] every one's.
    pub playing: Option<Spot>,
    /// The building whose floors carry its songs' names, and the height of
    /// the one lit.
    pub names: Option<(Spot, Len)>,
    /// The road is dimmed from this row down, for words on it.
    pub words: i32,
    pub now: u32,
}

/// A lot by its place.
pub type Spot = (i16, i16);
/// Every building shows the music.
pub const ALL: Spot = (i16::MIN, 0);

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
    /// The front, with the cover.
    #[default]
    Front,
    Side,
    /// The road and other ground between two rows, seen from above.
    Flat,
    /// The avenue's.
    Lane,
    Pool,
}

/// A wall a column's ray meets, or a stretch of ground.
#[derive(Clone, Copy, Debug, Default)]
struct Wall {
    what: What,
    spot: Spot,
    /// Along the wall.
    u: Len,
    /// Floors a pixel spans, 65,536ths.
    step: i32,
    /// The rows of its roof's far edge, its top and its foot.
    back: i16,
    top: i16,
    foot: i16,
    /// The kerb's row.
    kerb: i16,
}

/// A column's way over the plan.
#[derive(Clone, Copy, Debug, Default)]
struct Column {
    /// Rows from here down are drawn.
    row: i16,
    /// The next lot, and where the ray comes into it.
    x: i16,
    z: i16,
    at: i32,
    /// What is being painted, unless `free`.
    wall: Wall,
    free: bool,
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
    let v = d * 256 / if step < 1 { 1 } else { step };
    if v > 2_000 {
        2_000
    } else if v < -2_000 {
        -2_000
    } else {
        v
    }
}

/// A column's direction: the ray's, 1,024ths of a unit a pixel, and one
/// over each part.
#[derive(Clone, Copy)]
struct Ray {
    d: [i32; 2],
    over: [u32; 2],
}

impl Ray {
    fn new(cam: &Camera, x: usize) -> Ray {
        let (s, c) = (sin(cam.yaw) >> 4, cos(cam.yaw) >> 4);
        let sx = x as i32 - WIDTH as i32 / 2;
        let d = [sx * c + FOCAL * s, FOCAL * c - sx * s];
        Ray {
            d,
            over: d.map(|d| (1 << 30) / d.unsigned_abs().max(1)),
        }
    }

    /// Floors a pixel where the ray has gone `far` along part `i`; negative
    /// behind the eye.
    #[inline]
    fn to(&self, i: usize, far: Len) -> i32 {
        let far = if self.d[i] < 0 { -far } else { far };
        (i64::from(far) * i64::from(self.over[i]) >> 12).clamp(-(1 << 30), 1 << 30) as i32
    }

    /// Where it is then along part `i`, from the eye.
    #[inline]
    fn at(&self, i: usize, step: i32) -> Len {
        (i64::from(step) * i64::from(self.d[i]) >> 18) as i32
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
            row: 0,
            x: 0,
            z: 0,
            at: 0,
            wall: Wall {
                what: What::Flat,
                spot: (0, 0),
                u: 0,
                step: 0,
                back: 0,
                top: 0,
                foot: 0,
                kerb: 0,
            },
            free: true,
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

    /// Starts a frame.
    pub fn start(&mut self, plan: &impl Plan, cam: &Camera, light: &Light) {
        let here = Column {
            row: HEIGHT as i16,
            x: cam.x.div_euclid(LOT) as i16,
            z: cam.z.div_euclid(LOT) as i16,
            at: 0,
            wall: Wall::default(),
            free: true,
        };
        self.columns = [here; WIDTH];
        let turn = (sin(cam.yaw) >> 4, cos(cam.yaw) >> 4);
        self.hang(plan, cam, light, turn);
    }

    /// Places the lamps and the cars.
    fn hang(&mut self, plan: &impl Plan, cam: &Camera, light: &Light, (s, c): (i32, i32)) {
        let mut n = 0;
        let middle = cam.avenue * LOT + LOT / 2;
        let road = |z: Len| plan.road(cam.avenue, z.div_euclid(LOT));
        let mut put = |x: Len, y: Len, z: Len, size: Len, color: Rgb, post: bool| {
            let (rx, rz) = (x - cam.x, z - cam.z);
            let depth = (rx * s + rz * c) >> 10;
            if depth < 300 || depth > cam.reach * 7 / 4 || n == GLOWS || !road(z) {
                return;
            }
            let across = (rx * c - rz * s) >> 10;
            let px = 120 + across * FOCAL / depth;
            if !(-30..270).contains(&px) {
                return;
            }
            let fade = 256 - depth * 128 / cam.reach;
            self.glows[n] = Glow {
                x: px as i16,
                y: (cam.horizon - (y - cam.y) * FOCAL / depth) as i16,
                r: (size * FOCAL / depth).clamp(1, 26) as i16,
                color: pack(color.map(|v| (i32::from(v) * fade >> 8) as u8)),
                post: if post {
                    (cam.horizon + cam.y * FOCAL / depth) as i16
                } else {
                    0
                },
                foot: (cam.horizon + cam.y * FOCAL / depth) as i16,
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
                let color = if ahead {
                    [255, 30, 24]
                } else {
                    [255, 240, 200]
                };
                for wing in [-90, 90] {
                    put(middle + lane + wing, 170, z, 84, color, false);
                }
            }
        }
        // Lamps by the alleys.
        let first = (cam.z - floors(20)).div_euclid(LOT);
        for k in first..first + 9 {
            for side in [-1, 1] {
                let z = k * LOT + WIDE + (LOT - WIDE) / 2;
                let x = middle + side * (KERB + 90);
                put(x, floors(5), z, 300, [255, 176, 92], true);
            }
        }
        self.lights = n;
    }

    /// Draws the strip of rows from `top` on: the lowest strip first.
    pub fn draw(
        &mut self,
        plan: &impl Plan,
        cam: &Camera,
        light: &Light,
        top: i32,
        out: &mut [u16],
    ) {
        let rows = out.len() / WIDTH;
        debug_assert!(rows <= STRIP);
        let mut run = Run {
            out,
            x: 0,
            top,
            end: top + rows as i32,
            cam,
            light,
            sky: [[0; 4]; STRIP],
            far: [[0; 2]; STRIP],
            road: [[0; 2]; STRIP],
            slide: [0; STRIP],
            coats: [Coat::NONE; COATS],
        };
        for k in 0..rows {
            run.line(k, top + k as i32);
        }
        for (x, col) in self.columns.iter_mut().enumerate() {
            run.x = x;
            run.column(plan, col);
        }
        let Run { end, out, .. } = run;
        for g in &self.glows[..self.lights] {
            g.draw(top, end, (0, WIDTH), out, WIDTH);
        }
        for (row, y) in out.chunks_mut(WIDTH).zip(top..) {
            if y >= light.words {
                // Half the light, by way of a few rows of three quarters.
                let some = y < light.words + 8;
                for p in row {
                    let half = *p >> 1 & 0x7BEF;
                    *p = if some {
                        half + (half >> 1 & 0x7BEF)
                    } else {
                        half
                    };
                }
            }
        }
    }
}

impl Album<'_> {
    fn height(&self) -> Len {
        self.tall
    }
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
            let part = |i: usize| u32::from(self.high[i]) * (256 - t) + u32::from(self.low[i]) * t;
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
    /// The column.
    x: usize,
    top: i32,
    end: i32,
    cam: &'o Camera,
    light: &'o Light<'l>,
    /// Each row's sky, in the four columns of its dither.
    sky: [[u16; 4]; STRIP],
    /// The skyline and its windows.
    far: [[u16; 2]; STRIP],
    /// The road, and the pavement.
    road: [[u16; 2]; STRIP],
    /// How far the ripples slide each row of the road.
    slide: [i8; STRIP],
    /// The last paints mixed: columns side by side mostly share them.
    coats: [Coat; COATS],
}

const COATS: usize = 16;

/// What a wall is painted with, its haze already in.
#[derive(Clone, Copy)]
struct Coat {
    of: (What, Spot, i32),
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
        of: (What::Flat, (0, 0), -1),
        wall: 0,
        trim: 0,
        lamp: [0; 2],
        dark: 0,
        bright: 0,
        keep: 0,
        haze: 0,
    };

    fn mix(of: (What, Spot, i32), sky: &Sky, seed: u32, glow: Rgb) -> Coat {
        const STONE: [Rgb; 4] = [[70, 62, 78], [92, 70, 66], [58, 68, 84], [84, 80, 84]];
        const LAMPS: [[Rgb; 2]; 4] = [
            [[255, 206, 128], [214, 150, 84]],
            [[255, 226, 170], [150, 190, 230]],
            [[255, 190, 104], [240, 226, 190]],
            [[196, 222, 255], [255, 206, 128]],
        ];
        let (what, _, far) = of;
        let far = 256 - ((256 - far) * (256 - far) >> 8);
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
        core::array::from_fn(|i| {
            lit(
                four[usize::from(b[4 + i]) >> shift & 3],
                keep,
                self.coat.haze,
            )
        })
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
            (
                if lit {
                    self.coat.bright
                } else {
                    self.coat.wall
                },
                false,
            )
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
        let (sky, horizon) = (&self.light.sky, self.cam.horizon);
        if y < horizon {
            // The sky as it is over a horizon at its usual place.
            let up = y + HORIZON - horizon;
            self.sky[k] = sky.row(up);
            // The haze lies thicker toward the ground.
            let t = (y - (horizon - 52)).clamp(0, 52) * 3;
            let base = mix(sky.haze, [0; 3], 110);
            self.far[k] = [base, [226, 170, 110]].map(|c| pack(mix(c, sky.haze, t)));
            return;
        }
        self.slide[k] = (hash((y as u32 >> 1) + (self.light.now >> 6 << 9)) & 7) as i8 - 3;
        let step = self.cam.y * 256 / (y - horizon).max(1);
        let t = (step * 224 / self.cam.reach).clamp(0, 224);
        self.road[k] = [[14, 14, 22], [54, 50, 62]].map(|c| pack(mix(c, sky.haze, t)));
    }

    /// The strip's pixels of rows `a..b`: the first row, its pixel, and how
    /// many.
    #[inline]
    fn part(&self, a: i32, b: i32) -> Option<(i32, usize, usize)> {
        let (a, b) = (a.max(self.top), b.min(self.end));
        (a < b).then(|| {
            let k = (a - self.top) as usize;
            (a, k * WIDTH + self.x, (b - a) as usize)
        })
    }

    /// Rows `a..b` in one colour.
    #[inline]
    fn fill(&mut self, a: i32, b: i32, c: u16) {
        if let Some((_, at, n)) = self.part(a, b) {
            for p in self.out[at..].iter_mut().step_by(WIDTH).take(n) {
                *p = c;
            }
        }
    }

    fn column(&mut self, plan: &impl Plan, col: &mut Column) {
        let ray = Ray::new(self.cam, self.x);
        while i32::from(col.row) > self.top {
            if col.free {
                if !self.next(plan, col, &ray) {
                    let row = i32::from(col.row);
                    self.beyond(row);
                    col.row = self.top as i16;
                    // The rest of the column is sky as well.
                    col.at = i32::MAX;
                    return;
                }
                col.free = false;
            }
            let w = col.wall;
            let limit = i32::from(col.row);
            let done = match w.what {
                What::Front | What::Side => self.building(plan, &w, limit, &ray),
                _ => {
                    let from = i32::from(w.top);
                    self.flat(plan, &w, from, limit);
                    from
                }
            };
            if done < self.top {
                return;
            }
            col.row = done.min(limit) as i16;
            col.free = true;
        }
    }

    /// Goes on over the plan to the next thing to paint. False where the
    /// haze has all.
    fn next(&self, plan: &impl Plan, col: &mut Column, ray: &Ray) -> bool {
        let cam = self.cam;
        let high = cam.y > floors(14);
        let eye = [cam.x, cam.z];
        while col.at < cam.reach {
            let spot = (col.x, col.z);
            let lot = [i32::from(col.x) * LOT, i32::from(col.z) * LOT];
            // Where the ray leaves the lot.
            let edge = |i: usize| {
                let far = lot[i] + if ray.d[i] < 0 { 0 } else { LOT };
                ray.to(i, far - eye[i])
            };
            let (ex, ez) = (edge(0), edge(1));
            let (into, out) = (col.at, ex.min(ez));
            if ex < ez {
                col.x += if ray.d[0] < 0 { -1 } else { 1 };
            } else {
                col.z += if ray.d[1] < 0 { -1 } else { 1 };
            }
            col.at = out.max(into);
            let foot = |step: i32| (cam.horizon + rows(cam.y, step)) as i16;
            let (a, stands) = match plan.lot(i32::from(spot.0), i32::from(spot.1)) {
                Lot::Building(a, stands) => (a, stands),
                // On the street the ground is painted with what stands on it.
                _ if !high => continue,
                l => {
                    let what = match l {
                        Lot::Avenue(_) => What::Lane,
                        Lot::Water => What::Pool,
                        _ => What::Flat,
                    };
                    let top = foot(out);
                    if i32::from(top) >= i32::from(col.row) {
                        continue;
                    }
                    col.wall = Wall {
                        what,
                        spot,
                        top,
                        foot: foot(into),
                        ..Wall::default()
                    };
                    return true;
                }
            };
            // The building's walls, and where the ray crosses them.
            let west = match stands {
                Stands::Left => LOT - WIDE,
                Stands::Right => 0,
                Stands::Among => (LOT - WIDE) / 2,
            };
            let low = [lot[0] + west, lot[1]];
            let cross = |i: usize| {
                let (a, b) = (low[i] - eye[i], low[i] + WIDE - eye[i]);
                if ray.d[i] < 0 {
                    (ray.to(i, b), ray.to(i, a))
                } else {
                    (ray.to(i, a), ray.to(i, b))
                }
            };
            let ((ax, bx), (az, bz)) = (cross(0), cross(1));
            let (step, leaves) = (ax.max(az), bx.min(bz));
            if step >= leaves || step < 24 {
                continue;
            }
            // Which wall, and how far along it.
            let across = ax > az;
            let i = usize::from(across);
            let along = (ray.at(i, step) + eye[i] - low[i]).clamp(0, WIDE - 1);
            // Left to right as the eye has it.
            let u = if (ray.d[1 - i] < 0) == across {
                along
            } else {
                WIDE - 1 - along
            };
            let front =
                across && (stands == Stands::Left) == (ray.d[0] < 0) && stands != Stands::Among;
            // From above, the walls to the eye carry the covers too.
            let tall = if a.tall < floors(9) {
                a.tall
            } else {
                roof(a.seed, a.tall, WIDE, along)
            };
            let top = cam.horizon - rows(tall - cam.y, step);
            let back = if tall < cam.y {
                cam.horizon - rows(tall - cam.y, leaves)
            } else {
                top
            };
            if top.min(back) >= i32::from(col.row) {
                continue;
            }
            let kerb = if front {
                ray.to(
                    0,
                    if ray.d[0] < 0 {
                        FRONT - KERB
                    } else {
                        KERB - FRONT
                    },
                )
                .abs()
            } else {
                0
            };
            col.wall = Wall {
                what: if front { What::Front } else { What::Side },
                spot,
                u,
                step,
                back: back as i16,
                top: top as i16,
                foot: foot(step),
                kerb: if front {
                    foot((step - kerb).max(1))
                } else {
                    foot(step)
                },
            };
            return true;
        }
        false
    }

    /// A building and the ground before it, above row `limit`. The row
    /// they reach up to.
    fn building(&mut self, plan: &impl Plan, w: &Wall, limit: i32, ray: &Ray) -> i32 {
        let (foot, kerb) = (i32::from(w.foot), i32::from(w.kerb));
        let face = self.face(plan, w);
        if self.end > foot && foot < limit {
            self.ground(foot, kerb.min(limit), 1);
            if w.what == What::Front {
                self.fill(kerb, (kerb + 2).min(limit), pack([96, 90, 104]));
            }
            if w.what == What::Front && self.cam.y < floors(14) {
                self.wet(&face, w, kerb + 2, limit);
            } else {
                self.ground(kerb + 2, limit, 0);
            }
        }
        self.wall(&face, w, foot.min(limit));
        let (back, top) = (i32::from(w.back), i32::from(w.top));
        if back < top {
            self.top(plan, &face, w, back, top.min(limit), ray);
        }
        back.min(top)
    }

    /// The roof between rows `a..b`, with the cover on it.
    fn top(&mut self, plan: &impl Plan, f: &Face, w: &Wall, a: i32, b: i32, ray: &Ray) {
        let Some((y, at, n)) = self.part(a, b) else {
            return;
        };
        let Lot::Building(album, stands) = plan.lot(i32::from(w.spot.0), i32::from(w.spot.1))
        else {
            return;
        };
        let cam = self.cam;
        let over = (i32::from(w.top) - cam.horizon) * w.step >> 8;
        let west = match stands {
            Stands::Left => LOT - WIDE,
            Stands::Right => 0,
            Stands::Among => (LOT - WIDE) / 2,
        };
        let (x0, z0) = (
            i32::from(w.spot.0) * LOT + west + COVER_IN - cam.x,
            i32::from(w.spot.1) * LOT + COVER_IN - cam.z,
        );
        for (p, y) in self.out[at..].iter_mut().step_by(WIDTH).take(n).zip(y..) {
            *p = f.coat.dark;
            let Some((tile, across)) = album.cover else {
                continue;
            };
            let step = over * 256 / (y - cam.horizon).max(1);
            let (u, v) = (ray.at(0, step) - x0, ray.at(1, step) - z0);
            *p = f.coat.trim;
            if (0..COVER).contains(&u) && (0..COVER).contains(&v) {
                let side = across as i32 * 4;
                let (tx, ty) = (
                    (u * side / COVER) as usize,
                    (side - 1 - v * side / COVER) as usize,
                );
                let b = &tile[(ty / 4 * across + tx / 4) * 8..][..8];
                let four = neo_core::tile::colours_of(b);
                let c = four[usize::from(b[4 + ty % 4]) >> (2 * (tx % 4)) & 3];
                *p = lit(c, f.coat.keep, f.coat.haze);
            }
        }
    }

    /// Ground seen from above, of one lot.
    fn flat(&mut self, plan: &impl Plan, w: &Wall, a: i32, b: i32) {
        let Some((y, at, n)) = self.part(a, b) else {
            return;
        };
        let k = (y - self.top) as usize;
        let light = match plan.lot(i32::from(w.spot.0), i32::from(w.spot.1)) {
            Lot::Avenue(glow) => pack(mix([0; 3], glow, 120)),
            Lot::Water => pack([4, 14, 30]),
            _ => 0,
        };
        let to = self.out[at..].iter_mut().step_by(WIDTH);
        for ((p, two), k) in to.zip(&self.road[k..k + n]).zip(k..) {
            *p = if light == 0 {
                two[0]
            } else {
                add(two[0], light)
            };
            if w.what == What::Pool
                && hash(
                    (self.x as u32 >> 1)
                        ^ (k as u32 + self.top as u32) << 9
                        ^ self.light.now >> 8 << 20,
                ) & 63
                    == 0
            {
                *p = add(*p, pack([70, 80, 110]));
            }
        }
    }

    /// Past the last of the city: ground to the horizon, and the sky.
    fn beyond(&mut self, row: i32) {
        let horizon = self.cam.horizon;
        self.ground(horizon, row, 0);
        // Angles near enough: 65,536 / (2 pi FOCAL) a pixel.
        let around = (self.cam.yaw & 0xFFFF) / 55 + self.x as i32;
        let h = hash((around.rem_euclid(1192) >> 4) as u32 ^ 0x51AB);
        let notch = i32::from(h >> 8 & 3 == 0 && around & 15 > 9) * 7;
        let line = (horizon - 14 - (h & 31) as i32 - notch).min(row);
        if let Some((y, at, n)) = self.part(0, line) {
            let x = self.x & 3;
            let k = (y - self.top) as usize;
            let to = self.out[at..].iter_mut().step_by(WIDTH);
            for (p, four) in to.zip(&self.sky[k..k + n]) {
                *p = four[x];
            }
            if self.light.sky.stars {
                let h = hash(around as u32 ^ 0x77);
                let star = (h & 255) as i32 + horizon - HORIZON;
                if h >> 8 & 7 == 0 && star >= y && star < y + n as i32 {
                    let v = 90 + (h >> 11 & 127) as u8;
                    let at = (star - self.top) as usize * WIDTH + self.x;
                    self.out[at] = pack([v, v, v.saturating_add(30)]);
                }
            }
        }
        if let Some((y, at, n)) = self.part(line, row.min(horizon)) {
            let some = u32::from(self.light.sky.windows) / 2;
            let k = (y - self.top) as usize;
            let odd = around & 1 != 0;
            let to = self.out[at..].iter_mut().step_by(WIDTH);
            for ((p, two), y) in to.zip(&self.far[k..k + n]).zip(y..) {
                let up = (y - horizon) as u32;
                let lamp = !odd
                    && up & 1 == 0
                    && hash((around >> 1) as u32 ^ (up >> 1) << 12) & 255 < some;
                *p = two[usize::from(lamp)];
            }
        }
    }

    fn ground(&mut self, a: i32, b: i32, which: usize) {
        if let Some((y, at, n)) = self.part(a, b) {
            let k = (y - self.top) as usize;
            let to = self.out[at..].iter_mut().step_by(WIDTH);
            for (p, two) in to.zip(&self.road[k..k + n]) {
                *p = two[which];
            }
        }
    }

    fn face<'a>(&mut self, plan: &'a impl Plan, w: &Wall) -> Face<'a> {
        let album = match plan.lot(i32::from(w.spot.0), i32::from(w.spot.1)) {
            Lot::Building(a, _) => a,
            _ => Album::default(),
        };
        // 32 steps of haze.
        let of = (w.what, w.spot, (w.step * 32 / self.cam.reach).min(32) * 8);
        let last =
            (w.spot.0 as usize * 2 + w.spot.1 as usize * 6 + usize::from(w.what == What::Side))
                % COATS;
        let last = &mut self.coats[last];
        if last.of != of {
            *last = Coat::mix(of, &self.light.sky, album.seed, album.glow);
        }
        let front = w.what == What::Front;
        let bars = self.light.levels;
        let lit_to =
            if front && [Some(w.spot), Some(ALL)].contains(&self.light.playing) && !bars.is_empty()
            {
                let i = ((w.u >> 8) as usize * bars.len() / 10).min(bars.len() - 1);
                let tall = album.height() / 256;
                FIRST + i32::from(bars[i]) * (tall - FIRST) / 256
            } else {
                0
            };
        Face {
            coat: *last,
            seed: album.seed,
            front,
            cover: album
                .cover
                .filter(|_| front && (COVER_IN..COVER_IN + COVER).contains(&w.u)),
            u: w.u,
            lit_to,
            names: self
                .light
                .names
                .filter(|&(who, _)| front && who == w.spot)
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
        let sign = if f.front {
            row(COVER_UP + COVER + FRAME)
        } else {
            to
        };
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
        for p in self.out[at..].iter_mut().step_by(WIDTH).take(n) {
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
        for p in self.out[at..].iter_mut().step_by(WIDTH).take(n) {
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
    fn wet(&mut self, f: &Face, w: &Wall, a: i32, limit: i32) {
        let foot = i32::from(w.foot);
        let dry = (2 * foot - i32::from(w.top)).min(limit);
        self.ground(dry.max(a), limit, 0);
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
                self.out[at] = if c == 0 {
                    self.road[k][0]
                } else {
                    add(self.road[k][0], c)
                };
                at += WIDTH;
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
                    dot(
                        x,
                        y,
                        if core {
                            0xFFFF
                        } else {
                            lit(self.color, a as u32, 0)
                        },
                        false,
                    );
                }
            }
        }
    }
}
