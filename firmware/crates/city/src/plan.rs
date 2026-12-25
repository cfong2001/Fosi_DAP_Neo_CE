//! Where everything stands, and where it is in the map's file.
//!
//! Three cities stand in a row, each with every song: by genre, by artist
//! and by the month it came. Before them on the coast is a row of slots:
//! the favourites and the lists made on the player, which are villages with
//! a tower a song, the lists as text, and the equaliser.
//!
//! `/NEOCE.MAP`, by sectors of 512 bytes:
//!
//! ```text
//!   the head                     1          (crate::build::Head)
//!   the neighborhoods            4 a city   16 bytes each
//!   what a song looks like       4 bytes a song, by library position
//!   where it is in each order    2 bytes a song and city
//!   the orders                   8 bytes a song and city
//!   the world in tiles           1 a tile of 16 by 16 lots, 2 bytes each,
//!                                then in blocks of 2, 4, 8, 16 and 32 lots
//! ```

use crate::curve;
use crate::plate::{Lot, Spot};

/// Lots along a tile, which is a sector.
pub const TILE: i32 = 16;
/// The scales the world is kept in: a block of `1 << level` lots a side.
pub const LEVELS: usize = 6;
/// The orders, a city each.
pub const CITIES: usize = 3;
pub const GENRE: usize = 0;
pub const ARTIST: usize = 1;
pub const ADDED: usize = 2;
/// The places on the coast: the favourites, the made lists, the lists as
/// text and the equaliser.
pub const LISTS: usize = 9;
pub const TEXT: usize = LISTS;
pub const EQ: usize = LISTS + 1;
pub const SLOTS: usize = LISTS + 2;
/// Cities, then slots.
pub const AREAS: usize = CITIES + SLOTS;
/// A slot's lots along x, whole tiles, and the coast's along z.
pub const SLOT: i32 = 48;
pub const COAST: i32 = 64;
/// Towers a village has room for.
pub const ROOM: usize = 81;
/// Water between two cities.
const GAP: i32 = 18;
/// Lots between two streets.
const BLOCK: i32 = 13;

/// Sectors of a city's neighborhoods, and how many they hold.
pub const QUARTER_SECTORS: u32 = 4;
pub const QUARTERS: usize = 128;
/// Bytes of a neighborhood, a song's look and a place in an order.
pub const QUARTER: usize = 16;
pub const LOOK: usize = 4;
pub const PLACE: usize = 8;

const SECTOR: usize = 512;

/// The world of a library of `songs`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub songs: i32,
    /// Songs along a city's sides, and its lots with the streets.
    cols: i32,
    rows: i32,
    pub city: (i32, i32),
    /// The first city's corner along x.
    first: i32,
    /// The world, whole tiles.
    pub wide: i32,
    pub long: i32,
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
pub const SECTORS: u32 = 9_300;

/// What a lot of the world is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stands {
    /// The same whatever the library has.
    Lot(Lot),
    /// The song at this place of this order.
    Song(usize, i32),
}

const fn even(n: i32) -> i32 {
    n + (n & 1)
}

const fn sectors(bytes: usize) -> u32 {
    bytes.div_ceil(SECTOR) as u32
}

/// A song's lot along a side, streets counted, and back; none on a street.
const fn out(v: i32) -> i32 {
    v + v / BLOCK
}

const fn cell(v: i32) -> Option<i32> {
    if v % (BLOCK + 1) == BLOCK {
        None
    } else {
        Some(v - v / (BLOCK + 1))
    }
}

/// The least whose square is not under `n`.
pub fn root_up(n: i32) -> i32 {
    let root = root(n.max(0) as u32) as i32;
    root + i32::from(root * root < n)
}

impl Plan {
    #[inline(always)]
    pub fn new(songs: usize) -> Plan {
        let songs = songs as i32;
        let cols = even(root_up(songs)).max(6);
        let rows = even((songs + cols - 1) / cols).max(4);
        let city = (even(out(cols - 1) + 1), even(out(rows - 1) + 1));
        let all = CITIES as i32 * city.0 + (CITIES as i32 - 1) * GAP;
        let tiles = |n: i32| (n + TILE - 1) / TILE * TILE;
        let wide = tiles((all + 12).max(SLOTS as i32 * SLOT));
        Plan {
            songs,
            cols,
            rows,
            city,
            first: (wide - all) / 2 & !1,
            wide,
            long: tiles(COAST + city.1 + 8),
        }
    }

    /// The corner of city `order`, which has even sides from an even corner.
    pub fn corner(&self, order: usize) -> (i32, i32) {
        (self.first + (self.city.0 + GAP) * order as i32, COAST)
    }

    /// The slot's corner: the coast runs back as the wheel goes round.
    pub fn slot(&self, slot: usize) -> (i32, i32) {
        (self.wide - SLOT * (slot as i32 + 1), 0)
    }

