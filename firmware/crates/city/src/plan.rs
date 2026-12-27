//! Where everything stands, and where it is in the map's file.
//!
//! A continent of its own for each card, from the number the card was
//! formatted with: seas, plains, woods and mountains. Three cities stand on
//! it, each with every song: by genre, by artist and by the month it came.
//! Between them, wherever that number puts them, are the villages, with a
//! tower a song: the favourites and the lists made on the player. The
//! player's features live in landmarks of their own ([`crate::marks`]), and the settings in a capital ([`crate::capital`]).
//!
//! The map is a region at the end of `/NEOCE.IDX`, by sectors of 512 bytes:
//!
//! ```text
//!   the head                     1          (crate::build::Head)
//!   the neighborhoods            4 a city   16 bytes each
//!   the land in cells            2 bytes each   (crate::land)
//!   what a song looks like       4 bytes a song, by library position
//!   where it is in each order    2 bytes a song and city
//!   the orders                   8 bytes a song and city, with its lot
//!   the world in tiles           1 a tile of 16 by 16 lots, 2 bytes each,
//!                                then in blocks of 2, 4, 8, 16 and 32 lots
//! ```
//!
//! The tiles of a scale go by fours: four that make a square, the next such
//! four beside it until those make a square, and so on. What is close by on
//! the land is close by on the card, and comes in one read.

use crate::marks::{CAPITAL, LANDMARKS};
use crate::plate::{Lot, Spot};
use crate::streets::{Shape, mark};
use crate::{hash, land};

/// Lots along a tile, which is a sector.
pub const TILE: i32 = 16;
/// The scales the world is kept in: a block of `1 << level` lots a side.
pub const LEVELS: usize = 6;
/// The orders, a city each.
pub const CITIES: usize = 3;
pub const GENRE: usize = 0;
pub const ARTIST: usize = 1;
pub const ADDED: usize = 2;
/// The other places: the favourites and the made lists, then the landmarks
/// ([`crate::marks`]).
pub const LISTS: usize = 9;
pub const SLOTS: usize = LISTS + LANDMARKS;
/// Cities, then slots.
pub const AREAS: usize = CITIES + SLOTS;
/// A slot's lots along its sides, whole tiles.
pub const SLOT: i32 = 48;
/// Towers a village has room for.
pub const ROOM: usize = 81;
/// Sea all round the world, whole tiles.
const EDGE: i32 = 32;
/// Sectors of a city's neighborhoods, and how many they hold.
pub const QUARTER_SECTORS: u32 = 4;
pub const QUARTERS: usize = 128;
/// Bytes of a neighborhood, a song's look and a place in an order.
pub const QUARTER: usize = 16;
pub const LOOK: usize = 4;
pub const PLACE: usize = 8;

const SECTOR: usize = 512;

/// What a world is made from: a number, and how much warmer and wetter than
/// others it is, -100 to 100.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Seed {
    pub number: u32,
    pub warm: i32,
    pub rain: i32,
}

/// The world of a library of `songs`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan {
    pub songs: i32,
    /// The lots along the square a city is in, whole tiles.
    pub city: i32,
    /// What they all have in common.
    shape: Shape,
    /// The number the world is made from.
    pub(crate) seed: u32,
    pub(crate) warm: i32,
    pub(crate) rain: i32,
    /// The corner of each city and slot.
    corners: [Spot; AREAS],
    /// The world is a square of `1 << fine` tiles a side.
    pub(crate) fine: u32,
}

/// The whole part of a square root. The library's own has a table.
#[inline(never)]
pub(crate) fn root(n: u32) -> u32 {
    let mut r = n.min(0xFFFF);
    while r * r > n {
        r = (r + n / r) / 2;
    }
    r
}

/// The most sectors a map takes.
pub const SECTORS: u32 = 26_300;

/// The bits of `v` with a gap after each.
#[inline(always)]
const fn apart_by_one(v: u32) -> u32 {
    let v = (v | v << 4) & 0x0F0F;
    let v = (v | v << 2) & 0x3333;
    (v | v << 1) & 0x5555
}

