//! The library by its tags: every album by name, by artist and by genre,
//! and the artists and genres themselves.
//!
//! The build gives each track an album, a pair of names, and writes each
//! album's texts to the heap once. After the walk, [`Making`] sorts the
//! albums three ways into a region of the index file ([`Index::catalog`]),
//! a slice at a time, in the arena the play order takes later:
//!
//! - a header sector: magic, the albums, artists and genres;
//! - three tables of every album ([`By`]), a row of 8 bytes each: where
//!   its texts are on the heap, and its number, which its tracks carry in
//!   RAM;
//! - the artists and the genres, a row of 8 bytes each: an album whose
//!   texts name it, its first row in that table, and how many it has.
//!
//! Each table starts on a sector and no row straddles two. RAM keeps none
//! of it: a list reads the rows it shows.
//!
//! An album goes under its album artist, or its first track's artist, and
//! under its first track's genre. Tracks without an album tag are an album
//! without a name for each artist. What has no name sorts last.

use core::cmp::Ordering;

use crate::library::{Card, FNV32_PRIME, FNV32_SEED, Index, Item, NAME, Sort, UNITS, sort_key};

const MAGIC: u32 = u32::from_le_bytes(*b"NCT1");
const ROW: usize = 8;
const SECTOR: usize = 512;
/// Rows in a sector.
const ROWS: usize = SECTOR / ROW;
/// Words of the build's table per album: the pair's hash and where its
/// texts are.
pub(crate) const ALBUM_WORDS: usize = 6;
/// Words a sort key has at least and at most.
const KEY: (usize, usize) = (5, 64);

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

/// Bytes the region takes for `n` albums.
pub(crate) fn region(n: usize) -> u64 {
    SECTOR as u64 + 5 * table(n)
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
        };
        (ok && region(c.albums.into()) <= len).then_some(c)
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
    /// Reading album `i`'s names into its key.
    #[default]
    Load,
    Sort,
    /// Writing the rows from `i` on.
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
    order: usize,
    phase: Phase,
    i: usize,
    sort: Sort,
    /// Artists and genres written.
    groups: [u16; 2],
    /// Where the group being written starts.
    first: usize,
}

/// `text`'s sort key cut or filled to `out`, and a hash of all of it.
/// Nothing sorts after everything.
fn key(text: &[u8], out: &mut [u16]) -> u16 {
    if text.is_empty() {
        out.fill(u16::MAX);
        return u16::MAX;
    }
    let mut units = [0u16; UNITS];
    let units = sort_key(text, UNITS, &mut units);
    for (i, w) in out.iter_mut().enumerate() {
        *w = units.get(i).copied().unwrap_or(0);
    }
    let hash = units.iter().fold(FNV32_SEED, |h, &u| {
        (h ^ u32::from(u)).wrapping_mul(FNV32_PRIME)
    });
    (hash ^ hash >> 16) as u16
}

/// Puts row `i` into a staged sector; true once the sector is full.
fn stage(sector: &mut [u16], i: usize, text: u32, a: u16, b: u16) -> bool {
    let at = i % ROWS;
    if at == 0 {
        sector.fill(0);
    }
    sector[4 * at..4 * at + 4].copy_from_slice(&[text as u16, (text >> 16) as u16, a, b]);
    at + 1 == ROWS
}

/// Writes the staged sector that row `i` of a table at `at` is in.
fn put(file: &mut dyn Shelf, at: u64, i: usize, sector: &[u16]) -> bool {
    let mut b = [0u8; SECTOR];
    for (to, w) in b.chunks_exact_mut(2).zip(sector) {
        to.copy_from_slice(&w.to_le_bytes());
    }
    file.write(at + (i / ROWS * SECTOR) as u64, &b)
}

