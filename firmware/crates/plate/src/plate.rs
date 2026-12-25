//! The whole library as one city, a building for each song: thousands of low
//! blocks on a dark plate, in the colour of their neighborhood, and the
//! songs already heard alight among them.
//!
//! A lot is 16 bits. For each of the screen's 240 columns a ray goes out over
//! the plan from lot to lot, and what it meets is painted from the bottom of
//! the screen up: ground, a wall, its roof, and whatever stands taller
//! behind. A strip leaves off where the one above it goes on, so nothing is
//! held but each column's place, and strips are drawn from the last to the
//! first.

use crate::{Angle, FOCAL, HEIGHT, Rgb, STRIP, WIDTH, add, cos, hash, lit, mix, pack, sin};

/// A lot's side, in 1,024ths of a lot.
pub const LOT: i32 = 1_024;
/// A floor's height, and a window's width with its wall.
const FLOOR: i32 = 150;
const PANE: i32 = 146;
/// How high the loudest sound lifts a house.
const BAR: i32 = 2 * LOT;
/// Shades of haze.
const HAZE: usize = 16;
/// From here on a block of 2 by 2 lots is drawn as one: 50 lots off.
const FAR: i32 = 50 * LOT * 256 / FOCAL;
/// Neighborhoods have one of 16 colours.
pub const HUES: usize = 16;

/// What stands on a lot: a building with its floors, its neighborhood's
/// colour, whether it is alight, and its shape from the seed of its sound.
/// Without floors it is ground, water, a road, or land with its height in
/// place of the seed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(transparent)]
pub struct Lot(u16);

impl Lot {
    pub const GROUND: Lot = Lot(0);
    pub const WATER: Lot = Lot(1 << 5);
    const ALIGHT: u16 = 1 << 9;
    /// The most floors, and the highest land.
    pub const MOST: i32 = 31;
    pub const PEAK: i32 = 27;
    /// What lies between the cities.
    pub const SHALLOW: u8 = 2;
    pub const SAND: u8 = 3;
    pub const GRASS: u8 = 4;
    pub const WOOD: u8 = 5;
    pub const ROCK: u8 = 6;
    pub const SNOW: u8 = 7;
    pub const SAVANNA: u8 = 16;
    pub const AUTUMN: u8 = 17;
    pub const BLOSSOM: u8 = 18;
    pub const CLAY: u8 = 19;
    pub const DUNE: u8 = 20;
    pub const CACTUS: u8 = 21;
    pub const ICE: u8 = 22;
    pub const PINE: u8 = 23;
    pub const MOSS: u8 = 24;
    pub const FLOWER: u8 = 25;
    pub const JUNGLE: u8 = 26;
    pub const ASH: u8 = 27;
    /// These two glow.
    pub const LAVA: u8 = 28;
    pub const CRYSTAL: u8 = 29;
    pub const FIELD: u8 = 30;
    pub const WHEAT: u8 = 31;
    /// With more it is a tower, and fills its lot.
    const LOW: i32 = 8;

    pub const fn new(hue: u8, floors: i32, seed: u8) -> Lot {
        let floors = if floors < 1 {
            1
        } else if floors > Self::MOST {
            Self::MOST
        } else {
            floors
        };
        Lot((seed as u16) << 10 | (hue as u16 & 15) << 5 | floors as u16)
    }

    /// The same building in another colour, and as high as `floors`.
    pub const fn with(self, hue: usize, floors: i32) -> Lot {
        Lot(Self::new(hue as u8, floors, (self.0 >> 10) as u8).0 | self.0 & Self::ALIGHT)
    }

    /// As the map's file has it.
    pub const fn from_bits(bits: u16) -> Lot {
        Lot(bits)
    }

    pub const fn bits(self) -> u16 {
        self.0
    }

    /// A road along x or z, its lights running on through the phases 0 to 7.
    pub const fn road(along_x: bool, phase: i32) -> Lot {
        Lot((along_x as u16) << 10 | (8 | phase as u16 & 7) << 5)
    }

    /// Land of a kind, `up` floors high.
    pub const fn land(kind: u8, up: i32) -> Lot {
        let bits = (kind as u16 & 15) << 5 | (kind as u16 >> 4) << 9;
        Lot((up as u16) << 10 | bits)
    }

    #[inline(always)]
    const fn is_land(self) -> bool {
        self.0 & 31 == 0 && matches!(self.kind(), 2..=7 | 16..)
    }

