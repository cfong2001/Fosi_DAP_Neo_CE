//! The library by its tags: every album by name, by artist and by genre,
//! the artists and genres themselves, and every song by its title.
//!
//! The build gives each track an album, a pair of names, and writes each
//! album's texts to the heap once. After the walk, [`Making`] sorts them
//! into a region of the index file ([`Index::catalog`]), a slice at a time,
//! in the arena the play order takes later:
//!
//! - a header sector: magic, the albums, artists, genres and songs;
//! - three tables of every album ([`By`]), a row of 8 bytes each: where
//!   its texts are on the heap, and its number, which its tracks carry in
//!   RAM;
//! - the artists and the genres, a row of 8 bytes each: an album whose
//!   texts name it, its first row in that table, and how many it has;
//! - the songs, the library position of each, 2 bytes;
//! - each song's sort key, for the sort alone, 64 bytes.
//!
//! Each table starts on a sector and no row straddles two. RAM keeps none
//! of it: a list reads the rows it shows.
//!
//! An album goes under its album artist, or its first track's artist, and
//! under its first track's genre. Tracks without an album tag are an album
//! without a name for each artist. What has no name sorts last. A song
//! without a title goes by its file's name.
//!
//! **The sort.** A pass reads every name and keeps the lowest that fit in
//! the arena, in a heap with the highest on top, then writes them in order.
//! The next pass keeps the lowest above those. A few thousand songs take
//! one pass; a library too large for the arena takes more, not a worse
//! order. The first pass over the songs writes their keys to the file in
//! one run, and the others read it back in large reads, so a pass costs far
//! less than the names would. A key holds the start of its name and a hash of
//! it all. Names that start alike and differ in the hash are read again and
//! compared whole.

use core::cmp::Ordering;

use crate::library::{
    Card, FNV32_PRIME, FNV32_SEED, Index, Item, NAME, UNITS, bytes_mut, sift, sort_key,
};

const MAGIC: u32 = u32::from_le_bytes(*b"NCT2");
const ROW: usize = 8;
const SECTOR: usize = 512;
/// Rows in a sector.
const ROWS: usize = SECTOR / ROW;
/// Words of the build's table per album: the pair's hash and where its
/// texts are.
pub(crate) const ALBUM_WORDS: usize = 6;
/// Words of an album's key: the start of a name, a hash of all of it, the
/// start of what breaks ties, and the album's number.
const ALBUM_KEY: usize = 48;
/// Words of a song's: the start of its title, a hash of all of it (two) and
/// its library position. A sector of the file holds 8.
const SONG_KEY: usize = 32;
/// Songs whose keys go in one read of the file.
const RUN: usize = 64;
/// Words the sort needs, past the build's own: what it stages, and at least
/// 16 keys a pass. With less there is no catalog.
const LEAST: usize = SECTOR + ALBUM_KEY + RUN * SONG_KEY + 16 * (ALBUM_KEY + 1);

/// What the albums are sorted by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum By {
    Album,
    Artist,
    Genre,
}

impl By {
    pub const ALL: [By; 3] = [By::Album, By::Artist, By::Genre];
}

/// Strings of an album's texts ([`Item::Album`]).
pub const NAMES: usize = 0;
pub const ARTIST: usize = 1;
pub const GENRE: usize = 2;

/// The tables' place and sizes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Catalog {
    at: u64,
    pub albums: u16,
    pub artists: u16,
    pub genres: u16,
    pub songs: u16,
}

/// A row of an album table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Album {
    /// For [`Item::Album`].
    pub text: u32,
    /// What [`Index::album_of`] says of its tracks.
    pub id: u16,
}

/// An artist or a genre: a run of its table's rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Group {
    /// An album that names it, for [`Item::Album`].
    pub text: u32,
    pub first: u16,
    pub count: u16,
}

/// Bytes of a table of `n` albums, whole sectors.
fn table(n: usize) -> u64 {
    (ROW * n).next_multiple_of(SECTOR) as u64
}

/// Where the songs start in the region of `n` albums.
fn songs_at(n: usize) -> u64 {
    SECTOR as u64 + 5 * table(n)
}

