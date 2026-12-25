//! Where everything stands, and where it is in the map's file.
//!
//! A continent of its own for each card, from the number the card was
//! formatted with: seas, plains, woods and mountains. Three cities stand on
//! it, each with every song: by genre, by artist and by the month it came.
//! Between them, wherever that number puts them, are the villages, with a
//! tower a song: the favourites and the lists made on the player. The
//! player's features live in landmarks of their own ([`crate::marks`]).
//!
//! The map is a region at the end of `/NEOCE.IDX`, by sectors of 512 bytes:
//!
//! ```text
//!   the head                     1          (crate::build::Head)
//!   the neighborhoods            4 a city   16 bytes each
//!   the land in cells            2 bytes each   (crate::land)
//!   what a song looks like       4 bytes a song, by library position
//!   where it is in each order    2 bytes a song and city
//!   the orders                   8 bytes a song and city
//!   the world in tiles           1 a tile of 16 by 16 lots, 2 bytes each,
//!                                then in blocks of 2, 4, 8, 16 and 32 lots
//! ```
//!
//! The tiles of a scale go by fours: four that make a square, the next such
//! four beside it until those make a square, and so on. What is close by on
//! the land is close by on the card, and comes in one read.

use crate::marks::LANDMARKS;
use crate::plate::{Lot, Spot};
use crate::{curve, hash, land};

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
/// Bits of a city's outline, 32 a word.
const OUTLINE: usize = 265;
/// The most parts a city is made of.
const PARTS: i32 = 4_096;
/// Sea all round the world, whole tiles.
const EDGE: i32 = 32;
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

/// The outline of a city: a square of `side` parts a side, each `1 << fine`
/// songs a side, with those in it that are the city's. The way through all of
/// them ([`curve`]) passes over the others.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Outline {
    side: i32,
    fine: u32,
    parts: [u32; OUTLINE],
    /// How many there are before each word.
    before: [u16; OUTLINE],
}

impl Outline {
    const EMPTY: Outline = Outline {
        side: 0,
        fine: 0,
        parts: [0; OUTLINE],
        before: [0; OUTLINE],
    };

    /// Draws an empty one, in place: it is large for the stack.
    #[inline(always)]
    fn draw(&mut self, songs: i32, seed: u32) {
        let mut fine = 0;
        while songs > PARTS << (2 * fine) {
            fine += 1;
        }
        let count = (songs + (1 << (2 * fine)) - 1) >> (2 * fine);
        // A round city that bulges here and there needs about this.
        let side = even(root_up(count * 2)).max(6);
        // How far out a part is, 64 at the square's side; noise pulls it in
        // or out.
        let far = |i: i32| {
            let (x, z) = curve::lot(side, side, i);
            let (dx, dz) = (2 * x + 1 - side, 2 * z + 1 - side);
            let out = root(((dx * dx + dz * dz) << 12) as u32) as i32 / side;
            let some = noise(seed, x * 64 / side, z * 64 / side, 4);
            ((out * (512 + 3 * some) / 896) as usize).min(127)
        };
        let mut left = [0_u16; 128];
        for i in 0..side * side {
            left[far(i)] += 1;
        }
        // The nearest ones, as many as it takes.
        let mut some = count as u16;
        for n in &mut left {
            *n = some.min(*n);
            some -= *n;
        }
        (self.side, self.fine) = (side, fine);
        let mut n = 0;
        for i in 0..side * side {
            let word = i as usize / 32;
            if i % 32 == 0 {
                self.before[word] = n;
            }
            let left = &mut left[far(i)];
            if *left > 0 {
                *left -= 1;
                self.parts[word] |= 1 << (i % 32);
                n += 1;
            }
        }
    }

