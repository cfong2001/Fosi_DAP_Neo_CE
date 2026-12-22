//! What the listener made of each track: a favourite or not, and how often
//! it was played. And the three lists drawn from that and from the index:
//! Favourites, Recently added and Most played.
//!
//! The marks live in a region of the index file of their own
//! ([`Index::marks`]), rewritten in place a sector at a time.
//! A build writes a new index file, so it copies the region from the old
//! one first ([`carry`]).
//!
//! A track is known by its path ([`path_ident`]), as in a playlist, so a
//! mark outlives a rebuild, new tags and a card copied to another.
//! [`SECTORS`] sectors hold [`SLOTS`] records each; a track's record is in
//! the sector its identity picks, so a change reads and writes one. A full
//! sector gives up the record least worth keeping: never a favourite, and
//! of the rest the one played least, then the one touched longest ago.

use crate::library::{Card, FNV32_PRIME, FNV32_SEED, Index, STAMP_BYTES};

pub const SECTORS: usize = 64;
/// Records a sector holds after its two-word header.
pub const SLOTS: usize = 42;
/// The region's bytes in the index file.
pub const REGION: u64 = SECTORS as u64 * 512;
const MAGIC: u32 = u32::from_le_bytes(*b"NMK1");
/// A record: identity, plays, flags and age (`stamp`).
const RECORD: usize = 12;
const HEAD: usize = 8;
const FAVOURITE: u16 = 1;

/// Tracks a list holds at most. Recently added and Most played stop at
/// [`TOP`].
pub const LIST: usize = 512;
pub const TOP: usize = 100;
/// Bytes of the identity table read at once: whole records, whole sectors.
const CHUNK: usize = 1536;
/// Words of scratch [`collect`] wants: an identity and two ranks a track.
pub const SCRATCH: usize = 4 * LIST;

/// One of the lists that fill themselves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Auto {
    /// The favourites, in library order.
    Favourites,
    /// The [`TOP`] tracks copied to the card last, newest day first, those
    /// of one day in library order.
    Recent,
    /// The [`TOP`] tracks played most.
    Most,
}

/// What is kept of one track.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mark {
    pub favourite: bool,
    pub plays: u16,
}

/// The identity of the track at `path` (absolute, as [`Index::path`]
/// writes it): what the build works out folder by folder.
pub fn path_ident(path: &str) -> u32 {
    path.bytes().fold(FNV32_SEED, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(FNV32_PRIME)
    })
}

/// The sector of the region a track's record is in.
pub fn sector_of(ident: u32) -> usize {
    (ident ^ ident >> 16) as usize % SECTORS
}

