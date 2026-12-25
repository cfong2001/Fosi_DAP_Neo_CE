//! The capital, where the settings live: a building or a few for each, that
//! show how it is set. A stronger power profile has more wind turbines, the
//! equalizer is a row of towers as high as its bands, and so on.
//!
//! The card has only the capital's lawn. What stands there is worked out from
//! the settings ([`Dials`]) and put over the windows on the map
//! ([`Town::raise`]), so a building is never older than its setting.
//!
//! To change what a setting looks like, change its arm of [`site`]. A new one
//! needs a place in [`SITES`] and a room in `neo_ui::rooms`.

use crate::maps::{AREA, TILES};
use crate::marks::CAPITAL;
use crate::plan::{SLOT, TILE, root};
use crate::plate::{AFAR, FLOOR, FOCAL, GRIDS, HOPS, LOT, Lot, Plate, shrink};
use crate::streets::way;
use crate::town::{At, Town};
use crate::{WAYS, WIDTH, cos, hash, sin};

/// The settings' rooms.
pub const ROOMS: usize = 18;

/// How the settings are set, a number each, by [`SITES`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Dials {
    pub of: [u8; ROOMS],
    /// The equalizer, in floors up or down from the middle.
    pub bands: [i8; BARS],
}

/// Towers of the equalizer, and of the visualizer.
pub const BARS: usize = 7;

pub const EQ: usize = 0;
pub const CROSSFEED: usize = 1;
/// 12 is the middle.
pub const BALANCE: usize = 2;
/// 0 low, 1 high.
pub const GAIN: usize = 3;
/// Of the five filters.
pub const FILTER: usize = 4;
/// Once, all, one, shuffle.
pub const ORDER: usize = 5;
/// Turbines, 1 to 9.
pub const POWER: usize = 6;
/// Off, on, linked.
pub const BLUETOOTH: usize = 7;
/// The hour, 1 to 12, or 0 without one.
pub const CLOCK: usize = 8;
/// Quarters of an hour to go.
pub const SLEEP: usize = 9;
/// These three are off or on.
pub const FOCUS: usize = 10;
pub const MOTION: usize = 11;
pub const VISUALIZER: usize = 12;
/// Dark, light, theater.
pub const MENU: usize = 13;
pub const PLAYER: usize = 14;
pub const SHORTCUTS: usize = 15;
/// Not run, passed, failed.
pub const CHECK: usize = 16;
pub const WORLD: usize = 17;

/// Where each one's middle is, from the capital's: six inside the ring road,
/// eleven outside it, and the White House.
pub const SITES: [(i8, i8); ROOMS] = [
    (9, 5),
    (0, 10),
    (-9, 5),
    (-9, -5),
    (0, -10),
    (9, -5),
    (19, -6),
    (19, 6),
    (14, 14),
    (4, 19),
    (-4, 19),
    (-14, 14),
    (-19, 6),
    (-19, -6),
    (-14, -14),
    (-4, -19),
    (4, -19),
    (0, 0),
];
/// Lots from a site's middle to its edge.
const HALF: i32 = 3;
/// The ring road, in 16ths of a lot from the middle.
const RING: i32 = 239;
/// And how far it goes, in lots.
pub const FAR: i32 = 23;

/// The turbines, the first ones first.
const FARM: [(i8, i8); 9] = [
    (0, -1),
    (2, -3),
    (-2, -3),
    (2, 1),
    (-2, 1),
    (3, -1),
    (-3, -1),
    (0, -3),
    (0, 1),
];
/// Twelve places round a site, the first one last: a clock's.
const HOURS: [(i8, i8); 12] = [
    (2, 3),
    (3, 2),
    (3, 0),
    (3, -2),
    (2, -3),
    (0, -3),
    (-2, -3),
    (-3, -2),
    (-3, 0),
    (-3, 2),
    (-2, 3),
    (0, 3),
];
const MASTS: [(i8, i8); 4] = [(-2, -2), (2, -2), (-2, 2), (2, 2)];

