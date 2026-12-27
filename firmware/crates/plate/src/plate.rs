//! The whole library as one city, a building for each song: thousands of low
//! blocks on a dark plate, in the colour of their neighborhood, and the
//! songs already heard alight among them.
//!
//! A lot is 16 bits. For each of the screen's 240 columns a ray goes out over
//! the plan from lot to lot, and what it meets is painted from the bottom of
//! the screen up: ground, a wall, its roof, and whatever stands taller
//! behind. The screen is drawn in tiles a few columns wide and as high as it
//! is: a column is walked once, nothing of it is held, and no tile needs
//! another, so they can be drawn in any order and by either core.

use crate::column::{Edge, column, smooth};
use crate::sea::Swell;
use crate::sky::Sky;
use crate::{
    Angle, COLS, FOCAL, HEIGHT, Rgb, WIDTH, Wide, add, add_two, cos, faint, mix, pack, sin, spread,
};

/// A lot's side, in 1,024ths of a lot.
pub const LOT: i32 = 1_024;
/// A floor's height, and a window's width with its wall.
pub const FLOOR: i32 = 150;
pub(crate) const PANE: i32 = 146;
/// How high the loudest sound lifts a house.
pub(crate) const BAR: i32 = 5 * LOT / 2;
/// So many lots along the streets, as a power of two, hear the same moment.
pub(crate) const STREET: u32 = 2;
/// Shades of haze.
pub(crate) const HAZE: usize = 16;
/// From here on a block of 2 by 2 lots is drawn as one.
pub const AFAR: i32 = 50 * LOT;
pub(crate) const FAR: i32 = AFAR * 256 / FOCAL;
/// Neighborhoods have one of 16 colours.
pub const HUES: usize = 16;