fn word(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn half(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn sum(b: &[u8; 512]) -> u32 {
    b[HEAD..].iter().fold(FNV32_SEED, |h, &b| {
        (h ^ u32::from(b)).wrapping_mul(FNV32_PRIME)
    })
}

/// The sector holds records this module wrote: anything else, a region
/// never written or a torn write, counts as empty.
fn sound(b: &[u8; 512]) -> bool {
    word(b, 0) == MAGIC && word(b, 4) == sum(b)
}

fn seal(b: &mut [u8; 512]) {
    b[0..4].copy_from_slice(&MAGIC.to_le_bytes());
    let sum = sum(b);
    b[4..8].copy_from_slice(&sum.to_le_bytes());
}

/// Record `i`: its identity, flags, plays and age. All zero for a free one.
fn record(b: &[u8; 512], i: usize) -> (u32, u16, u16, u32) {
    let at = HEAD + RECORD * i;
    (
        word(b, at),
        half(b, at + 4),
        half(b, at + 6),
        word(b, at + 8),
    )
}

fn free(r: (u32, u16, u16, u32)) -> bool {
    r.1 & FAVOURITE == 0 && r.2 == 0
}

/// What a sector of the region says of `ident`.
pub fn find(sector: &[u8; 512], ident: u32) -> Mark {
    if !sound(sector) {
        return Mark::default();
    }
    (0..SLOTS)
        .map(|i| record(sector, i))
        .find(|r| r.0 == ident && !free(*r))
        .map_or(Mark::default(), |r| Mark {
            favourite: r.1 & FAVOURITE != 0,
            plays: r.2,
        })
}

/// Writes `mark` for `ident` into its sector. False if there is no room:
/// the sector is all favourites and this is not one of them, which takes
/// more than [`LIST`] of them.
pub fn set(sector: &mut [u8; 512], ident: u32, mark: Mark) -> bool {
    if !sound(sector) {
        sector.fill(0);
    }
    let own = (0..SLOTS).find(|&i| {
        let r = record(sector, i);
        r.0 == ident && !free(r)
    });
    let stamp = 1 + (0..SLOTS).map(|i| record(sector, i).3).max().unwrap_or(0);
    let slot = own.or_else(|| {
        (0..SLOTS)
            .filter(|&i| {
                let r = record(sector, i);
                r.1 & FAVOURITE == 0
            })
            .min_by_key(|&i| {
                let r = record(sector, i);
                (!free(r), r.2, r.3)
            })
            // Nothing is worth less than a record with nothing in it.
            .filter(|_| mark != Mark::default())
    });
    let Some(i) = slot else {
        seal(sector);
        return mark == Mark::default();
    };
    let at = HEAD + RECORD * i;
    let words = [
        ident,
        u32::from(u16::from(mark.favourite) * FAVOURITE) | u32::from(mark.plays) << 16,
        stamp,
    ];
    for (k, w) in words.into_iter().enumerate() {
        sector[at + 4 * k..at + 4 * k + 4].copy_from_slice(&w.to_le_bytes());
    }
    if mark == Mark::default() {
        sector[at..at + RECORD].fill(0);
    }
    seal(sector);
    true
}

/// Tells when a track counts as played: once half of it or four minutes
/// were heard, and again when it starts over.
#[derive(Clone, Copy, Debug, Default)]
pub struct Heard {
    track: Option<usize>,
    counted: bool,
}

impl Heard {
    /// Follows the track playing: true once a play of it counts.
    pub fn follow(&mut self, track: usize, elapsed_ms: u32, duration_ms: u32) -> bool {
        let due = (duration_ms / 2).min(240_000);
        if self.track != Some(track) || elapsed_ms < due / 4 {
            (self.track, self.counted) = (Some(track), false);
        }
        let enough = due > 0 && elapsed_ms >= due;
        let counts = enough && !self.counted;
        self.counted |= enough;
        counts
    }
}

/// A sector as a new region starts with it: the old one's, or empty.
pub fn carry(sector: &mut [u8; 512]) {
    if !sound(sector) {
        sector.fill(0);
        seal(sector);
    }
}

/// How many favourites the region at `at` holds.
pub fn favourites(card: &mut dyn Card, at: u64) -> u16 {
    let mut n = 0;
    let mut b = [0u8; 512];
    for s in 0..SECTORS {
        if card.read(at + 512 * s as u64, &mut b) && sound(&b) {
            n += (0..SLOTS)
                .filter(|&i| record(&b, i).1 & FAVOURITE != 0)
                .count() as u16;
        }
    }
    n
}

/// Library positions kept in the order of their `rank`, highest first,
/// and of their coming among equals; the last falls off a full list.
struct Ranked<'a> {
    at: &'a mut [u16],
    rank: &'a mut [u16],
    n: usize,
}

impl Ranked<'_> {
    fn put(&mut self, at: u16, rank: u16) {
        let cap = self.at.len().min(self.rank.len());
        if self.n == cap && (cap == 0 || self.rank[cap - 1] >= rank) {
            return;
        }
        let i = self.rank[..self.n].partition_point(|&r| r >= rank);
        self.n = (self.n + 1).min(cap);
        self.at.copy_within(i..self.n - 1, i + 1);
        self.rank.copy_within(i..self.n - 1, i + 1);
        (self.at[i], self.rank[i]) = (at, rank);
    }
}

