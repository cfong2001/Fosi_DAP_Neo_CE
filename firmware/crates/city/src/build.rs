//! Writes the map of a library into its file, a slice at a time while the
//! music plays, and changes it in place when a list or a song does.
//!
//! The work goes by orders: every song's place in one is worked out from
//! its album's, in one pass over the songs in library order, and what fits
//! in the memory lent is written; the next pass does the places after
//! those. Then the tiles are made one by one, each lot asking for the song
//! at its place, and the wider scales from the ones under them.
//!
//! The head goes last and says the rest is there, so a cut leaves a file
//! that is made again.

use crate::Disk;
use crate::land;
use crate::marks;
use crate::plan::{
    ADDED, ARTIST, CITIES, FAMILIES, GENRE, LEVELS, LISTS, LOOK, PLACE, Plan, QUARTER,
    QUARTER_SECTORS, QUARTERS, ROOM, SLOT, SLOTS, TILE, hue, turn, village,
};
use crate::plate::{Lot, Spot, shrink};
use crate::streets::{self, Layout, OURS, PLACES, mark};

/// What the library says of a song.
#[derive(Clone, Copy, Debug, Default)]
pub struct Song {
    /// What its marks are kept under.
    pub ident: u32,
    /// The day it was copied to the card, a FAT date.
    pub day: u16,
    /// Bytes of its file.
    pub size: u32,
}

/// A row of the albums by artist.
#[derive(Clone, Copy, Debug, Default)]
pub struct Album {
    pub id: u16,
    /// Numbers the artists in their order.
    pub artist: u16,
    /// See [`crate::plan::family`] and [`crate::plan::letter`].
    pub family: u8,
    pub letter: u8,
}

/// The library a map is made of.
pub trait Source {
    fn songs(&self) -> usize;
    fn albums(&self) -> usize;
    /// Says which card this is, and which build of its index.
    fn stamp(&self) -> u32;
    fn song(&mut self, at: usize) -> Option<Song>;
    fn album_of(&self, at: usize) -> Option<u16>;
    fn album(&mut self, row: usize) -> Option<Album>;
    /// Gives the songs ever played or liked in part `part` of the marks,
    /// and how often each was played. Whether there is a part after it.
    fn marks(&mut self, part: usize, each: &mut dyn FnMut(u32, u16)) -> bool;
    /// The songs of the favourites (0) or of made list `list - 1`: as many
    /// as `out` takes.
    fn list(&mut self, list: usize, out: &mut [u16]) -> usize;
}

/// What the file is of, in its first sector.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Head {
    pub stamp: u32,
    pub songs: u32,
    /// How many neighborhoods each city has.
    pub quarters: [u16; CITIES],
    /// What each list held when its village was last drawn, and how many
    /// towers that has.
    pub lists: [u32; LISTS],
    pub towers: [u8; LISTS],
}

const MAGIC: u32 = u32::from_le_bytes(*b"NCM6");
const SEED: u32 = 0x811C_9DC5;

const fn mix(h: u32, v: u32) -> u32 {
    (h ^ v).wrapping_mul(0x0100_0193)
}

#[inline(always)]
fn word(b: &[u8; 512], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn half(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn sum(b: &[u8; 512]) -> u32 {
    b[8..].iter().fold(SEED, |h, &b| mix(h, b.into()))
}

/// What a list holds, in one number: never 0, which none has yet.
#[inline(always)]
pub fn list_stamp(songs: &[u16]) -> u32 {
    songs.iter().fold(SEED, |h, &s| mix(h, s.into())) | 1
}

impl Head {
    #[inline(always)]
    pub fn read(disk: &mut dyn Disk) -> Option<Head> {
        let mut b = [0; 512];
        if !disk.read(0, &mut b) || word(&b, 0) != MAGIC || word(&b, 4) != sum(&b) {
            return None;
        }
        let mut head = Head {
            stamp: word(&b, 8),
            songs: word(&b, 12),
            ..Head::default()
        };
        for (i, q) in head.quarters.iter_mut().enumerate() {
            *q = half(&b, 16 + 2 * i);
        }
        for (i, l) in head.lists.iter_mut().enumerate() {
            *l = word(&b, 32 + 4 * i);
        }
        head.towers.copy_from_slice(&b[80..80 + LISTS]);
        Some(head)
    }

    pub fn write(&self, disk: &mut dyn Disk) -> bool {
        let mut b = [0; 512];
        b[..4].copy_from_slice(&MAGIC.to_le_bytes());
        b[8..12].copy_from_slice(&self.stamp.to_le_bytes());
        b[12..16].copy_from_slice(&self.songs.to_le_bytes());
        for (i, q) in self.quarters.iter().enumerate() {
            b[16 + 2 * i..][..2].copy_from_slice(&q.to_le_bytes());
        }
        for (i, l) in self.lists.iter().enumerate() {
            b[32 + 4 * i..][..4].copy_from_slice(&l.to_le_bytes());
        }
        b[80..80 + LISTS].copy_from_slice(&self.towers);
        let sum = sum(&b).to_le_bytes();
        b[4..8].copy_from_slice(&sum);
        disk.write(0, &b)
    }
}

/// A neighborhood.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Quarter {
    /// Its first place in the order, and how many songs it has.
    pub first: u16,
    pub count: u16,
    /// A family, a letter, or a month since 1980.
    pub name: u16,
    pub hue: u8,
    /// Lots across it, about, and one of its songs' lots, in its middle.
    pub across: u8,
    pub middle: Spot,
}

impl Quarter {
    fn pack(&self, b: &mut [u8]) {
        let (x, z) = self.middle;
        let words = [
            self.first,
            self.count,
            self.name,
            u16::from_le_bytes([self.hue, self.across]),
            x as u16,
            z as u16,
        ];
        for (to, w) in b.chunks_exact_mut(2).zip(words) {
            to.copy_from_slice(&w.to_le_bytes());
        }
    }

    #[inline(always)]
    pub fn read(disk: &mut dyn Disk, plan: &Plan, order: usize, i: usize) -> Option<Quarter> {
        let per = 512 / QUARTER;
        let mut b = [0; 512];
        let ok = i < QUARTERS && disk.read(plan.quarters_at(order) + (i / per) as u32, &mut b);
        let b = &b[QUARTER * (i % per)..][..QUARTER];
        ok.then(|| Quarter {
            first: half(b, 0),
            count: half(b, 2),
            name: half(b, 4),
            hue: b[6],
            across: b[7],
            middle: (half(b, 8) as i16, half(b, 10) as i16),
        })
    }
}

/// A place in an order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Place {
    pub song: u16,
    /// Where the songs begin that are the same artist's as this one.
    pub run: u16,
    pub lot: Lot,
    /// Where it stands in the city's square.
    pub at: [i32; 2],
}

/// Place `i` of a sector of them.
#[inline(always)]
pub fn place(b: &[u8; 512], i: usize) -> Place {
    let at = PLACE * (i % PLACES);
    Place {
        song: half(b, at),
        run: half(b, at + 2),
        lot: Lot::from_bits(half(b, at + 4)).with(0, i32::from(half(b, at + 4) & 31)),
        at: streets::spot(&b[at..]),
    }
}

impl Place {
    /// Where it stands in the world.
    pub fn spot(&self, plan: &Plan, order: usize) -> Spot {
        let (x, z) = plan.corner(order);
        ((x + self.at[0]) as i16, (z + self.at[1]) as i16)
    }
}