    pub const fn is_road(self) -> bool {
        self.0 & 31 == 0 && matches!(self.kind(), 8..=15)
    }

    /// Which kind of land.
    #[inline(always)]
    pub const fn kind(self) -> usize {
        (self.0 >> 5 & 31) as usize
    }

    /// How high it is, in floors.
    #[inline(always)]
    pub const fn up(self) -> i32 {
        if self.is_land() {
            (self.0 >> 10) as i32
        } else {
            self.floors()
        }
    }

    #[must_use]
    pub const fn alight(self, on: bool) -> Lot {
        Lot(if on && self.0 & 31 != 0 {
            self.0 | Self::ALIGHT
        } else {
            self.0 & !Self::ALIGHT
        })
    }

    #[inline(always)]
    const fn is_alight(self) -> bool {
        self.0 & Self::ALIGHT != 0 && self.0 & 31 != 0
    }

    #[inline(always)]
    pub const fn hue(self) -> usize {
        (self.0 >> 5 & 15) as usize
    }

    #[inline(always)]
    pub const fn floors(self) -> i32 {
        (self.0 & 31) as i32
    }

    pub const fn seed(self) -> u32 {
        (self.0 >> 10) as u32
    }

    /// Which of the shapes it has along x and along z.
    #[inline(always)]
    const fn shape(self) -> [usize; 2] {
        if self.floors() > Self::LOW || self.floors() == 0 {
            [4, 4]
        } else {
            [(self.0 >> 10 & 3) as usize, (self.0 >> 12 & 3) as usize]
        }
    }
}

/// The land under the moon, by its kinds.
pub const LAND: [Rgb; 32] = {
    let mut of = [[0; 3]; 32];
    of[Lot::SHALLOW as usize] = [28, 108, 140];
    of[Lot::SAND as usize] = [206, 186, 128];
    of[Lot::GRASS as usize] = [78, 138, 74];
    of[Lot::WOOD as usize] = [34, 92, 54];
    of[Lot::ROCK as usize] = [126, 120, 134];
    of[Lot::SNOW as usize] = [226, 234, 250];
    of[Lot::SAVANNA as usize] = [172, 164, 78];
    of[Lot::AUTUMN as usize] = [208, 104, 40];
    of[Lot::BLOSSOM as usize] = [244, 156, 196];
    of[Lot::CLAY as usize] = [180, 84, 54];
    of[Lot::DUNE as usize] = [230, 200, 130];
    of[Lot::CACTUS as usize] = [70, 130, 70];
    of[Lot::ICE as usize] = [160, 206, 236];
    of[Lot::PINE as usize] = [32, 78, 74];
    of[Lot::MOSS as usize] = [66, 112, 58];
    of[Lot::FLOWER as usize] = [236, 210, 90];
    of[Lot::JUNGLE as usize] = [24, 110, 50];
    of[Lot::ASH as usize] = [64, 56, 62];
    of[Lot::LAVA as usize] = [255, 96, 24];
    of[Lot::CRYSTAL as usize] = [90, 240, 255];
    of[Lot::FIELD as usize] = [150, 156, 74];
    of[Lot::WHEAT as usize] = [222, 186, 84];
    of
};

/// The buildings' walls on their lots along x, from the lower corner: long
/// blocks, and houses with a yard to one side.
const ACROSS: [[(i32, i32); 5]; 2] = both([(0, LOT), (60, LOT), (0, 800), (150, 880), (0, LOT)]);
/// And along z.
const DEEP: [[(i32, i32); 5]; 2] = both([(120, 860), (60, 640), (260, 930), (160, 740), (0, LOT)]);

/// The walls as a ray meets them that goes up along the lot, and down.
const fn both(up: [(i32, i32); 5]) -> [[(i32, i32); 5]; 2] {
    let mut down = up;
    let mut i = 0;
    while i < 5 {
        down[i] = (LOT - up[i].1, LOT - up[i].0);
        i += 1;
    }
    [up, down]
}
/// A place on the plate, in lots.
pub type Spot = (i16, i16);

/// A part of the world at one scale: rows of `span` lots, or blocks of
/// them, from `from` on, which counts in the same.
#[derive(Clone, Copy, Default)]
pub struct Grid<'a> {
    pub lots: &'a [Lot],
    pub from: Spot,
    pub span: i32,
}

/// How many scales are drawn at once, each twice as coarse as the last.
pub const GRIDS: usize = 3;