/// Fills `out` with `list`'s library positions, in its order: how many.
/// `region` is where the marks start in the index file. Reads the region
/// and the index's identity table once each, in order. `scratch` is
/// [`SCRATCH`] words; with fewer the list is that much shorter.
#[inline(never)]
pub fn collect(
    index: &Index,
    card: &mut dyn Card,
    region: Option<u64>,
    list: Auto,
    scratch: &mut [u16],
    out: &mut [u16],
) -> usize {
    let cap = match list {
        Auto::Favourites => out.len(),
        _ => out.len().min(TOP),
    };
    let mut chunk = [0u8; CHUNK];
    if list == Auto::Recent {
        let cap = cap.min(scratch.len());
        let mut top = Ranked {
            at: &mut out[..cap],
            rank: &mut scratch[..cap],
            n: 0,
        };
        scan(index, card, &mut chunk, &mut |p, _, day| top.put(p, day));
        return top.n;
    }
    let Some(region) = region else {
        return 0;
    };
    // The identities wanted, two words each, and what ranks them.
    let cap = cap.min(scratch.len() / 4);
    let (idents, rest) = scratch.split_at_mut(2 * cap);
    let (ranks, last) = rest.split_at_mut(cap);
    let mut n = 0;
    let block: &mut [u8; 512] = match chunk.first_chunk_mut() {
        Some(b) => b,
        None => return 0,
    };
    for s in 0..SECTORS {
        if !card.read(region + 512 * s as u64, block) || !sound(block) {
            continue;
        }
        for i in 0..SLOTS {
            let r = record(block, i);
            let rank = match list {
                Auto::Favourites => u16::from(r.1 & FAVOURITE != 0),
                _ => r.2,
            };
            // The least of a full list makes way for one played more.
            if rank == 0 {
                continue;
            }
            let slot = if n < cap {
                n += 1;
                n - 1
            } else {
                match (0..n).min_by_key(|&k| ranks[k]) {
                    Some(k) if ranks[k] < rank => k,
                    _ => continue,
                }
            };
            (idents[2 * slot], idents[2 * slot + 1]) = (r.0 as u16, (r.0 >> 16) as u16);
            ranks[slot] = rank;
        }
    }
    // Sorted by identity, for a binary search per track.
    let get =
        |idents: &[u16], i: usize| u32::from(idents[2 * i]) | u32::from(idents[2 * i + 1]) << 16;
    for i in 1..n {
        let mut k = i;
        while k > 0 && get(idents, k - 1) > get(idents, k) {
            idents.swap(2 * k, 2 * k - 2);
            idents.swap(2 * k + 1, 2 * k - 1);
            ranks.swap(k, k - 1);
            k -= 1;
        }
    }
    let mut top = Ranked {
        at: &mut out[..cap],
        rank: &mut last[..cap],
        n: 0,
    };
    scan(index, card, &mut chunk, &mut |p, ident, _| {
        let (mut lo, mut hi) = (0, n);
        while lo < hi {
            let mid = (lo + hi) / 2;
            if get(idents, mid) < ident {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo < n && get(idents, lo) == ident {
            top.put(p, ranks[lo]);
        }
    });
    top.n
}

/// Gives `each` every track's position, identity and day, in order.
fn scan(
    index: &Index,
    card: &mut dyn Card,
    chunk: &mut [u8; CHUNK],
    each: &mut dyn FnMut(u16, u32, u16),
) {
    let per = CHUNK / STAMP_BYTES;
    let mut first = 0;
    while first < index.tracks() {
        let n = per.min(index.tracks() - first);
        // Whole sectors, which the table ends on.
        let bytes = (n * STAMP_BYTES).next_multiple_of(512);
        if !card.read(index.stamps_at(first), &mut chunk[..bytes]) {
            return;
        }
        for (k, r) in chunk.chunks_exact(STAMP_BYTES).take(n).enumerate() {
            each((first + k) as u16, word(r, 4), half(r, 8));
        }
        first += per;
    }
}