/// What stands on a lot: a building with its floors, its neighborhood's
/// colour, whether it is alight, its design from the seed of its sound, and the
/// way it faces.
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
    /// With more it is a tower.
    pub(crate) const LOW: i32 = 8;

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

    /// A street that goes `way` of [`crate::WAYS`], its middle `off` 16ths of a
    /// lot to the side of the lot's, -16 to 15.
    #[inline(always)]
    pub const fn street(way: usize, off: i32) -> Lot {
        let of = (way as u16 & 15) << 5 | (off + 16) as u16 & 31;
        Lot((of >> 3) << 10 | (8 | of & 7) << 5)
    }

    /// The way of a street, and how far off it is.
    #[inline(always)]
    pub(crate) const fn runs(self) -> (usize, i32) {
        let of = (self.0 >> 10) << 3 | self.0 >> 5 & 7;
        ((of >> 5) as usize, (of & 31) as i32 - 16)
    }

    /// How far a street's middle is off the lot's; far, if it is none.
    #[inline(always)]
    pub const fn off(self) -> i32 {
        if self.is_road() {
            self.runs().1.abs()
        } else {
            99
        }
    }

    /// Whether most of the lot is a street.
    #[inline(always)]
    pub(crate) const fn is_street(self) -> bool {
        self.off() <= 8
    }

    /// Land of a kind, `up` floors high.
    pub const fn land(kind: u8, up: i32) -> Lot {
        let bits = (kind as u16 & 15) << 5 | (kind as u16 >> 4) << 9;
        Lot((up as u16) << 10 | bits)
    }

    #[inline(always)]
    pub(crate) const fn is_land(self) -> bool {
        self.0 & 31 == 0 && matches!(self.kind(), 2..=7 | 16..)
    }

    pub const fn is_road(self) -> bool {
        self.0 & 31 == 0 && matches!(self.kind(), 8..=15)
    }

    /// A hall of a kind of land's stone, which fills its lot, so that some side
    /// by side are one building. Of rock or lava it is a mast on grass.
    pub const fn hall(kind: u8, floors: i32) -> Lot {
        Lot::land(kind, 32 | floors & 31)
    }

    #[inline(always)]
    pub const fn is_hall(self) -> bool {
        self.is_land() && self.0 >> 15 != 0
    }

    #[inline(always)]
    pub const fn is_mast(self) -> bool {
        self.is_hall() && matches!(self.kind(), 6 | 28)
    }

    /// Its worth on the map as a number: alight, then floors, then height.
    #[inline(always)]
    const fn worth(self) -> i32 {
        (self.is_alight() as i32) << 16 | self.floors() << 8 | self.up()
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
    pub(crate) const fn is_alight(self) -> bool {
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

    /// The way a building faces: its walls go along it and square to it.
    #[inline(always)]
    pub(crate) const fn faces(self) -> usize {
        (self.0 >> 13) as usize
    }

    /// Which of 8 designs a building has.
    #[inline(always)]
    pub(crate) const fn design(self) -> u32 {
        (self.0 >> 10 & 7) as u32
    }

    /// Half its walls along the way it faces, and across.
    #[inline(always)]
    pub(crate) const fn half(self) -> [i32; 2] {
        if self.floors() > Self::LOW {
            [360, 360]
        } else {
            HALVES[(self.design() & 3) as usize]
        }
    }
}

/// The land by day, by its kinds.
pub const LAND: [Rgb; 32] = {
    let mut of = [[0; 3]; 32];
    of[Lot::SHALLOW as usize] = [52, 122, 146];
    of[Lot::SAND as usize] = [204, 188, 144];
    of[Lot::GRASS as usize] = [92, 134, 76];
    of[Lot::WOOD as usize] = [48, 94, 58];
    of[Lot::ROCK as usize] = [122, 118, 120];
    of[Lot::SNOW as usize] = [230, 234, 240];
    of[Lot::SAVANNA as usize] = [162, 152, 92];
    of[Lot::AUTUMN as usize] = [164, 104, 58];
    of[Lot::BLOSSOM as usize] = [214, 164, 182];
    of[Lot::CLAY as usize] = [158, 102, 74];
    of[Lot::DUNE as usize] = [214, 190, 138];
    of[Lot::CACTUS as usize] = [96, 128, 82];
    of[Lot::ICE as usize] = [196, 214, 226];
    of[Lot::PINE as usize] = [44, 82, 72];
    of[Lot::MOSS as usize] = [82, 114, 70];
    of[Lot::FLOWER as usize] = [196, 184, 96];
    of[Lot::JUNGLE as usize] = [42, 102, 54];
    of[Lot::ASH as usize] = [76, 70, 74];
    of[Lot::LAVA as usize] = [236, 98, 38];
    of[Lot::CRYSTAL as usize] = [176, 206, 220];
    of[Lot::FIELD as usize] = [142, 146, 84];
    of[Lot::WHEAT as usize] = [204, 176, 98];
    of
};

/// Half the sides of the houses. Turned any way they stay on their lots, with
/// a gap to every neighbour's.
const HALVES: [[i32; 2]; 4] = [[372, 330], [300, 400], [400, 290], [350, 350]];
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

/// A block of 2 by 2 lots as the lot that shows most: one alight, a road
/// along the block, the tallest house, or the commonest land. Where the blocks are of lots, `fine`, a
/// road wins over houses; from further off a city would be nothing but
/// streets.
#[inline(always)]
pub fn shrink(four: [Lot; 4], fine: bool) -> Lot {
    let [a, b, c, d] = four;
    if a == b && a == c && a == d {
        // Sea and plains, mostly.
        return a;
    }
    let (mut most, mut road, mut roads) = (four[0], four[0], 0);
    for l in four {
        if l.worth() > most.worth() {
            most = l;
        }
        if l.is_street() {
            (road, roads) = (l, roads + 1);
        }
    }
    let over = roads > 1 && !most.is_alight() && (fine || most.floors() == 0);
    if over {
        return road;
    }
    if most.floors() > 0 || most.is_alight() {
        return most;
    }
    if most.is_hall() {
        return most;
    }
    // Of land what there is twice, or a hill's few rocks would be all one sees
    // of it from afar.
    let [a, b, c, d] = [a.kind(), b.kind(), c.kind(), d.kind()];
    match () {
        () if a == b || a == c || a == d => four[0],
        () if b == c || b == d => four[1],
        () if c == d => four[2],
        () => four[0],
    }
}

impl Grid<'_> {
    /// Whether it has the lot, or the block, at `x` and `z`.
    #[inline(always)]
    pub(crate) const fn has(&self, x: i32, z: i32) -> bool {
        let (x, z) = (x - self.from.0 as i32, z - self.from.1 as i32);
        x >= 0 && x < self.span && z >= 0 && z * self.span < self.lots.len() as i32
    }

    // Two overlays have it, once each: a shared one would be module 0's.
    #[inline(always)]
    fn at(&self, x: i32, z: i32) -> Option<Lot> {
        let i = (z - i32::from(self.from.1)) * self.span + x - i32::from(self.from.0);
        if self.has(x, z) {
            Some(self.lots[i as usize])
        } else {
            None
        }
    }
}