/// The world as the eye has it: near it in units, further off in blocks of
/// 2 by 2 and of 4 by 4. A unit is `1 << scale` lots a side.
#[derive(Clone, Copy)]
pub struct City<'a> {
    pub scale: u32,
    /// Each grid's corners fall on corners of the next one's blocks.
    pub grids: [Grid<'a>; GRIDS],
    /// What is there at all, in units: the last grid has all of it.
    pub low: (i32, i32),
    pub high: (i32, i32),
    /// How high it all is, of 256.
    pub rise: i32,
    /// The most floors there are.
    pub most: i32,
}

/// Blocks of 2 by 2 lots, each as the lot that shows most: one alight, a
/// road along the block, or the tallest. The city has even sides. Where the
/// blocks are lots, `fine`, a road wins over houses; from further off a
/// city would be nothing but streets.
#[inline(always)]
pub fn shrink(lots: &[Lot], wide: i32, fine: bool, out: &mut [Lot]) {
    let wide = wide as usize;
    debug_assert!(wide % 2 == 0 && lots.len() % (2 * wide) == 0);
    // A block's worth as a number: alight, then floors, then height.
    let worth = |l: Lot| i32::from(l.is_alight()) << 16 | l.floors() << 8 | l.up();
    let mut at = 0;
    for (i, out) in out.iter_mut().enumerate().take(lots.len() / 4) {
        if i != 0 && i % (wide / 2) == 0 {
            at += wide;
        }
        let (mut most, mut road, mut roads) = (lots[at], lots[at], 0);
        for l in [lots[at], lots[at + 1], lots[at + wide], lots[at + wide + 1]] {
            if worth(l) > worth(most) {
                most = l;
            }
            if l.is_road() {
                (road, roads) = (l, roads + 1);
            }
        }
        at += 2;
        let over = roads > 1 && !most.is_alight() && (fine || most.floors() == 0);
        *out = if over { road } else { most };
    }
}

impl Grid<'_> {
    /// Whether it has the lot, or the block, at `x` and `z`.
    #[inline(always)]
    const fn has(&self, x: i32, z: i32) -> bool {
        let (x, z) = (x - self.from.0 as i32, z - self.from.1 as i32);
        x >= 0 && x < self.span && z >= 0 && z * self.span < self.lots.len() as i32
    }

    fn at(&self, x: i32, z: i32) -> Option<Lot> {
        let i = (z - i32::from(self.from.1)) * self.span + x - i32::from(self.from.0);
        self.has(x, z).then(|| self.lots[i as usize])
    }
}

impl City<'_> {
    /// Whether the unit at `x` and `z` is off the world.
    #[inline(always)]
    const fn off(&self, x: i32, z: i32) -> bool {
        x < self.low.0 || z < self.low.1 || x >= self.high.0 || z >= self.high.1
    }

    #[inline(always)]
    fn at(&self, (x, z): Spot) -> Lot {
        let at = |(level, grid): (usize, &Grid)| {
            let half = self.scale + level as u32;
            grid.at(i32::from(x) >> half, i32::from(z) >> half)
        };
        self.grids
            .iter()
            .enumerate()
            .find_map(at)
            .unwrap_or(Lot::WATER)
    }

    /// The height of the roof at `spot`; 0 off the world.
    #[inline(always)]
    pub fn roof(&self, spot: Spot) -> i32 {
        self.at(spot).up() * FLOOR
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

impl Eye {
    /// The same eye over a city whose units are `1 << scale` lots.
    #[must_use]
    pub const fn scaled(self, scale: u32) -> Eye {
        Eye {
            x: self.x >> scale,
            y: self.y >> scale,
            z: self.z >> scale,
            ..self
        }
    }

    /// A place's column and row, and the pixels a lot has there.
    #[inline(always)]
    pub fn see(&self, (x, y, z): (i32, i32, i32)) -> Option<(i32, i32, i32)> {
        let (s, c) = (sin(self.yaw) >> 4, cos(self.yaw) >> 4);
        let (x, z) = (x - self.x, z - self.z);
        let depth = (z >> 2) * c + (x >> 2) * s >> 8;
        (depth > 300).then(|| {
            let across = (x >> 2) * c - (z >> 2) * s >> 8;
            (
                (WIDTH as i32 / 2 + across * FOCAL / depth).clamp(-2_000, 2_000),
                (self.horizon + (self.y - y) * FOCAL / depth).clamp(-2_000, 2_000),
                LOT * FOCAL / depth,
            )
        })
    }
}

/// The middle of a lot.
pub const fn middle(spot: Spot) -> (i32, i32) {
    (spot.0 as i32 * LOT + LOT / 2, spot.1 as i32 * LOT + LOT / 2)
}

/// What the city shows of the listening.
#[derive(Clone, Copy)]
pub struct Shine<'a> {
    /// The neighborhoods' colours, and how much of 256 each has now.
    pub hues: &'a [Rgb; HUES],
    pub light: &'a [u8; HUES],
    /// Half the columns, each twice as wide: for a flight, too fast to see.
    pub coarse: bool,
    /// How much of 256 the ones alight have, and the roads.
    pub lamps: i32,
    /// How much of 256 the land has by the moon.
    pub moon: i32,
    /// The colour of the air far off.
    pub air: Rgb,
    /// The song playing, and the music's levels.
    pub now: Option<Spot>,
    pub levels: &'a [u8],
    /// The songs heard, the last one first: they glow, and a line runs
    /// through the last few.
    pub heard: &'a [Spot],
    /// What was heard, the latest first, a row of [`BANDS`] each: the houses
    /// are its bars. The bass is in the playing song's own column, a band is
    /// a lot further to both sides, and each moment runs on down the streets.
    pub wave: &'a [[u8; BANDS]],
    /// Buildings with a beam of light over them, and how strong it is.
    pub beams: &'a [(Spot, u8)],
    /// The roads' lights, in eighths of a lot.
    pub run: u32,
    /// How much of 256 of the line from the last song is there.
    pub line: i32,
    /// From this row on it is dimmed, for words.
    pub words: i32,
}