/// Tile `i` of a square in the order they are on the card: four, then the
/// next four.
pub(crate) const fn turn(i: u32) -> (i32, i32) {
    const fn even(v: u32) -> i32 {
        let v = v & 0x5555;
        let v = (v | v >> 1) & 0x3333;
        let v = (v | v >> 2) & 0x0F0F;
        ((v | v >> 4) & 0xFF) as i32
    }
    (even(i), even(i >> 1))
}

const fn sectors(bytes: usize) -> u32 {
    bytes.div_ceil(SECTOR) as u32
}

/// How far apart two places are, within a sixteenth.
fn apart(a: (i32, i32), b: (i32, i32)) -> i32 {
    let (dx, dz) = ((a.0 - b.0).abs(), (a.1 - b.1).abs());
    dx.max(dz) + dx.min(dz) * 3 / 8
}

/// Smooth noise, 0 to 255, with a value of its own every `1 << shift` lots.
#[inline(always)]
pub(crate) fn noise(seed: u32, x: i32, z: i32, shift: u32) -> i32 {
    let (a, b) = (x >> shift, z >> shift);
    let ease = |v: i32| {
        let t = ((v - (v >> shift << shift)) * 256) >> shift;
        (t * t * (768 - 2 * t)) >> 16
    };
    let (u, v) = (ease(x), ease(z));
    let mut sum = 0;
    for corner in 0..4 {
        let (right, down) = (corner & 1, corner >> 1);
        let at = seed ^ ((a + right) as u32) << 16 ^ (b + down) as u32;
        let share = if right == 1 { u } else { 256 - u };
        let part = (hash(at) & 255) as i32 * share;
        sum += part * if down == 1 { v } else { 256 - v };
    }
    sum >> 16
}

impl Plan {
    /// The world for so many songs.
    #[inline(never)]
    pub fn new(songs: usize, from: Seed) -> Plan {
        let seed = from.number;
        let songs = (songs as i32).min(mark::MOST);
        let shape = Shape::new(songs);
        let city = shape.side;
        let mut plan = Plan {
            songs,
            city,
            shape,
            seed,
            warm: from.warm,
            rain: from.rain,
            corners: [(0, 0); AREAS],
            fine: 5,
        };
        // The world in fields as big as a slot; a city takes some a side.
        let side = (city + SLOT - 1) / SLOT;
        while plan.side() < (3 * side + 3) * SLOT + 2 * EDGE {
            plan.fine += 1;
        }
        let h = (plan.side() - 2 * EDGE) / SLOT;
        let mut n = seed;
        let mut dice = |most: i32| {
            n = hash(n.wrapping_add(0x9E37_79B9));
            (n % most as u32) as i32
        };
        // The cities next to each other, by turns to the north and south.
        let (first, flip) = (dice(3), dice(2));
        for order in 0..CITIES as i32 {
            let zone = (order + first) % 3;
            let x = zone * h / 3 + dice(h / 3 - side);
            let z = if zone & 1 == flip { 1 } else { h - side - 1 };
            let some = dice(h / 2 - side - 1);
            let z = if z == 1 { z + some } else { z - some };
            let mid = |field: i32| (EDGE + field * SLOT + (side * SLOT - city) / 2) / TILE * TILE;
            plan.corners[order as usize] = (mid(x) as i16, mid(z) as i16);
        }
        // Each village in the one of some fields that is furthest from all.
        for area in CITIES..AREAS {
            let (mut best, mut tries) = (-1, 0);
            while tries < 8 || best < 0 {
                tries += 1;
                let at = (
                    EDGE + SLOT + dice(h - 2) * SLOT,
                    EDGE + SLOT + dice(h - 2) * SLOT,
                );
                let far = (0..area).map(|a| {
                    let mid = (at.0 + SLOT / 2, at.1 + SLOT / 2);
                    // Its corners must not reach into a city.
                    let more = if a < CITIES { 12 } else { 0 };
                    apart(mid, plan.middle(a)) - (plan.size(a) + SLOT) / 2 - more
                });
                let far = far.min().unwrap_or(0);
                if far > best {
                    (best, plan.corners[area]) = (far, (at.0 as i16, at.1 as i16));
                }
            }
        }
        plan
    }