impl City<'_> {
    /// Whether the unit at `x` and `z` is off the world.
    #[inline(always)]
    pub(crate) const fn off(&self, x: i32, z: i32) -> bool {
        x < self.low.0 || z < self.low.1 || x >= self.high.0 || z >= self.high.1
    }

    #[inline(always)]
    fn at(&self, (x, z): Spot) -> Lot {
        for (level, grid) in self.grids.iter().enumerate() {
            let half = self.scale + level as u32;
            if let Some(lot) = grid.at(i32::from(x) >> half, i32::from(z) >> half) {
                return lot;
            }
        }
        Lot::WATER
    }

    /// The neighborhood's colour of the building at `spot`, if one is there.
    #[inline(always)]
    pub fn hue(&self, spot: Spot) -> Option<usize> {
        Some(self.at(spot)).filter(|l| l.floors() > 0).map(Lot::hue)
    }

    /// The height of the roof at `spot`; 0 off the world, and under a mast.
    #[inline(always)]
    pub fn roof(&self, spot: Spot) -> i32 {
        let lot = self.at(spot);
        if lot.is_mast() {
            0
        } else {
            (lot.up() & 31) * FLOOR
        }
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
    /// The same view from further off, by so many 64ths.
    #[must_use]
    #[inline(always)]
    pub fn back(self, by: i32) -> Eye {
        // To where the screen's middle looks at the ground.
        let far = self.y / (HEIGHT / 2 - self.horizon).max(1) * FOCAL;
        let by = |v: i32| v / 64 * by;
        Eye {
            x: self.x - (((by(far) >> 4) * (sin(self.yaw) >> 4)) >> 8),
            y: self.y + by(self.y),
            z: self.z - (((by(far) >> 4) * (cos(self.yaw) >> 4)) >> 8),
            ..self
        }
    }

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
        let depth = ((z >> 2) * c + (x >> 2) * s) >> 8;
        if depth <= 300 {
            return None;
        }
        let across = ((x >> 2) * c - (z >> 2) * s) >> 8;
        Some((
            (WIDTH as i32 / 2 + across * FOCAL / depth).clamp(-2_000, 2_000),
            (self.horizon + (self.y - y) * FOCAL / depth).clamp(-2_000, 2_000),
            LOT * FOCAL / depth,
        ))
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
    /// Every other column, for a panel that still shows the ones between: the
    /// even ones for 1, the odd ones for 2. All of them for 0.
    pub half: u8,
    /// How much of 256 the ones alight have, and the roads.
    pub lamps: i32,
    /// How much of 256 the land has by the moon.
    pub moon: i32,
    /// The colour of the air far off.
    pub air: Rgb,
    /// The song playing, and the music's levels.
    pub now: Option<Spot>,
    /// The building that stands out, higher and white: the one that plays, or
    /// the one that is chosen.
    pub pick: Option<Spot>,
    /// One is choosing: those heard are no brighter than the others.
    pub calm: bool,
    pub levels: &'a [u8],
    /// The songs heard, the last one first: they glow, and a line runs
    /// through the last few.
    pub heard: &'a [Spot],
    /// What was heard, the latest first, a row of [`BANDS`] each: the houses
    /// are its bars. The bass is in the playing song's own column, a band is
    /// a lot further to both sides, and each moment runs on down the streets,
    /// four lots at a time.
    pub wave: &'a [[u8; BANDS]],
    /// Buildings with a beam of light over them, and how strong it is. One
    /// of an odd strength is white: what one chooses from, not what plays.
    pub beams: &'a [(Spot, u8)],
    /// The roads' lights, in eighths of a lot.
    pub run: u32,
    /// The moment, in ms, for the sea.
    pub time: u32,
    /// How much of 256 of the line from the last song is there.
    pub line: i32,
}