    /// Where the song at `rank` of `order` stands.
    #[inline(always)]
    pub fn spot(&self, order: usize, rank: i32) -> Spot {
        let (x, z) = curve::lot(self.cols, self.rows, rank);
        let (cx, cz) = self.corner(order);
        ((cx + out(x)) as i16, (cz + out(z)) as i16)
    }

    /// What is at `x` and `z`: on the coast only the road, since its lists
    /// change ([`village`]).
    pub fn at(&self, x: i32, z: i32) -> Stands {
        let water = Stands::Lot(Lot::WATER);
        if z < COAST {
            let along = z == COAST - 4 && (self.first..self.wide - self.first).contains(&x);
            return if along {
                Stands::Lot(Lot::road(true, x))
            } else {
                water
            };
        }
        let (w, h) = self.city;
        let (dx, dz) = (x - self.first, z - COAST);
        if dx < 0 || dz >= h {
            return water;
        }
        let (order, dx) = ((dx / (w + GAP)) as usize, dx % (w + GAP));
        if order >= CITIES {
            return water;
        }
        if dx >= w {
            let bridge = order + 1 < CITIES && (dz == h / 3 || dz == h * 2 / 3);
            return if bridge {
                Stands::Lot(Lot::road(true, x))
            } else {
                water
            };
        }
        match (cell(dx), cell(dz)) {
            (None, _) => Stands::Lot(Lot::road(false, dz)),
            (_, None) => Stands::Lot(Lot::road(true, dx)),
            (Some(a), Some(b)) if a < self.cols && b < self.rows => {
                let rank = curve::place(self.cols, self.rows, (a, b));
                if rank < self.songs {
                    Stands::Song(order, rank)
                } else {
                    Stands::Lot(Lot::GROUND)
                }
            }
            _ => Stands::Lot(Lot::GROUND),
        }
    }

    // The file.

    /// The first sector of a city's neighborhoods.
    pub fn quarters_at(&self, order: usize) -> u32 {
        1 + QUARTER_SECTORS * order as u32
    }

    pub fn looks_at(&self) -> u32 {
        self.quarters_at(CITIES)
    }

    pub fn ranks_at(&self, order: usize) -> u32 {
        let n = self.songs as usize;
        self.looks_at() + sectors(LOOK * n) + sectors(2 * n) * order as u32
    }

    pub fn places_at(&self, order: usize) -> u32 {
        let n = self.songs as usize;
        self.ranks_at(CITIES) + sectors(PLACE * n) * order as u32
    }

    /// Tiles along x and z at `level`.
    pub fn tiles(&self, level: usize) -> (i32, i32) {
        let n = |lots: i32| (lots + (TILE << level) - 1) / (TILE << level);
        (n(self.wide), n(self.long))
    }

    /// The first tile of `level`; of [`LEVELS`], the file's end.
    pub fn level_at(&self, level: usize) -> u32 {
        let before = (0..level).map(|l| {
            let (w, h) = self.tiles(l);
            (w * h) as u32
        });
        self.places_at(CITIES) + before.sum::<u32>()
    }

    /// The sector of a tile, if there is one.
    pub fn tile(&self, level: usize, x: i32, z: i32) -> Option<u32> {
        let (w, h) = self.tiles(level);
        let there = (0..w).contains(&x) && (0..h).contains(&z);
        there.then(|| self.level_at(level) + (z * w + x) as u32)
    }

    pub fn sectors(&self) -> u32 {
        self.level_at(LEVELS)
    }
}

/// Where tower `n` of a village stands among its towers: each ring goes
/// round the ones before, so they stay where they are as it grows.
fn ring(n: i32) -> (i32, i32) {
    let r = root(n as _) as _;
    let k = n - r * r;
    let (a, b) = if k <= r { (r, k) } else { (2 * r - k, r) };
    if r & 1 == 0 { (b, a) } else { (a, b) }
}

/// Which tower that is.
fn ringed((a, b): (i32, i32)) -> i32 {
    let r = a.max(b);
    let (a, b) = if r & 1 == 0 { (b, a) } else { (a, b) };
    r * r + if a == r { b } else { 2 * r - a }
}

/// The towers along a village's sides, and its corner in its slot: each
/// tower is 3 lots wide with a street after it.
fn sides(count: usize) -> (i32, i32, i32) {
    let c = root_up(count as i32).max(2);
    (c, (SLOT / 2 - 2 * c) & !1, (COAST - 12 - (4 * c + 1)) & !1)
}

/// Where tower `n` of a village of `count` stands in its slot.
pub fn tower(count: usize, n: usize) -> (i32, i32) {
    let (c, x, z) = sides(count);
    let (a, b) = ring(n as i32);
    (x + 4 * a + 2, z + 4 * (c - 1 - b) + 2)
}