    /// The sides of an area.
    const fn size(&self, area: usize) -> i32 {
        if area < CITIES { self.city } else { SLOT }
    }

    /// How far `at` is from a town's or a village's edge, less than nothing
    /// inside.
    pub(crate) fn near_to(&self, area: usize, at: (i32, i32)) -> i32 {
        apart(at, self.middle(area)) - self.size(area) * 7 / 16
    }

    /// And from the nearest one's.
    pub(crate) fn near(&self, at: (i32, i32)) -> i32 {
        (0..AREAS).map(|a| self.near_to(a, at)).min().unwrap_or(0)
    }

    pub(crate) fn middle(&self, area: usize) -> (i32, i32) {
        let ((x, z), side) = (self.corner(area), self.size(area));
        (x + side / 2, z + side / 2)
    }

    /// The slot's corner.
    pub fn slot(&self, slot: usize) -> (i32, i32) {
        self.corner(CITIES + slot)
    }

    /// The corner of an area: whole tiles from the world's.
    pub fn corner(&self, area: usize) -> (i32, i32) {
        let (x, z) = self.corners[area];
        (x.into(), z.into())
    }

    /// Whether tile `x`, `z` of a scale has some of the capital.
    pub(crate) fn is_capital(&self, level: usize, (x, z): (i32, i32)) -> bool {
        let on = |v: i32, corner: i32| {
            let from = (v * TILE) << level;
            from < corner + SLOT && corner < from + (TILE << level)
        };
        let at = self.corner(CAPITAL);
        on(x, at.0) && on(z, at.1)
    }

    /// What the streets of a city are laid out from: each has its own.
    pub(crate) fn shape(&self, order: usize) -> Shape {
        self.shape.of(hash(self.seed ^ order as u32))
    }

    // The file.

    /// The first sector of a city's neighborhoods.
    pub fn quarters_at(&self, order: usize) -> u32 {
        1 + QUARTER_SECTORS * order as u32
    }

    /// The first sector of the land.
    pub fn land_at(&self) -> u32 {
        self.quarters_at(CITIES)
    }

    pub fn looks_at(&self) -> u32 {
        self.land_at() + land::SECTORS
    }

    pub fn ranks_at(&self, order: usize) -> u32 {
        let n = self.songs as usize;
        self.looks_at() + sectors(LOOK * n) + sectors(2 * n) * order as u32
    }

    pub fn places_at(&self, order: usize) -> u32 {
        let n = self.songs as usize;
        self.ranks_at(CITIES) + sectors(PLACE * n) * order as u32
    }

    /// Lots along the world.
    pub const fn side(&self) -> i32 {
        TILE << self.fine
    }

    /// Tiles along the world at `level`.
    pub const fn tiles(&self, level: usize) -> i32 {
        1 << (self.fine - level as u32)
    }

    /// The sector of a tile, if there is one.
    #[inline(always)]
    pub fn tile(&self, level: usize, x: i32, z: i32) -> Option<u32> {
        let n = self.tiles(level);
        if !(0..n).contains(&x) || !(0..n).contains(&z) {
            return None;
        }
        Some(self.level_at(level) + (apart_by_one(x as u32) | apart_by_one(z as u32) << 1))
    }

    /// The first tile of `level`; of [`LEVELS`], the file's end.
    pub fn level_at(&self, level: usize) -> u32 {
        // Each level has a quarter of the tiles of the one before.
        let all = 4 << (2 * self.fine);
        self.places_at(CITIES) + (all - (all >> (2 * level))) / 3
    }

    pub fn sectors(&self) -> u32 {
        self.level_at(LEVELS)
    }
}

/// A village's houses stand round its first one, in rings of 6, 12 and so
/// on, each row half a house to the side of the last: they stay where they
/// are as it grows. Lots from one to the next.
const STEP: i32 = 4;