/// The bands of the music.
pub const BANDS: usize = 24;
/// Songs back that the line goes through, and its points for each.
pub const HOPS: usize = 7;
pub const POINTS: usize = 20;
/// Added to the row of a dot that a building is before.
const BEHIND: i16 = 512;
/// The dots round a neighborhood: one for each of the lines' points.
pub const DOTS: usize = HOPS * POINTS;
const GLOWS: usize = 40;
/// No line goes between two songs nearer than this.
const BESIDE: i32 = 8 * LOT;
/// Columns and rows; from or to a column of `i16::MIN` goes no line.
pub type Points = [[i16; 2]; POINTS + 1];

#[derive(Clone, Copy, Debug, Default)]
#[repr(C)]
struct Glow {
    x: i16,
    y: i16,
    r: i16,
    color: u16,
}

#[derive(Clone, Copy, Debug, Default)]
#[repr(C)]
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
pub(crate) const ALIGHT: usize = COATS - 1;

/// The colours of a building in one shade of haze.
#[derive(Clone, Copy, Debug, Default)]
#[repr(C)]
pub(crate) struct Coat {
    pub(crate) roof: u16,
    /// The walls along x and along z.
    pub(crate) walls: [u16; 2],
    pub(crate) ground: u16,
}

/// A part of the screen: [`COLS`] columns, all its rows.
pub type Tile = [[u16; COLS]; HEIGHT as usize];

/// What a frame is drawn with. Both cores read it, so its layout is C's.
#[repr(C)]
pub struct Plate {
    pub(crate) coats: [[[Coat; HAZE]; HUES]; COATS],
    /// Land, by its kinds.
    pub(crate) land: [[Coat; HAZE]; 32],
    /// A glint on water, a road and its two lights, as a coat's four.
    pub(crate) flats: [Coat; HAZE],
    /// What the colours were made from.
    key: u32,
    light: [u8; HUES],
    /// The lit windows, by neighborhood.
    pub(crate) panes: [u16; HUES],
    /// How high the roofs are, by [`Lot::up`].
    pub(crate) talls: [i32; 64],
    pub(crate) sky: Sky,
    beams: [Beam; BEAMS],
    beaming: usize,
    glows: [Glow; GLOWS],
    glowing: usize,
    /// Lines on the screen, from [`Plate::trail`] or something else, and
    /// how many.
    pub line: [Points; HOPS],
    pub hops: usize,
    /// Whether those are the outline of a neighborhood.
    pub outline: bool,
    /// One over how far the haze reaches.
    pub(crate) haze: u32,
    pub(crate) reach: i32,
    /// Where the rays begin, and the eye's turn: its sine and cosine.
    pub(crate) from: i32,
    /// The lot of the building that stands out.
    pub(crate) pick: [i32; 2],
    pub(crate) turn: [i32; 2],
}

impl Default for Plate {
    fn default() -> Self {
        Self::EMPTY
    }
}

/// In a plate's key, once its colours are made.
const MADE: u32 = 0x5A17_E000;

/// Four colours in every shade of haze, which takes them toward the air: of
/// `most` fifths the far half, and most of it at the end.
#[cfg_attr(all(target_os = "none", not(clippy)), optimize(size))]
#[inline(never)]
fn shades(to: &mut [Coat; HAZE], of: [Wide; 4], air: Wide, most: u32) {
    for (k, to) in to.iter_mut().enumerate() {
        let far = (k * k * 256 / (HAZE * HAZE)) as u32 * most / 5;
        let [roof, a, b, ground] = of.map(|c| c.to(air, far).pack());
        *to = Coat {
            roof,
            walls: [a, b],
            ground,
        };
    }
}