    /// The place of the song at `rank`, in songs from the square's corner.
    #[inline(always)]
    fn of(&self, rank: i32) -> (i32, i32) {
        let n = rank >> (2 * self.fine);
        let words = (self.side * self.side + 31) as usize / 32;
        let word = self.before[..words].partition_point(|&b| i32::from(b) <= n) - 1;
        let mut bits = self.parts[word];
        for _ in i32::from(self.before[word])..n {
            bits &= bits.wrapping_sub(1);
        }
        let i = word as i32 * 32 + bits.trailing_zeros() as i32;
        let (x, z) = curve::lot(self.side, self.side, i);
        // To and fro in a part.
        let own = rank & ((1 << (2 * self.fine)) - 1);
        let (a, b) = (own & ((1 << self.fine) - 1), own >> self.fine);
        let a = if b & 1 == 0 {
            a
        } else {
            a ^ ((1 << self.fine) - 1)
        };
        ((x << self.fine) + a, (z << self.fine) + b)
    }

    /// Which place that is; none outside the city.
    fn rank(&self, (x, z): (i32, i32), last: &mut curve::Last) -> Option<i32> {
        let part = (x >> self.fine, z >> self.fine);
        if x < 0 || z < 0 || part.0 >= self.side || part.1 >= self.side {
            return None;
        }
        let i = curve::place(self.side, self.side, part, last);
        let (word, bit) = (i as usize / 32, i % 32);
        let bits = self.parts[word];
        if bits >> bit & 1 == 0 {
            return None;
        }
        let n = i32::from(self.before[word]) + (bits & ((1 << bit) - 1)).count_ones() as i32;
        let most = (1 << self.fine) - 1;
        let (a, b) = (x & most, z & most);
        let a = if b & 1 == 0 { a } else { a ^ most };
        Some((n << (2 * self.fine)) + (b << self.fine) + a)
    }
}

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
    outline: Outline,
    /// The lots of the square a city is in, with its streets.
    pub city: i32,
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

/// Where street `k` of a side runs, at `along` lots down it: they wind.
#[inline(always)]
fn street(seed: u32, k: i32, along: i32) -> i32 {
    let wave = noise(seed.wrapping_add(k as u32), along, k * 40, 4) - 128;
    k * (BLOCK + 1) + BLOCK + wave * 3 / 64
}

/// The lot of cell `v` along a side, past the streets before it.
#[inline(always)]
fn out(seed: u32, v: i32, along: i32) -> i32 {
    let mut k = v / BLOCK;
    while street(seed, k, along) <= v + k {
        k += 1;
    }
    while k > 0 && street(seed, k - 1, along) >= v + k {
        k -= 1;
    }
    v + k
}

/// The streets and the part of the curve asked for last: whoever goes from
/// one lot to the next asks for the same ones again and again.
pub(crate) struct Lately {
    /// By side, street and how far down it: where it runs.
    streets: [(i16, i16, i16); 128],
    place: curve::Last,
}

impl Lately {
    #[inline(always)]
    pub(crate) const fn new() -> Lately {
        Lately {
            streets: [(-1, -1, 0); 128],
            place: curve::Last::new(),
        }
    }

    #[inline(always)]
    fn street(&mut self, plan: &Plan, down: bool, k: i32, along: i32) -> i32 {
        let at = &mut self.streets[(along & 31 | (k & 1) << 5 | i32::from(down) << 6) as usize];
        if (at.0, at.1) != (k as i16, along as i16) {
            let seed = if down { !plan.seed } else { plan.seed };
            *at = (k as i16, along as i16, street(seed, k, along) as i16);
        }
        at.2.into()
    }

    /// The cell at a lot, `v` along one side and `along` the other; none on
    /// a street.
    #[inline(never)]
    fn cell(&mut self, plan: &Plan, down: bool, v: i32, along: i32) -> Option<i32> {
        let mut k = v / (BLOCK + 1);
        while self.street(plan, down, k, along) < v {
            k += 1;
        }
        while k > 0 && self.street(plan, down, k - 1, along) >= v {
            k -= 1;
        }
        (self.street(plan, down, k, along) != v).then_some(v - k)
    }
}