/// The bands of the music.
pub const BANDS: usize = 24;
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

#[derive(Clone, Copy, Debug, Default)]
struct Beam {
    x: i16,
    /// Its foot's row, how high it goes, and its width.
    y: i16,
    tall: i16,
    wide: i16,
    color: u16,
}

const BEAMS: usize = 48;
/// The coats: asleep, twice lifted by the music, and alight.
const COATS: usize = 4;
const ALIGHT: usize = COATS - 1;

/// A column's way over the plate.
#[derive(Clone, Copy, Debug, Default)]
struct Column {
    /// Rows from here down are drawn.
    row: i16,
    x: i16,
    z: i16,
    /// Which grid the place is of.
    level: u8,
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
    coats: [[[Coat; HAZE]; HUES]; COATS],
    /// Land, by its kinds.
    land: [[Coat; HAZE]; 32],
    /// Water and a glint on it, a road and its lights.
    flats: [[u16; HAZE]; 5],
    beams: [Beam; BEAMS],
    beaming: usize,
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
        (u64::from(far as u32) * self.lot[i] as u64 >> 10).min(1 << 25) as i32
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
            level: 0,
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
        }; HAZE]; HUES]; COATS],
        land: [[Coat {
            roof: 0,
            walls: [0; 2],
            ground: 0,
        }; HAZE]; 32],
        flats: [[0; HAZE]; 5],
        beams: [Beam {
            x: 0,
            y: 0,
            tall: 0,
            wide: 0,
            color: 0,
        }; BEAMS],
        beaming: 0,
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

    /// Starts a frame. The eye is [`Eye::scaled`] as the city is.
    #[inline(never)]
    pub fn start(&mut self, city: &City, eye: &Eye, shine: &Shine) {
        // From higher up one sees further.
        let reach = ((22 * LOT >> city.scale) + eye.y * 2).min(260 * LOT);
        self.reach = reach * 256 / FOCAL;
        self.haze = ((HAZE as u32) << 20) / self.reach.unsigned_abs();
        for (h, &hue) in shine.hues.iter().enumerate() {
            let light = i32::from(shine.light[h]);
            for k in 0..HAZE {
                // The haze takes the far half, most of it at the end.
                let far = (k * k * 256 / (HAZE * HAZE)) as i32;
                let coat = |v: i32| pack(mix(mix([0; 3], hue, v), shine.air, far));
                for up in 0..ALIGHT {
                    let v = (light * (3 + up as i32 * 2) / 3).min(256);
                    self.coats[up][h][k] = Coat {
                        roof: coat(v),
                        walls: [coat(v * 5 / 8), coat(v * 3 / 8)],
                        ground: coat(light / 9),
                    };
                }
                // Alight it hardly fades, and the roof is nearly white.
                let coat = |v: i32| {
                    let c = mix([0; 3], mix(hue, [255; 3], v), shine.lamps);
                    pack(mix(c, shine.air, far * 2 / 5))
                };
                let dim = pack(mix(
                    mix([0; 3], hue, 170 * shine.lamps >> 8),
                    shine.air,
                    far * 2 / 5,
                ));
                self.coats[ALIGHT][h][k] = Coat {
                    roof: coat(100),
                    walls: [coat(24), dim],
                    ground: self.coats[0][h][k].ground,
                };
            }
        }
        let flats = [
            [6, 15, 30],
            [70, 105, 140],
            [17, 17, 23],
            [150, 92, 40],
            [255, 220, 160],
        ];
        for (to, c) in self.flats.iter_mut().zip(flats) {
            for (k, to) in to.iter_mut().enumerate() {
                let c = mix([4, 8, 16], c, shine.lamps);
                *to = pack(mix(c, shine.air, (k * k * 256 / (HAZE * HAZE)) as i32));
            }
        }
        for (kind, (to, c)) in self.land.iter_mut().zip(LAND).enumerate() {
            let glows = kind == Lot::LAVA.into() || kind == Lot::CRYSTAL.into();
            let moon = if glows { 256 } else { shine.moon };
            for (k, to) in to.iter_mut().enumerate() {
                let far = (k * k * 256 / (HAZE * HAZE)) as i32;
                let coat = |v: i32| pack(mix(mix([0; 3], c, v * moon >> 8), shine.air, far));
                *to = Coat {
                    roof: coat(256),
                    walls: [coat(170), coat(110)],
                    ground: coat(110),
                };
            }
        }
        // Nothing before this comes up into the picture.
        let from =
            (eye.y - (city.most * FLOOR * city.rise >> 7 + city.scale) - (2_100 >> city.scale))
                .max(0)
                * 256
                / (HEIGHT - eye.horizon).max(1);
        let from = from.max(200);
        let turn = (sin(eye.yaw) >> 4, cos(eye.yaw) >> 4);
        for (x, col) in self.columns.iter_mut().enumerate() {
            let ray = Ray::new(turn, x as i32);
            *col = Column {
                row: HEIGHT as i16,
                x: (eye.x + ray.at(0, from)).div_euclid(LOT) as i16,
                z: (eye.z + ray.at(1, from)).div_euclid(LOT) as i16,
                level: 0,
                at: from,
                ray,
            };
        }
        self.hang(city, eye, shine);
    }

    /// Places the glows and the line.
    fn hang(&mut self, city: &City, eye: &Eye, shine: &Shine) {
        let see = |x: i32, y: i32, z: i32| {
            let at = eye.see([x, y, z].map(|v| v >> city.scale).into());
            at.map(|(x, y, size)| (x, y, size >> city.scale))
        };
        // The haze takes the lights too: how much of 256 is left.
        let end = (LOT >> city.scale) * 256 / self.reach.max(1);
        let left = |size: i32| (384 - 384 * end / size.max(1)).clamp(0, 256);
        let mut n = 0;
        for &(spot, strong) in shine.beams {
            let (x, z) = middle(spot);
            let Some((x, y, size)) = see(x, city.roof(spot) * city.rise >> 8, z) else {
                continue;
            };
            if n == BEAMS || !(-20..WIDTH as i32 + 20).contains(&x) || y < 0 {
                continue;
            }
            let hue = shine.hues[city.at(spot).hue()];
            self.beams[n] = Beam {
                x: x as i16,
                y: y as i16,
                tall: (size * 5 + 24).min(230) as i16,
                wide: (size / 6 + 1).min(11) as i16,
                color: pack(mix(
                    [0; 3],
                    mix(hue, [255; 3], 60),
                    i32::from(strong) * left(size) >> 8,
                )),
            };
            n += 1;
        }
        self.beaming = n;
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
            let hue = shine.hues[city.at(spot).hue()];
            let color = if now {
                mix(hue, [255; 3], 100)
            } else {
                mix([0; 3], hue, 190 * left(size) >> 8)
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
            let (to, from) = (city.roof(two[0]), city.roof(two[1]));
            let high = (dx.abs().max(dz.abs()) / 5).min(9 * LOT);
            for (i, p) in self.line[self.hops].iter_mut().enumerate() {
                let i = i as i32;
                let n = POINTS as i32;
                let up = from + (to - from) / n * i + high * 4 * i / n * (n - i) / n;
                *p = see(fx + dx / n * i, up, fz + dz / n * i)
                    .map_or((i16::MIN, 0), |(x, y, _)| (x as i16, y as i16));
            }
            self.hops += 1;
        }
    }

    /// Draws the strip of rows from `top` on: the lowest strip first.
    #[inline(never)]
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
        for x in (0..WIDTH).step_by(1 + usize::from(shine.coarse)) {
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
        if shine.coarse {
            for two in out.chunks_exact_mut(2) {
                two[1] = two[0];
            }
        }
        for (k, hop) in self.line[..self.hops].iter().enumerate() {
            let shown = if k == 0 { shine.line } else { 256 };
            let c = pack(mix(
                [0; 3],
                [150, 130, 120],
                (256 - 34 * k as i32) * shine.lamps >> 8,
            ));
            trace(hop, shown, c, top, end, out);
        }
        for b in &self.beams[..self.beaming] {
            b.draw(top, end, out);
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

impl Beam {
    fn draw(&self, top: i32, end: i32, out: &mut [u16]) {
        let (x, y, tall) = (i32::from(self.x), i32::from(self.y), i32::from(self.tall));
        let from = (x - i32::from(self.wide) / 2).max(0);
        let to = (x + (i32::from(self.wide) + 1) / 2).min(WIDTH as i32);
        for y in (y - tall).max(top)..y.min(end) {
            // It thins out as it goes up.
            let up = (y - i32::from(self.y) + tall) * 512 / tall;
            for x in from..to {
                let step = DITHER[(y & 3) as usize][(x & 3) as usize];
                let p = &mut out[((y - top) * WIDTH as i32 + x) as usize];
                *p = add(*p, lit(self.color, (up + step >> 5) as u32, 0));
            }
        }
    }
}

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
        let on = self.ray.d.map(|d| if d < 0 { -1 } else { 1 });
        while i32::from(col.row) > top {
            if col.at >= self.plate.reach {
                self.beyond(i32::from(col.row));
                return;
            }
            // The finest grid that this far off asks for and that has the
            // place; off the world it counts in units.
            let level = u32::from(col.level);
            let (x, z) = (i32::from(col.x) << level, i32::from(col.z) << level);
            let off = city.off(x, z);
            let fit = if off {
                0
            } else {
                let least = (col.at / FAR).min(2) as usize;
                let has = |&l: &usize| l == 2 || city.grids[l].has(x >> l, z >> l);
                (least..3).find(has).unwrap_or(2) as u32
            };
            if fit > level {
                (col.x, col.z) = (col.x >> (fit - level), col.z >> (fit - level));
            } else if fit < level {
                let (x, z) = self.near(col);
                (col.x, col.z) = (x >> fit, z >> fit);
            }
            col.level = fit as u8;
            if off {
                self.outside(col, i32::from(col.row), on);
                continue;
            }
            let (mut x, mut z) = (i32::from(col.x), i32::from(col.z));
            let half = fit;
            // Where these lots begin, and how many there are along each.
            let Grid { lots, from, span } = city.grids[fit as usize];
            let (ox, oz) = (i32::from(from.0), i32::from(from.1));
            let (wide, long) = (span, lots.len() as i32 / span);
            // Coarser than it should be, it is left as soon as the finer
            // grid begins.
            let soon = half > 0 && col.at < FAR * half as i32;
            let limit = if half == 2 {
                self.plate.reach
            } else {
                self.plate.reach.min(FAR * (half as i32 + 1))
            };
            // Where the ray leaves the lot, along each.
            let far = |i: usize, v: i32, eye: i32| {
                self.ray
                    .to(i, ((v + i32::from(on[i] > 0)) * LOT << half) - eye)
            };
            let (mut ex, mut ez) = (far(0, x, eye.x), far(1, z, eye.z));
            let (lx, lz) = (self.ray.lot[0] << half, self.ray.lot[1] << half);
            let (mut at, mut row) = (col.at, i32::from(col.row));
            let mut i = (z - oz) * wide + x - ox;
            let next = on[1] * wide;
            let shapes = [
                &ACROSS[usize::from(on[0] < 0)],
                &DEEP[usize::from(on[1] < 0)],
            ];
            let from = self.shine.now.unwrap_or((0, 0));
            // The music's rows count in lots.
            let lots_in = half + city.scale;
            let from = (i32::from(from.0) >> lots_in, i32::from(from.1) >> lots_in);
            let waves = self.shine.now.is_some();
            // From lot to lot, as long as it is on the plate.
            loop {
                let out = ex.min(ez).max(at + 1);
                let lot = lots[i as usize];
                let mut coat = if lot.is_alight() { ALIGHT } else { 0 };
                let mut tall = lot.up() * FLOOR * city.rise >> 8 + city.scale;
                if waves && lot.floors() > 0 {
                    let (band, ago) =
                        ((x - from.0).abs() << lots_in, (z - from.1).abs() << lots_in);
                    if (band as usize) < BANDS && (ago as usize) < self.shine.wave.len() {
                        let up = i32::from(self.shine.wave[ago as usize][band as usize]);
                        // Its own height counts less here than the sound.
                        tall = (tall >> 1) + (up * BAR >> 8 + city.scale);
                        coat = coat.max((up as usize + 40 >> 6).min(ALIGHT));
                    }
                }
                let playing = lot.is_alight() && waves && from == (x, z);
                // Most are wholly behind the ones before: their far edge, at
                // the roof's height, is under the row reached. No division.
                let over = eye.y - tall;
                // Far off, both are too much for 32 bits: an eighth will do.
                let hidden = over > 0 && over << 5 >= (row - eye.horizon) * (out >> 3);
                if !hidden || playing {
                    let (mut step, mut leaves, mut across) = (0, 0, false);
                    if tall > 0 {
                        let (ax, bx) = shapes[0][lot.shape()[0]];
                        let (az, bz) = shapes[1][lot.shape()[1]];
                        let (inx, inz) = (ex - lx, ez - lz);
                        let (ax, az) = (inx + ((lx >> 2) * ax >> 8), inz + ((lz >> 2) * az >> 8));
                        across = ax > az;
                        step = ax.max(az);
                        leaves = (inx + ((lx >> 2) * bx >> 8)).min(inz + ((lz >> 2) * bz >> 8));
                    }
                    let end = eye.horizon + under(eye.y, out);
                    let built = step >= 200 && step < leaves;
                    let k = (at as u32 * self.plate.haze >> 20).min(HAZE as u32 - 1) as usize;
                    let land = lot.is_land();
                    let coat = if land {
                        self.plate.land[lot.kind()][k]
                    } else {
                        self.plate.coats[coat][lot.hue()][k]
                    };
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
                        if lot.floors() > 0 || lot == Lot::GROUND {
                            self.fill(end, row, coat.ground);
                        } else if lot == Lot::WATER {
                            self.water(end, row, k, self.plate.flats[0][k]);
                        } else if lot == Lot::land(Lot::SHALLOW, 0) {
                            self.water(end, row, k, coat.roof);
                        } else if land {
                            self.fill(end, row, coat.roof);
                        } else {
                            // How far into the lot the ray meets its lights.
                            let (inx, inz) = (ex - lx, ez - lz);
                            let lane = if lot.0 >> 10 & 1 != 0 {
                                [(190, 834), (420, 604)]
                            } else {
                                [(420, 604), (190, 834)]
                            };
                            let near = (inx + ((lx >> 2) * lane[0].0 >> 8))
                                .max(inz + ((lz >> 2) * lane[1].0 >> 8));
                            let far = (inx + ((lx >> 2) * lane[0].1 >> 8))
                                .min(inz + ((lz >> 2) * lane[1].1 >> 8));
                            self.road(lot, (end, row), (near, far), k);
                        }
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
                    off = (x - ox) as u32 >= wide as u32;
                } else {
                    z += on[1];
                    i += next;
                    ez += lz;
                    off = (z - oz) as u32 >= long as u32;
                }
                let over = soon
                    && (at >= FAR * half as i32
                        || city.grids[half as usize - 1].has(x << 1, z << 1));
                if off || over || at >= limit || row <= top {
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

    /// The unit a column is in, when its place is a block of them.
    fn near(&self, col: &Column) -> (i16, i16) {
        let unit = |i: usize, v: i16, eye: i32, low: i32, high: i32| {
            let v = i32::from(v) << col.level;
            if v < low {
                low - 1
            } else if v >= high {
                high
            } else {
                let at = (self.ray.at(i, col.at) + eye).div_euclid(LOT);
                at.clamp(v, v + (1 << col.level) - 1)
            }
        };
        let (low, high) = (self.city.low, self.city.high);
        (
            unit(0, col.x, self.eye.x, low.0, high.0) as i16,
            unit(1, col.z, self.eye.z, low.1, high.1) as i16,
        )
    }

    /// Water, and what glints on it.
    fn water(&mut self, a: i32, b: i32, k: usize, dark: u16) {
        let glint = self.plate.flats[1][k];
        let (y, mut at, n) = self.part(a, b);
        let of = self.x as u32 >> 2 ^ (self.shine.run >> 3) << 17;
        for y in y..y + n {
            self.out[at] = if hash(of ^ (y as u32) << 8) & 63 == 0 {
                glint
            } else {
                dark
            };
            at += WIDTH;
        }
    }

    /// A road between rows `a` and `b`, its light between `near` and `far`.
    fn road(&mut self, lot: Lot, (a, b): (i32, i32), (near, far): (i32, i32), k: usize) {
        self.fill(a, b, self.plate.flats[2][k]);
        if near < far && near > 200 {
            let eye = self.eye;
            let which = match (self.shine.run >> 2).wrapping_sub(lot.hue() as u32) & 7 {
                0 => 4,
                1 | 2 => 3,
                _ => return,
            };
            let (from, to) = (under(eye.y, far), under(eye.y, near));
            // A light far off is still a row high.
            let from = (eye.horizon + from).min(eye.horizon + to - 1);
            self.fill(
                from.max(a),
                (eye.horizon + to).min(b),
                self.plate.flats[which][k],
            );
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
        let near = step < if now { 26_000 } else { 15_000 } && lot.floors() > 0;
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
                self.wall(lot, c, (brow, foot), step, along, tall, now);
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

    #[allow(clippy::too_many_arguments)]
    /// A wall close by: darker toward its foot, and with its windows.
    fn wall(
        &mut self,
        lot: Lot,
        c: u16,
        (brow, foot): (i32, i32),
        step: i32,
        along: i32,
        tall: i32,
        now: bool,
    ) {
        let seed = lot.seed();
        let pane = along / PANE;
        let glass = (26..120).contains(&(along - pane * PANE));
        let hue = self.shine.hues[lot.hue()];
        let light = pack(mix(hue, [255, 220, 160], 70));
        let unlit = pack(mix([0; 3], hue, 70));
        let some = if lot.is_alight() { 11 } else { 4 };
        let floors = tall / FLOOR;
        // The one playing shows the music: a column of windows a level.
        let level = self.shine.levels.get((pane as usize * 3 + 1) % 24).copied();
        let up = i32::from(level.unwrap_or(0)) * (floors + 1) >> 8;
        let dark = if now { pack(mix([0; 3], hue, 150)) } else { c };
        let (y, mut at, n) = self.part(brow, foot);
        // How high up the wall the row is, and how dark: both by the row.
        let mut high = (self.eye.y << 8) - (y - self.eye.horizon) * step;
        let less = 17 * 256 / (foot - brow).max(1);
        let mut shade = 15 * 256 + (foot - y) * less;
        let glass = glass && step < if now { 26_000 } else { 14_000 };
        // The floor the row is on, and whether its window is lit.
        let mut floor = high.div_euclid(FLOOR << 8);
        let on = |floor: i32| {
            let h = hash(seed << 12 ^ (pane as u32 & 63) << 6 ^ floor as u32) & 15;
            (0..floors).contains(&floor) && if now { floor < up } else { h < some }
        };
        let mut lamp = glass && on(floor);
        let mut base = (floor * FLOOR) << 8;
        for _ in 0..n {
            if high < base {
                floor -= 1;
                base -= FLOOR << 8;
                lamp = glass && on(floor);
            }
            let window = glass && (40 << 8..118 << 8).contains(&(high - base));
            self.out[at] = if window && now && !lamp {
                unlit
            } else if window && lamp {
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
        let next = |v: i32, b: i32, on: i32, least: i32, most: i32| {
            if on > 0 {
                let e = (b + 1) << 3;
                if v < least {
                    e.min(least)
                } else if v < most {
                    e.min(most)
                } else {
                    e
                }
            } else {
                let e = b << 3;
                if v >= most {
                    e.max(most)
                } else if v >= least {
                    e.max(least)
                } else {
                    e
                }
            }
        };
        let nx = next(x, bx, on[0], city.low.0, city.high.0);
        let nz = next(z, bz, on[1], city.low.1, city.high.1);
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
        let line = pack(mix([22, 34, 54], self.shine.air, k * k));
        self.fill(end + 1, row, self.plate.flats[0][k as usize]);
        if end < row {
            self.fill(end, end + 1, line);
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