impl Plate {
    pub const EMPTY: Plate = Plate {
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
        flats: [Coat {
            roof: 0,
            walls: [0; 2],
            ground: 0,
        }; HAZE],
        key: 0,
        light: [0; HUES],
        panes: [0; HUES],
        talls: [0; 64],
        sky: Sky::EMPTY,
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
        line: [[[0; 2]; POINTS + 1]; HOPS],
        hops: 0,
        outline: false,
        haze: 0,
        reach: 0,
        from: 0,
        pick: [0; 2],
        turn: [0; 2],
    };

    /// Goes on with the sea, before a frame starts.
    pub fn roll(&mut self, shine: &Shine, swell: &mut Swell) {
        swell.roll(shine.time, &mut self.sky.waves);
    }

    /// Starts a frame. The eye is [`Eye::scaled`] as the city is.
    #[cfg_attr(all(target_os = "none", not(clippy)), optimize(size))]
    #[inline(never)]
    pub fn start(&mut self, city: &City, eye: &Eye, shine: &Shine) {
        // From higher up one sees further.
        let reach = (((22 * LOT) >> city.scale) + eye.y * 2).min(260 * LOT);
        self.reach = reach * 256 / FOCAL;
        self.haze = ((HAZE as u32) << 20) / self.reach.unsigned_abs();
        let air = Wide::new(shine.air);
        let lamps = shine.lamps as u32;
        // What the colours come from: those that stay as they were need no
        // work. The light goes in steps too small to see.
        let [r, g, b] = shine.air.map(u32::from);
        let key = MADE ^ (r << 24 | g << 16 | b << 8) ^ lamps << 9 ^ shine.moon as u32;
        let key = if shine.calm { !key } else { key };
        let all = self.key != key;
        self.key = key;
        for (h, &rgb) in shine.hues.iter().enumerate() {
            let light = shine.light[h] & !3;
            if !all && self.light[h] == light {
                continue;
            }
            self.light[h] = light;
            let (hue, light) = (Wide::new(rgb), u32::from(light));
            // By day: stone in the neighborhood's colour, a side in the sun
            // and one that is not.
            let stone = hue.to(Wide::new([236, 228, 214]), 104);
            let day = 136 + light / 2;
            let ground = Wide::new([122, 122, 126]).dim(day * 7 / 8);
            for up in 0..ALIGHT {
                let v = (day * (6 + up as u32) / 6).min(256);
                let walls = [v, v * 5 / 8].map(|v| stone.dim(v));
                let roof = stone.to(Wide::new([200, 200, 204]), 110).dim(v * 15 / 16);
                shades(
                    &mut self.coats[up][h],
                    [roof, walls[0], walls[1], ground],
                    air,
                    5,
                );
            }
            self.panes[h] = hue.to(Wide::new([255, 220, 160]), 70).pack();
            if shine.calm {
                // Their lamps alone tell them.
                self.coats[ALIGHT][h] = self.coats[0][h];
                continue;
            }
            // Alight it hardly fades, and the roof is nearly white.
            let white = Wide::new([255, 250, 240]);
            let [roof, wall] = [110, 56].map(|v| hue.to(white, v).dim(lamps));
            let of = [roof, wall, hue.dim((170 * lamps) >> 8), ground];
            shades(&mut self.coats[ALIGHT][h], of, air, 2);
        }
        if all {
            let of = [
                [120, 176, 214],
                [72, 74, 82],
                [150, 150, 146],
                [250, 246, 232],
            ];
            let of = of.map(|c| Wide::new([4, 8, 16]).to(Wide::new(c), lamps));
            shades(&mut self.flats, of, air, 5);
            for (kind, (to, c)) in self.land.iter_mut().zip(LAND).enumerate() {
                let glows = kind == Lot::LAVA.into() || kind == Lot::CRYSTAL.into();
                let moon = if glows { 256 } else { shine.moon as u32 };
                let of = [256, 170, 110, 110].map(|v| Wide::new(c).dim((v * moon) >> 8));
                shades(to, of, air, 5);
            }
        }
        // Nothing before this comes up into the picture.
        let from =
            (eye.y - ((city.most * FLOOR * city.rise) >> (7 + city.scale)) - (2_100 >> city.scale))
                .max(0)
                * 256
                / (HEIGHT - eye.horizon).max(1);
        self.from = from.max(200);
        self.pick = shine
            .pick
            .map_or([i32::MIN / 2; 2], |(x, z)| [x.into(), z.into()]);
        self.turn = [sin(eye.yaw) >> 4, cos(eye.yaw) >> 4];
        for (up, tall) in self.talls.iter_mut().enumerate() {
            // From 32 on it is a mast's.
            *tall = ((up & 31) as i32 * FLOOR * city.rise) >> (8 + city.scale);
        }
        self.sky.turn(eye, shine, self.reach);
        self.hang(city, eye, shine);
    }