/// Where the songs' keys start.
fn keys_at(n: usize, songs: usize) -> u64 {
    songs_at(n) + (2 * songs).next_multiple_of(SECTOR) as u64
}

/// Bytes the region takes for `n` albums and `songs` songs.
pub(crate) fn region(n: usize, songs: usize) -> u64 {
    keys_at(n, songs) + (2 * SONG_KEY * songs).next_multiple_of(SECTOR) as u64
}

fn half(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn word(b: &[u8], at: usize) -> u32 {
    u32::from(half(b, at)) | u32::from(half(b, at + 2)) << 16
}

impl Catalog {
    /// The index's, if it was made whole.
    pub fn open(index: &Index, card: &mut dyn Card) -> Option<Catalog> {
        let (at, len) = index.catalog()?;
        let mut b = [0u8; 12];
        let ok = card.read(at, &mut b) && word(&b, 0) == MAGIC;
        let c = Catalog {
            at,
            albums: half(&b, 4),
            artists: half(&b, 6),
            genres: half(&b, 8),
            songs: half(&b, 10),
        };
        (ok && region(c.albums.into(), c.songs.into()) <= len).then_some(c)
    }

    fn row(&self, card: &mut dyn Card, which: usize, i: usize) -> Option<[u8; ROW]> {
        let at = self.at + SECTOR as u64 + which as u64 * table(self.albums.into());
        let mut b = [0u8; ROW];
        card.read(at + (ROW * i) as u64, &mut b).then_some(b)
    }

    /// Row `i` of the albums sorted by `by`.
    pub fn album(&self, card: &mut dyn Card, by: By, i: usize) -> Option<Album> {
        if i >= self.albums.into() {
            return None;
        }
        let b = self.row(card, by as usize, i)?;
        Some(Album {
            text: word(&b, 0),
            id: half(&b, 4),
        })
    }

    /// The library position of song `i` by title.
    pub fn song(&self, card: &mut dyn Card, i: usize) -> Option<usize> {
        let at = self.at + songs_at(self.albums.into()) + 2 * i as u64;
        let mut b = [0u8; 2];
        (i < self.songs.into() && card.read(at, &mut b)).then(|| half(&b, 0).into())
    }

    /// Reads every song's library position into `out`, by title: how many
    /// there are, or `None` if the file failed. Whole sectors go in one
    /// read.
    pub fn songs(&self, card: &mut dyn Card, out: &mut [u16]) -> Option<usize> {
        let n = usize::from(self.songs);
        let at = self.at + songs_at(self.albums.into());
        let bytes = bytes_mut(out.get_mut(..n)?);
        let (whole, last) = bytes.split_at_mut(bytes.len() / SECTOR * SECTOR);
        let after = at + whole.len() as u64;
        let ok = (whole.is_empty() || card.read(at, whole))
            && (last.is_empty() || card.read(after, last));
        ok.then_some(n)
    }

    /// How many artists or genres there are.
    pub fn groups(&self, by: By) -> usize {
        match by {
            By::Album => 0,
            By::Artist => self.artists.into(),
            By::Genre => self.genres.into(),
        }
    }

    /// The artist or genre `i`, by name.
    pub fn group(&self, card: &mut dyn Card, by: By, i: usize) -> Option<Group> {
        if i >= self.groups(by) {
            return None;
        }
        let b = self.row(card, 2 + by as usize, i)?;
        Some(Group {
            text: word(&b, 0),
            first: half(&b, 4),
            count: half(&b, 6),
        })
    }
}

/// The index file while its catalog is made: any sector may be written.
pub trait Shelf: Card {
    fn write(&mut self, at: u64, sector: &[u8; SECTOR]) -> bool;
}

#[derive(Clone, Copy, Debug, Default)]
enum Phase {
    /// Reading name `i` and keeping it if it is one of the pass's.
    #[default]
    Load,
    Sort,
    /// Writing those kept from `i` on.
    Emit,
}

/// How far a slice got.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Made {
    Working,
    Done,
    /// There is no room, or the file failed: the index has no catalog.
    Failed,
}