/// Where house `n` stands, in halves of a step along x and in steps along z.
#[inline(always)]
fn ring(n: i32) -> (i32, i32) {
    if n == 0 {
        return (0, 0);
    }
    // The ring, and how far along which of its six sides.
    let mut r = 1;
    while 3 * r * (r + 1) < n {
        r += 1;
    }
    let k = n - 1 - 3 * r * (r - 1);
    let (side, k) = ((k / r) as usize, k % r);
    let (x, z) = [(2, 0), (1, 1), (-1, 1), (-2, 0), (-1, -1), (1, -1)][side];
    let (dx, dz) = [(-1, 1), (-2, 0), (-1, -1), (1, -1), (2, 0), (1, 1)][side];
    (x * r + dx * k, z * r + dz * k)
}

/// Where tower `n` of a village stands in its slot.
#[inline(always)]
pub fn tower(n: usize) -> (i32, i32) {
    let (x, z) = ring(n as i32);
    (SLOT / 2 + x * STEP / 2, SLOT / 2 + z * STEP)
}

/// What a village with so many songs is by now, and how high it builds, of
/// 256.
pub const fn grown(count: usize) -> (&'static str, i32) {
    match count {
        0..=9 => ("village", 130),
        10..=29 => ("town", 190),
        _ => ("city", 256),
    }
}

/// The floors of a village's tower for a song that looks like `look`.
#[inline(always)]
pub fn floors(look: Lot, count: usize) -> i32 {
    let tall = 8 + (look.seed() % 7) as i32 + look.floors();
    tall.min(Lot::MOST) * grown(count).1 / 256
}

/// The lot at `x` and `z` of a slot whose village has towers for `looks`.
pub fn village(at: (i32, i32), looks: &[u16]) -> Option<Lot> {
    // The two nearest houses: it is one's, or on the lane between them.
    let mut near = [(i32::MAX, 0); 2];
    for n in 0..looks.len() {
        let (x, z) = tower(n);
        let off = ((x - at.0).abs(), (z - at.1).abs());
        if off.0 < 2 && off.1 < 2 {
            let look = Lot::from_bits(looks[n]);
            let tall = floors(look, looks.len()) * [256, 205, 154][(off.0 + off.1) as usize] / 256;
            return Some(look.with(look.hue(), tall).alight(true));
        }
        let far = off.0 + off.1;
        if far < near[0].0 {
            near = [(far, n), near[0]];
        } else if far < near[1].0 {
            near[1] = (far, n);
        }
    }
    (near[0].0 <= 3 && near[1].0 <= 4).then_some(Lot::land(Lot::SAND, 0))
}

/// What songs without a genre are, and those with one no family has.
pub const UNKNOWN: u8 = 17;
pub const OTHER: u8 = 16;
pub const FAMILIES: [&str; 18] = [
    "Blues",
    "Classical",
    "Country",
    "Easy listening",
    "Electronic",
    "Experimental",
    "Folk",
    "Hip-hop",
    "Instrumental",
    "International",
    "Jazz",
    "Metal",
    "Pop",
    "Rock",
    "Soul",
    "Spoken",
    "Other",
    "No genre",
];

/// The first of these a genre has in it says its family.
const WORDS: [(&str, u8); 62] = [
    ("hip", 7),
    ("rap", 7),
    ("grime", 7),
    ("r&b", 14),
    ("rnb", 14),
    ("soul", 14),
    ("funk", 14),
    ("disco", 14),
    ("gospel", 14),
    ("classical", 1),
    ("baroque", 1),
    ("opera", 1),
    ("symphon", 1),
    ("chamber", 1),
    ("choral", 1),
    ("jazz", 10),
    ("bebop", 10),
    ("swing", 10),
    ("bossa", 10),
    ("blues", 0),
    ("country", 2),
    ("bluegrass", 2),
    ("americana", 2),
    ("metal", 11),
    ("electro", 4),
    ("techno", 4),
    ("house", 4),
    ("trance", 4),
    ("dance", 4),
    ("ambient", 4),
    ("dub", 4),
    ("drum", 4),
    ("synth", 4),
    ("idm", 4),
    ("edm", 4),
    ("folk", 6),
    ("singer", 6),
    ("celtic", 6),
    ("acoustic", 6),
    ("reggae", 9),
    ("latin", 9),
    ("world", 9),
    ("afro", 9),
    ("international", 9),
    ("flamenco", 9),
    ("noise", 5),
    ("experimental", 5),
    ("avant", 5),
    ("industrial", 5),
    ("soundtrack", 8),
    ("score", 8),
    ("instrumental", 8),
    ("spoken", 15),
    ("comedy", 15),
    ("speech", 15),
    ("podcast", 15),
    ("easy", 3),
    ("lounge", 3),
    ("new age", 3),
    ("rock", 13),
    ("punk", 13),
    ("pop", 12),
];
/// After those: what is rock without saying so.
const ROCK: [&str; 3] = ["alternative", "indie", "grunge"];

