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
    QUARTER_SECTORS, QUARTERS, ROOM, SLOT, SLOTS, Stands, TILE, hue, village,
};
use crate::plate::{Lot, Spot, shrink};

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

const MAGIC: u32 = u32::from_le_bytes(*b"NCM1");
const SEED: u32 = 0x811C_9DC5;

const fn turn(h: u32, v: u32) -> u32 {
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
    b[8..].iter().fold(SEED, |h, &b| turn(h, b.into()))
}

/// What a list holds, in one number: never 0, which none has yet.
pub fn list_stamp(songs: &[u16]) -> u32 {
    songs.iter().fold(SEED, |h, &s| turn(h, s.into())) | 1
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
}

/// Places a sector holds.
pub const PLACES: usize = 512 / PLACE;

/// Place `i` of a sector of them.
pub fn place(b: &[u8; 512], i: usize) -> Place {
    let at = PLACE * (i % PLACES);
    Place {
        song: half(b, at),
        run: half(b, at + 2),
        lot: Lot::from_bits(half(b, at + 4)),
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
    ok.then(|| Lot::from_bits(half(&b, LOOK * (at % per))))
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

/// The floors of a song's building: one, up to five for the size of its
/// file, and one for each time it was played.
fn floors(size: u32, plays: u16) -> i32 {
    let big = (size >> 20).checked_ilog2().unwrap_or(0).min(5) as i32;
    1 + big + i32::from(plays.min(24))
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
/// The words of the smallest memory a build of `albums` runs in.
const fn least(albums: usize) -> usize {
    WORDS * (albums + 1) + MARK * MARKS
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    /// The land's cells, then its lots.
    Land,
    Paint,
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
    /// The cities on the land.
    Tiles,
    /// The land where the next village was, when it is drawn again.
    Under,
    Village,
    Levels,
    Done,
}

/// How a slice ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Working,
    Done,
    /// The card failed, or the library has more albums than there is room
    /// for.
    Failed,
}

#[derive(Clone, Copy, Debug)]
pub struct Build {
    pub plan: Plan,
    pub head: Head,
    phase: Phase,
    i: usize,
    order: usize,
    /// The first place this pass writes.
    from: usize,
    level: usize,
    /// The village being drawn, and whether it is all there is to do.
    slot: usize,
    only: bool,
    done: u32,
}

/// The memory a build works in: at least [`least`] words.
struct Room<'a> {
    rows: &'a mut [u16],
    artists: &'a mut [u16],
    kinds: &'a mut [u16],
    places: &'a mut [u16],
    runs: &'a mut [u16],
    rest: &'a mut [u16],
}

fn room(words: &mut [u16], albums: usize) -> Option<Room<'_>> {
    if words.len() < least(albums) {
        return None;
    }
    let n = albums + 1;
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
            level: 0,
            slot: 0,
            only: phase == Phase::Village,
            done: 0,
        }
    }

    /// How much of 256 is done, about.
    pub fn part(&self) -> i32 {
        let n = self.plan.songs as u32;
        let all = 2 * n + CITIES as u32 * 3 * n + 32 * self.plan.sectors();
        (self.done.min(all) as u64 * 256 / u64::from(all.max(1))) as i32
    }

    fn next(&mut self, phase: Phase) {
        (self.phase, self.i) = (phase, 0);
    }

    /// Whether [`Build::earth`] has the next step, which has its own code.
    pub fn on_land(&self) -> bool {
        matches!(self.phase, Phase::Land | Phase::Paint | Phase::Under)
    }

    /// Goes on with the land for a few milliseconds: as [`Build::step`].
    pub fn earth(&mut self, disk: &mut dyn Disk, words: &mut [u16]) -> Step {
        let ok = match self.phase {
            Phase::Land => land::step(&self.plan, disk, words, self.i).map(|()| {
                self.i += 1;
                if self.i == land::steps(&self.plan) {
                    self.next(Phase::Paint);
                }
            }),
            _ => self.paint(disk, words),
        };
        ok.map_or(Step::Failed, |()| Step::Working)
    }

    /// The next tile of land, of all or of a slot.
    fn paint(&mut self, disk: &mut dyn Disk, words: &mut [u16]) -> Option<()> {
        if self.i == 0 {
            land::load(&self.plan, disk, words)?;
        }
        let ((x, z), (w, h)) = if self.only {
            let (x, z) = self.plan.slot(self.slot);
            ((x / TILE, z / TILE), (SLOT / TILE, SLOT / TILE))
        } else {
            ((0, 0), self.plan.tiles(0))
        };
        let (tx, tz) = (x + self.i as i32 % w, z + self.i as i32 / w);
        let mut lots = [Lot::WATER; 256];
        land::paint(&self.plan, words, (tx, tz), &mut lots);
        if !put_tile(disk, self.plan.tile(0, tx, tz)?, &lots) {
            return None;
        }
        self.i += 1;
        if self.i as i32 == w * h {
            if self.only {
                // More than 0: this land is done.
                self.phase = Phase::Village;
            } else {
                self.next(Phase::Albums);
            }
        }
        self.done += 16;
        Some(())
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
            Phase::Tiles => self.tiles(disk, words),
            Phase::Village => self.village(source, disk),
            Phase::Land | Phase::Paint | Phase::Under => None,
            Phase::Levels => self.levels(disk),
            _ => match room(words, source.albums()) {
                Some(room) => self.tables(source, disk, room),
                None => None,
            },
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
    ) -> Option<()> {
        let (songs, albums) = (source.songs(), source.albums());
        let plan = self.plan;
        let home = |source: &dyn Source, p: usize| {
            source
                .album_of(p)
                .map_or(albums, |a| usize::from(a).min(albums))
        };
        match self.phase {
            Phase::Albums => {
                if self.i == 0 {
                    // What the file held is no longer whole.
                    let none = [0; 512];
                    if !disk.write(0, &none) {
                        return None;
                    }
                    // Songs without an album come last.
                    room.artists.fill(NONE);
                    room.kinds.fill(u16::from(crate::plan::UNKNOWN) << 8);
                    room.rows.fill(albums as u16);
                }
                let to = albums.min(self.i + 48);
                for row in self.i..to {
                    let album = source.album(row)?;
                    let id = usize::from(album.id).min(albums);
                    room.rows[row] = id as u16;
                    room.artists[id] = album.artist;
                    room.kinds[id] = u16::from(album.family) << 8 | u16::from(album.letter);
                }
                self.i = to;
                if to == albums {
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
                let table = &room.rest[..MARK * MARKS];
                let per = 512 / LOOK;
                let mut b = [0; 512];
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
                    let seed = crate::hash(song.size) as u8 & 63;
                    let tall = floors(song.size, mark.unwrap_or(0));
                    let look = Lot::new(hue(family), tall, seed).alight(mark.is_some());
                    let at = LOOK * (p - self.i);
                    b[at..at + 2].copy_from_slice(&look.bits().to_le_bytes());
                    b[at + 2..at + 4].copy_from_slice(&(song.day >> 5).to_le_bytes());
                }
                if to > self.i && !disk.write(plan.looks_at() + (self.i / per) as u32, &b) {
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
                let (table, places) = room.rest.split_at_mut(MONTHS + 3 * QUARTERS);
                let (months, quarters) = table.split_at_mut(MONTHS);
                let most = places.len() / 3;
                let mut read = Reader::new();
                let mut b = [0; 512];
                let from = self.i;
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
                    b[2 * (p - from)..][..2].copy_from_slice(&rank.to_le_bytes());
                    let k = usize::from(rank).wrapping_sub(self.from);
                    if k < most {
                        places[3 * k..][..3].copy_from_slice(&[p as u16, run, lot.bits()]);
                    }
                }
                // The first pass says where every song is.
                if self.from == 0
                    && to > from
                    && !disk.write(plan.ranks_at(self.order) + (from / 256) as u32, &b)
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
                let places = &room.rest[MONTHS + 3 * QUARTERS..];
                // Whole sectors a pass.
                let most = places.len() / 3 / PLACES * PLACES;
                let n = most.min(songs - self.from);
                for _ in 0..4 {
                    if self.i >= n {
                        break;
                    }
                    let mut b = [0; 512];
                    let to = n.min(self.i + PLACES);
                    for k in self.i..to {
                        let to = &mut b[PLACE * (k - self.i)..][..6];
                        for (to, w) in to.chunks_exact_mut(2).zip(&places[3 * k..][..3]) {
                            to.copy_from_slice(&w.to_le_bytes());
                        }
                    }
                    let at = plan.places_at(self.order) + ((self.from + self.i) / PLACES) as u32;
                    if !disk.write(at, &b) {
                        return None;
                    }
                    self.done += 2 * (to - self.i) as u32;
                    self.i = to;
                }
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
                self.middles(disk)?;
                self.order += 1;
                self.from = 0;
                if self.order < CITIES {
                    self.next(self.first_of(self.order));
                } else {
                    self.next(Phase::Tiles);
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

    /// Finds each neighborhood's middle, now that its songs have places.
    // The city's code comes to memory in parts, of which two use the readers
    // above: each part has its own copy of them.

    #[inline(never)]
    fn spot(&self, rank: i32) -> Spot {
        self.plan.spot(self.order, rank)
    }

    #[inline(never)]
    fn quarter(&self, disk: &mut dyn Disk, order: usize, i: usize) -> Option<Quarter> {
        Quarter::read(disk, &self.plan, order, i)
    }

    fn middles(&self, disk: &mut dyn Disk) -> Option<()> {
        let per = 512 / QUARTER;
        let mut b = [0; 512];
        for i in 0..usize::from(self.head.quarters[self.order]) {
            let mut q = self.quarter(disk, self.order, i)?;
            let n = i32::from(q.count);
            let spot = |k: i32| self.spot(i32::from(q.first) + (2 * k + 1) * n / 32);
            let (mut x, mut z) = (0, 0);
            for k in 0..16 {
                let (a, b) = spot(k);
                (x, z) = (x + i32::from(a), z + i32::from(b));
            }
            let near = |s: Spot| {
                let (a, b) = (i32::from(s.0) - x / 16, i32::from(s.1) - z / 16);
                a * a + b * b
            };
            q.middle = (0..16).map(spot).min_by_key(|&s| near(s))?;
            q.across = crate::plan::root(n as u32).min(255) as u8;
            let sector = self.plan.quarters_at(self.order) + (i / per) as u32;
            if !disk.read(sector, &mut b) {
                return None;
            }
            q.pack(&mut b[QUARTER * (i % per)..][..QUARTER]);
            if !disk.write(sector, &b) {
                return None;
            }
        }
        Some(())
    }

    /// The next tile of the world lot by lot. The places it asks for are in
    /// a few sectors, since the curve stays in a tile for a while.
    fn tiles(&mut self, disk: &mut dyn Disk, words: &mut [u16]) -> Option<()> {
        const HELD: usize = 12;
        let (heads, held) = words.split_at_mut(2 * HELD);
        // The neighborhoods' colours: their first places, by city.
        let (colours, held) = held.split_at_mut(CITIES * QUARTERS * 2);
        if self.i == 0 {
            heads.fill(NONE);
            for order in 0..CITIES {
                for k in 0..usize::from(self.head.quarters[order]) {
                    let q = self.quarter(disk, order, k)?;
                    let to = &mut colours[2 * (order * QUARTERS + k)..][..2];
                    to.copy_from_slice(&[q.first, q.hue.into()]);
                }
            }
        }
        let (w, h) = self.plan.tiles(0);
        let (tx, tz) = (self.i as i32 % w, self.i as i32 / w);
        let mut b = [0; 512];
        let to = self.plan.tile(0, tx, tz)?;
        // Most have nothing of a city.
        let any = (0..CITIES).any(|order| {
            let (x, z) = self.plan.corner(order);
            let over = |v: i32, t: i32| t * TILE < v + self.plan.city && t * TILE + TILE > v;
            over(x, tx) && over(z, tz)
        });
        if any && !disk.read(to, &mut b) {
            return None;
        }
        let mut lots = tile(&b);
        for (i, lot) in lots.iter_mut().enumerate().filter(|_| any) {
            let (x, z) = (tx * TILE + (i as i32 & 15), tz * TILE + (i as i32 >> 4));
            *lot = match self.plan.at(x, z) {
                None => *lot,
                Some(Stands::Lot(lot)) => lot,
                Some(Stands::Song(order, rank)) => {
                    let sector = self.plan.places_at(order) + rank as u32 / PLACES as u32;
                    let key = [sector as u16, (sector >> 16) as u16];
                    let slot = (0..HELD).find(|&s| heads[2 * s..][..2] == key);
                    let slot = match slot {
                        Some(s) => s,
                        None => {
                            // The one read first goes.
                            heads.copy_within(..2 * (HELD - 1), 2);
                            held.copy_within(..256 * (HELD - 1), 256);
                            heads[..2].copy_from_slice(&key);
                            let mut b = [0; 512];
                            if !disk.read(sector, &mut b) {
                                return None;
                            }
                            for (to, w) in held.iter_mut().zip(b.chunks_exact(2)) {
                                *to = half(w, 0);
                            }
                            0
                        }
                    };
                    let look = held[256 * slot + PLACE / 2 * (rank as usize % PLACES) + 2];
                    let look = Lot::from_bits(look);
                    // The last neighborhood that begins at or before it.
                    let n = usize::from(self.head.quarters[order]);
                    let of = &colours[2 * order * QUARTERS..][..2 * n];
                    let (mut lo, mut hi) = (0, n);
                    while hi - lo > 1 {
                        let mid = (lo + hi) / 2;
                        if i32::from(of[2 * mid]) <= rank {
                            lo = mid;
                        } else {
                            hi = mid;
                        }
                    }
                    look.with(of[2 * lo + 1].into(), look.floors())
                }
            };
        }
        if any && !put_tile(disk, to, &lots) {
            return None;
        }
        self.done += 16;
        self.i += 1;
        if self.i as i32 == w * h {
            self.next(Phase::Village);
        }
        Some(())
    }

    /// Draws the next slot's village if its list has changed.
    fn village(&mut self, source: &mut dyn Source, disk: &mut dyn Disk) -> Option<()> {
        let slot = self.slot;
        let mut looks = [Lot::GROUND; ROOM];
        let mut n = 0;
        // Its own land was laid out anew first.
        let mut draw = !self.only || self.i > 0;
        if slot < LISTS {
            let mut songs = [0; ROOM];
            n = source.list(slot, &mut songs).min(ROOM);
            let stamp = list_stamp(&songs[..n]);
            draw |= stamp != self.head.lists[slot];
            if draw {
                for (to, &song) in looks.iter_mut().zip(&songs[..n]) {
                    *to = look(disk, &self.plan, song.into()).unwrap_or(Lot::GROUND);
                }
                if self.only && self.i == 0 {
                    self.phase = Phase::Under;
                    return Some(());
                }
                if self.only {
                    // Until it is drawn at every scale it is not whole.
                    self.head.lists[slot] = 0;
                    if !self.head.write(disk) {
                        return None;
                    }
                }
                (self.head.lists[slot], self.head.towers[slot]) = (stamp, n as u8);
            }
        }
        if draw {
            let (x0, z0) = self.plan.slot(slot);
            // A list without songs has no village; the favourites' plot is
            // always there.
            let shown = slot == 0 || n > 0;
            for k in 0..(SLOT / TILE) * (SLOT / TILE) {
                let (tx, tz) = (k % (SLOT / TILE), k / (SLOT / TILE));
                let to = self.plan.tile(0, x0 / TILE + tx, z0 / TILE + tz)?;
                let mut b = [0; 512];
                if !disk.read(to, &mut b) {
                    return None;
                }
                let mut lots = tile(&b);
                for (i, lot) in lots.iter_mut().enumerate() {
                    let at = (tx * TILE + (i as i32 & 15), tz * TILE + (i as i32 >> 4));
                    let own = match slot {
                        LISTS.. => marks::lot(slot - LISTS, at),
                        _ if shown => village(at, &looks[..n]),
                        _ => None,
                    };
                    *lot = own.unwrap_or(*lot);
                }
                if !put_tile(disk, to, &lots) {
                    return None;
                }
            }
            if self.only {
                for level in 1..LEVELS {
                    let shift = level as i32;
                    let over = |v: i32| v / TILE >> shift..=(v + SLOT - 1) / TILE >> shift;
                    for tz in over(z0) {
                        for tx in over(x0) {
                            self.widen(disk, level, tx, tz)?;
                        }
                    }
                }
            }
        }
        self.slot += 1;
        self.i = 0;
        if self.slot == SLOTS {
            if self.only {
                self.end(disk)?;
            } else {
                self.level = 1;
                self.next(Phase::Levels);
            }
        }
        Some(())
    }

    fn end(&mut self, disk: &mut dyn Disk) -> Option<()> {
        self.next(Phase::Done);
        self.head.write(disk).then_some(())
    }

    /// Makes a tile of `level` of the four under it.
    fn widen(&self, disk: &mut dyn Disk, level: usize, tx: i32, tz: i32) -> Option<()> {
        let to = self.plan.tile(level, tx, tz)?;
        let mut lots = [Lot::WATER; 256];
        let mut b = [0; 512];
        for (dz, dx) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
            let Some(from) = self.plan.tile(level - 1, 2 * tx + dx, 2 * tz + dz) else {
                continue;
            };
            if !disk.read(from, &mut b) {
                return None;
            }
            let fine = tile(&b);
            let mut small = [Lot::WATER; 64];
            shrink(&fine, TILE, level == 1, &mut small);
            for (z, row) in small.chunks_exact(8).enumerate() {
                let at = (dz * 8) as usize * 16 + 16 * z + (dx * 8) as usize;
                lots[at..at + 8].copy_from_slice(row);
            }
        }
        put_tile(disk, to, &lots).then_some(())
    }

    fn levels(&mut self, disk: &mut dyn Disk) -> Option<()> {
        let (w, h) = self.plan.tiles(self.level);
        self.widen(disk, self.level, self.i as i32 % w, self.i as i32 / w)?;
        self.done += 16;
        self.i += 1;
        if self.i as i32 == w * h {
            self.level += 1;
            self.i = 0;
            if self.level == LEVELS {
                self.end(disk)?;
            }
        }
        Some(())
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
    let spot = plan.spot(order, rank.into());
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
        let i = (z % TILE & !1) * TILE + (x % TILE & !1);
        let four = [i, i + 1, i + TILE, i + TILE + 1].map(|i| lots[i as usize]);
        let mut one = [lot];
        shrink(&four, 2, level == 0, &mut one);
        [lot] = one;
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
            (at % 50 != 0).then(|| self.of[at])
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

    pub fn build(made: &mut Made) -> (Build, Mem) {
        let seed = std::env::var("CITY_SEED").map_or(9, |n| n.parse().unwrap());
        let mut b = Build::new(
            Plan::new(
                made.songs(),
                Seed {
                    number: seed,
                    ..Seed::default()
                },
            ),
            made,
        );
        let mut disk = Mem(vec![0xEE; 512 * b.plan.sectors() as usize], 0);
        let mut words = vec![0x5A5A; LENT];
        let mut last = 0;
        loop {
            let step = if b.on_land() {
                b.earth(&mut disk, &mut words)
            } else {
                b.step(made, &mut disk, &mut words)
            };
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

    #[test]
    fn a_build_puts_every_song_in_each_city_once() {
        for songs in [1, 70, 9_000, 36_000] {
            let mut made = Made::new(songs);
            let (b, mut disk) = build(&mut made);
            let plan = b.plan;
            assert_eq!(Head::read(&mut disk), Some(b.head));
            for order in 0..CITIES {
                let mut seen = vec![false; songs];
                let mut b = [0; 512];
                let mut run = 0;
                let mut runs = 0;
                for r in 0..songs {
                    if r % PLACES == 0 {
                        assert!(disk.read(plan.places_at(order) + (r / PLACES) as u32, &mut b));
                    }
                    let p = place(&b, r % PLACES);
                    assert!(!seen[usize::from(p.song)]);
                    seen[usize::from(p.song)] = true;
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
                    assert!(
                        matches!(plan.at(x.into(), z.into()), Some(Stands::Song(o, r))
                        if o == order && r >= at as i32 && r < at as i32 + i32::from(q.count))
                    );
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
            let step = if again.on_land() {
                again.earth(&mut disk, &mut words)
            } else {
                again.step(&mut made, &mut disk, &mut words)
            };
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