/// Makes the catalog of a build that just ended, before the play order
/// takes the arena.
#[derive(Clone, Default)]
pub struct Making {
    /// The table being made: [`By::ALL`]'s, then the songs'.
    table: usize,
    phase: Phase,
    i: usize,
    /// Names the pass keeps, and the end of their heap as it is sorted.
    kept: usize,
    end: usize,
    /// Rows of the table written.
    row: usize,
    /// Artists and genres written.
    groups: [u16; 2],
    /// Where the group being written starts.
    first: usize,
}

/// `text`'s sort key cut or filled to `out`, and a hash of all of it.
/// Nothing sorts after everything.
fn key(text: &[u8], out: &mut [u16]) -> u32 {
    if text.is_empty() {
        out.fill(u16::MAX);
        return u32::MAX;
    }
    let mut units = [0u16; UNITS];
    let units = sort_key(text, UNITS, &mut units);
    for (i, w) in out.iter_mut().enumerate() {
        *w = units.get(i).copied().unwrap_or(0);
    }
    units.iter().fold(FNV32_SEED, |h, &u| {
        (h ^ u32::from(u)).wrapping_mul(FNV32_PRIME)
    })
}

/// Puts row `i` of a table at `at` into its staged sector, and writes the
/// sector once it is full or the row is the `last`. False if it cannot.
fn stage(
    file: &mut dyn Shelf,
    at: u64,
    sector: &mut [u16],
    (i, last): (usize, bool),
    row: &[u16],
) -> bool {
    let per = SECTOR / 2 / row.len();
    let k = i % per;
    if k == 0 {
        sector.fill(0);
    }
    sector[row.len() * k..][..row.len()].copy_from_slice(row);
    if k + 1 < per && !last {
        return true;
    }
    let mut b = [0u8; SECTOR];
    for (to, w) in b.chunks_exact_mut(2).zip(sector) {
        to.copy_from_slice(&w.to_le_bytes());
    }
    file.write(at + (i / per * SECTOR) as u64, &b)
}