const LAWN: Lot = Lot::land(Lot::GRASS, 0);
const GREY: u8 = 3;
const BLUE: u8 = 0;
const GOLD: u8 = 6;
const GREEN: u8 = 9;
const RED: u8 = 13;
const WHITE: u8 = 15;
const SNOW: u8 = Lot::SNOW;
const ICE: u8 = Lot::ICE;
const CRYSTAL: u8 = Lot::CRYSTAL;
const DUNE: u8 = Lot::DUNE;
const CLAY: u8 = Lot::CLAY;
const ASH: u8 = Lot::ASH;
const ROCK: u8 = Lot::ROCK;
const LAVA: u8 = Lot::LAVA;

/// Plain walls for a tower, and for a house.
const fn block(hue: u8, floors: i32, lit: bool) -> Option<Lot> {
    let design = if floors > 8 { 6 } else { 2 };
    Some(Lot::new(hue, floors, design).alight(lit))
}

/// A part of a building, or a mast, in one of the stones above.
const fn hall(kind: u8, floors: i32) -> Option<Lot> {
    Some(Lot::hall(kind, floors))
}

const fn land(kind: u8, up: i32) -> Option<Lot> {
    Some(Lot::land(kind, up))
}

/// Which of some places `at` is.
fn which(places: &[(i8, i8)], (x, z): (i32, i32)) -> Option<usize> {
    let is = |&(a, b): &(i8, i8)| (i32::from(a), i32::from(b)) == (x, z);
    places.iter().position(is)
}

/// The departments' buildings, a row of seven lots after the other from the
/// front to the back. What a setting changes of them is in [`site`].
///
/// ```text
///   1 to 9  a hall of 2 to 18 floors     A to I  as high, in its second stone
///   _  a path     ~  water     ;  blossom     .  lawn
/// ```
const PLANS: [(u8, u8, &[u8; 49]); ROOMS - 1] = [
    // The concert hall, whose organ is the equalizer.
    (
        SNOW,
        SNOW,
        b".;._.;.\
          ..___..\
          2222222\
          .......\
          3333333\
          3333333\
          4444444",
    ),
    // A bridge over the river.
    (
        SNOW,
        SNOW,
        b"1~~~~~1\
          1~~~~~1\
          3~~~~~3\
          3~~~~~3\
          3~~~~~3\
          1~~~~~1\
          1~~~~~1",
    ),
    // The court between its scales.
    (
        SNOW,
        SNOW,
        b"..;_;..\
          ...1...\
          ..222..\
          ..444..\
          ..464..\
          ..444..\
          .......",
    ),
    // The monument, on its round lawn.
    (
        SNOW,
        SNOW,
        b"..___..\
          ._..._.\
          _....._\
          _....._\
          _....._\
          ._..._.\
          ..___..",
    ),
    // The gallery's east wing, a slope of glass.
    (
        SNOW,
        SNOW,
        b"..___..\
          .......\
          .......\
          .......\
          .......\
          1111111\
          1111111",
    ),
    // The station.
    (
        DUNE,
        SNOW,
        b".......\
          .......\
          .......\
          .......\
          2333332\
          233B332\
          2.2B2.2",
    ),
    // The department of energy.
    (
        ICE,
        ICE,
        b".......\
          .......\
          .......\
          .......\
          .......\
          ;.....;\
          1122211",
    ),
    // The listening post.
    (
        ASH,
        ICE,
        b".......\
          .......\
          .B...B.\
          ..444..\
          ..444..\
          ..444..\
          .......",
    ),
    // The post office and its clock.
    (
        DUNE,
        DUNE,
        b".......\
          ._____.\
          ._222_.\
          ._222_.\
          ._222_.\
          ._____.\
          .......",
    ),
    // The old soldiers' home.
    (
        CLAY,
        SNOW,
        b".......\
          .......\
          ;.;.;.;\
          .......\
          .......\
          2333332\
          224C422",
    ),
    // A round memorial by the water.
    (
        SNOW,
        ICE,
        b"~~~~~~~\
          ..222..\
          .2CDC2.\
          .2DGD2.\
          .2CDC2.\
          ..222..\
          .......",
    ),
    // The hall behind the fair.
    (
        SNOW,
        ICE,
        b".......\
          .......\
          .......\
          .......\
          .......\
          .......\
          AABBBAA",
    ),
    // A round museum, open in its middle.
    (
        SNOW,
        SNOW,
        b".......\
          ..___..\
          .__~__.\
          ._~~~_.\
          .__~__.\
          ..___..\
          .......",
    ),
    // The Capitol.
    (
        SNOW,
        SNOW,
        b"..;_;..\
          1..1..1\
          2222222\
          2222222\
          2222222\
          2..1..2\
          1.....1",
    ),
    // The theatre.
    (
        CLAY,
        CLAY,
        b".......\
          .......\
          .......\
          .......\
          .......\
          .......\
          .......",
    ),
    // Five sides, and ways to all of them.
    (
        DUNE,
        DUNE,
        b".22222.\
          .2._.2.\
          22._.22\
          2_____2\
          22._.22\
          .22.22.\
          ..222..",
    ),
    // The hospital.
    (
        SNOW,
        SNOW,
        b".......\
          .......\
          .......\
          .......\
          .......\
          .......\
          .......",
    ),
];