/// Where song `at` is in `order`.
#[inline(always)]
pub fn rank(disk: &mut dyn Disk, plan: &Plan, order: usize, at: usize) -> Option<u16> {
    let mut b = [0; 512];
    let ok =
        (at as i32) < plan.songs && disk.read(plan.ranks_at(order) + (at / 256) as u32, &mut b);
    ok.then(|| half(&b, 2 * (at % 256)))
        .filter(|&r| i32::from(r) < plan.songs)
}

/// What song `at` looks like.
#[inline(always)]
pub fn look(disk: &mut dyn Disk, plan: &Plan, at: usize) -> Option<Lot> {
    let mut b = [0; 512];
    let per = 512 / LOOK;
    let ok = (at as i32) < plan.songs && disk.read(plan.looks_at() + (at / per) as u32, &mut b);
    if ok {
        Some(Lot::from_bits(half(&b, LOOK * (at % per))))
    } else {
        None
    }
}

/// Reads a tile.
pub fn tile(b: &[u8; 512]) -> [Lot; 256] {
    core::array::from_fn(|i| Lot::from_bits(half(b, 2 * i)))
}

#[inline(always)]
fn put_tile(disk: &mut dyn Disk, sector: u32, lots: &[Lot; 256]) -> bool {
    let mut b = [0; 512];
    for (to, lot) in b.chunks_exact_mut(2).zip(lots) {
        to.copy_from_slice(&lot.bits().to_le_bytes());
    }
    disk.write(sector, &b)
}

/// The floors of a song's building, so that a library no one has played has
/// a skyline: of 16, 12 are houses, three are blocks and one is a tower, by
/// a number from the size of its file. A large file adds up to two floors,
/// and each time it was played one.
fn floors(size: u32, plays: u16) -> i32 {
    let by = crate::hash(size) >> 8;
    let more = (by >> 4 & 7) as i32;
    let stands = match by & 15 {
        0 => 12 + more,
        1..=3 => 8 + more / 2,
        _ => 2 + more / 2,
    };
    let big = (size >> 20).checked_ilog2().unwrap_or(0).min(5) as i32 / 2;
    stands + big + i32::from(plays.min(24))
}

/// Sectors that go to the card in one go, where there is room for them.
const GO: usize = 8;

/// Of the sectors `words` is for, a table's from `at` on: sector `k` of the
/// table is there. The rest of its room waits, and goes with the last.
fn wait(words: &mut [u16], k: usize) -> &mut [u16] {
    let go = (words.len() / 256).min(GO);
    let to = &mut words[256 * (k % go)..][..256];
    to.fill(0);
    to
}

/// Sector `k` is whole: with it go those waiting, if there is no more room or
/// it is the `last`.
fn go(disk: &mut dyn Disk, words: &[u16], at: u32, k: usize, last: bool) -> bool {
    let i = k % (words.len() / 256).min(GO);
    let full = last || 256 * (i + 2) > words.len() || i + 1 == GO;
    !full || disk.put(at + (k - i) as u32, &words[..256 * (i + 1)])
}

/// Words the build keeps for each album: its row, artist, kind, place and
/// where its artist's songs begin.
const WORDS: usize = 5;
/// Marks held as looks are made: 3 words each.
const MARKS: usize = 3_071;
const MARK: usize = 3;
/// Months a date of 16 bits can be of, and the words kept for each and for
/// each neighborhood of months: its place, last artist and where that began.
const MONTHS: usize = 128 * 16;
/// What the ranks and places take but for the places themselves: those, and
/// the sectors that wait.
const TABLES: usize = MONTHS + 3 * QUARTERS + 256 * GO;
/// The most albums a build in `words` knows: the songs of those past them
/// stand with the songs that have none.
const fn most(words: usize) -> usize {
    words.saturating_sub(MARK * MARKS + 256) / WORDS - 1
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    /// The land's cells.
    Land,
    /// The cities' streets, and the lots along them.
    Streets,
    Albums,
    Marks,
    Looks,
    /// The songs of each month.
    Months,
    /// The first place of each album.
    Offsets,
    Ranks,
    Places,
    Quarters,
    /// The lots of the land, [`RUN`] tiles, then what stands on those and
    /// how they look from afar, by turns.
    Paint,
    Tiles,
    /// A village whose list has changed: the land where it was, and its
    /// houses, by turns.
    Under,
    Village,
    Done,
}

/// How much of the work the streets are: this many times 256 lots' worth.
const STREETS: u32 = 24;

/// How a slice ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Working,
    Done,
    /// The card failed.
    Failed,
}

#[derive(Clone, Copy, Debug)]
pub struct Build {
    pub plan: Plan,
    pub head: Head,
    phase: Phase,
    i: usize,
    order: usize,
    /// The first place this pass writes, or the albums found.
    from: usize,
    /// The village being drawn.
    slot: usize,
    /// Only the villages are drawn, of all there is.
    only: bool,
    done: u32,
    streets: Layout,
}

/// The memory a build works in, for no more albums than [`most`].
struct Room<'a> {
    rows: &'a mut [u16],
    artists: &'a mut [u16],
    kinds: &'a mut [u16],
    places: &'a mut [u16],
    runs: &'a mut [u16],
    rest: &'a mut [u16],
}

fn room(words: &mut [u16], albums: usize) -> Option<Room<'_>> {
    let n = albums + 1;
    if words.len() < WORDS * n + MARK * MARKS + 256 {
        return None;
    }
    let (rows, words) = words.split_at_mut(n);
    let (artists, words) = words.split_at_mut(n);
    let (kinds, words) = words.split_at_mut(n);
    let (places, words) = words.split_at_mut(n);
    let (runs, rest) = words.split_at_mut(n);
    Some(Room {
        rows,
        artists,
        kinds,
        places,
        runs,
        rest,
    })
}

const NONE: u16 = u16::MAX;

/// The map on the card has no head: it is not whole.
fn forget(disk: &mut dyn Disk) -> bool {
    // Not a constant, which the image would hold.
    let none = [0; 512];
    disk.write(0, &none)
}

/// A table on the card read in order.
pub(crate) struct Reader {
    sector: u32,
    b: [u8; 512],
}

impl Reader {
    /// Not a constant, which the image would hold.
    pub(crate) fn new() -> Reader {
        Reader {
            sector: u32::MAX,
            b: [0; 512],
        }
    }

    pub(crate) fn get(&mut self, disk: &mut dyn Disk, sector: u32) -> Option<&[u8; 512]> {
        if self.sector != sector {
            self.sector = u32::MAX;
            if !disk.read(sector, &mut self.b) {
                return None;
            }
            self.sector = sector;
        }
        Some(&self.b)
    }
}

impl Build {
    pub fn new(plan: Plan, source: &dyn Source) -> Build {
        let head = Head {
            stamp: source.stamp(),
            songs: plan.songs as u32,
            ..Head::default()
        };
        Build::from(plan, head, Phase::Land)
    }

    /// Draws the villages again whose lists have changed.
    pub fn villages(plan: Plan, head: Head) -> Build {
        Build::from(plan, head, Phase::Village)
    }

    fn from(plan: Plan, head: Head, phase: Phase) -> Build {
        Build {
            plan,
            head,
            phase,
            i: 0,
            order: 0,
            from: 0,
            slot: 0,
            only: phase == Phase::Village,
            done: 0,
            streets: Layout::default(),
        }
    }