    /// Places the beams and the glows.
    #[cfg_attr(all(target_os = "none", not(clippy)), optimize(size))]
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
            let Some((x, y, size)) = see(x, (city.roof(spot) * city.rise) >> 8, z) else {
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
                    mix(hue, [255; 3], if strong & 1 == 0 { 60 } else { 220 }),
                    (i32::from(strong) * left(size)) >> 8,
                )),
            };
            n += 1;
        }
        self.beaming = n;
        let mut n = 0;
        for spot in shine.pick.into_iter().chain(shine.heard.iter().copied()) {
            let now = shine.pick == Some(spot);
            let (x, z) = middle(spot);
            let Some((x, y, size)) = see(x, (city.roof(spot) * 3 / 4 * city.rise) >> 8, z) else {
                continue;
            };
            let beat = i32::from(shine.levels.get(2).copied().unwrap_or(0));
            let r = if now {
                ((size * 2 + 9) * (200 + beat / 2)) >> 8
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
            // A song heard twice glows once, and those that lie over each
            // other share their light: an album would be one white ball.
            let mut over = 1;
            for g in &self.glows[..n] {
                let far = (i32::from(g.x) - x).abs().max((i32::from(g.y) - y).abs());
                over += i32::from(far < r) + 256 * i32::from(far == 0);
            }
            if over > 256 {
                continue;
            }
            let hue = shine.hues[city.at(spot).hue()];
            let color = if now {
                mix(hue, [255; 3], 100)
            } else {
                let most = if shine.calm { 70 } else { 190 };
                mix([0; 3], hue, (most * left(size) / over) >> 8)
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
    }

    /// Draws a line through the songs `heard`, for the next frame. The eye is
    /// scaled as the city is, by `scale`.
    #[cfg_attr(all(target_os = "none", not(clippy)), optimize(size))]
    #[inline(never)]
    pub fn trail(&mut self, scale: u32, eye: &Eye, heard: &[Spot]) {
        (self.hops, self.outline) = (0, false);
        // It leaps from house to house, at the height of a usual roof: a look
        // at the lots there is 750 bytes that module 0 has not.
        for (two, line) in heard.windows(2).zip(&mut self.line) {
            let ((tx, tz), (fx, fz)) = (middle(two[0]), middle(two[1]));
            let (dx, dz) = (tx - fx, tz - fz);
            let far = dx.abs().max(dz.abs());
            self.hops += 1;
            // Next door the dots would lie on each other.
            if far < BESIDE {
                line.fill([i16::MIN, 0]);
                continue;
            }
            let high = (far / 5).min(9 * LOT);
            for (i, p) in line.iter_mut().enumerate() {
                let i = i as i32;
                let n = POINTS as i32;
                let up = 6 * FLOOR + high * 4 * i / n * (n - i) / n;
                let at = [fx + dx / n * i, up, fz + dz / n * i].map(|v| v >> scale);
                *p = eye
                    .see(at.into())
                    .map_or([i16::MIN, 0], |(x, y, _)| [x as i16, y as i16]);
            }
        }
    }

    /// Puts dots on the ground for the next frame, in place of the lines:
    /// `dots` are in `parts` of a lot from the lot `at`. One with a building
    /// before it is told by [`BEHIND`] more in its row, and none is on the
    /// `words`: their middle, half their width and the row they end at.
    #[cfg_attr(all(target_os = "none", not(clippy)), optimize(size))]
    #[inline(never)]
    pub fn fence(
        &mut self,
        (city, eye): (&City, &Eye),
        words: [i32; 3],
        at: Spot,
        dots: &[[i16; 2]],
        parts: i32,
    ) {
        let near = eye.scaled(city.scale);
        let hidden = |x: i32, z: i32| {
            let (dx, dz) = (eye.x - x, eye.z - z);
            let n = dx.abs().max(dz.abs()) / (LOT / 2) + 1;
            (1..n)
                .map(|k| (k, eye.y / n * k))
                .take_while(|&(_, up)| up < 24 * FLOOR)
                .any(|(k, up)| {
                    let lot = |v: i32| v.div_euclid(LOT) as i16;
                    let roof = city.roof((lot(x + dx / n * k), lot(z + dz / n * k)));
                    (roof * city.rise) >> 8 > up
                })
        };
        let mut dots = dots.iter();
        for to in self.line.iter_mut().flat_map(|line| &mut line[..POINTS]) {
            *to = [i16::MIN, 0];
            let Some(&[x, z]) = dots.next() else {
                continue;
            };
            let of = |at: i16, v: i16| i32::from(at) * LOT + i32::from(v) * LOT / parts;
            let (x, z) = (of(at.0, x), of(at.1, z));
            let seen = near.see((x >> city.scale, 0, z >> city.scale));
            if let Some((column, row, _)) = seen
                && (-4..WIDTH as i32).contains(&column)
                && (0..HEIGHT).contains(&row)
                && ((column - words[0]).abs() > words[1] || !(-42..2).contains(&(row - words[2])))
            {
                let behind = if hidden(x, z) { BEHIND } else { 0 };
                *to = [column as i16, row as i16 + behind];
            }
        }
        (self.hops, self.outline) = (HOPS, true);
    }

    /// Draws the tile whose first column is `left`: any of them at any time.
    /// `between` runs before each column.
    #[inline(never)]
    pub fn draw(
        &self,
        (city, eye, shine): (&City, &Eye, &Shine),
        left: usize,
        out: &mut Tile,
        mut between: impl FnMut(),
    ) {
        let mut sky = [0; COLS];
        let mut edges = [Edge::default(); COLS];
        let two = shine.coarse || shine.half > 0;
        let mut x = usize::from(shine.half == 2);
        while x < COLS {
            between();
            (sky[x], edges[x]) = column(self, (city, eye, shine), left + x, out);
            if two {
                sky[x ^ 1] = sky[x];
            }
            x += 1 + usize::from(two);
        }
        self.sky.fill(&sky, left, out);
        if !shine.coarse {
            for (x, edge) in edges.into_iter().enumerate() {
                smooth(out, x, edge, sky[x], eye.horizon);
            }
        }
        if shine.coarse {
            let all = sky.iter().copied().min().unwrap_or(0) as usize;
            for row in &mut out[all..] {
                for two in row.as_chunks_mut::<2>().0 {
                    // Both at once.
                    let c = u32::from(two[0]) | u32::from(two[1]) << 16;
                    let c = c & 0xFFFF | c << 16;
                    *two = [c as u16, (c >> 16) as u16];
                }
            }
        }
        for (k, hop) in self.line[..self.hops].iter().enumerate() {
            let t = ((256 - 34 * k as i32) * shine.lamps) >> 8;
            let mut c = pack([210, 190, 170].map(|most| ((most * t) >> 8) as u8));
            // How many of its dots are there yet.
            let mut shown = if k == 0 { shine.line } else { 256 } * POINTS as i32 / 256;
            if self.outline {
                shown = shine.line * DOTS as i32 / 256 - (k * POINTS) as i32;
                c = 0xFFFF;
            }
            for &[x, y] in hop.iter().take(shown.max(0) as usize) {
                dot((x.into(), y.into()), c, eye.horizon, left as i32, out);
            }
        }
        for b in &self.beams[..self.beaming] {
            b.draw(left as i32, out);
        }
        for g in &self.glows[..self.glowing] {
            g.draw(left as i32, out);
        }
    }

    /// The whole picture, `WIDTH` pixels a row: for a machine with room.
    pub fn picture(&self, city: &City, eye: &Eye, shine: &Shine, out: &mut [u16]) {
        let mut tile: Tile = [[0; COLS]; HEIGHT as usize];
        for left in (0..WIDTH).step_by(COLS) {
            self.draw((city, eye, shine), left, &mut tile, || ());
            for (row, from) in out.chunks_exact_mut(WIDTH).zip(&tile) {
                row[left..left + COLS].copy_from_slice(from);
            }
        }
    }
}

/// A dot on the ground, larger the nearer it is. One behind a building is
/// faint.
#[cfg_attr(all(target_os = "none", not(clippy)), optimize(size))]
#[inline(never)]
fn dot((x, mut y): (i32, i32), mut c: u16, horizon: i32, left: i32, out: &mut Tile) {
    if y >= BEHIND.into() {
        (y, c) = (y - i32::from(BEHIND), 0x630C);
    }
    let size = (2 + (y - horizon) / 56).clamp(2, 5);
    for line in out.iter_mut().skip(y as usize).take(size as usize / 2 + 1) {
        for u in 0..size {
            if let Some(p) = line.get_mut((x + u - left) as usize) {
                *p = add(*p, c);
            }
        }
    }
}

pub(crate) const DITHER: [[i32; 4]; 4] = [
    [0, 16, 4, 20],
    [24, 8, 28, 12],
    [6, 22, 2, 18],
    [30, 14, 26, 10],
];

impl Beam {
    #[cfg_attr(all(target_os = "none", not(clippy)), optimize(size))]
    #[inline(never)]
    fn draw(&self, left: i32, out: &mut Tile) {
        let (x, tall) = (i32::from(self.x) - left, i32::from(self.tall));
        let from = (x - i32::from(self.wide) / 2).max(0);
        let to = (x + (i32::from(self.wide) + 1) / 2).min(COLS as i32);
        if from >= to {
            return;
        }
        let foot = i32::from(self.y);
        let top = (foot - tall).clamp(0, HEIGHT);
        let s = spread(self.color);
        // It thins out as it goes up.
        let less = 512 * 256 / tall;
        let mut up = (top - foot + tall) * less;
        let rows = top as usize..foot.clamp(top, HEIGHT) as usize;
        for (y, row) in rows.clone().zip(&mut out[rows]) {
            let steps = &DITHER[y & 3];
            for x in from as usize..to as usize {
                let c = spread(faint(s, (((up >> 8) + steps[x & 3]) >> 5) as u32));
                row[x] = add_two(row[x], c);
            }
            up += less;
        }
    }
}

impl Glow {
    #[cfg_attr(all(target_os = "none", not(clippy)), optimize(size))]
    #[inline(never)]
    fn draw(&self, left: i32, out: &mut Tile) {
        let (cx, cy, r) = (
            i32::from(self.x) - left,
            i32::from(self.y),
            i32::from(self.r),
        );
        let (from, to) = ((cx - r).max(0), (cx + r).min(COLS as i32));
        if from >= to {
            return;
        }
        let all = 256 * 4_096 / (r * r);
        let s = spread(self.color);
        let rows = (cy - r).max(0) as usize..(cy + r).clamp(0, HEIGHT) as usize;
        // How near the row's nearest column is: a row further off has none.
        let side = from.max(cx.min(to - 1)) - cx;
        for (y, row) in rows.clone().zip(&mut out[rows]) {
            let left = r * r - (y as i32 - cy) * (y as i32 - cy);
            if left <= side * side {
                continue;
            }
            let steps = &DITHER[y & 3];
            let mut near = left - (from - cx) * (from - cx);
            let mut less = 2 * (from - cx) + 1;
            for (x, p) in (from..to).zip(&mut row[from as usize..to as usize]) {
                if near > 0 {
                    // Bright in the middle, falling off as its square.
                    let a = (near * all) >> 12;
                    // Of 512; the pattern hides the steps between.
                    let a = (a * a) >> 7;
                    let c = spread(faint(s, ((a + steps[x as usize & 3]) >> 5) as u32));
                    *p = add_two(*p, c);
                }
                near -= less;
                less += 2;
            }
        }
    }
}