/// Lots across a village, and its middle in its slot.
pub fn across(count: usize) -> (i32, (i32, i32)) {
    let (c, x, z) = sides(count);
    (4 * c + 1, (x + 2 * c, z + 2 * c))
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
pub fn floors(look: Lot, count: usize) -> i32 {
    let tall = 8 + (look.seed() % 7) as i32 + look.floors();
    tall.min(Lot::MOST) * grown(count).1 / 256
}

/// The lot at `x` and `z` of a slot whose village has towers for `looks`.
pub fn village((x, z): (i32, i32), looks: &[Lot]) -> Option<Lot> {
    let (c, x0, z0) = sides(looks.len());
    let side = 4 * c + 1;
    let (dx, dz) = (x - x0, z - z0);
    if dx == c / 2 * 4 && dz >= side && z < COAST - 4 {
        return Some(Lot::road(false, z));
    }
    if dx < 0 || dz < 0 || dx >= side || dz >= side {
        return None;
    }
    if dz % 4 == 0 {
        let way = if dz / 4 & 1 == 0 { x } else { -x };
        return Some(Lot::road(true, way));
    }
    if dx % 4 == 0 {
        return Some(Lot::road(false, z));
    }
    let n = ringed((dx / 4, c - 1 - dz / 4));
    Some(looks.get(n as usize).map_or(Lot::GROUND, |look| {
        let off = (dx % 4 - 2).abs() + (dz % 4 - 2).abs();
        let tall = floors(*look, looks.len()) * [256, 205, 154][off as usize] / 256;
        look.with(look.hue(), tall).alight(true)
    }))
}

/// The text slot's tower, and the equaliser's.
pub const TOWER: (i32, i32) = (SLOT / 2, COAST - 18);

pub fn landmark(slot: usize, (x, z): (i32, i32)) -> Option<Lot> {
    let (dx, dz) = (x - TOWER.0, z - TOWER.1);
    if dx == 0 && dz > 5 && z < COAST - 4 {
        return Some(Lot::road(false, z));
    }
    if slot == TEXT {
        let far = dx * dx + dz * dz;
        return match far {
            0 => Some(Lot::new(1, 24, 9).alight(true)),
            1 => Some(Lot::new(1, 19, 9).alight(true)),
            2 => Some(Lot::new(1, 14, 9).alight(true)),
            3..20 => Some(Lot::GROUND),
            _ => None,
        };
    }
    // Ten towers in the colours of the bands, as on a mixing desk.
    if dx.abs() > 20 || dz.abs() > 2 {
        return None;
    }
    let along = dx + 20;
    if dz.abs() == 2 {
        return Some(Lot::road(true, x));
    }
    if along % 4 == 0 {
        return Some(Lot::GROUND);
    }
    let band = (along / 4) as usize;
    const TALL: [i32; 10] = [18, 21, 19, 15, 12, 11, 13, 16, 19, 17];
    const HUE: [u8; 10] = [0, 8, 4, 9, 1, 6, 2, 7, 13, 10];
    let off = (along % 4 - 2).abs() + dz.abs();
    let tall = TALL[band] * [256, 205, 154][off as usize] / 256;
    Some(Lot::new(HUE[band], tall, band as u8 * 7).alight(true))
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
        Some(b) if b.is_ascii_alphabetic() => (b & 31) as u8,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_song_has_a_lot_of_its_own() {
        for songs in [1, 5, 60, 777, 3_000] {
            let plan = Plan::new(songs);
            for order in 0..CITIES {
                for rank in 0..songs as i32 {
                    let (x, z) = plan.spot(order, rank);
                    assert_eq!(plan.at(x.into(), z.into()), Stands::Song(order, rank));
                }
            }
            let there = |(x, z)| matches!(plan.at(x, z), Stands::Song(..));
            let all = (0..plan.long).flat_map(|z| (0..plan.wide).map(move |x| (x, z)));
            assert_eq!(all.filter(|&at| there(at)).count(), 3 * songs);
        }
    }

    #[test]
    fn the_sections_follow_each_other() {
        let plan = Plan::new(36_000);
        assert!(plan.places_at(0) >= plan.ranks_at(2) + sectors(72_000));
        assert_eq!(plan.tile(0, 0, 0), Some(plan.places_at(CITIES)));
        let (w, h) = plan.tiles(LEVELS - 1);
        assert_eq!(
            plan.tile(LEVELS - 1, w - 1, h - 1),
            Some(plan.sectors() - 1)
        );
        assert_eq!(plan.tile(0, -1, 0), None);
        for songs in (0..65_535).step_by(77).chain([65_535]) {
            let takes = Plan::new(songs).sectors();
            assert!(takes <= SECTORS, "{songs}: {takes}");
        }
    }

    #[test]
    fn towers_stay_as_the_village_grows() {
        for n in 0..ROOM {
            assert_eq!(ringed(ring(n as i32)), n as i32);
            assert_eq!(ring(n as i32).0.max(ring(n as i32).1), (n as i32).isqrt());
        }
        let looks = [Lot::new(2, 4, 3); ROOM];
        for count in [1, 9, 30, ROOM] {
            for n in 0..count {
                let lot = village(tower(count, n), &looks[..count]);
                assert_eq!(lot.map(Lot::floors), Some(floors(looks[0], count)));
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