    /// How much of 256 is done, about.
    #[inline(always)]
    pub fn part(&self) -> i32 {
        let n = self.plan.songs as u32;
        let tiles = self.plan.tiles(0) * self.plan.tiles(0);
        let all = 2 * n
            + CITIES as u32 * 3 * n
            + 32 * tiles as u32
            + 48 * land::STEPS as u32
            + 256 * STREETS;
        ((self.done + self.streets.done() * STREETS / CITIES as u32).min(all) as u64 * 256
            / u64::from(all.max(1))) as i32
    }

    fn next(&mut self, phase: Phase) {
        (self.phase, self.i) = (phase, 0);
    }

    /// Whether [`Build::earth`] has the next step, which has its own code.
    pub fn on_land(&self) -> bool {
        matches!(self.phase, Phase::Land | Phase::Paint | Phase::Under)
    }

    /// Whether [`Build::lay`] has it, which has its own too.
    pub fn on_streets(&self) -> bool {
        self.phase == Phase::Streets
    }

    /// The next step, whichever it is: for who has all the code at once.
    pub fn go(&mut self, source: &mut dyn Source, disk: &mut dyn Disk, words: &mut [u16]) -> Step {
        if self.on_land() {
            self.earth(disk, words)
        } else if self.on_streets() {
            self.lay(disk, words)
        } else {
            self.step(source, disk, words)
        }
    }

    /// Goes on with the land for a few milliseconds: as [`Build::step`].
    pub fn earth(&mut self, disk: &mut dyn Disk, words: &mut [u16]) -> Step {
        let ok = match self.phase {
            // What the file held is no longer whole.
            Phase::Land if self.i == 0 && !forget(disk) => None,
            Phase::Land => land::step(&self.plan, disk, words, self.i).map(|()| {
                self.i += 1;
                self.done += 48;
                if self.i == land::STEPS {
                    self.next(Phase::Streets);
                }
            }),
            _ => self.paint(disk, words),
        };
        ok.map_or(Step::Failed, |()| Step::Working)
    }

    /// Goes on with the cities' streets, as [`Build::step`].
    pub fn lay(&mut self, disk: &mut dyn Disk, words: &mut [u16]) -> Step {
        match self.streets.step(&self.plan, disk, words) {
            None => return Step::Failed,
            Some(true) => self.next(Phase::Albums),
            Some(false) => {}
        }
        Step::Working
    }

    /// The land of the next tile, of the world's or of a village's.
    fn paint(&mut self, disk: &mut dyn Disk, words: &mut [u16]) -> Option<()> {
        if self.i == 0 {
            land::load(&self.plan, disk, words)?;
        }
        let i = self.i;
        self.i += 1;
        let (at, to) = if self.only {
            if self.i == VILLAGE {
                self.phase = Phase::Village;
            }
            (self.under(i), i)
        } else {
            if self.i.is_multiple_of(RUN) {
                self.phase = Phase::Tiles;
            }
            self.done += 16;
            (turn(i as u32), i % RUN)
        };
        let mut lots = [Lot::WATER; 256];
        let (cells, rest) = words.split_at_mut(TILES_AT);
        land::paint(&self.plan, cells, at, &mut lots);
        for (to, lot) in rest[256 * to..].iter_mut().zip(lots) {
            *to = lot.bits();
        }
        Some(())
    }

    /// Tile `i` of the village's.
    #[inline(always)]
    fn under(&self, i: usize) -> (i32, i32) {
        let (x, z) = self.plan.slot(self.slot);
        let side = SLOT / TILE;
        (x / TILE + i as i32 % side, z / TILE + i as i32 / side)
    }

    /// Goes on for a few milliseconds. `words` must be the same from step to
    /// step, and hold what they held.
    pub fn step(
        &mut self,
        source: &mut dyn Source,
        disk: &mut dyn Disk,
        words: &mut [u16],
    ) -> Step {
        if self.phase == Phase::Done {
            return Step::Done;
        }
        let ok = match self.phase {
            Phase::Tiles => self.tiles(source, disk, words),
            Phase::Village => self.village(source, disk, words),
            Phase::Land | Phase::Streets | Phase::Paint | Phase::Under => None,
            _ => {
                let albums = source.albums().min(most(words.len()));
                match room(words, albums) {
                    Some(room) => self.tables(source, disk, room, albums),
                    None => None,
                }
            }
        };
        match ok {
            None => Step::Failed,
            Some(()) if self.phase == Phase::Done => Step::Done,
            Some(()) => Step::Working,
        }
    }