/// What stands at `x` and `z` of site `n`, -3 to 3 from its middle.
#[inline(always)]
fn site(n: usize, (x, z): (i32, i32), dials: &Dials, music: &[u8], turns: i32) -> Option<Lot> {
    let v = i32::from(dials.of[n]);
    let seed = hash((x * 8 + z + 64 * n as i32) as u32);
    let bar = (x + HALF) as usize;
    let edge = x.abs().max(z.abs());
    let hour = which(&HOURS, (x, z));
    match n {
        // The organ's pipes: a tower a band, the bass first.
        EQ if z == 0 => {
            const HUES: [u8; BARS] = [RED, 7, 2, GOLD, GREEN, 4, BLUE];
            return block(HUES[bar], 11 + i32::from(dials.bands[bar]), v > 0);
        }
        // The banks' halves of the bridge, which meet as the sides mix.
        CROSSFEED if z == 0 && x.abs() == 3 => {
            return block(if x < 0 { BLUE } else { RED }, 14, true);
        }
        CROSSFEED if (x, z) == (0, 0) && v == 3 => return block(GOLD, 9, true),
        CROSSFEED if z == 0 && x.abs() >= 3 - v => return hall(SNOW, 3),
        // The scales.
        BALANCE if z.abs() < 2 && x.abs() == 3 => {
            let up = if x < 0 { 12 - v } else { v - 12 };
            return block(if x < 0 { BLUE } else { RED }, 13 + up, up > 0);
        }
        BALANCE if (x, z) == (0, 0) && v == 12 => return block(GOLD, 12, true),
        // The monument, and the flags round it.
        GAIN if edge == 0 => return hall(SNOW, 13 + 18 * v),
        GAIN if hour.is_some() && edge == 3 => {
            return hall([ROCK, LAVA][v as usize & 1], 4 + 5 * v);
        }
        // What the filter makes of one sample: a fast one rings on, a slow one
        // dies away, and one of linear phase does as much before it. Without a
        // filter it stays one sample.
        FILTER if z.abs() < 2 => {
            const RINGS: [[u8; BARS]; 5] = [
                [18, 3, 11, 3, 8, 3, 5],
                [8, 3, 11, 18, 11, 3, 8],
                [18, 12, 8, 5, 3, 2, 1],
                [2, 5, 11, 18, 11, 5, 2],
                [1, 1, 1, 18, 1, 1, 1],
            ];
            return hall(CRYSTAL, RINGS[v as usize % 5][bar].into());
        }
        // Its trains: one line, a loop, a single car, or anywhere.
        ORDER if z < 1 => {
            let (hue, car) = match v {
                0 => (GOLD, z == -1),
                1 => (GREEN, edge == 3 || z == 0),
                2 => (RED, (x, z) == (0, -1)),
                _ => ((seed >> 4 & 15) as u8, seed & 3 == 0),
            };
            return if car {
                block(hue, 3, true)
            } else {
                land(Lot::SAND, 0)
            };
        }
        // The wind farm.
        POWER if which(&FARM, (x, z)).is_some_and(|i| (i as i32) < v) => return hall(ROCK, 11),
        // The radio mast, those that answer it, and the lights that are on.
        BLUETOOTH if (x, z) == (0, -2) => return hall(LAVA, 24),
        BLUETOOTH if v == 2 && x.abs() == 3 && z.abs() == 2 => return block(GREEN, 10, true),
        BLUETOOTH if v > 0 && z == 1 && x.abs() < 2 => return block(BLUE, 8, true),
        // A house an hour, and the tower in their middle.
        // Lower than the house behind it, which is twelve's.
        CLOCK if edge == 0 => return block(GOLD, 8, v > 0),
        CLOCK if hour.is_some() => {
            let now = hour.is_some_and(|i| i as i32 + 1 == v);
            return if now {
                block(RED, 14, true)
            } else {
                hall(SNOW, 2)
            };
        }
        // Rooms with their lamps on, one a quarter of an hour.
        SLEEP if x.abs() < 3 && x % 2 == 0 && (z == 0 || z == -2) => {
            let i = (x + 2) / 2 + 3 * i32::from(z == 0);
            return block(if i < v { GOLD } else { 5 }, 4, i < v);
        }
        // Quiet woods round it, or a market.
        FOCUS if edge == 3 && z > -3 => {
            return if v > 0 {
                land(Lot::WOOD, 1 + (seed & 1) as i32)
            } else if (x + z) % 2 == 0 {
                block((seed & 15) as u8, 2, seed & 48 == 0)
            } else {
                land(Lot::SAND, 0)
            };
        }
        // A fair, which turns.
        MOTION if which(&MASTS, (x, z)).is_some() => return hall(LAVA, 13),
        MOTION if edge < 2 => {
            let i = turns * v / 8 + x + 3 * z;
            let hue = [RED, GOLD, GREEN, BLUE, 12][i.rem_euclid(5) as usize];
            return block(hue, 3 + (i & v), v > 0);
        }
        // The museum's ring is the sound's bars.
        VISUALIZER => {
            if let Some(i) = hour {
                let own = i32::from(music.get(2 * i).copied().unwrap_or(0));
                return block(12, 3 + v * own / 14, v > 0);
            }
        }
        // The dome, and the roof that the theme lights.
        MENU if edge < 2 => {
            let of = [ASH, CRYSTAL, CLAY][v as usize % 3];
            return hall(of, [22, 16, 11][(x.abs() + z.abs()) as usize]);
        }
        // The stage, and the rows before it.
        PLAYER if z == 2 && x.abs() < 3 => {
            return block([GREY, WHITE, RED][v as usize % 3], 9, v > 0);
        }
        PLAYER if z < 1 && z % 2 == 0 && x.abs() < 3 => {
            return block([5, 1, GOLD][v as usize % 3], 1 - z / 2, false);
        }
        PLAYER if x.abs() == 3 && z > -3 || z == 3 => return hall(CLAY, 6 + z * 2),
        // Its signs.
        SHORTCUTS if edge == 0 => return hall(LAVA, 14),
        // A cross that says how one is.
        CHECK if (x == 0 || z == 0) && edge < 3 => {
            return block([GREY, GREEN, RED][v as usize % 3], 9, v > 0);
        }
        CHECK if edge < 3 => return hall(SNOW, 5),
        _ => {}
    }
    let (stone, second, plan) = PLANS[n];
    let up = |c: u8, from: u8| 2 * i32::from(c - from) + 2;
    match plan[((z + HALF) * 7 + x + HALF) as usize] {
        c @ b'1'..=b'9' => hall(stone, up(c, b'1')),
        c @ b'A'..=b'I' => hall(second, up(c, b'A')),
        b'_' => land(Lot::SAND, 0),
        b'~' => land(Lot::SHALLOW, 0),
        b';' => land(Lot::BLOSSOM, 1),
        _ => None,
    }
}