/// The least whose square is not under `n`.
pub fn root_up(n: i32) -> i32 {
    let root = root(n.max(0) as u32) as i32;
    root + i32::from(root * root < n)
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
        let songs = songs as i32;
        let mut plan = Plan {
            songs,
            outline: Outline::EMPTY,
            city: 0,
            seed,
            warm: from.warm,
            rain: from.rain,
            corners: [(0, 0); AREAS],
            fine: 5,
        };
        plan.outline.draw(songs, seed);
        let last = (plan.outline.side << plan.outline.fine) - 1;
        let city = even(last + last / BLOCK + 3);
        // The world in fields as big as a slot; a city takes some a side.
        let side = (city + SLOT - 1) / SLOT;
        while plan.side() < (3 * side + 4) * SLOT + 2 * EDGE {
            plan.fine += 1;
        }
        let h = (plan.side() - 2 * EDGE) / SLOT;
        plan.city = city;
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
            let mid = |field: i32| (EDGE + field * SLOT + (side * SLOT - city) / 2) & !1;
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

    /// The corner of an area: a city has even sides from an even corner.
    pub fn corner(&self, area: usize) -> (i32, i32) {
        let (x, z) = self.corners[area];
        (x.into(), z.into())
    }

    /// A place in a city's square as the outline has it, and back: the
    /// cities look at it from different sides.
    #[inline(always)]
    fn turned(&self, order: usize, (x, z): (i32, i32)) -> (i32, i32) {
        let last = (self.outline.side << self.outline.fine) - 1;
        match (order + self.seed as usize) % CITIES {
            0 => (x, z),
            1 => (z, x),
            _ => (last - x, last - z),
        }
    }

    /// Where the song at `rank` of `order` stands.
    #[inline(always)]
    pub fn spot(&self, order: usize, rank: i32) -> Spot {
        let (x, z) = self.turned(order, self.outline.of(rank));
        let (cx, cz) = self.corner(order);
        let z = out(!self.seed, z, x);
        ((cx + out(self.seed, x, z)) as i16, (cz + z) as i16)
    }

    /// What of a city is at `x` and `z`.
    pub fn at(&self, x: i32, z: i32) -> Option<Stands> {
        (0..CITIES).find_map(|order| self.in_city(order, x, z, &mut Lately::new()))
    }

    /// What of this one is.
    pub(crate) fn in_city(
        &self,
        order: usize,
        x: i32,
        z: i32,
        lately: &mut Lately,
    ) -> Option<Stands> {
        let (cx, cz) = self.corner(order);
        let (dx, dz) = (x - cx, z - cz);
        if !(0..self.city).contains(&dx) || !(0..self.city).contains(&dz) {
            return None;
        }
        // A street goes on as long as a house stands on it.
        let Some(a) = lately.cell(self, false, dx, dz) else {
            let house = self
                .house(order, dx - 1, dz, lately)
                .or_else(|| self.house(order, dx + 1, dz, lately));
            return house.map(|_| Stands::Lot(Lot::road(false, dz)));
        };
        if lately.cell(self, true, dz, a).is_none() {
            let house = self
                .house(order, dx, dz - 1, lately)
                .or_else(|| self.house(order, dx, dz, lately));
            return house.map(|_| Stands::Lot(Lot::road(true, dx)));
        }
        let rank = self.house(order, dx, dz, lately)?;
        Some(Stands::Song(order, rank))
    }

    /// The song whose house is there; on a street, at its corner.
    fn house(&self, order: usize, dx: i32, dz: i32, lately: &mut Lately) -> Option<i32> {
        let a = lately.cell(self, false, dx, dz)?;
        let b = lately
            .cell(self, true, dz, a)
            .or_else(|| lately.cell(self, true, dz + 1, a))?;
        let at = self.turned(order, (a, b));
        let rank = self.outline.rank(at, &mut lately.place)?;
        (rank < self.songs).then_some(rank)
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
    fn every_song_has_a_lot_of_its_own() {
        for songs in [1, 5, 60, 777, 3_000] {
            let plan = Plan::new(songs, Seed::default());
            for order in 0..CITIES {
                for rank in 0..songs as i32 {
                    let (x, z) = plan.spot(order, rank);
                    assert_eq!(plan.at(x.into(), z.into()), Some(Stands::Song(order, rank)));
                }
            }
            let there = |(x, z)| matches!(plan.at(x, z), Some(Stands::Song(..)));
            let all = (0..plan.side()).flat_map(|z| (0..plan.side()).map(move |x| (x, z)));
            assert_eq!(all.filter(|&at| there(at)).count(), 3 * songs);
        }
    }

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