    fn tables(
        &mut self,
        source: &mut dyn Source,
        disk: &mut dyn Disk,
        room: Room<'_>,
        albums: usize,
    ) -> Option<()> {
        let songs = source.songs();
        let plan = self.plan;
        let home = |source: &dyn Source, p: usize| {
            source
                .album_of(p)
                .map_or(albums, |a| usize::from(a).min(albums))
        };
        match self.phase {
            Phase::Albums => {
                let all = source.albums();
                if self.i == 0 {
                    // Songs without an album come last.
                    room.artists.fill(NONE);
                    room.kinds.fill(u16::from(crate::plan::UNKNOWN) << 8);
                    room.rows.fill(albums as u16);
                }
                let to = all.min(self.i + 48);
                for row in self.i..to {
                    let album = source.album(row)?;
                    let id = usize::from(album.id);
                    if id < albums {
                        room.rows[self.from] = id as u16;
                        room.artists[id] = album.artist;
                        room.kinds[id] = u16::from(album.family) << 8 | u16::from(album.letter);
                        self.from += 1;
                    }
                }
                self.i = to;
                if to == all {
                    self.from = 0;
                    self.next(Phase::Marks);
                }
            }
            Phase::Marks => {
                let table = &mut room.rest[..MARK * MARKS];
                if self.i == 0 {
                    table.fill(0);
                }
                let mut held = 0;
                let more = source.marks(self.i, &mut |ident, plays| {
                    // The region holds fewer marks than there are places.
                    let mut k = ident as usize % MARKS;
                    while held < MARKS && table[MARK * k + 2] != 0 {
                        (k, held) = ((k + 1) % MARKS, held + 1);
                    }
                    let mark = [ident as u16, (ident >> 16) as u16, plays.min(24) + 1];
                    table[MARK * k..][..MARK].copy_from_slice(&mark);
                    held = 0;
                });
                self.i += 1;
                if !more {
                    self.next(Phase::Looks);
                }
            }
            Phase::Looks => {
                let (table, waiting) = room.rest.split_at_mut(MARK * MARKS);
                let per = 512 / LOOK;
                let k = self.i / per;
                let b = wait(waiting, k);
                let to = songs.min(self.i + per);
                for p in self.i..to {
                    let song = source.song(p)?;
                    let mut k = song.ident as usize % MARKS;
                    let mark = loop {
                        let m = &table[MARK * k..][..MARK];
                        if m[2] == 0 {
                            break None;
                        }
                        if u32::from(m[0]) | u32::from(m[1]) << 16 == song.ident {
                            break Some(m[2] - 1);
                        }
                        k = (k + 1) % MARKS;
                    };
                    let family = (room.kinds[home(source, p)] >> 8) as u8;
                    // Its shape and shade come from the size of its file,
                    // which stays as it is under any name.
                    let seed = crate::hash(song.size) as u8 & 7;
                    let tall = floors(song.size, mark.unwrap_or(0));
                    let look = Lot::new(hue(family), tall, seed).alight(mark.is_some());
                    let at = LOOK / 2 * (p - self.i);
                    (b[at], b[at + 1]) = (look.bits(), song.day >> 5);
                }
                if to > self.i && !go(disk, waiting, plan.looks_at(), k, to == songs) {
                    return None;
                }
                self.done += 2 * (to - self.i) as u32;
                self.i = to;
                if to == songs {
                    self.next(Phase::Offsets);
                }
            }
            Phase::Months => {
                // Which months there are, and their songs.
                let months = &mut room.rest[..MONTHS];
                if self.i == 0 {
                    months.fill(0);
                }
                let per = 512 / LOOK;
                let mut b = [0; 512];
                for _ in 0..8 {
                    if self.i < songs {
                        if !disk.read(plan.looks_at() + (self.i / per) as u32, &mut b) {
                            return None;
                        }
                        for k in 0..per.min(songs - self.i) {
                            months[usize::from(half(&b, LOOK * k + 2)) % MONTHS] += 1;
                        }
                        self.i += per;
                    }
                }
                if self.i >= songs {
                    self.next(Phase::Offsets);
                }
            }
            Phase::Offsets => self.offsets(source, disk, room, home)?,
            Phase::Ranks => {
                let looks = 512 / LOOK;
                let (table, places) = room.rest.split_at_mut(TABLES);
                let (months, table) = table.split_at_mut(MONTHS);
                let (quarters, waiting) = table.split_at_mut(3 * QUARTERS);
                let most = places.len() / 3;
                let mut read = Reader::new();
                let from = self.i;
                let b = wait(waiting, from / 256);
                let to = songs.min(from + 256);
                for p in from..to {
                    let look = read.get(disk, plan.looks_at() + (p / looks) as u32)?;
                    let at = LOOK * (p % looks);
                    let (lot, month) = (Lot::from_bits(half(look, at)), half(look, at + 2));
                    let id = home(source, p);
                    let (rank, run) = if self.order == ADDED {
                        let q = usize::from(months[usize::from(month) % MONTHS]);
                        let q = &mut quarters[3 * q..][..3];
                        // Songs of an artist that came one after another.
                        if q[1] != room.artists[id] || q[2] == NONE {
                            (q[1], q[2]) = (room.artists[id], q[0]);
                        }
                        q[0] += 1;
                        (q[0] - 1, q[2])
                    } else {
                        room.places[id] += 1;
                        (room.places[id] - 1, room.runs[id])
                    };
                    b[p - from] = rank;
                    let k = usize::from(rank).wrapping_sub(self.from);
                    if k < most {
                        places[3 * k..][..3].copy_from_slice(&[p as u16, run, lot.bits()]);
                    }
                }
                // The first pass says where every song is.
                if self.from == 0
                    && to > from
                    && !go(
                        disk,
                        waiting,
                        plan.ranks_at(self.order),
                        from / 256,
                        to == songs,
                    )
                {
                    return None;
                }
                self.done += (to - from) as u32;
                self.i = to;
                if to == songs {
                    self.next(Phase::Places);
                }
            }
            Phase::Places => {
                let (table, places) = room.rest.split_at_mut(TABLES);
                let waiting = &mut table[MONTHS + 3 * QUARTERS..];
                // Whole sectors a pass.
                let most = places.len() / 3 / PLACES * PLACES;
                let n = most.min(songs - self.from);
                let to = n.min(self.i + GO * PLACES);
                let sectors = (to - self.i).div_ceil(PLACES);
                let at = plan.places_at(self.order) + ((self.from + self.i) / PLACES) as u32;
                // Each row says already where its building stands.
                let mut b = [0; 512];
                for (k, to) in waiting.chunks_exact_mut(256).enumerate().take(sectors) {
                    if !disk.read(at + k as u32, &mut b) {
                        return None;
                    }
                    for (to, w) in to.iter_mut().zip(b.chunks_exact(2)) {
                        *to = half(w, 0);
                    }
                }
                for (to, place) in waiting
                    .chunks_exact_mut(PLACE / 2)
                    .zip(places[3 * self.i..3 * to].chunks_exact(3))
                {
                    to[..2].copy_from_slice(&place[..2]);
                    to[2] = to[2] & OURS | place[2] & !OURS;
                }
                if !disk.put(at, &waiting[..256 * sectors]) {
                    return None;
                }
                self.done += 2 * (to - self.i) as u32;
                self.i = to;
                if self.i >= n {
                    self.from += n;
                    if self.from < songs {
                        // Another pass, for the places after these.
                        self.next(self.first_of(self.order));
                    } else {
                        self.next(Phase::Quarters);
                    }
                }
            }
            // The colours of a city's houses are its neighborhoods', which
            // the tiles then take from them.
            Phase::Quarters => {
                if self.middles(disk)? {
                    return Some(());
                }
                self.order += 1;
                self.from = 0;
                if self.order < CITIES {
                    self.next(self.first_of(self.order));
                } else {
                    self.next(Phase::Paint);
                }
            }
            _ => return None,
        }
        Some(())
    }

    const fn first_of(&self, order: usize) -> Phase {
        if order == ADDED {
            Phase::Months
        } else {
            Phase::Offsets
        }
    }

    /// Gives every album, or month, its first place in the order, and
    /// writes the neighborhoods.
    fn offsets(
        &mut self,
        source: &mut dyn Source,
        disk: &mut dyn Disk,
        room: Room<'_>,
        home: impl Fn(&dyn Source, usize) -> usize,
    ) -> Option<()> {
        let songs = source.songs();
        let mut quarters = Quarters {
            at: self.plan.quarters_at(self.order),
            b: [0; 512],
            n: 0,
            first: 0,
        };
        if self.order == ADDED {
            let (months, heads) = room.rest.split_at_mut(MONTHS);
            // The newest first; the oldest ones share the last.
            let (mut at, mut q) = (0, 0);
            for m in (0..MONTHS).rev() {
                let n = usize::from(months[m]);
                if n == 0 {
                    continue;
                }
                if q == 0 || q < QUARTERS {
                    heads[3 * q..][..3].copy_from_slice(&[at as u16, NONE, NONE]);
                    months[m] = q as u16;
                    q += 1;
                } else {
                    months[m] = QUARTERS as u16 - 1;
                }
                at += n;
                // One that shares is told apart no more.
                let ends = q < QUARTERS || at == songs;
                if ends && !quarters.push(disk, at, m as u16, (m % 16) as u8) {
                    return None;
                }
            }
        } else {
            room.places.fill(0);
            for p in 0..songs {
                room.places[home(source, p)] += 1;
            }
            let kinds = if self.order == GENRE {
                FAMILIES.len()
            } else {
                27
            };
            let shift = if self.order == GENRE { 8 } else { 0 };
            let (mut at, mut run) = (0, 0);
            for kind in 0..kinds {
                let mut last = None;
                for &id in room.rows.iter() {
                    let id = usize::from(id);
                    if usize::from(room.kinds[id] >> shift & 0xFF) != kind {
                        continue;
                    }
                    if last != Some(room.artists[id]) {
                        (last, run) = (Some(room.artists[id]), at);
                    }
                    room.runs[id] = run as u16;
                    let n = usize::from(room.places[id]);
                    room.places[id] = at as u16;
                    at += n;
                }
                let colour = if self.order == GENRE {
                    hue(kind as u8)
                } else {
                    (kind * 5 % 16) as u8
                };
                if !quarters.push(disk, at, kind as u16, colour) {
                    return None;
                }
            }
        }
        if !quarters.end(disk) {
            return None;
        }
        self.head.quarters[self.order] = quarters.n as u16;
        self.next(Phase::Ranks);
        Some(())
    }