/// The White House, whose room makes a new world, -7 to 7 and -3 to 3 from
/// the middle: a digit is a wall of so many floors, twice over and six.
const HOUSE: [&[u8; 15]; 7] = [
    b",;,;,,,_,,,;,;,",
    b",,,,,,,_,,,,,,,",
    b",22,,,444,,,22,",
    b",221114T411122,",
    b",22,,,444,,,22,",
    b",,,,,,,,,,,,,,,",
    b",;,;,;,;,;,;,;,",
];

/// The capital without its sites, `x` and `z` from the middle.
#[inline(always)]
fn ground(x: i32, z: i32) -> Option<Lot> {
    let far = root((256 * (x * x + z * z)) as u32) as i32;
    if x.abs() < 8 && z.abs() < 4 {
        let c = HOUSE[(z + 3) as usize][(x + 7) as usize];
        return match c {
            b'T' => hall(SNOW, 16),
            b'1'..=b'9' => hall(SNOW, 3 + 2 * i32::from(c - b'0')),
            b';' => land(Lot::BLOSSOM, 1),
            b'_' => land(Lot::SAND, 0),
            _ => land(Lot::GRASS, 0),
        };
    }
    if far >= 16 * FAR {
        return None;
    }
    // The ring road, then six avenues.
    let off = RING - far;
    if off.abs() < 16 {
        let k = way([-z, x]);
        let out = z * WAYS[k][0] > x * WAYS[k][1];
        return Some(Lot::street(k, if out { off } else { -off }));
    }
    let seed = hash((x * 64 + z) as u32);
    // Houses along both.
    let house = |k: usize| {
        let own = (k & 7) << 3 | (seed >> 3 & 3) as usize;
        let hue = [WHITE, 11, 1, GREY][(seed >> 5 & 3) as usize];
        Some(Lot::new(hue, 2 + (seed & 3) as i32, own as u8))
    };
    for k in [0, 5, 11] {
        let off = (x * WAYS[k][1] - z * WAYS[k][0]) / 16;
        if off.abs() < 16 {
            return Some(Lot::street(k, off));
        }
        if off.abs() < 32 {
            return house(k);
        }
    }
    if off.abs() < 32 {
        return house(way([-z, x]));
    }
    match seed & 15 {
        0 => land(Lot::WOOD, 1),
        1 => land(Lot::BLOSSOM, 1),
        _ => land(Lot::GRASS, 0),
    }
}