impl Making {
    /// Works for about `budget` names read.
    #[inline(never)]
    pub fn step(&mut self, index: &mut Index, file: &mut dyn Shelf, budget: usize) -> Made {
        let Some((at, _)) = index.catalog() else {
            return Made::Failed;
        };
        // What the card held there may be another index's catalog.
        let new = (self.table, self.row, self.i, self.kept) == (0, 0, 0, 0);
        if new && !file.write(at, &[0; SECTOR]) {
            return Made::Failed;
        }
        let (albums, songs) = (index.albums(), index.tracks());
        let (index, spare) = index.with_spare();
        let Some((texts, rest)) = spare.split_at_mut_checked(ALBUM_WORDS * albums) else {
            return Made::Failed;
        };
        let text = |id: u16| {
            let at = ALBUM_WORDS * usize::from(id) + 4;
            [texts[at], texts[at + 1]]
        };
        let song = self.table == By::ALL.len();
        let (n, words, head) = if song {
            (songs, SONG_KEY, SONG_KEY - 3)
        } else {
            (albums, ALBUM_KEY, ALBUM_KEY / 2)
        };
        if rest.len() < LEAST {
            return Made::Failed;
        }
        // Two staged sectors, the key written last, then what is kept: the
        // heap, a word for each, and their keys.
        let (rows, rest) = rest.split_at_mut(SECTOR / 2);
        let (groups, rest) = rest.split_at_mut(SECTOR / 2);
        let (last, rest) = rest.split_at_mut(words);
        // Songs that take many passes: their keys go through the file, and
        // come back a run at a time.
        let through = song && rest.len() / (words + 1) < n;
        let (run, rest) = rest.split_at_mut(if through { RUN * words } else { 0 });
        let most = (rest.len() / (words + 1)).min(n);
        let (heap, keys) = rest.split_at_mut(most);
        let tables = |k: usize| at + SECTOR as u64 + k as u64 * table(albums);
        let stored = at + keys_at(albums, songs);
        let names = Names {
            index: &index,
            texts,
            table: self.table,
            head,
        };
        match self.phase {
            Phase::Load => {
                let again = through && self.row > 0;
                let to = n.min(self.i + if again { RUN } else { budget });
                if again {
                    let from = stored + (2 * words * self.i) as u64;
                    let run = &mut run[..(words * (to - self.i)).next_multiple_of(SECTOR / 2)];
                    if !file.read(from, bytes_mut(run)) {
                        return Made::Failed;
                    }
                }
                for i in self.i..to {
                    let mut k = [0u16; ALBUM_KEY];
                    let k = &mut k[..words];
                    if again {
                        k.copy_from_slice(&run[words * (i - self.i)..][..words]);
                    } else {
                        let hash = names.key(file, i, 0, &mut k[..head]);
                        k[head] = hash as u16;
                        if song {
                            k[head + 1] = (hash >> 16) as u16;
                        } else {
                            names.key(file, i, 1, &mut k[head + 1..words - 1]);
                        }
                        k[words - 1] = i as u16;
                    }
                    if through && !again && !stage(file, stored, groups, (i, i + 1 == n), k) {
                        return Made::Failed;
                    }
                    if self.row > 0 && names.order(file, k, last).is_le() {
                        continue;
                    }
                    self.keep(heap, keys, k, &mut |a, b| names.order(file, a, b));
                }
                self.i = to;
                if self.i >= n {
                    if self.kept == 0 && n > 0 {
                        // A name read in one pass did not read in another.
                        return Made::Failed;
                    }
                    (self.phase, self.i, self.end) = (Phase::Sort, 0, self.kept);
                }
            }
            Phase::Sort => {
                let keys = &*keys;
                for _ in 0..4 * budget {
                    if self.end < 2 {
                        self.phase = Phase::Emit;
                        break;
                    }
                    self.end -= 1;
                    heap.swap(0, self.end);
                    sift(heap, 0, self.end, &mut |x, y| {
                        names.order(file, of(keys, words, x), of(keys, words, y))
                    });
                }
            }
            Phase::Emit => {
                // No more rows than names, whatever a bad read made of them.
                self.kept = self.kept.min(self.i + n - self.row);
                let end = self.kept.min(self.i + ROWS);
                for &slot in &heap[self.i..end] {
                    let k = of(keys, words, slot);
                    let (r, id) = (self.row, k[words - 1]);
                    let place = (r, r + 1 == n);
                    // An artist or a genre ends where the name changes.
                    let next = !song && self.table > 0 && r > 0 && k[..=head] != last[..=head];
                    if next && !self.group(file, tables, groups, text(last[words - 1]), false) {
                        return Made::Failed;
                    }
                    let [low, high] = if song { [0; 2] } else { text(id) };
                    let wrote = if song {
                        stage(file, at + songs_at(albums), rows, place, &[id])
                    } else {
                        stage(file, tables(self.table), rows, place, &[low, high, id, 0])
                    };
                    self.row += 1;
                    let ends = self.row == n && !song && self.table > 0;
                    if !wrote || ends && !self.group(file, tables, groups, [low, high], true) {
                        return Made::Failed;
                    }
                    last.copy_from_slice(k);
                }
                self.i = end;
                if end == self.kept {
                    (self.phase, self.i, self.kept) = (Phase::Load, 0, 0);
                    if self.row >= n {
                        (self.table, self.row, self.first) = (self.table + 1, 0, 0);
                    }
                }
            }
        }
        if self.table <= By::ALL.len() {
            return Made::Working;
        }
        let [artists, genres] = self.groups;
        let magic = [MAGIC as u16, (MAGIC >> 16) as u16];
        let head = [
            magic[0],
            magic[1],
            albums as u16,
            artists,
            genres,
            songs as u16,
            0,
            0,
        ];
        if stage(file, at, rows, (0, true), &head) {
            Made::Done
        } else {
            Made::Failed
        }
    }