    // The city's code comes to memory in parts, of which two use the readers
    // above: each part has its own copy of them.
    #[inline(never)]
    fn quarter(&self, disk: &mut dyn Disk, order: usize, i: usize) -> Option<Quarter> {
        Quarter::read(disk, &self.plan, order, i)
    }

    /// Finds the middles of a sector of neighborhoods, now that their songs
    /// have places; whether there are more.
    fn middles(&mut self, disk: &mut dyn Disk) -> Option<bool> {
        const SEEN: i32 = 8;
        let per = 512 / QUARTER;
        let count = usize::from(self.head.quarters[self.order]);
        let sector = self.plan.quarters_at(self.order) + (self.i / per) as u32;
        let mut b = [0; 512];
        if !disk.read(sector, &mut b) {
            return None;
        }
        let mut read = Reader::new();
        for i in self.i..count.min(self.i + per) {
            let mut q = self.quarter(disk, self.order, i)?;
            let n = i32::from(q.count);
            let mut of = [(0, 0); SEEN as usize];
            for (k, of) in (0..).zip(&mut of) {
                let rank = usize::from(q.first) + ((2 * k + 1) * n / (2 * SEEN)) as usize;
                let at = self.plan.places_at(self.order) + (rank / PLACES) as u32;
                *of = place(read.get(disk, at)?, rank).spot(&self.plan, self.order);
            }
            // Its streets and yards are as large as its houses.
            let across = crate::plan::root(2 * n as u32) as i32;
            // The one with most of the others near it: some neighborhoods are
            // in two parts, and between them is another.
            let alone = |s: &Spot| -> i32 {
                let far = |o: &Spot| {
                    let (a, b) = (
                        i32::from(s.0) - i32::from(o.0),
                        i32::from(s.1) - i32::from(o.1),
                    );
                    (a * a + b * b).min(across * across / 2)
                };
                of.iter().map(far).sum()
            };
            q.middle = of.into_iter().min_by_key(alone)?;
            q.across = across.min(255) as u8;
            q.pack(&mut b[QUARTER * (i % per)..][..QUARTER]);
        }
        self.i += per;
        disk.write(sector, &b).then_some(self.i < count)
    }

    /// What stands on the tiles just painted, and those made of them: the
    /// run goes to the card in one go.
    fn tiles(
        &mut self,
        source: &mut dyn Source,
        disk: &mut dyn Disk,
        words: &mut [u16],
    ) -> Option<()> {
        let (tiles, rest) = words[TILES_AT..].split_at_mut(256 * WAITING);
        let (listed, rest) = rest.split_at_mut(LISTS * ROOM);
        let first = self.i - RUN;
        let mut houses = Houses::new(rest);
        if first == 0 {
            houses.begin(self, disk)?;
            for slot in 0..LISTS {
                self.looks(source, disk, slot, &mut listed[slot * ROOM..][..ROOM]);
            }
        }
        for i in 0..RUN {
            let tile = &mut tiles[256 * i..][..256];
            let at = turn((first + i) as u32);
            houses.stand(self, disk, at, tile)?;
            self.landmarks(at, listed, tile);
            self.pass(disk, tiles, first + i)?;
        }
        self.done += 16 * RUN as u32;
        if self.i as u32 == self.plan.level_at(1) - self.plan.level_at(0) {
            self.end(disk)?;
        } else {
            self.phase = Phase::Paint;
        }
        Some(())
    }

    /// Tile `i` of the finest scale is whole: it becomes a quarter of one of
    /// the next, which may be whole then too. Those that wait go to the card
    /// when their room is full.
    fn pass(&self, disk: &mut dyn Disk, tiles: &mut [u16], mut i: usize) -> Option<()> {
        let mut at = 0;
        for (level, &wait) in WAIT.iter().enumerate() {
            let (these, next) = tiles[256 * at..].split_at_mut(256 * wait);
            if let Some(wider) = WAIT.get(level + 1) {
                let from = &these[256 * (i % wait)..][..256];
                quarter(from, &mut next[256 * (i / 4 % wider)..], i % 4, level == 0);
            }
            if (i + 1).is_multiple_of(wait) {
                let sector = self.plan.level_at(level) + (i + 1 - wait) as u32;
                if !disk.put(sector, these) {
                    return None;
                }
            }
            if i % 4 < 3 {
                break;
            }
            (at, i) = (at + wait, i / 4);
        }
        Some(())
    }

    /// The houses of a list, into the head how many and which.
    fn looks(&mut self, source: &mut dyn Source, disk: &mut dyn Disk, slot: usize, to: &mut [u16]) {
        let mut songs = [0; ROOM];
        let n = source.list(slot, &mut songs).min(ROOM);
        for (to, &song) in to.iter_mut().zip(&songs[..n]) {
            *to = look(disk, &self.plan, song.into())
                .unwrap_or(Lot::GROUND)
                .bits();
        }
        self.head.lists[slot] = list_stamp(&songs[..n]);
        self.head.towers[slot] = n as u8;
    }

    /// The villages and landmarks on a tile.
    fn landmarks(&self, (tx, tz): (i32, i32), listed: &[u16], tile: &mut [u16]) {
        for slot in 0..SLOTS {
            let (x, z) = self.plan.slot(slot);
            let (x, z) = (tx * TILE - x, tz * TILE - z);
            if !(0..SLOT).contains(&x) || !(0..SLOT).contains(&z) {
                continue;
            }
            let n = self.head.towers.get(slot).map_or(0, |&n| usize::from(n));
            // A list without songs has no village; the favourites' plot is
            // always there.
            if slot > 0 && slot < LISTS && n == 0 {
                continue;
            }
            for (i, lot) in tile.iter_mut().enumerate() {
                let at = (x + (i as i32 & 15), z + (i as i32 >> 4));
                let own = match slot {
                    LISTS.. => marks::lot(slot - LISTS, at),
                    _ => village(at, &listed[slot * ROOM..][..n]),
                };
                if let Some(own) = own {
                    *lot = own.bits();
                }
            }
        }
    }

    /// Draws the next slot's village if its list has changed.
    fn village(
        &mut self,
        source: &mut dyn Source,
        disk: &mut dyn Disk,
        words: &mut [u16],
    ) -> Option<()> {
        let (tiles, listed) = words[TILES_AT..].split_at_mut(256 * WAITING);
        if self.i == 0 {
            let mut songs = [0; ROOM];
            let n = source.list(self.slot, &mut songs).min(ROOM);
            if list_stamp(&songs[..n]) != self.head.lists[self.slot] {
                self.phase = Phase::Under;
                return Some(());
            }
        } else {
            // Until it is drawn at every scale it is not whole.
            self.head.lists[self.slot] = 0;
            if !self.head.write(disk) {
                return None;
            }
            self.looks(
                source,
                disk,
                self.slot,
                &mut listed[self.slot * ROOM..][..ROOM],
            );
            for i in 0..VILLAGE {
                let (tile, at) = (&mut tiles[256 * i..][..256], self.under(i));
                self.landmarks(at, listed, tile);
                if !disk.put(self.plan.tile(0, at.0, at.1)?, tile) {
                    return None;
                }
            }
            let (x0, z0) = self.plan.slot(self.slot);
            for level in 1..LEVELS {
                let over = |v: i32| (v / TILE) >> level..=((v + SLOT - 1) / TILE) >> level;
                for tz in over(z0) {
                    for tx in over(x0) {
                        self.widen(disk, tiles, level, tx, tz)?;
                    }
                }
            }
        }
        self.slot += 1;
        self.i = 0;
        if self.slot == LISTS {
            self.end(disk)?;
        }
        Some(())
    }