/// How high what is built on a lot is.
const fn high(lot: Lot) -> i32 {
    if lot.floors() > 0 {
        lot.floors()
    } else if lot.is_hall() {
        lot.up() - 32
    } else {
        0
    }
}

const fn as_high(lot: Lot, floors: i32) -> Lot {
    if lot.floors() > 0 {
        lot.with(lot.hue(), floors)
    } else {
        Lot::hall(lot.kind() as u8, floors)
    }
}

/// A floor on from what stands there to what will.
fn grow(was: Lot, to: Lot) -> Lot {
    let (a, b) = (high(was), high(to));
    if b == 0 {
        return if a > 1 { as_high(was, a - 1) } else { to };
    }
    let a = if was.is_hall() == to.is_hall() { a } else { 0 };
    as_high(to, a + (b - a).signum())
}

/// How long a building takes for a floor.
const FLOOR_MS: u32 = 40;
/// Tiles a frame has time for on the map.
const A_FRAME: u8 = 2;
/// Tiles along the capital's slot.
const WIDE: i32 = SLOT / TILE;
/// And in all of it.
pub(crate) const ALL: u8 = (WIDE * WIDE) as u8;

impl Town {
    /// Whether [`Town::raise`] has something to do in this frame.
    #[inline(always)]
    pub fn rises(&self) -> bool {
        self.within() || !self.maps.fresh && (self.rising || self.left > 0)
    }

    /// Whether one is at a setting.
    #[inline(always)]
    pub(crate) fn within(&self) -> bool {
        self.at == At::Room && self.area == CAPITAL
    }

    /// Puts the capital as `dials` have it over the windows on the map, each
    /// building a floor nearer to what it should be than it was, and turns
    /// what turns. From outside, where a frame has little time left, it does a
    /// few tiles in each, and none in one that read the card. As one comes
    /// back it all stands as it did, and then goes on to what changed.
    #[inline(never)]
    pub fn raise(&mut self, dials: &Dials, lots: &mut [Lot], plate: &mut Plate) {
        let grown = self.left == 0 && self.last.wrapping_sub(self.raised) >= FLOOR_MS;
        let other = !self.back && self.dials != *dials;
        if self.maps.fresh || self.rising && grown || other {
            self.left = ALL;
            (self.maps.fresh, self.rising, self.raised) = (false, false, self.last);
        }
        if other {
            self.dials = *dials;
        }
        let from = ALL - self.left;
        self.left = self
            .left
            .saturating_sub(if self.within() { ALL } else { A_FRAME });
        let some = i32::from(from)..i32::from(ALL - self.left);
        let here = SITES[self.i.min(ROOMS - 1)];
        for tile in 0..i32::from(ALL) {
            let (tx, tz) = (tile % WIDE * TILE, tile / WIDE * TILE);
            // The fair and the museum move in every frame one is there.
            let near = |v: i8, t: i32| {
                let of = SLOT / 2 + i32::from(v) - t;
                of > -HALF - 1 && of < TILE + HALF
            };
            let moves = self.within() && matches!(self.i, MOTION | VISUALIZER);
            if some.contains(&tile) || moves && near(here.0, tx) && near(here.1, tz) {
                self.tile((tx, tz), lots);
            }
        }
        if self.within() {
            self.spin(lots, plate);
        }
    }