/// The family of a song's genre.
pub fn family(genre: &str) -> u8 {
    let has = |word: &str| {
        genre
            .as_bytes()
            .windows(word.len())
            .any(|w| w.eq_ignore_ascii_case(word.as_bytes()))
    };
    if genre.trim().is_empty() {
        return UNKNOWN;
    }
    match WORDS.iter().find(|(word, _)| has(word)) {
        Some(&(_, family)) => family,
        None if ROCK.iter().any(|word| has(word)) => 13,
        None => OTHER,
    }
}

/// The colour of a family: grey for the last two.
pub const fn hue(family: u8) -> u8 {
    if family < 16 { family } else { 3 }
}

/// The letter an artist goes by: 0 for a digit or another script, then A.
pub fn letter(name: &str) -> u8 {
    let bytes = name.as_bytes();
    let the = bytes
        .first_chunk::<4>()
        .is_some_and(|b| b.eq_ignore_ascii_case(b"the "));
    let from = if the { 4 } else { 0 };
    let first = bytes[from..]
        .iter()
        .find(|b| b.is_ascii_alphanumeric() || **b > 127);
    match first {
        Some(b) if b.is_ascii_alphabetic() => b & 31,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sections_follow_each_other() {
        let plan = Plan::new(36_000, Seed::default());
        assert!(plan.places_at(0) >= plan.ranks_at(2) + sectors(72_000));
        let mut next = plan.places_at(CITIES);
        for level in 0..LEVELS {
            assert_eq!(plan.level_at(level), next);
            for i in 0..(plan.tiles(level) * plan.tiles(level)) as u32 {
                let (x, z) = turn(i);
                assert_eq!(plan.tile(level, x, z), Some(next));
                next += 1;
            }
        }
        assert_eq!(next, plan.sectors());
        assert_eq!(plan.tile(0, -1, 0), None);
        for songs in (0..65_535).step_by(77).chain([65_535]) {
            let takes = Plan::new(songs, Seed::default()).sectors();
            assert!(takes <= SECTORS, "{songs}: {takes}");
        }
    }

    #[test]
    fn towers_stay_as_the_village_grows() {
        for n in 0..ROOM {
            let (x, z) = tower(n);
            assert!((1..SLOT - 1).contains(&x) && (1..SLOT - 1).contains(&z));
            assert!((0..n).all(|m| {
                let (a, b) = tower(m);
                (a - x).abs() > 2 || (b - z).abs() > 2
            }));
        }
        let look = Lot::new(2, 4, 3);
        let looks = [look.bits(); ROOM];
        for count in [1, 9, 30, ROOM] {
            for n in 0..count {
                let lot = village(tower(n), &looks[..count]);
                assert_eq!(lot.map(Lot::floors), Some(floors(look, count)));
            }
        }
    }

    #[test]
    fn genres_have_families() {
        let name = |g| FAMILIES[family(g) as usize];
        assert_eq!(name("Alternative Rock"), "Rock");
        assert_eq!(name("Synthpop"), "Electronic");
        assert_eq!(name("Death Metal"), "Metal");
        assert_eq!(name("Trap"), "Hip-hop");
        assert_eq!(name("Indie"), "Rock");
        assert_eq!(name("K-Pop"), "Pop");
        assert_eq!(name("Chanson"), "Other");
        assert_eq!(name(" "), "No genre");
        assert_eq!(
            [letter("The Kinks"), letter("abba"), letter("2Pac")],
            [11, 1, 0]
        );
    }
}