    /// Makes a tile of `level` again of the four under it.
    fn widen(
        &self,
        disk: &mut dyn Disk,
        room: &mut [u16],
        level: usize,
        tx: i32,
        tz: i32,
    ) -> Option<()> {
        let mut b = [0; 512];
        for k in 0..4 {
            let from = self
                .plan
                .tile(level - 1, 2 * tx + (k & 1), 2 * tz + (k >> 1))?;
            if !disk.read(from, &mut b) {
                return None;
            }
            for (to, w) in room.iter_mut().zip(b.chunks_exact(2)) {
                *to = half(w, 0);
            }
            let (from, to) = room.split_at_mut(256);
            quarter(from, to, k as usize, level == 1);
        }
        let to = self.plan.tile(level, tx, tz)?;
        disk.put(to, &room[256..512]).then_some(())
    }

    fn end(&mut self, disk: &mut dyn Disk) -> Option<()> {
        self.next(Phase::Done);
        self.head.write(disk).then_some(())
    }
}

/// The tiles of each scale that wait to go to the card in one go; of the
/// first, as many are made in a run.
const WAIT: [usize; LEVELS] = [RUN, 8, 8, 4, 1, 1];
const WAITING: usize = RUN + 8 + 8 + 4 + 1 + 1;
const RUN: usize = 32;
/// Where they are in the memory lent, after the land's cells.
const TILES_AT: usize = land::CELLS;
/// Tiles of a village.
const VILLAGE: usize = ((SLOT / TILE) * (SLOT / TILE)) as usize;

/// Tile `from`, half as large, as quarter `k` of tile `to`.
fn quarter(from: &[u16], to: &mut [u16], k: usize, first: bool) {
    let to = &mut to[(k >> 1) * 128 + (k & 1) * 8..];
    for (z, rows) in from[..256].chunks_exact(32).enumerate() {
        let (above, below) = rows.split_at(16);
        let pairs = above.chunks_exact(2).zip(below.chunks_exact(2));
        for (to, (a, b)) in to[16 * z..].iter_mut().zip(pairs) {
            let four = [a[0], a[1], b[0], b[1]];
            *to = shrink(four.map(Lot::from_bits), first).bits();
        }
    }
}

/// The cities' houses for the tiles: the songs of the places asked for last,
/// by sectors, and the neighborhoods' colours by their first places. The
/// curve stays in a tile for a while, so that a few sectors do.
struct Houses<'a> {
    heads: &'a mut [u16],
    colours: &'a mut [u16],
    held: &'a mut [u16],
}

impl Houses<'_> {
    const HELD: usize = 24;

    fn new(words: &mut [u16]) -> Houses<'_> {
        let (heads, rest) = words.split_at_mut(2 * Self::HELD);
        let (colours, rest) = rest.split_at_mut(CITIES * QUARTERS * 2);
        Houses {
            heads,
            colours,
            held: &mut rest[..256 * Self::HELD],
        }
    }

    fn begin(&mut self, build: &Build, disk: &mut dyn Disk) -> Option<()> {
        self.heads.fill(NONE);
        for order in 0..CITIES {
            for k in 0..usize::from(build.head.quarters[order]) {
                let q = build.quarter(disk, order, k)?;
                let to = &mut self.colours[2 * (order * QUARTERS + k)..][..2];
                to.copy_from_slice(&[q.first, q.hue.into()]);
            }
        }
        Some(())
    }

    /// Puts what a tile has of the cities on its land.
    fn stand(
        &mut self,
        build: &Build,
        disk: &mut dyn Disk,
        (tx, tz): (i32, i32),
        tile: &mut [u16],
    ) -> Option<()> {
        let plan = &build.plan;
        let over = |v: i32, t: i32| t * TILE < v + plan.city && t * TILE + TILE > v;
        // Most have nothing of a city.
        let Some(order) = (0..CITIES).find(|&order| {
            let (x, z) = plan.corner(order);
            over(x, tx) && over(z, tz)
        }) else {
            return Some(());
        };
        // The layout left there what stands on each lot.
        let mut b = [0; 512];
        if !disk.read(plan.tile(0, tx, tz)?, &mut b) {
            return None;
        }
        for (lot, w) in tile.iter_mut().zip(b.chunks_exact(2)) {
            match mark::read(half(w, 0)) {
                mark::Of::Nothing => {}
                mark::Of::Lot(own) => *lot = own.bits(),
                mark::Of::Song(rank) => {
                    let sector = plan.places_at(order) + (usize::from(rank) / PLACES) as u32;
                    let slot = self.place(disk, sector)?;
                    let row = PLACE / 2 * (usize::from(rank) % PLACES);
                    let look = Lot::from_bits(self.held[256 * slot + row + 2]);
                    // The last neighborhood that begins at or before it.
                    let n = usize::from(build.head.quarters[order]);
                    let of = &self.colours[2 * order * QUARTERS..][..2 * n];
                    let (mut lo, mut hi) = (0, n);
                    while hi - lo > 1 {
                        let mid = (lo + hi) / 2;
                        if of[2 * mid] <= rank {
                            lo = mid;
                        } else {
                            hi = mid;
                        }
                    }
                    *lot = look.with(of[2 * lo + 1].into(), look.floors()).bits();
                }
            }
        }
        Some(())
    }

    /// Where that sector of an order is held.
    fn place(&mut self, disk: &mut dyn Disk, sector: u32) -> Option<usize> {
        let key = [sector as u16, (sector >> 16) as u16];
        if let Some(slot) = (0..Self::HELD).find(|&s| self.heads[2 * s..][..2] == key) {
            return Some(slot);
        }
        // The one read first goes.
        self.heads.copy_within(..2 * (Self::HELD - 1), 2);
        self.held.copy_within(..256 * (Self::HELD - 1), 256);
        self.heads[..2].copy_from_slice(&key);
        let mut b = [0; 512];
        if !disk.read(sector, &mut b) {
            return None;
        }
        for (to, w) in self.held.iter_mut().zip(b.chunks_exact(2)) {
            *to = half(w, 0);
        }
        Some(0)
    }
}

/// A city's neighborhoods on their way to the card.
struct Quarters {
    at: u32,
    b: [u8; 512],
    n: usize,
    first: usize,
}

impl Quarters {
    /// Ends the neighborhood that goes up to place `to`, if it has a song.
    fn push(&mut self, disk: &mut dyn Disk, to: usize, name: u16, hue: u8) -> bool {
        if to == self.first {
            return true;
        }
        let q = Quarter {
            first: self.first as u16,
            count: (to - self.first) as u16,
            name,
            hue,
            ..Quarter::default()
        };
        let per = 512 / QUARTER;
        let k = self.n % per;
        q.pack(&mut self.b[QUARTER * k..][..QUARTER]);
        (self.n, self.first) = (self.n + 1, to);
        k + 1 < per || self.put(disk)
    }

    fn put(&mut self, disk: &mut dyn Disk) -> bool {
        let sector = (self.n - 1) / (512 / QUARTER);
        let ok = sector as u32 >= QUARTER_SECTORS || disk.write(self.at + sector as u32, &self.b);
        self.b.fill(0);
        ok
    }

    fn end(&mut self, disk: &mut dyn Disk) -> bool {
        self.n.is_multiple_of(512 / QUARTER) || self.put(disk)
    }
}