    /// Draws a tile of the slot in all the windows that have it.
    #[inline(never)]
    fn tile(&mut self, (tx, tz): (i32, i32), lots: &mut [Lot]) {
        let (x0, z0) = (tx - SLOT / 2, tz - SLOT / 2);
        let turns = self.last as i32 / 60;
        let mut of: [Option<Lot>; 256] =
            core::array::from_fn(|i| ground(x0 + (i as i32 & 15), z0 + (i as i32 >> 4)));
        for (n, &(x, z)) in SITES.iter().enumerate().take(ROOMS - 1) {
            let (x, z) = (i32::from(x) - x0, i32::from(z) - z0);
            for at in 0..49 {
                let (dx, dz) = (at % 7 - HALF, at / 7 - HALF);
                let (x, z) = (x + dx, z + dz);
                if (0..TILE).contains(&x) && (0..TILE).contains(&z) {
                    let lot = site(n, (dx, dz), &self.dials, &self.levels, turns);
                    of[(z * TILE + x) as usize] = lot.or(Some(LAWN));
                }
            }
        }
        let corner = self.plan.corner(CAPITAL);
        let (wx, wz) = (corner.0 + tx, corner.1 + tz);
        let mut from = 0;
        for level in 0..5_u32 {
            let side = TILE >> level;
            if let Some(g) = level
                .checked_sub(self.maps.scale)
                .filter(|&g| (g as usize) < GRIDS)
            {
                let g = g as usize;
                let wide = TILES[g] * TILE;
                let (x, z) = self.maps.corner(g);
                let (x, z) = ((wx >> level) - x, (wz >> level) - z);
                for i in 0..side * side {
                    let (x, z) = (x + i % side, z + i / side);
                    if !(0..wide).contains(&x) || !(0..wide).contains(&z) {
                        continue;
                    }
                    if let Some(to) = of[i as usize] {
                        let lot = &mut lots[from + (z * wide + x) as usize];
                        let new = if level == 0 && !self.back {
                            grow(*lot, to)
                        } else {
                            to
                        };
                        self.rising |= new != to;
                        *lot = new;
                    }
                }
                from += AREA[g];
            }
            // The next scale, in place.
            for i in 0..side * side / 4 {
                let at = (2 * (i / (side / 2)) * side + 2 * (i % (side / 2))) as usize;
                let row = side as usize;
                let four = [of[at], of[at + 1], of[at + row], of[at + row + 1]];
                of[i as usize] = match four {
                    [Some(a), Some(b), Some(c), Some(d)] => {
                        // Too thin to see from further off.
                        let four = [a, b, c, d].map(|l| if l.is_mast() { LAWN } else { l });
                        Some(shrink(four, level == 0))
                    }
                    _ => None,
                };
            }
        }
    }