    /// Keeps `key` if it is one of the lowest there is room for.
    fn keep(
        &mut self,
        heap: &mut [u16],
        keys: &mut [u16],
        key: &[u16],
        order: &mut dyn FnMut(&[u16], &[u16]) -> Ordering,
    ) {
        let words = key.len();
        let full = self.kept == heap.len();
        if full && order(key, of(keys, words, heap[0])).is_ge() {
            return;
        }
        let slot = if full { heap[0] } else { self.kept as u16 };
        keys[usize::from(slot) * words..][..words].copy_from_slice(key);
        let keys = &*keys;
        if full {
            let n = heap.len();
            sift(heap, 0, n, &mut |x, y| {
                order(of(keys, words, x), of(keys, words, y))
            });
            return;
        }
        // Up from the end, past those lower.
        let mut i = self.kept;
        self.kept += 1;
        while i > 0 && order(of(keys, words, heap[(i - 1) / 2]), key).is_lt() {
            heap[i] = heap[(i - 1) / 2];
            i = (i - 1) / 2;
        }
        heap[i] = slot;
    }

    /// Ends the artist or genre whose rows the table has up to `row`.
    fn group(
        &mut self,
        file: &mut dyn Shelf,
        tables: impl Fn(usize) -> u64,
        sector: &mut [u16],
        [low, high]: [u16; 2],
        last: bool,
    ) -> bool {
        let k = self.table - 1;
        let place = (usize::from(self.groups[k]), last);
        let count = (self.row - self.first) as u16;
        let row = [low, high, self.first as u16, count];
        self.groups[k] += 1;
        self.first = self.row;
        stage(file, tables(3 + k), sector, place, &row)
    }
}

/// The names a table is sorted by: of the albums, two each, or the songs'.
struct Names<'a> {
    index: &'a Index<'a>,
    /// The build's words of each album.
    texts: &'a [u16],
    table: usize,
    /// Units of the first name in a key.
    head: usize,
}

impl Names<'_> {
    /// Writes the key of `i`'s first or second name; [`key`]'s hash.
    #[inline(never)]
    fn key(&self, file: &mut dyn Shelf, i: usize, which: usize, out: &mut [u16]) -> u32 {
        let mut buf = [0u8; NAME];
        if self.table == By::ALL.len() {
            let track = Item::Track(i);
            let title = match self.index.text(file, track, 1, &mut buf).len() {
                0 => self.index.text(file, track, 0, &mut buf),
                n => &buf[..n],
            };
            return key(title, out);
        }
        let at = ALBUM_WORDS * i + 4;
        let item = Item::Album(u32::from(self.texts[at]) | u32::from(self.texts[at + 1]) << 16);
        let string = [[NAMES, ARTIST], [ARTIST, NAMES], [GENRE, NAMES]][self.table][which];
        key(self.index.text(file, item, string, &mut buf), out)
    }

    /// The order of two keys: by the first name, then the second, then the
    /// number, each name whole if the keys do not tell.
    fn order(&self, file: &mut dyn Shelf, a: &[u16], b: &[u16]) -> Ordering {
        let last = a.len() - 1;
        // A song's hash takes all the words between its title and position.
        let hash = if self.table == By::ALL.len() { 2 } else { 1 };
        let mut from = 0;
        for (which, to) in [self.head, last].into_iter().enumerate() {
            let (x, y) = (&a[from..to], &b[from..to]);
            let o = x.cmp(y);
            if o.is_ne() {
                return o;
            }
            // Cut names may go on differently, unless their hashes agree; no
            // name at all does not.
            let same = which == 0 && a[to..to + hash] == b[to..to + hash];
            if !same && from < to && x[to - from - 1] != 0 && x[0] != u16::MAX && a[last] != b[last]
            {
                let o = self.whole(file, a[last], b[last], which);
                if o.is_ne() {
                    return o;
                }
            }
            from = (to + hash).min(last);
        }
        a[self.head..].cmp(&b[self.head..])
    }

    #[inline(never)]
    fn whole(&self, file: &mut dyn Shelf, a: u16, b: u16, which: usize) -> Ordering {
        let (mut x, mut y) = ([0u16; UNITS], [0u16; UNITS]);
        self.key(file, a.into(), which, &mut x);
        self.key(file, b.into(), which, &mut y);
        x.cmp(&y)
    }
}

/// The key in `slot`.
fn of(keys: &[u16], words: usize, slot: u16) -> &[u16] {
    &keys[usize::from(slot) * words..][..words]
}