/// A song was played or liked: its look and its building in one city, at
/// every scale. Returns the lot, for what is in memory.
pub fn touch(
    disk: &mut dyn Disk,
    plan: &Plan,
    order: usize,
    song: usize,
    plays: bool,
) -> Option<(Spot, Lot)> {
    let mut b = [0; 512];
    let rank = rank(disk, plan, order, song)?;
    if !disk.read(
        plan.places_at(order) + (usize::from(rank) / PLACES) as u32,
        &mut b,
    ) {
        return None;
    }
    let spot = place(&b, rank.into()).spot(plan, order);
    if order == ARTIST {
        // Once, with one of the cities.
        let per = 512 / LOOK;
        let sector = plan.looks_at() + (song / per) as u32;
        if disk.read(sector, &mut b) {
            let at = LOOK * (song % per);
            let lot = raised(Lot::from_bits(half(&b, at)), plays);
            b[at..at + 2].copy_from_slice(&lot.bits().to_le_bytes());
            disk.write(sector, &b);
        }
    }
    let (mut x, mut z) = (i32::from(spot.0), i32::from(spot.1));
    let mut now = None;
    let mut lot = Lot::GROUND;
    for level in 0..LEVELS {
        let sector = plan.tile(level, x / TILE, z / TILE)?;
        if !disk.read(sector, &mut b) {
            return None;
        }
        let mut lots = tile(&b);
        let i = (z % TILE * TILE + x % TILE) as usize;
        if level == 0 {
            lot = raised(lots[i], plays);
            now = Some((spot, lot));
        }
        if lots[i] == lot {
            break;
        }
        lots[i] = lot;
        if !put_tile(disk, sector, &lots) {
            return None;
        }
        // The block it is in, of the next scale.
        let i = ((z % TILE) & !1) * TILE + ((x % TILE) & !1);
        let four = [i, i + 1, i + TILE, i + TILE + 1].map(|i| lots[i as usize]);
        lot = shrink(four, level == 0);
        (x, z) = (x >> 1, z >> 1);
    }
    now
}

fn raised(lot: Lot, plays: bool) -> Lot {
    lot.with(lot.hue(), lot.floors() + i32::from(plays))
        .alight(true)
}

#[cfg(test)]
pub(crate) mod tests {
    extern crate std;
    use super::*;
    use crate::maps::{LOTS, Maps};
    use crate::plan::{ADDED, Seed, tower};
    use crate::plate::{Eye, LOT};
    use std::vec;
    use std::vec::Vec;

    /// A card in memory.
    pub struct Mem(pub Vec<u8>, pub usize);

    impl Disk for Mem {
        fn read(&mut self, sector: u32, out: &mut [u8]) -> bool {
            let at = 512 * sector as usize;
            out.copy_from_slice(&self.0[at..at + out.len()]);
            self.1 += out.len() / 512;
            true
        }

        fn write(&mut self, sector: u32, data: &[u8; 512]) -> bool {
            let at = 512 * sector as usize;
            self.0[at..at + 512].copy_from_slice(data);
            true
        }
    }

    /// Songs in albums of 1 to 23, their artists out of order.
    pub struct Made {
        pub albums: Vec<Album>,
        pub of: Vec<u16>,
        pub lists: Vec<Vec<u16>>,
    }

    impl Made {
        pub fn new(songs: usize) -> Made {
            let mut of = Vec::new();
            while of.len() < songs {
                let id = of.last().map_or(0, |&a| a + 1);
                let n = 1 + (crate::hash(id.into()) % 23) as usize;
                of.extend(vec![id; n.min(songs - of.len())]);
            }
            // Every 50th song is on no album.
            let n = usize::from(of[songs - 1]) + 1;
            let albums = (0..n).map(|row| {
                let id = (row * 7 + 3) % n;
                Album {
                    id: if n % 7 == 0 { row } else { id } as u16,
                    artist: (row / 3) as u16,
                    family: (crate::hash(row as u32 / 3) % 18) as u8,
                    letter: (1 + row * 26 / n) as u8,
                }
            });
            Made {
                albums: albums.collect(),
                of,
                lists: vec![
                    (0..30).map(|i| (i * 13 % songs) as u16).collect(),
                    vec![1, 2],
                ],
            }
        }
    }

    impl Source for Made {
        fn songs(&self) -> usize {
            self.of.len()
        }
        fn albums(&self) -> usize {
            self.albums.len()
        }
        fn stamp(&self) -> u32 {
            7
        }
        fn song(&mut self, at: usize) -> Option<Song> {
            Some(Song {
                ident: at as u32 * 91,
                day: (40 << 9 | (at % 9 + 1) << 5 | 3) as u16,
                size: crate::hash(at as u32) >> 6,
            })
        }
        fn album_of(&self, at: usize) -> Option<u16> {
            (!at.is_multiple_of(50)).then(|| self.of[at])
        }
        fn album(&mut self, row: usize) -> Option<Album> {
            Some(self.albums[row])
        }
        fn marks(&mut self, part: usize, each: &mut dyn FnMut(u32, u16)) -> bool {
            for k in 0..40 {
                each((part * 40 + k) as u32 * 3 * 91, k as u16);
            }
            part < 5
        }
        fn list(&mut self, list: usize, out: &mut [u16]) -> usize {
            let Some(songs) = self.lists.get(list) else {
                return 0;
            };
            let n = songs.len().min(out.len());
            out[..n].copy_from_slice(&songs[..n]);
            n
        }
    }

    /// The bytes the firmware lends are fewer than twice these words.
    pub const LENT: usize = 30_700;

    fn asked(name: &str, or: u32) -> u32 {
        std::env::var(name).map_or(or, |n| n.parse().unwrap())
    }

    fn plan(songs: usize) -> Plan {
        let number = asked("CITY_SEED", 9);
        Plan::new(
            songs,
            Seed {
                number,
                ..Seed::default()
            },
        )
    }

    pub fn build(made: &mut Made) -> (Build, Mem) {
        let mut b = Build::new(plan(made.songs()), made);
        let mut disk = Mem(vec![0xEE; 512 * b.plan.sectors() as usize], 0);
        let mut words = vec![0x5A5A; LENT];
        let mut last = 0;
        loop {
            let step = b.go(made, &mut disk, &mut words);
            match step {
                Step::Working => {}
                Step::Done => break,
                Step::Failed => panic!("{b:?}"),
            }
            assert!(b.part() >= last && b.part() <= 256);
            last = b.part();
        }
        assert!(last > 200, "{last}");
        (b, disk)
    }

    /// Where the time goes:
    /// `CITY_SONGS=9000 CITY_SEED=3 cargo test --release phases -- --nocapture`.
    #[test]
    fn phases() {
        let songs = asked("CITY_SONGS", 600) as usize;
        let mut made = Made::new(songs);
        let plan = plan(songs);
        let mut b = Build::new(plan, &made);
        let mut disk = Mem(vec![0xEE; 512 * plan.sectors() as usize], 0);
        let mut words = vec![0; LENT];
        let mut of: Vec<(Phase, u32, usize, u128)> = Vec::new();
        while b.phase != Phase::Done {
            let (phase, reads, at) = (b.phase, disk.1, std::time::Instant::now());
            let step = b.go(&mut made, &mut disk, &mut words);
            assert!(step != Step::Failed, "{b:?}");
            // Paint and Tiles take turns.
            let i = of.iter().position(|l| l.0 == phase).unwrap_or(of.len());
            if i == of.len() {
                of.push((phase, 0, 0, 0));
            }
            let l = &mut of[i];
            (l.1, l.2, l.3) = (l.1 + 1, l.2 + disk.1 - reads, l.3 + at.elapsed().as_nanos());
        }
        let tiles: Vec<_> = (0..LEVELS).map(|l| plan.tiles(l)).collect();
        std::println!("{songs} songs, {tiles:?}, {} sectors", plan.sectors());
        for (phase, steps, reads, ns) in of {
            std::println!("{phase:?}: {steps} steps, {reads} reads, {} us", ns / 1000);
        }
    }