    /// The blades of the turbines and of the fair's wheels, as lines on the
    /// screen: three rotors a line, for as many as one sees. They take the
    /// place of the line through the last songs.
    #[inline(never)]
    fn spin(&self, lots: &[Lot], plate: &mut Plate) {
        plate.hops = 0;
        if self.maps.scale > 0 {
            return;
        }
        let farm = &FARM[..usize::from(self.dials.of[POWER]).min(FARM.len())];
        let fair = &MASTS[..MASTS.len() * usize::from(self.dials.of[MOTION] & 1)];
        let corner = self.plan.corner(CAPITAL);
        let from = self.maps.corner(0);
        let wide = TILES[0] * TILE;
        let eye = self.eye;
        let (s, c) = (sin(eye.yaw) >> 4, cos(eye.yaw) >> 4);
        let mut n = 0_usize;
        for (site, places) in [(POWER, farm), (MOTION, fair)] {
            for &(dx, dz) in places {
                let mid = |corner: i32, site: i8, d: i8| {
                    (corner + SLOT / 2 + i32::from(site) + i32::from(d)) * LOT + LOT / 2
                };
                let x = mid(corner.0, SITES[site].0, dx) - eye.x;
                let z = mid(corner.1, SITES[site].1, dz) - eye.z;
                // The lot at so many 32nds of the way there.
                let on = |k: i32| {
                    let ax = ((eye.x + x / 32 * k) >> 10) - from.0;
                    let az = ((eye.z + z / 32 * k) >> 10) - from.1;
                    let has = ax.min(az) >= 0 && ax.max(az) < wide;
                    has.then(|| lots[(az * wide + ax) as usize])
                };
                let ahead = (z * c + x * s) >> 10;
                // From afar the masts are not drawn either.
                let Some(mast) = on(32).filter(|l| l.is_mast()) else {
                    continue;
                };
                if !(LOT..AFAR).contains(&ahead) || n == 3 * HOPS {
                    continue;
                }
                let y = eye.y - ((high(mast) * FLOOR * self.rise) >> 8) - FLOOR;
                // What stands before it hides it.
                let hides = |k: i32| {
                    let floors = on(k).filter(|l| !l.is_mast()).map_or(0, high);
                    (floors * FLOOR * self.rise) >> 8 > eye.y - y / 32 * k
                };
                if (1..32).any(hides) {
                    continue;
                }
                let long = (LOT * 15 / 32) * FOCAL / ahead;
                let across = WIDTH as i32 / 2 + ((x * c - z * s) >> 10) * FOCAL / ahead;
                let row = eye.horizon + y * FOCAL / ahead;
                let line = &mut plate.line[n / 3][7 * (n % 3)..][..7];
                for (k, p) in line.iter_mut().enumerate() {
                    // From the hub to a tip and back, and then nowhere.
                    let a = (self.last as i32).wrapping_mul(24)
                        + n as i32 * 9_000
                        + k as i32 / 2 * 0x5555;
                    let long = if k % 2 == 1 { long } else { 0 };
                    let at = |v: i32, by: i32| (v + ((by * long) >> 14)) as i16;
                    *p = [at(across, cos(a)), at(row, sin(a))];
                }
                line[6][0] = i16::MIN;
                n += 1;
            }
        }
        while !n.is_multiple_of(3) {
            plate.line[n / 3][7 * (n % 3)..][..7].fill([i16::MIN; 2]);
            n += 1;
        }
        plate.hops = n / 3;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sites_have_room() {
        for (i, a) in SITES.iter().enumerate() {
            assert!(a.0.abs().max(a.1.abs()) as i32 + HALF < SLOT / 2, "{i}");
            for b in &SITES[..i] {
                let far = (a.0 - b.0).abs().max((a.1 - b.1).abs());
                assert!(i32::from(far) > 2 * HALF || i == WORLD, "{a:?} {b:?}");
            }
        }
    }

    /// A building grows and goes a floor at a time, and then stays.
    #[test]
    fn it_grows_to_what_it_should_be() {
        let lots = [
            block(RED, 9, true),
            block(BLUE, 3, false),
            hall(ROCK, 11),
            hall(SNOW, 5),
            land(Lot::GRASS, 0),
        ];
        for a in lots.into_iter().flatten() {
            for b in lots.into_iter().flatten() {
                let mut at = a;
                for _ in 0..32 {
                    let next = grow(at, b);
                    assert!((high(next) - high(at)).abs() < 2 || high(next) == 1);
                    at = next;
                }
                assert_eq!(at, b);
            }
        }
    }

    /// Each value of a setting looks like no other one.
    #[test]
    fn every_setting_shows() {
        let most = [1, 3, 24, 1, 4, 3, 9, 2, 12, 6, 1, 1, 1, 2, 2, 0, 2];
        for (n, &most) in most.iter().enumerate() {
            let look = |v: u8| {
                let mut dials = Dials::default();
                dials.of[n] = v;
                core::array::from_fn::<_, 49, _>(|i| {
                    let at = (i as i32 % 7 - HALF, i as i32 / 7 - HALF);
                    site(n, at, &dials, &[128; 24], 3)
                })
            };
            for a in 0..=most {
                assert!(look(a).iter().flatten().count() > 0, "{n} {a}");
                for b in 0..a {
                    assert_ne!(look(a), look(b), "{n}: {a} and {b}");
                }
            }
        }
    }
}