impl Making {
    /// Works for about `budget` albums read.
    #[inline(never)]
    pub fn step(&mut self, index: &mut Index, file: &mut dyn Shelf, budget: usize) -> Made {
        let Some((at, _)) = index.catalog() else {
            return Made::Failed;
        };
        let n = index.albums();
        let (index, spare) = index.with_spare();
        let Some((albums, rest)) = spare.split_at_mut_checked(ALBUM_WORDS * n) else {
            return Made::Failed;
        };
        let Some(room) = rest.len().checked_sub(2 * SECTOR / 2 + n) else {
            return Made::Failed;
        };
        let words = (room / n.max(1)).min(KEY.1);
        if words < KEY.0 {
            return Made::Failed;
        }
        let (rows, rest) = rest.split_at_mut(SECTOR / 2);
        let (groups, rest) = rest.split_at_mut(SECTOR / 2);
        let (order, keys) = rest.split_at_mut(n);
        // The name it is sorted by and its hash, then what breaks ties.
        let head = words / 2;
        let text = |i: usize| {
            let at = ALBUM_WORDS * i + 4;
            u32::from(albums[at]) | u32::from(albums[at + 1]) << 16
        };
        let tables = |k: usize| at + SECTOR as u64 + k as u64 * table(n);
        match self.phase {
            Phase::Load => {
                // What the card held there may be another index's catalog.
                if (self.order, self.i) == (0, 0) && !file.write(at, &[0; SECTOR]) {
                    return Made::Failed;
                }
                let (a, b) = [(NAMES, ARTIST), (ARTIST, NAMES), (GENRE, NAMES)][self.order];
                for i in self.i..n.min(self.i + budget) {
                    let mut buf = [0u8; NAME];
                    let item = Item::Album(text(i));
                    let k = &mut keys[i * words..(i + 1) * words];
                    k[head] = key(index.text(file, item, a, &mut buf), &mut k[..head]);
                    key(index.text(file, item, b, &mut buf), &mut k[head + 1..]);
                    order[i] = i as u16;
                }
                self.i += budget;
                if self.i >= n {
                    (self.phase, self.sort) = (Phase::Sort, Sort::new(n));
                }
            }
            Phase::Sort => {
                let keys = &*keys;
                let done = self.sort.run(order, 4 * budget, &mut |x, y| {
                    let of = |i: u16| &keys[usize::from(i) * words..][..words];
                    of(x).cmp(of(y)).then(x.cmp(&y))
                });
                if done {
                    (self.phase, self.i, self.first) = (Phase::Emit, 0, 0);
                }
            }
            Phase::Emit => {
                let name = |r: usize| &keys[usize::from(order[r]) * words..][..head + 1];
                let end = n.min(self.i + ROWS);
                for (r, &id) in (self.i..).zip(&order[self.i..end]) {
                    let id = usize::from(id);
                    let full = stage(rows, r, text(id), id as u16, 0);
                    if (full || r + 1 == n) && !put(file, tables(self.order), r, rows) {
                        return Made::Failed;
                    }
                    let last = r + 1 == n || name(r).cmp(name(r + 1)) != Ordering::Equal;
                    if self.order == 0 || !last {
                        continue;
                    }
                    let k = self.order - 1;
                    let g = usize::from(self.groups[k]);
                    let count = (r + 1 - self.first) as u16;
                    let full = stage(groups, g, text(id), self.first as u16, count);
                    if (full || r + 1 == n) && !put(file, tables(3 + k), g, groups) {
                        return Made::Failed;
                    }
                    self.groups[k] += 1;
                    self.first = r + 1;
                }
                self.i = end;
                if end == n {
                    self.order += 1;
                    (self.phase, self.i) = (Phase::Load, 0);
                }
            }
        }
        if self.order < By::ALL.len() {
            return Made::Working;
        }
        rows.fill(0);
        rows[0..2].copy_from_slice(&[MAGIC as u16, (MAGIC >> 16) as u16]);
        rows[2] = n as u16;
        rows[3..5].copy_from_slice(&self.groups);
        if put(file, at, 0, rows) {
            Made::Done
        } else {
            Made::Failed
        }
    }
}