    #[test]
    fn a_build_puts_every_song_in_each_city_once() {
        for songs in [1, 70, 9_000, 36_000, 20_000] {
            let mut made = Made::new(songs);
            if songs == 20_000 {
                // More albums than there is room for.
                made.of = (0..songs).map(|p| (p / 3) as u16).collect();
                made.albums = (0..songs.div_ceil(3))
                    .map(|row| Album {
                        id: row as u16,
                        ..made.albums[row % made.albums.len()]
                    })
                    .collect();
            }
            let (b, mut disk) = build(&mut made);
            let plan = b.plan;
            assert_eq!(Head::read(&mut disk), Some(b.head));
            for order in 0..CITIES {
                let mut seen = vec![false; songs];
                let mut b = [0; 512];
                let mut run = 0;
                let mut runs = 0;
                let mut lots = std::collections::HashSet::new();
                for r in 0..songs {
                    if r % PLACES == 0 {
                        assert!(disk.read(plan.places_at(order) + (r / PLACES) as u32, &mut b));
                    }
                    let p = place(&b, r % PLACES);
                    assert!(!seen[usize::from(p.song)]);
                    seen[usize::from(p.song)] = true;
                    // On a lot of its own, which the tiles have too.
                    assert!(lots.insert(p.at));
                    if r % 7 == 0 || r + 1 == songs {
                        let (x, z) = p.spot(&plan, order);
                        let lot = lot_at(&mut disk, &plan, 0, (x.into(), z.into()));
                        assert_eq!((lot.floors(), lot.seed()), (p.lot.floors(), p.lot.seed()));
                    }
                    if r % 97 == 0 {
                        let back = rank(&mut disk, &plan, order, p.song.into());
                        assert_eq!(back.map(usize::from), Some(r));
                    }
                    assert!(p.run >= run && usize::from(p.run) <= r);
                    runs += usize::from(p.run != run);
                    run = p.run;
                }
                assert!(songs < 1_000 || runs > songs / 60, "{runs}");
                // The neighborhoods follow each other and have them all.
                let mut at = 0;
                for i in 0..b_quarters(&mut disk, order) {
                    let q = Quarter::read(&mut disk, &plan, order, i).unwrap();
                    assert_eq!(usize::from(q.first), at);
                    let (x, z) = q.middle;
                    let lot = lot_at(&mut disk, &plan, 0, (x.into(), z.into()));
                    assert!(lot.floors() > 0 && lot.hue() == usize::from(q.hue));
                    at += usize::from(q.count);
                }
                assert_eq!(at, songs);
            }
        }
    }

    fn b_quarters(disk: &mut Mem, order: usize) -> usize {
        Head::read(disk).unwrap().quarters[order].into()
    }

    fn lot_at(disk: &mut Mem, plan: &Plan, level: usize, (x, z): (i32, i32)) -> Lot {
        let mut b = [0; 512];
        let (x, z) = (x >> level, z >> level);
        assert!(disk.read(plan.tile(level, x / TILE, z / TILE).unwrap(), &mut b));
        tile(&b)[(z % TILE * TILE + x % TILE) as usize]
    }

    #[test]
    fn a_song_played_lights_up_at_every_scale() {
        let mut made = Made::new(700);
        let (b, mut disk) = build(&mut made);
        let was = look(&mut disk, &b.plan, 401).unwrap();
        for order in 0..CITIES {
            let (spot, lot) = touch(&mut disk, &b.plan, order, 401, true).unwrap();
            assert_eq!(lot.floors(), was.floors() + 1);
            for level in 0..LEVELS {
                let seen = lot_at(&mut disk, &b.plan, level, (spot.0.into(), spot.1.into()));
                assert!(seen != Lot::GROUND, "level {level}");
            }
        }
        assert_eq!(
            look(&mut disk, &b.plan, 401).unwrap().floors(),
            was.floors() + 1
        );
        assert_eq!(ADDED, 2);
    }

    #[test]
    fn only_a_list_that_changed_is_drawn_again() {
        let mut made = Made::new(700);
        let (b, mut disk) = build(&mut made);
        let before = disk.0.clone();
        made.lists[1].push(77);
        let mut again = Build::villages(b.plan, b.head);
        let mut words = vec![0; LENT];
        loop {
            let step = again.go(&mut made, &mut disk, &mut words);
            if step != Step::Working {
                break;
            }
        }
        let head = Head::read(&mut disk).unwrap();
        assert_eq!(head.towers[..3], [30, 3, 0]);
        let (x, z) = b.plan.slot(1);
        let (dx, dz) = tower(2);
        assert!(lot_at(&mut disk, &b.plan, 0, (x + dx, z + dz)).floors() > 0);
        let changed = before
            .chunks(512)
            .zip(disk.0.chunks(512))
            .filter(|(a, b)| a != b);
        let changed = changed.count();
        assert!((2..30).contains(&changed), "{changed} sectors");
    }

    #[test]
    fn the_windows_show_what_the_card_has() {
        let mut made = Made::new(9_000);
        let (b, mut disk) = build(&mut made);
        let plan = b.plan;
        let mut maps = Maps::default();
        let mut lots = vec![Lot::GROUND; LOTS];
        let mut buffer = vec![0; 512 * 12];
        disk.1 = 0;
        // Up from a street, over the world and down in another.
        for step in 0..400_i32 {
            let up = 4 + (200 - (step - 200).abs()) * 2;
            let eye = Eye {
                x: (40 + step / 2) * LOT,
                y: up * LOT,
                z: (30 + step / 3) * LOT,
                yaw: step * 40,
                horizon: 40,
            };
            maps.aim(&plan, &eye, &mut lots);
            // Before anything is read there is a place for every unit.
            let city = maps.city(&plan, &lots, 256);
            assert!(city.low.0 >= 0 && city.high.0 > city.low.0);
            assert!(maps.read(&mut disk, &plan, &mut lots, &mut buffer));
            if step % 10 > 0 {
                continue;
            }
            while !maps.whole() {
                assert!(maps.read(&mut disk, &plan, &mut lots, &mut buffer));
            }
            let city = maps.city(&plan, &lots, 256);
            for (g, grid) in city.grids.iter().enumerate() {
                for (i, &lot) in grid.lots.iter().enumerate().step_by(37) {
                    let x = i32::from(grid.from.0) + i as i32 % grid.span;
                    let z = i32::from(grid.from.1) + i as i32 / grid.span;
                    let level = maps.scale as usize + g;
                    let off = x < 0 || z < 0 || plan.tile(level, x / TILE, z / TILE).is_none();
                    let want = if off {
                        Lot::WATER
                    } else {
                        lot_at(&mut disk, &plan, level, (x << level, z << level))
                    };
                    assert_eq!(lot, want, "step {step}, grid {g}, {x} {z}");
                }
            }
        }
    }
}
