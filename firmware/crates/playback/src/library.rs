//! The card's library: every folder, audio file and playlist on a volume,
//! and the play order built from it.
//!
//! The library lives in two places. RAM holds what browse order, the play
//! order and shuffle need, in an arena of `u16` the caller lends: per
//! folder its parent, its run of tracks and where its name is (6 words),
//! per playlist its folder and place (4 words), per track its album (1
//! word), and the play order (1 word a place). A track is its library
//! position. Names, tags and where each file is go to the index file on
//! the card (`/NEOCE.IDX` on the device), read through [`Card`] when a
//! screen or the player needs them. So the RAM cost is 2 bytes a track
//! and 2 a place in the order, whatever the names and tags.
//!
//! The index file:
//!
//! - bytes 0..512: the header ([`HEADER`] words: magic, version, the
//!   card's [`Census`] fingerprint, the counts and the region offsets);
//! - from 512: the RAM image, the arena's regions as RAM holds them;
//! - the track table: per library position, its entry's heap offset, its
//!   identity (`crate::marks::path_ident`) and the day it was created
//!   ([`STAMP_BYTES`]);
//! - the heap: per track its location (first cluster, size), codec,
//!   numbers, ReplayGain, file name, title, album and artist; per folder
//!   and playlist its name (and a playlist's location); per album its
//!   name, artist and genre;
//! - after the heap, the albums by name, artist and genre
//!   (`crate::catalog`), which the caller makes when the walk is done;
//! - after that, when the build reserved it ([`Builder::with_marks`]),
//!   the marks (`crate::marks`), at the byte offset and of the length the
//!   header gives ([`Index::marks`]). The index does not read or write
//!   them: the device does, in place;
//! - after that and the albums' small covers ([`Builder::with_tiles`]),
//!   when the build reserved it ([`Builder::with_cache`]), the cover
//!   cache's region, at the byte offset and of the length the
//!   header gives ([`Index::cache`]). The index does not read or write it:
//!   the device keeps decoded covers there (`neo_cover::cache`), in place,
//!   never changing the file's clusters or its size.
//!
//! [`Census`] walks the directories alone (names, sizes, first clusters)
//! for the fingerprint and the counts that size the regions. A card whose
//! fingerprint matches the file's loads its RAM image ([`Index::restore`]).
//! Otherwise [`Builder`] walks the card depth first, a bounded slice at a
//! time ([`Builder::step`]), so the interface and the sound go on: each
//! folder's files are probed and their entries written to the heap, then
//! sorted by name in natural order (`neo-core`), and given the next
//! library positions; then its subfolders, sorted the same way, in turn.
//! Library order is therefore folders by path, then files by name, and a
//! folder's tracks are one run of it.

use core::cmp::Ordering;

#[cfg(not(target_endian = "little"))]
compile_error!("the arena is written as bytes: little-endian targets only");

use neo_core::sort;
use neo_fs::{BlockDevice, Dir, DirCursor, DirEntry, File, Volume};
use neo_link::Codec;
use neo_link::probe::probe;
use neo_tags::{Source, Tags};

use crate::catalog::{self, ALBUM_WORDS, Catalog};
use crate::dsp::ReplayGain;

/// Folders deeper than this are not walked.
pub const DEPTH: usize = 24;
const NONE: u16 = u16::MAX;
/// Tracks, folders and playlists are counted in `u16`.
pub const MOST: usize = NONE as usize - 1;
/// Name bytes kept: 255 UTF-16 units as UTF-8.
pub const NAME: usize = 255 * 3;
/// Units of a name the sort compares at most.
pub(crate) const UNITS: usize = 255;
/// Words before the RAM image in the index file, and its byte offset.
pub const HEADER: usize = 32;
const IMAGE_AT: u64 = 512;
const MAGIC: u32 = u32::from_le_bytes(*b"NIX2");
/// 3 since unit 4j: the fingerprint hashes raw directory records, and a
/// track's entry says where its records are and what they hash to. 4 since
/// the cover cache: header words 14 and 15 say where its region is and how
/// long. 5 since the marks: the track table's records, and header words 16
/// and 17. 6 since the catalog and the small covers: header words 18 to 22.
/// 7 since the kept covers are 176 px, in larger slots. 8 since
/// the catalog has the songs. An index of another
/// version is rebuilt.
const VERSION: u32 = 10;
/// Bytes of the track table per track: the heap offset, the identity, the
/// day (a FAT date, 0 for none), and two spare.
pub const STAMP_BYTES: usize = 12;
/// A track entry's fixed part on the heap, before its four strings.
const TRACK_HEAD: usize = 56;
/// A playlist entry's: its location and its name's length.
const LIST_HEAD: usize = 16;
/// An album entry's: the lengths of its name, artist and genre.
const ALBUM_HEAD: usize = 6;
/// The root files the device writes, left out of the fingerprint.
const OWN: [&str; 2] = ["NEOCE.IDX", "NEOCE.CFG"];

/// What an inspector says a file is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Found {
    Other,
    /// Audio for this codec; the tags are in the builder's [`Tags`].
    Track(Codec),
    Playlist,
}

/// What a build found.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Built {
    pub folders: u32,
    pub tracks: u32,
    pub playlists: u32,
    /// Entries dropped because RAM or a count was full.
    pub dropped: u32,
    /// Folders not walked: too deep, or unreadable.
    pub skipped: u32,
    /// [`Census::fingerprint`] of the card it was built from.
    pub fingerprint: u64,
}

/// Which tracks the play order holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Every track, in library order.
    All,
    /// The current track's folder.
    Folder,
    /// The current track's album, by disc and track number.
    Album,
}

/// Something the library holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item {
    Folder(u32),
    /// A library position.
    Track(usize),
    Playlist(u32),
    /// An album's texts, by where they are on the heap
    /// (`crate::catalog::Album::text`).
    Album(u32),
}

/// The index file, for reading.
pub trait Card {
    /// Fills `buf` from byte `at`; false if it cannot.
    fn read(&mut self, at: u64, buf: &mut [u8]) -> bool;
}

/// The index file, for writing during a build: each `stream` writes its
/// bytes in order, never going back (0 the heap, 1 the track table, 2 the
/// header and the RAM image). A heap write that fails drops its entry; a
/// table or header write that fails fails the build.
pub trait Out {
    fn put(&mut self, stream: usize, at: u64, data: &[u8]) -> bool;
}

/// A track's entry on the heap, all but its strings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Entry {
    /// For [`Volume::file_at`].
    pub location: [u32; 3],
    pub codec_index: u8,
    pub disc: u8,
    pub number: u16,
    /// File name, title, album and artist, in bytes.
    pub lens: [u16; 4],
    pub rg: ReplayGain,
    /// Its folder's directory ([`Volume::dir_at`], `[0, 0]` for a root
    /// that has no location), where in it its records start
    /// ([`neo_fs::Dir::cursor_at`]), and their [`entry_key`].
    pub dir: [u32; 2],
    pub record: u32,
    pub key: u32,
    at: u64,
}

impl Entry {
    pub fn codec(&self) -> Codec {
        Codec::ALL[usize::from(self.codec_index) % Codec::ALL.len()]
    }

    fn parse(b: &[u8; TRACK_HEAD], at: u64) -> Self {
        let w = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        let h = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
        let gain = |i| Some(w(i) as i32).filter(|&g| g != i32::MIN);
        let peak = |i| Some(w(i)).filter(|&p| p != u32::MAX);
        Entry {
            location: [w(0), w(4), w(8)],
            codec_index: b[12],
            disc: b[13],
            number: h(14),
            lens: [h(16), h(18), h(20), h(22)],
            rg: ReplayGain {
                track_gain: gain(24),
                track_peak: peak(28),
                album_gain: gain(32),
                album_peak: peak(36),
            },
            dir: [w(40), w(44)],
            record: w(48),
            key: w(52),
            at,
        }
    }
}

/// The counts and offsets the header carries.
#[derive(Clone, Copy, Debug, Default)]
struct Head {
    built: Built,
    /// Room for folders, playlists and tracks in RAM and in the file.
    cap: [usize; 3],
    table: u64,
    heap: u64,
    /// Where the cover cache's region starts in the file (a multiple of
    /// 512) and its length; 0, 0 for none.
    cache: [u64; 2],
    /// The marks' region, the same way.
    marks: [u64; 2],
    /// The albums the build found, and the catalog's region.
    albums: usize,
    catalog: [u64; 2],
    /// The small covers' region.
    tiles: [u64; 2],
}

/// Header words in use.
#[cfg(not(feature = "map"))]
const WORDS: usize = 23;
#[cfg(feature = "map")]
const WORDS: usize = 24;
/// The last of them: the small covers' region ends with the city's map.
#[cfg(feature = "map")]
const MAPPED: u32 = u32::from_le_bytes(*b"MAP1");
/// Bytes of the map (`neo_city::plan`): room for that of the most tracks an
/// index holds, about 5 MB.
#[cfg(feature = "map")]
pub const MAP_BYTES: u64 = 512 * 26_300;

impl Head {
    fn lists_at(&self) -> usize {
        6 * self.cap[0]
    }

    fn albums_at(&self) -> usize {
        self.lists_at() + 4 * self.cap[1]
    }

    /// Words of the RAM image: the order starts after it.
    fn fixed(&self) -> usize {
        self.albums_at() + self.cap[2]
    }

    fn words(&self) -> [u32; WORDS] {
        let b = self.built;
        [
            MAGIC,
            VERSION,
            b.fingerprint as u32,
            (b.fingerprint >> 32) as u32,
            b.folders,
            b.tracks,
            b.playlists,
            b.dropped,
            b.skipped,
            self.cap[0] as u32,
            self.cap[1] as u32,
            self.cap[2] as u32,
            self.table as u32,
            self.heap as u32,
            self.cache[0] as u32,
            self.cache[1] as u32,
            self.marks[0] as u32,
            self.marks[1] as u32,
            self.albums as u32,
            self.catalog[0] as u32,
            self.catalog[1] as u32,
            self.tiles[0] as u32,
            self.tiles[1] as u32,
            #[cfg(feature = "map")]
            MAPPED,
        ]
    }
}

fn align(at: u64) -> u64 {
    at.next_multiple_of(512)
}

const FNV_SEED: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x100_0000_01b3;

pub(crate) const FNV32_SEED: u32 = 0x811c_9dc5;
pub(crate) const FNV32_PRIME: u32 = 0x0100_0193;

/// `folder`'s identity taken on to `name` in it: that of the path.
fn ident(folder: u32, name: &[u8]) -> u32 {
    b"/".iter()
        .chain(name)
        .fold(folder, |h, &b| (h ^ u32::from(b)).wrapping_mul(FNV32_PRIME))
}

fn fnv(hash: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *hash ^= u64::from(b);
        *hash = hash.wrapping_mul(FNV_PRIME);
    }
}

/// Mixes a raw directory record into `hash`, a word at a time, leaving
/// out what only reading a file changes: a FAT 8.3 record's last-access
/// date, an exFAT file record's access time and the set checksum that
/// covers it.
fn mix_record(hash: &mut u64, record: &[u8; 32], exfat: bool) {
    let mut r = *record;
    if exfat && r[0] == 0x85 {
        r[2..4].fill(0);
        r[16..20].fill(0);
        r[24] = 0;
    } else if !exfat && r[11] & 0x3F != 0x0F {
        r[18..20].fill(0);
    }
    for w in r.chunks_exact(4) {
        let w = u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
        *hash = (*hash ^ u64::from(w)).wrapping_mul(FNV_PRIME);
    }
}

/// The hash of one entry's records ([`mix_record`]), from byte `pos` of
/// `dir` (a cursor position just before the entry was read): on FAT its
/// long-name records and its 8.3 record, on exFAT its entry set. Deleted
/// records before the entry are passed over. `None` if no entry starts
/// there.
pub fn entry_key<D: BlockDevice>(volume: &mut Volume<D>, dir: &Dir, pos: u64) -> Option<u32> {
    entry_key_from(volume, dir.cursor_at(pos))
}

/// [`entry_key`] from a cursor that stands just before the entry. A
/// cursor that has read on to there keeps its place in the directory's
/// cluster chain: one made at `pos` walks the chain from its start.
pub fn entry_key_from<D: BlockDevice>(
    volume: &mut Volume<D>,
    mut cursor: DirCursor,
) -> Option<u32> {
    let exfat = volume.kind() == neo_fs::Kind::ExFat;
    let mut hash = FNV_SEED;
    // Records of the set still to come (exFAT).
    let mut left = 0usize;
    for _ in 0..64 {
        let r = volume.next_record(&mut cursor).ok()??;
        let live = if exfat {
            r[0] & 0x80 != 0
        } else {
            r[0] != 0xE5
        };
        if !live || (exfat && left == 0 && r[0] != 0x85) {
            if left > 0 {
                return None;
            }
            continue;
        }
        mix_record(&mut hash, &r, exfat);
        let last = if exfat {
            left = if left == 0 {
                usize::from(r[1])
            } else {
                left - 1
            };
            left == 0
        } else {
            r[11] & 0x3F != 0x0F
        };
        if last {
            return Some((hash ^ hash >> 32) as u32);
        }
    }
    None
}

/// A UTF-8 name's natural sort key (`neo_core::sort::key`), cut at `n`
/// key units: the build sorts on these, so a binary search must too.
#[cfg_attr(feature = "map", inline(always))]
pub(crate) fn sort_key<'b>(text: &[u8], n: usize, out: &'b mut [u16; UNITS]) -> &'b [u16] {
    let text = match core::str::from_utf8(text) {
        Ok(t) => t,
        Err(e) => core::str::from_utf8(&text[..e.valid_up_to()]).unwrap_or(""),
    };
    let mut units = [0u16; UNITS];
    let mut len = 0;
    for unit in text.encode_utf16().take(UNITS) {
        units[len] = unit;
        len += 1;
    }
    let n = key_units(&units[..len], &mut out[..n.min(UNITS)]);
    &out[..n]
}

/// Writes the natural sort key of `name` into `out`, as many units as fit:
/// key units are a name's folded units, digit-run marks and counts, all
/// below 0x10000, so comparing two cut keys as slices orders as
/// `neo_core::sort::compare` does on their names.
fn key_units(name: &[u16], out: &mut [u16]) -> usize {
    let mut n = 0;
    for (slot, unit) in out.iter_mut().zip(sort::key(name)) {
        *slot = unit as u16;
        n += 1;
    }
    n
}

/// Names equal as FAT compares them: letter case ignored.
fn same_name(a: &[u8], b: &str) -> bool {
    let a = core::str::from_utf8(a).unwrap_or("");
    a.chars()
        .flat_map(char::to_uppercase)
        .eq(b.chars().flat_map(char::to_uppercase))
}

fn bytes(words: &[u16]) -> &[u8] {
    // SAFETY: u16 has no padding and any byte is a valid u8; the slice
    // covers exactly the words' memory.
    unsafe { core::slice::from_raw_parts(words.as_ptr().cast(), words.len() * 2) }
}

pub(crate) fn bytes_mut(words: &mut [u16]) -> &mut [u8] {
    // SAFETY: as in `bytes`; any bytes are valid u16s.
    unsafe { core::slice::from_raw_parts_mut(words.as_mut_ptr().cast(), words.len() * 2) }
}

/// One heapsort, a few sifts a call: `done` once `words` is in `order`.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Sort {
    /// The next root to sift while the heap is built, plus one.
    root: usize,
    /// The end of the heap once it is built.
    end: usize,
    built: bool,
}

/// Puts `words[root]` where it goes in the heap `words[..end]`, the highest
/// on top.
pub(crate) fn sift(
    words: &mut [u16],
    mut root: usize,
    end: usize,
    order: &mut dyn FnMut(u16, u16) -> Ordering,
) {
    loop {
        let mut child = 2 * root + 1;
        if child >= end {
            return;
        }
        if child + 1 < end && order(words[child], words[child + 1]) == Ordering::Less {
            child += 1;
        }
        if order(words[root], words[child]) != Ordering::Less {
            return;
        }
        words.swap(root, child);
        root = child;
    }
}

impl Sort {
    pub(crate) fn new(n: usize) -> Self {
        Sort {
            root: n / 2,
            end: n,
            built: false,
        }
    }

    /// Up to `sifts` sifts; true once sorted.
    #[inline(never)]
    pub(crate) fn run(
        &mut self,
        words: &mut [u16],
        sifts: usize,
        order: &mut dyn FnMut(u16, u16) -> Ordering,
    ) -> bool {
        for _ in 0..sifts {
            if !self.built {
                if self.root == 0 {
                    self.built = true;
                    continue;
                }
                self.root -= 1;
                sift(words, self.root, self.end, order);
            } else if self.end > 1 {
                self.end -= 1;
                words.swap(0, self.end);
                sift(words, 0, self.end, order);
            } else {
                return true;
            }
        }
        self.built && self.end <= 1
    }
}

pub struct Index<'a> {
    a: &'a mut [u16],
    h: Head,
    order: usize,
}

impl<'a> Index<'a> {
    pub fn new(a: &'a mut [u16]) -> Self {
        Index {
            a,
            h: Head::default(),
            order: 0,
        }
    }

    pub fn built(&self) -> Built {
        self.h.built
    }

    pub fn tracks(&self) -> usize {
        self.h.built.tracks as usize
    }

    /// Words of the arena in use, the play order's included.
    pub fn words_used(&self) -> usize {
        self.h.fixed() + self.order
    }

    pub fn clear(&mut self) {
        self.h = Head::default();
        self.order = 0;
    }

    /// The arena, emptied, for a caller that needs the RAM while no index
    /// is wanted (a USB session's transfers). Build or restore an index
    /// again afterwards.
    pub fn lend(&mut self) -> &mut [u16] {
        self.clear();
        self.a
    }

    /// The cover cache's region in the index file: its byte offset and
    /// length, when this index has one that lies in the file.
    pub fn cache(&self) -> Option<(u64, u64)> {
        (self.h.cache[1] > 0).then_some((self.h.cache[0], self.h.cache[1]))
    }

    /// The marks' region, the same way.
    pub fn marks(&self) -> Option<(u64, u64)> {
        (self.h.marks[1] > 0).then_some((self.h.marks[0], self.h.marks[1]))
    }

    /// Where the file ends with its regions; `None` with none.
    pub fn regions_end(&self) -> Option<u64> {
        let regions = [self.h.catalog, self.h.marks, self.h.tiles, self.h.cache];
        let last = regions.iter().rev().find(|r| r[1] > 0)?;
        Some(last[0] + last[1])
    }

    /// The region of the albums' small covers (`neo_cover::thumb`), which
    /// the device reads and writes as it does the cover cache's.
    pub fn tiles(&self) -> Option<(u64, u64)> {
        let len = self.h.tiles[1];
        #[cfg(feature = "map")]
        let len = len.saturating_sub(MAP_BYTES);
        (len > 0).then_some((self.h.tiles[0], len))
    }

    /// The city's map, which follows them.
    #[cfg(feature = "map")]
    pub fn map(&self) -> Option<u64> {
        let [at, len] = self.h.tiles;
        len.checked_sub(MAP_BYTES).map(|within| at + within)
    }

    /// The catalog's region (`crate::catalog`).
    pub fn catalog(&self) -> Option<(u64, u64)> {
        (self.h.catalog[1] > 0).then_some((self.h.catalog[0], self.h.catalog[1]))
    }

    /// The albums the build found, named or not.
    pub fn albums(&self) -> usize {
        self.h.albums
    }

    /// Gives up the last region the index has, for a file that could not
    /// take it: the cover cache, the small covers, the marks, the catalog.
    pub fn drop_last(&mut self) {
        let h = &mut self.h;
        for r in [&mut h.cache, &mut h.tiles, &mut h.marks, &mut h.catalog] {
            if r[1] > 0 {
                *r = [0, 0];
                return;
            }
        }
    }

    /// The catalog could not be made: its room stays unused.
    pub fn drop_catalog(&mut self) {
        self.h.catalog = [0, 0];
    }

    /// Where in the index file the track table's record of `position` is.
    pub(crate) fn stamps_at(&self, position: usize) -> u64 {
        self.h.table + (STAMP_BYTES * position) as u64
    }

    /// The identity of the track at `position` (`crate::marks`).
    pub fn ident(&self, card: &mut dyn Card, position: usize) -> Option<u32> {
        let mut w = [0u8; 4];
        (position < self.tracks() && card.read(self.stamps_at(position) + 4, &mut w))
            .then(|| u32::from_le_bytes(w))
    }

    /// The same with the day it was put on the card, a FAT date.
    #[cfg(feature = "map")]
    pub fn stamp(&self, card: &mut dyn Card, position: usize) -> Option<(u32, u16)> {
        let mut w = [0u8; 6];
        (position < self.tracks() && card.read(self.stamps_at(position) + 4, &mut w)).then(|| {
            (
                u32::from_le_bytes([w[0], w[1], w[2], w[3]]),
                u16::from_le_bytes([w[4], w[5]]),
            )
        })
    }

    /// The index, and the arena past its play order, which no one uses
    /// between two calls.
    #[cfg_attr(feature = "map", inline(always))]
    pub fn with_spare(&mut self) -> (Index<'_>, &mut [u16]) {
        let (h, order) = (self.h, self.order);
        let (a, spare) = self.a.split_at_mut(h.fixed() + order);
        (Index { a, h, order }, spare)
    }

    /// The play order: the library positions `list`, as many as fit.
    pub fn set_order(&mut self, list: &[u16]) {
        self.order = 0;
        for &p in list {
            self.push_order(usize::from(p));
        }
    }

    /// The play order: the first `songs` words of the arena past the one
    /// there is ([`Index::with_spare`]), put there in advance.
    pub fn set_order_next(&mut self, songs: usize) {
        let at = self.h.fixed();
        let from = at + self.order;
        self.a.copy_within(from..from + songs, at);
        self.order = songs;
    }

    /// The play order: every song by its title, as `catalog` lists them.
    /// False if the file failed.
    pub fn set_songs(&mut self, card: &mut dyn Card, catalog: &Catalog) -> bool {
        self.order = 0;
        let (_, spare) = self.with_spare();
        let songs = catalog.songs(card, spare);
        self.order = songs.unwrap_or(0);
        songs.is_some()
    }

    /// Where the track table starts in the index file: the header and the
    /// RAM image come before it.
    pub fn file_start(&self) -> u64 {
        self.h.table
    }

    fn folder(&self, f: u32, k: usize) -> u16 {
        self.a[6 * f as usize + k]
    }

    fn text_at(&self, word: usize) -> u64 {
        self.h.heap + (u64::from(self.a[word]) | u64::from(self.a[word + 1]) << 16)
    }

    // Browsing.

    /// The root folder, once something is indexed.
    pub fn root(&self) -> Option<u32> {
        (self.h.built.folders > 0).then_some(0)
    }

    pub fn parent(&self, folder: u32) -> Option<u32> {
        Some(self.folder(folder, 0))
            .filter(|&p| p != NONE)
            .map(u32::from)
    }

    /// The library positions of the tracks directly in `folder`, in name
    /// order.
    pub fn tracks_in(&self, folder: u32) -> core::ops::Range<usize> {
        let first = usize::from(self.folder(folder, 1));
        first..first + usize::from(self.folder(folder, 2))
    }

    /// The folders directly in `folder`, in path order.
    pub fn subfolders<'b>(&self, folder: u32, out: &'b mut [u32]) -> &'b [u32] {
        let mut n = 0;
        for f in folder + 1..self.h.built.folders {
            if n < out.len() && self.parent(f) == Some(folder) {
                out[n] = f;
                n += 1;
            }
        }
        &out[..n]
    }

    /// Every playlist.
    pub fn playlists(&self) -> core::ops::Range<u32> {
        0..self.h.built.playlists
    }

    fn list(&self, p: u32, k: usize) -> u16 {
        self.a[self.h.lists_at() + 4 * p as usize + k]
    }

    pub fn playlist_folder(&self, playlist: u32) -> u32 {
        u32::from(self.list(playlist, 0))
    }

    /// How many of its folder's tracks sort before the playlist's name.
    pub fn playlist_place(&self, playlist: u32) -> usize {
        usize::from(self.list(playlist, 1))
    }

    /// The playlists directly in `folder`, by name in natural order.
    pub fn playlists_in<'b>(&self, folder: u32, out: &'b mut [u32]) -> &'b [u32] {
        let mut n = 0;
        for p in self.playlists() {
            if n < out.len() && self.playlist_folder(p) == folder {
                out[n] = p;
                n += 1;
            }
        }
        &out[..n]
    }

    pub fn album_of(&self, position: usize) -> Option<u16> {
        (position < self.tracks())
            .then(|| self.a[self.h.albums_at() + position])
            .filter(|&a| a != NONE)
    }

    // The card side.

    /// The heap entry of the track at `position`.
    pub fn entry(&self, card: &mut dyn Card, position: usize) -> Option<Entry> {
        if position >= self.tracks() {
            return None;
        }
        let mut w = [0u8; 4];
        if !card.read(self.stamps_at(position), &mut w) {
            return None;
        }
        let at = self.h.heap + u64::from(u32::from_le_bytes(w));
        let mut head = [0u8; TRACK_HEAD];
        card.read(at, &mut head).then(|| Entry::parse(&head, at))
    }

    /// String `which` of a track (0 its file name, 1 title, 2 album, 3
    /// artist), or a folder's or playlist's name, cut to `out`.
    pub fn text<'b>(
        &self,
        card: &mut dyn Card,
        item: Item,
        which: usize,
        out: &'b mut [u8],
    ) -> &'b [u8] {
        let (at, len) = match item {
            Item::Track(position) => match self.entry(card, position) {
                Some(e) => {
                    let skip: u16 = e.lens[..which.min(3)].iter().sum();
                    (
                        e.at + (TRACK_HEAD + usize::from(skip)) as u64,
                        e.lens[which.min(3)],
                    )
                }
                None => return &out[..0],
            },
            Item::Folder(f) => {
                let at = self.text_at(6 * f as usize + 4);
                let mut l = [0u8; 2];
                if f == 0 || !card.read(at, &mut l) {
                    return &out[..0];
                }
                (at + 2, u16::from_le_bytes(l))
            }
            Item::Album(at) => {
                let at = self.h.heap + u64::from(at);
                let mut b = [0u8; ALBUM_HEAD];
                if !card.read(at, &mut b) {
                    return &out[..0];
                }
                let lens = [0, 2, 4].map(|i| u16::from_le_bytes([b[i], b[i + 1]]));
                let skip: u16 = lens[..which.min(2)].iter().sum();
                let from = ALBUM_HEAD + usize::from(skip);
                (at + from as u64, lens[which.min(2)])
            }
            Item::Playlist(p) => {
                let at = self.text_at(self.h.lists_at() + 4 * p as usize + 2);
                let mut head = [0u8; LIST_HEAD];
                if !card.read(at, &mut head) {
                    return &out[..0];
                }
                (
                    at + LIST_HEAD as u64,
                    u16::from_le_bytes([head[12], head[13]]),
                )
            }
        };
        let n = usize::from(len).min(out.len());
        if card.read(at, &mut out[..n]) {
            &out[..n]
        } else {
            &out[..0]
        }
    }

    /// A playlist file's location, for [`Volume::file_at`].
    fn list_location(&self, card: &mut dyn Card, p: u32) -> Option<[u32; 3]> {
        let at = self.text_at(self.h.lists_at() + 4 * p as usize + 2);
        let mut head = [0u8; LIST_HEAD];
        card.read(at, &mut head).then(|| {
            let w = |i: usize| u32::from_le_bytes(head[i..i + 4].try_into().unwrap_or_default());
            [w(0), w(4), w(8)]
        })
    }

    /// Opens a track or playlist file.
    pub fn open<D: BlockDevice>(
        &self,
        card: &mut dyn Card,
        volume: &Volume<D>,
        item: Item,
    ) -> Option<File> {
        let location = match item {
            Item::Track(position) => self.entry(card, position)?.location,
            Item::Playlist(p) => self.list_location(card, p)?,
            Item::Folder(_) | Item::Album(_) => return None,
        };
        volume.file_at(location).ok()
    }

    /// Opens the track at `position` only if the records its entry points
    /// at still hash to its key: the same long name, 8.3 record, first
    /// cluster, size and times, so a card changed since the index was
    /// written never opens the wrong file. One directory sector read.
    pub fn open_checked<D: BlockDevice>(
        &self,
        card: &mut dyn Card,
        volume: &mut Volume<D>,
        position: usize,
    ) -> Option<File> {
        let e = self.entry(card, position)?;
        let dir = match e.dir {
            [0, 0] => volume.root(),
            at => volume.dir_at(at).ok()?,
        };
        (entry_key(volume, &dir, u64::from(e.record))? == e.key)
            .then(|| volume.file_at(e.location).ok())?
    }

    /// The absolute path of `item`, written into `out`.
    #[inline(never)]
    pub fn path<'b>(&self, card: &mut dyn Card, item: Item, out: &'b mut [u8]) -> &'b str {
        let folder = match item {
            Item::Album(_) => return "",
            Item::Folder(f) => f,
            Item::Playlist(p) => self.playlist_folder(p),
            Item::Track(position) => {
                let Some(f) = self.folder_of(position) else {
                    return "";
                };
                f
            }
        };
        let mut chain = [0u32; DEPTH + 1];
        let mut depth = 0;
        let mut f = folder;
        while let Some(p) = self.parent(f).filter(|_| depth < DEPTH) {
            chain[depth] = f;
            depth += 1;
            f = p;
        }
        let mut len = 0;
        let mut put = |card: &mut dyn Card, item: Option<Item>, out: &mut [u8]| {
            if len < out.len() {
                out[len] = b'/';
                len += 1;
            }
            if let Some(item) = item {
                len += self.text(card, item, 0, &mut out[len..]).len();
            }
        };
        for &f in chain[..depth].iter().rev() {
            put(card, Some(Item::Folder(f)), out);
        }
        match item {
            Item::Folder(_) if depth == 0 => put(card, None, out),
            Item::Folder(_) => {}
            other => put(card, Some(other), out),
        }
        match core::str::from_utf8(&out[..len]) {
            Ok(s) => s,
            Err(e) => core::str::from_utf8(&out[..e.valid_up_to()]).unwrap_or(""),
        }
    }

    /// The folder whose run holds `position`.
    pub fn folder_of(&self, position: usize) -> Option<u32> {
        (0..self.h.built.folders).find(|&f| self.tracks_in(f).contains(&position))
    }

    /// The item at `path` (absolute, `/`-separated, case ignored).
    #[inline(never)]
    pub fn find(&self, card: &mut dyn Card, path: &str) -> Option<Item> {
        let mut folder = self.root()?;
        let mut parts = path.split('/').filter(|p| !p.is_empty()).peekable();
        let mut buf = [0u8; NAME];
        while let Some(part) = parts.next() {
            let last = parts.peek().is_none();
            let sub = (folder + 1..self.h.built.folders).find(|&f| {
                self.parent(f) == Some(folder)
                    && same_name(self.text(card, Item::Folder(f), 0, &mut buf), part)
            });
            if let Some(f) = sub {
                folder = f;
                continue;
            }
            if !last {
                return None;
            }
            if let Some(position) = self.find_track(card, folder, part) {
                return Some(Item::Track(position));
            }
            return self
                .playlists()
                .find(|&p| {
                    self.playlist_folder(p) == folder
                        && same_name(self.text(card, Item::Playlist(p), 0, &mut buf), part)
                })
                .map(Item::Playlist);
        }
        Some(Item::Folder(folder))
    }

    /// The track named `name` in `folder`: a binary search over the run by
    /// the key the build sorted it on, then a look at every name of it.
    fn find_track(&self, card: &mut dyn Card, folder: u32, name: &str) -> Option<usize> {
        let run = self.tracks_in(folder);
        let keyed = usize::from(self.folder(folder, 3));
        let (mut want, mut got) = ([0u16; UNITS], [0u16; UNITS]);
        let want = sort_key(name.as_bytes(), keyed, &mut want);
        let mut buf = [0u8; NAME];
        let (mut lo, mut hi) = (run.start, run.end);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let n = self.text(card, Item::Track(mid), 0, &mut buf);
            if sort_key(n, keyed, &mut got) < want {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let mut is = |p: usize| same_name(self.text(card, Item::Track(p), 0, &mut buf), name);
        (lo..run.end)
            .take(4)
            .find(|&p| is(p))
            .or_else(|| run.clone().find(|&p| is(p)))
    }

    // The play order: library positions after the RAM image.

    pub fn order_len(&self) -> usize {
        self.order
    }

    /// The library position at place `i` of the play order.
    pub fn order(&self, i: usize) -> Option<usize> {
        (i < self.order).then(|| usize::from(self.a[self.h.fixed() + i]))
    }

    /// Adds a library position to the play order.
    pub fn push_order(&mut self, position: usize) -> bool {
        let at = self.h.fixed() + self.order;
        if position >= self.tracks() || at >= self.a.len() {
            return false;
        }
        self.a[at] = position as u16;
        self.order += 1;
        true
    }

    /// Puts library position `position` at place `at` of the play order;
    /// the places from `at` on move up by one.
    pub fn insert_order(&mut self, at: usize, position: usize) -> bool {
        let base = self.h.fixed();
        if position >= self.tracks() || at > self.order || base + self.order >= self.a.len() {
            return false;
        }
        self.a
            .copy_within(base + at..base + self.order, base + at + 1);
        self.a[base + at] = position as u16;
        self.order += 1;
        true
    }

    /// Takes place `at` out of the play order: its library position.
    pub fn remove_order(&mut self, at: usize) -> Option<usize> {
        let position = self.order(at)?;
        let base = self.h.fixed();
        self.a
            .copy_within(base + at + 1..base + self.order, base + at);
        self.order -= 1;
        Some(position)
    }

    /// Moves the last `by` of places `from..to` to `from`, the others up.
    pub fn rotate_order(&mut self, from: usize, to: usize, by: usize) {
        let base = self.h.fixed();
        if from > to || to > self.order || by > to - from {
            return;
        }
        let run = &mut self.a[base + from..base + to];
        run.reverse();
        run[..by].reverse();
        run[by..].reverse();
    }

    /// Fills the play order with `scope`, around library position
    /// `current` (for a folder or an album). Returns where `current` is.
    #[inline(never)]
    pub fn set_scope(
        &mut self,
        card: &mut dyn Card,
        scope: Scope,
        current: Option<usize>,
    ) -> Option<usize> {
        self.order = 0;
        let current = current.filter(|&c| c < self.tracks());
        let run = match (scope, current) {
            (Scope::Folder, Some(c)) => self.folder_of(c).map(|f| self.tracks_in(f)),
            _ => None,
        }
        .unwrap_or(0..self.tracks());
        let album = current.and_then(|c| self.album_of(c));
        for n in run {
            let keep = match (scope, current) {
                (Scope::Album, Some(c)) => match album {
                    Some(a) => self.album_of(n) == Some(a),
                    None => n == c,
                },
                _ => true,
            };
            if keep {
                self.push_order(n);
            }
        }
        if scope == Scope::Album {
            let n = core::mem::take(&mut self.order);
            let (index, order) = self.with_spare();
            let (order, scratch) = order.split_at_mut(n);
            index.by_number(card, order, scratch);
            self.order = n;
        }
        current.and_then(|c| (0..self.order).find(|&i| self.order(i) == Some(c)))
    }

    /// Puts an album's `tracks`, in library order, by disc and track number,
    /// with three words of `scratch` a track; less leaves them.
    fn by_number(&self, card: &mut dyn Card, tracks: &mut [u16], scratch: &mut [u16]) {
        let n = tracks.len();
        let Some((order, rest)) = scratch.split_at_mut_checked(n) else {
            return;
        };
        let Some(keys) = rest.get_mut(..2 * n) else {
            return;
        };
        for (i, &p) in tracks.iter().enumerate() {
            let e = self.entry(card, p.into()).unwrap_or_default();
            keys[2 * i..2 * i + 2].copy_from_slice(&[e.disc.into(), e.number]);
            order[i] = i as u16;
        }
        let of = |i: u16| [keys[2 * usize::from(i)], keys[2 * usize::from(i) + 1]];
        Sort::new(n).run(order, usize::MAX, &mut |a, b| {
            of(a).cmp(&of(b)).then(a.cmp(&b))
        });
        for (key, &i) in keys.iter_mut().zip(&*order) {
            *key = tracks[usize::from(i)];
        }
        tracks.copy_from_slice(&keys[..n]);
    }

    /// The tracks of album `id`, by disc and track number, as many as `out`
    /// holds: how many.
    #[inline(never)]
    pub fn album_tracks(&mut self, card: &mut dyn Card, id: u16, out: &mut [u16]) -> usize {
        let all = self.h.albums_at()..self.h.albums_at() + self.tracks();
        let its = self.a[all].iter().enumerate().filter(|(_, a)| **a == id);
        let mut n = 0;
        for (slot, (p, _)) in out.iter_mut().zip(its) {
            *slot = p as u16;
            n += 1;
        }
        let (index, spare) = self.with_spare();
        index.by_number(card, &mut out[..n], spare);
        n
    }

    /// Shuffles the play order with `seed`, keeping place `first` first.
    pub fn shuffle(&mut self, seed: u32, first: Option<usize>) {
        let base = self.h.fixed();
        let order = &mut self.a[base..base + self.order];
        if let Some(f) = first.filter(|&f| f < order.len()) {
            order.swap(0, f);
        }
        let start = usize::from(first.is_some());
        let mut state = seed | 1;
        for i in (start + 1..order.len()).rev() {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let j = start + (state as usize) % (i + 1 - start);
            order.swap(i, j);
        }
    }

    /// Loads the RAM image of an index file of `size` bytes if its header
    /// is this version, its regions lie in the file, it fits, and its
    /// fingerprint is `fingerprint` (any, for `None`: the caller checks
    /// the card later). On `None` the index is empty.
    #[inline(never)]
    pub fn restore(&mut self, card: &mut dyn Card, want: Option<u64>, size: u64) -> Option<Built> {
        self.clear();
        let mut b = [0u8; 4 * WORDS];
        if !card.read(0, &mut b) {
            return None;
        }
        let w = |i: usize| u32::from_le_bytes([b[4 * i], b[4 * i + 1], b[4 * i + 2], b[4 * i + 3]]);
        let fingerprint = u64::from(w(2)) | u64::from(w(3)) << 32;
        let tables = u64::from(w(12)) + STAMP_BYTES as u64 * u64::from(w(5));
        if w(0) != MAGIC
            || w(1) != VERSION
            || want.is_some_and(|f| f != fingerprint)
            || tables > u64::from(w(13))
            || u64::from(w(13)) > size
        {
            return None;
        }
        // Another interface's build left no room for the map.
        #[cfg(feature = "map")]
        if w(23) != MAPPED {
            return None;
        }
        // Kept only when the whole region lies in the file, past the heap's
        // start, on a sector: else the file has none.
        let region = |at: u32, len: u32| {
            let sound =
                at.is_multiple_of(512) && at >= w(13) && u64::from(at) + u64::from(len) <= size;
            if sound {
                [u64::from(at), u64::from(len)]
            } else {
                [0, 0]
            }
        };
        let h = Head {
            built: Built {
                folders: w(4),
                tracks: w(5),
                playlists: w(6),
                dropped: w(7),
                skipped: w(8),
                fingerprint,
            },
            cap: [w(9) as usize, w(10) as usize, w(11) as usize],
            table: u64::from(w(12)),
            heap: u64::from(w(13)),
            cache: region(w(14), w(15)),
            marks: region(w(16), w(17)),
            albums: w(18) as usize,
            catalog: region(w(19), w(20)),
            tiles: region(w(21), w(22)),
        };
        let b = h.built;
        let fits = h.fixed() <= self.a.len()
            && b.folders as usize <= h.cap[0]
            && b.playlists as usize <= h.cap[1]
            && b.tracks as usize <= h.cap[2];
        if !fits || !card.read(IMAGE_AT, bytes_mut(&mut self.a[..h.fixed()])) {
            return None;
        }
        self.h = h;
        Some(b)
    }

    /// Fills the play order with the entries of the playlist at `path`
    /// (absolute) that are tracks in the index, in its order, as many as
    /// fit; with `keep` false it only counts them.
    #[inline(never)]
    pub fn import<D: BlockDevice>(
        &mut self,
        card: &mut dyn Card,
        volume: &mut Volume<D>,
        path: &str,
        keep: bool,
    ) -> Result<neo_playlist::Stats, neo_playlist::ReadError> {
        let base = self.h.fixed();
        let h = self.h;
        let (head, order) = self.a.split_at_mut(base);
        let mut lib = Playlists {
            index: Index {
                a: head,
                h,
                order: 0,
            },
            card,
            volume,
        };
        let mut count = 0;
        let stats = neo_playlist::import(&mut lib, path, |t| {
            if !keep {
                return true;
            }
            if count == order.len() {
                return false;
            }
            order[count] = t.id;
            count += 1;
            true
        });
        if keep {
            self.order = count;
        }
        stats
    }
}

/// The index as `neo-playlist` sees the card: lookups through the index
/// file, the playlist itself read from the volume.
struct Playlists<'r, 'c, 'v, D> {
    index: Index<'r>,
    card: &'c mut dyn Card,
    volume: &'v mut Volume<D>,
}

impl<D: BlockDevice> neo_playlist::Library for Playlists<'_, '_, '_, D> {
    type Id = u16;
    type File = File;

    fn open(&mut self, path: &str) -> Option<File> {
        let item = self.index.find(self.card, path)?;
        self.index.open(self.card, self.volume, item)
    }

    fn size(&mut self, file: &File) -> u64 {
        file.size()
    }

    fn read(
        &mut self,
        file: &mut File,
        offset: u64,
        buf: &mut [u8],
    ) -> Result<usize, neo_playlist::ReadError> {
        file.seek(offset);
        self.volume
            .read(file, buf)
            .map_err(|_| neo_playlist::ReadError)
    }

    fn close(&mut self, _: File) {}

    fn stat(&mut self, path: &str) -> Option<neo_playlist::Entry<u16>> {
        Some(match self.index.find(self.card, path)? {
            Item::Track(position) => neo_playlist::Entry {
                id: position as u16,
                is_dir: false,
            },
            Item::Folder(_) => neo_playlist::Entry {
                id: NONE,
                is_dir: true,
            },
            Item::Playlist(_) | Item::Album(_) => return None,
        })
    }
}

fn is_playlist_name(units: &[u16]) -> bool {
    let ends = |ext: &[u8]| {
        units.len() > ext.len()
            && units[units.len() - ext.len() - 1] == u16::from(b'.')
            && units[units.len() - ext.len()..]
                .iter()
                .zip(ext)
                .all(|(&u, &e)| u8::try_from(u).is_ok_and(|u| u.eq_ignore_ascii_case(&e)))
    };
    ends(b"m3u") || ends(b"m3u8")
}

/// A root file the device writes: left out of the fingerprint, since
/// writing it must not make the index stale.
fn own(entry: &DirEntry) -> bool {
    OWN.iter().any(|own| entry.name().eq_ignore_case(own))
}

/// Hidden, or a dot name: not walked.
fn hidden(entry: &DirEntry) -> bool {
    entry.is_hidden() || entry.name().units().first() == Some(&u16::from(b'.'))
}

/// The 8.3 names of the root files the device writes, which it writes
/// without long names.
const OWN_SHORT: [&[u8; 11]; 2] = [b"NEOCE   IDX", b"NEOCE   CFG"];

/// The directory walk that decides whether an index file still fits the
/// card, and the counts that size a build. It hashes every live record
/// as stored ([`mix_record`]), long names, 8.3 records and exFAT entry
/// sets alike, and decodes no name: a name, size, first cluster, kind or
/// modification time that changed changes the fingerprint, reading a file
/// does not. A few records a step.
pub struct Census {
    stack: [Option<DirCursor>; DEPTH],
    depth: usize,
    hash: u64,
    /// Folders below the root, files, and files named as playlists.
    pub folders: u32,
    pub files: u32,
    pub lists: u32,
    /// The entry being read: the first unit of its name, and on exFAT
    /// its attributes, its stream record, its name's length, how much of
    /// it came, and its last five units.
    first: u16,
    attributes: u8,
    stream: [u8; 32],
    name_len: usize,
    named: usize,
    tail: [u16; 5],
}

impl Census {
    pub fn new<D: BlockDevice>(volume: &Volume<D>) -> Self {
        let mut stack = [const { None }; DEPTH];
        stack[0] = Some(volume.root().cursor());
        Census {
            stack,
            depth: 1,
            hash: FNV_SEED,
            folders: 0,
            files: 0,
            lists: 0,
            first: 0,
            attributes: 0,
            stream: [0; 32],
            name_len: 0,
            named: 0,
            tail: [0; 5],
        }
    }

    /// Walks up to `records` directory records; true once the walk is
    /// done.
    #[inline(never)]
    pub fn step<D: BlockDevice>(&mut self, volume: &mut Volume<D>, records: usize) -> bool {
        let exfat = volume.kind() == neo_fs::Kind::ExFat;
        for _ in 0..records {
            let Some(cursor) = self
                .depth
                .checked_sub(1)
                .and_then(|d| self.stack[d].as_mut())
            else {
                return true;
            };
            let r = match volume.next_record(cursor) {
                Ok(Some(r)) => r,
                _ => {
                    self.depth -= 1;
                    self.first = 0;
                    continue;
                }
            };
            if exfat {
                self.exfat_record(volume, &r);
                continue;
            }
            let lfn = r[11] & 0x3F == 0x0F;
            if r[0] == 0xE5
                || r[0] == b'.' && !lfn
                || self.depth == 1 && !lfn && OWN_SHORT.iter().any(|own| r[..11] == own[..])
            {
                // Deleted, `.` and `..`, or the image's own files.
                self.first = 0;
                continue;
            }
            mix_record(&mut self.hash, &r, false);
            if lfn {
                if r[0] & 0x1F == 1 {
                    self.first = le16(&r, 1);
                }
                continue;
            }
            if r[11] & neo_fs::attr::VOLUME != 0 {
                continue;
            }
            let first = core::mem::take(&mut self.first);
            let is_dir = r[11] & neo_fs::attr::DIRECTORY != 0;
            let list = r[8..11].eq_ignore_ascii_case(b"M3U");
            self.found(volume, r[11], first, is_dir, list, &r);
        }
        self.depth == 0
    }

    /// One exFAT record: hashed when in use; a file's set is counted once
    /// its name is whole.
    fn exfat_record<D: BlockDevice>(&mut self, volume: &Volume<D>, r: &[u8; 32]) {
        if r[0] & 0x80 == 0 {
            return;
        }
        mix_record(&mut self.hash, r, true);
        match r[0] {
            0x85 => {
                self.attributes = r[4];
                (self.name_len, self.named) = (0, 0);
            }
            0xC0 => {
                self.stream = *r;
                self.name_len = usize::from(r[3]);
            }
            0xC1 if self.named < self.name_len => {
                for at in (2..32).step_by(2) {
                    if self.named == self.name_len {
                        break;
                    }
                    let unit = le16(r, at);
                    if self.named == 0 {
                        self.first = unit;
                    }
                    self.tail.copy_within(1.., 0);
                    self.tail[4] = unit;
                    self.named += 1;
                }
                if self.named == self.name_len {
                    let n = self.name_len.min(5);
                    let list = is_playlist_name(&self.tail[5 - n..]);
                    let is_dir = self.attributes & neo_fs::attr::DIRECTORY != 0;
                    let stream = self.stream;
                    self.found(volume, self.attributes, self.first, is_dir, list, &stream);
                }
            }
            _ => {}
        }
    }

    /// Counts an entry, and walks a folder's records next.
    fn found<D: BlockDevice>(
        &mut self,
        volume: &Volume<D>,
        attributes: u8,
        first: u16,
        is_dir: bool,
        list: bool,
        record: &[u8; 32],
    ) {
        if attributes & neo_fs::attr::HIDDEN != 0 || first == u16::from(b'.') {
            return;
        }
        if !is_dir {
            self.files += 1;
            self.lists += u32::from(list);
        } else if self.depth < DEPTH
            && let Some(dir) = volume.dir_of(record)
        {
            self.folders += 1;
            self.stack[self.depth] = Some(dir.cursor());
            self.depth += 1;
        }
    }

    pub fn fingerprint(&self) -> u64 {
        self.hash
    }

    pub fn counts(&self) -> Counts {
        Counts {
            folders: self.folders,
            files: self.files,
            lists: self.lists,
            fingerprint: self.hash,
        }
    }
}

/// What a [`Census`] found, for sizing a [`Builder`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub folders: u32,
    pub files: u32,
    pub lists: u32,
    pub fingerprint: u64,
}

/// Where a build stands in the folder at the top of its stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// Counting the files and subfolders, to size their scratch.
    Count,
    /// Inspecting each file and writing its entry.
    Files,
    SortFiles,
    /// Listing the subfolders and writing their names.
    Dirs,
    SortDirs,
    /// Walking the sorted subfolders, one at a time.
    Descend,
}

/// Scratch for `cap` items of `words` each, after an order of `cap`
/// words, from `at`; `n` of them filled.
#[derive(Clone, Copy, Debug, Default)]
struct Items {
    at: usize,
    n: usize,
    cap: usize,
    words: usize,
}

impl Items {
    fn item(&self, i: usize) -> usize {
        self.at + self.cap + i * self.words
    }

    fn end(&self) -> usize {
        self.at + self.cap * (self.words + 1)
    }
}

/// A folder on the build's stack: its record and its sorted subfolders.
#[derive(Clone, Copy, Debug, Default)]
struct Level {
    folder: u16,
    /// Its path's identity.
    ident: u32,
    /// The scratch top before this folder took any.
    mark: usize,
    kids: Items,
    next: usize,
}

/// A key: its length, then its units.
fn key(a: &[u16], at: usize) -> &[u16] {
    &a[at + 1..at + 1 + usize::from(a[at])]
}

/// Stores `name`'s natural sort key, cut to `room` units, at `at`.
fn put_key(a: &mut [u16], at: usize, room: usize, name: &[u16]) {
    let n = key_units(name, &mut a[at + 1..at + 1 + room]);
    a[at] = n as u16;
}

fn le16(r: &[u8; 32], at: usize) -> u16 {
    u16::from_le_bytes([r[at], r[at + 1]])
}

fn get32(a: &[u16], at: usize) -> u32 {
    u32::from(a[at]) | u32::from(a[at + 1]) << 16
}

fn set32(a: &mut [u16], at: usize, v: u32) {
    a[at] = v as u16;
    a[at + 1] = (v >> 16) as u16;
}

/// A file item: heap offset (2 words), ordinal (2), kind, album, identity
/// (2), day, key. A subfolder item: location (4), name's heap offset (2),
/// ordinal (2), identity (2), key.
const FILE_FIXED: usize = 9;
const KID_FIXED: usize = 10;
const TRACK_KIND: u16 = 1;
/// Key units an item keeps at least when scratch runs short.
const MIN_KEY: usize = 8;

/// What a step did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Working,
    /// The index is in RAM and the index file written: commit the file.
    Done(Built),
    /// The index file could not be written.
    Failed,
}

/// A build of the index, run a slice at a time ([`Builder::step`]) into
/// an [`Index`]'s arena and the index file ([`Out`]). Scratch is the
/// arena past the RAM image: the album table grows up from there, the
/// folders' items down from the end.
pub struct Builder {
    cursor: Option<DirCursor>,
    /// The folder being read, and where the entry being read starts in it,
    /// with a cursor that stood there.
    dir: Dir,
    at: u64,
    from: Option<DirCursor>,
    phase: Phase,
    levels: [Level; DEPTH],
    depth: usize,
    /// The folder being read: its counts, its files and the ordinal.
    counts: (usize, usize),
    files: Items,
    ordinal: u32,
    sort: Sort,
    h: Head,
    /// Heap bytes written.
    heap: u64,
    albums: usize,
    album_count: usize,
    last_album: Option<u16>,
    /// The folder, by its first cluster, and the hash of the name of the last
    /// file's album.
    last_name: (u32, u64),
    /// The numbers of that album's tracks so far, disc and track in one, a
    /// bit each; `None` before the first of the folder.
    seen: Option<[u32; 4]>,
    top: usize,
    /// Bytes to reserve for the cover cache for so many albums on a card
    /// with `free` MiB free.
    cache: fn(usize, u32) -> u64,
    free: u32,
    /// Bytes of marks to reserve after the heap.
    marks: u64,
    /// Bytes to reserve for the small covers of so many albums.
    tiles: fn(usize) -> u64,
}

impl Builder {
    /// A build for the card a census counted, into `index`'s arena.
    pub fn new<D: BlockDevice>(volume: &Volume<D>, census: &Counts, index: &mut Index) -> Self {
        index.clear();
        let len = index.a.len();
        let f = (census.folders as usize + 1).min(MOST).min(len / 12);
        // Room for playlists an inspector finds by content, not by name.
        let p = (census.lists as usize + 16)
            .min(MOST)
            .min((len - 6 * f) / 8);
        // Room for a play order of every track beside the RAM image.
        let t = (census.files as usize)
            .min(MOST)
            .min((len - 6 * f - 4 * p) / 2);
        let mut h = Head {
            cap: [f, p, t],
            ..Head::default()
        };
        h.table = align(IMAGE_AT + 2 * h.fixed() as u64);
        h.heap = align(h.table + (STAMP_BYTES * t) as u64);
        h.built.fingerprint = census.fingerprint;
        h.built.folders = 1;
        index.h = h;
        index.a[..6].copy_from_slice(&[NONE, 0, 0, 0, 0, 0]);
        let mut levels = [Level::default(); DEPTH];
        levels[0].mark = len;
        levels[0].ident = FNV32_SEED;
        Builder {
            cursor: Some(volume.root().cursor()),
            dir: volume.root(),
            at: 0,
            from: None,
            phase: Phase::Count,
            levels,
            depth: 1,
            counts: (0, 0),
            files: Items::default(),
            ordinal: 0,
            sort: Sort::default(),
            h,
            heap: 0,
            albums: h.fixed(),
            album_count: 0,
            last_album: None,
            last_name: (0, 0),
            seen: None,
            top: len,
            cache: |_, _| 0,
            free: 0,
            marks: 0,
            tiles: |_| 0,
        }
    }

    /// Reserves what `bytes` says the cover cache for the albums found
    /// takes on a card with `free` MiB free, last: the header says where,
    /// and the caller makes the file that long ([`Index::cache`]). Call
    /// before the first step.
    pub fn with_cache(mut self, free: u32, bytes: fn(usize, u32) -> u64) -> Self {
        (self.free, self.cache) = (free, bytes);
        self
    }

    /// Reserves `bytes` after the heap for the marks, as for the cache.
    pub fn with_marks(mut self, bytes: u64) -> Self {
        self.marks = bytes;
        self
    }

    /// Reserves what `bytes` says the small covers of the albums found
    /// take, before the cache's room.
    pub fn with_tiles(mut self, bytes: fn(usize) -> u64) -> Self {
        self.tiles = bytes;
        self
    }

    /// Writes `parts` as one heap entry: its offset in the heap.
    fn heap_put(&mut self, out: &mut dyn Out, parts: &[&[u8]]) -> Option<u32> {
        let at = u32::try_from(self.heap).ok()?;
        for part in parts {
            if !out.put(0, self.h.heap + self.heap, part) {
                return None;
            }
            self.heap += part.len() as u64;
        }
        Some(at)
    }

    /// The album of (name, artist), added if new, with its texts on the
    /// heap; `NONE` when full. A new one whose artist is only a track's, whose
    /// `number` comes then, is the album of the file before it, in the same
    /// folder, if the name is the same: a compilation, or a song with a
    /// guest. That album having the number says it is another of the name.
    fn album(
        &mut self,
        a: &mut [u16],
        out: &mut dyn Out,
        texts: [&[u8]; 3],
        number: Option<u32>,
    ) -> u16 {
        let [name, artist, genre] = texts;
        let mut hash = 0xcbf2_9ce4_8422_2325;
        fnv(&mut hash, name);
        let named = (self.dir.location().map_or(0, |l| l[0]), hash);
        if core::mem::replace(&mut self.last_name, named) != named {
            self.seen = None;
        }
        let n = number.unwrap_or(0) as usize;
        let (word, bit) = (n / 32 % 4, u32::from(n > 0) << (n % 32));
        let joins =
            number.is_some() && self.seen.is_some_and(|s| s[word] & bit == 0) && !name.is_empty();
        fnv(&mut hash, &[0xFF]);
        fnv(&mut hash, artist);
        let words = [
            hash as u16,
            (hash >> 16) as u16,
            (hash >> 32) as u16,
            (hash >> 48) as u16,
        ];
        let base = self.albums;
        let same = |a: &[u16], i: usize| a[base + ALBUM_WORDS * i..][..4] == words;
        let last = self.last_album.map(usize::from);
        let mut known = last.into_iter().chain((0..self.album_count).rev());
        let id = match known.find(|&i| same(a, i)) {
            Some(i) => i,
            None if joins => self.last_album.unwrap_or(NONE).into(),
            None => {
                let i = self.album_count;
                let at = base + ALBUM_WORDS * i;
                if i >= MOST || at + ALBUM_WORDS > self.top {
                    return NONE;
                }
                let mut head = [0u8; ALBUM_HEAD];
                for (to, text) in head.chunks_exact_mut(2).zip(texts) {
                    to.copy_from_slice(&(text.len() as u16).to_le_bytes());
                }
                let Some(text) = self.heap_put(out, &[&head, name, artist, genre]) else {
                    return NONE;
                };
                a[at..at + 4].copy_from_slice(&words);
                set32(a, at + 4, text);
                self.album_count += 1;
                i
            }
        } as u16;
        if self.last_album.replace(id) != Some(id) {
            self.seen = None;
        }
        self.seen.get_or_insert_default()[word] |= bit;
        id
    }

    /// Scratch for `n` items of `fixed` words and a key, sized so that
    /// `share` items of the same size fit; fewer key units when it is
    /// short, fewer items when even [`MIN_KEY`] units do not fit.
    fn items(&mut self, n: usize, fixed: usize, share: usize) -> Items {
        // Leave the album table room for an album a file.
        let floor = self.albums + ALBUM_WORDS * (self.album_count + self.counts.0) + 64;
        let free = self.top.saturating_sub(floor);
        let words = (free / share.max(1))
            .saturating_sub(1)
            .clamp(fixed + 1 + MIN_KEY, fixed + 1 + UNITS);
        let cap = n.min(free / (words + 1));
        let at = self.top - cap * (words + 1);
        self.top = at;
        Items {
            at,
            n: 0,
            cap,
            words,
        }
    }

    /// Runs the build for about `budget` units of work: an inspected file
    /// is 4, a directory entry or two sifts of a sort 1.
    #[inline(never)]
    pub fn step<D: BlockDevice>(
        &mut self,
        index: &mut Index,
        volume: &mut Volume<D>,
        tags: &mut Tags,
        out: &mut dyn Out,
        budget: usize,
        mut inspect: impl FnMut(&mut Volume<D>, &DirEntry, &mut Tags) -> Found,
    ) -> Step {
        let mut work = 0;
        let mut name = [0u8; NAME];
        while work < budget {
            if self.depth == 0 {
                return self.finish(index, out);
            }
            let level = self.depth - 1;
            match self.phase {
                Phase::Count | Phase::Files | Phase::Dirs => {
                    let next = match self.cursor.as_mut() {
                        Some(cursor) => {
                            self.at = cursor.position();
                            if self.phase == Phase::Files {
                                self.from = Some(cursor.clone());
                            }
                            volume.next_entry(cursor)
                        }
                        None => Err(neo_fs::Error::Corrupt),
                    };
                    let entry = match next {
                        Ok(Some(entry)) => entry,
                        Ok(None) => {
                            self.end_pass();
                            continue;
                        }
                        Err(_) => {
                            // An unreadable folder: what it has so far.
                            index.h.built.skipped += 1;
                            self.files.n = 0;
                            self.emit(index, out);
                            self.levels[level].kids.n = 0;
                            self.phase = Phase::Descend;
                            continue;
                        }
                    };
                    work += 1;
                    self.ordinal += 1;
                    if hidden(&entry) || (self.depth == 1 && own(&entry)) {
                        continue;
                    }
                    let ok = match (self.phase, entry.is_dir()) {
                        (Phase::Count, true) => {
                            self.counts.1 += 1;
                            true
                        }
                        (Phase::Count, false) => {
                            self.counts.0 += 1;
                            true
                        }
                        (Phase::Files, false) => {
                            work += 3;
                            self.file(index, volume, tags, out, &entry, &mut name, &mut inspect)
                        }
                        (Phase::Dirs, true) => self.kid(index, volume, out, &entry, &mut name),
                        _ => true,
                    };
                    if !ok {
                        return Step::Failed;
                    }
                }
                Phase::SortFiles | Phase::SortDirs => {
                    work += 1;
                    let (items, fixed, ordinal) = if self.phase == Phase::SortFiles {
                        (self.files, FILE_FIXED, 2)
                    } else {
                        (self.levels[level].kids, KID_FIXED, 6)
                    };
                    let (order, rest) = index.a[items.at..].split_at_mut(items.cap);
                    let rest = &*rest;
                    let done = self.sort.run(&mut order[..items.n], 2, &mut |x, y| {
                        let (x, y) = (usize::from(x) * items.words, usize::from(y) * items.words);
                        key(rest, x + fixed)
                            .cmp(key(rest, y + fixed))
                            .then(get32(rest, x + ordinal).cmp(&get32(rest, y + ordinal)))
                    });
                    if done && self.phase == Phase::SortFiles {
                        if !self.emit(index, out) {
                            return Step::Failed;
                        }
                        self.phase = Phase::Dirs;
                    } else if done {
                        self.phase = Phase::Descend;
                    }
                }
                Phase::Descend => {
                    work += 1;
                    self.descend(index, volume);
                }
            }
        }
        Step::Working
    }

    /// A pass over the folder's directory ended: on to the next.
    fn end_pass(&mut self) {
        let level = self.depth - 1;
        self.ordinal = 0;
        if let Some(c) = self.cursor.as_mut() {
            c.rewind();
        }
        match self.phase {
            Phase::Count => {
                let (files, mut dirs) = self.counts;
                if self.depth == DEPTH {
                    dirs = 0;
                }
                let share = files + dirs;
                self.levels[level].kids = self.items(dirs, KID_FIXED, share);
                self.files = self.items(files, FILE_FIXED, files);
                self.phase = Phase::Files;
            }
            Phase::Files => {
                self.sort = Sort::new(self.files.n);
                self.phase = Phase::SortFiles;
            }
            Phase::Dirs => {
                self.sort = Sort::new(self.levels[level].kids.n);
                self.phase = Phase::SortDirs;
            }
            _ => {}
        }
    }

    /// Inspects a file of the folder and writes its heap entry.
    #[allow(clippy::too_many_arguments)]
    fn file<D: BlockDevice>(
        &mut self,
        index: &mut Index,
        volume: &mut Volume<D>,
        tags: &mut Tags,
        out: &mut dyn Out,
        entry: &DirEntry,
        name: &mut [u8; NAME],
        inspect: &mut impl FnMut(&mut Volume<D>, &DirEntry, &mut Tags) -> Found,
    ) -> bool {
        let f = self.files;
        let b = index.h.built;
        if f.n >= f.cap {
            index.h.built.dropped += 1;
            return true;
        }
        clear(tags);
        let found = inspect(volume, entry, tags);
        let location = volume.open_file(entry).ok().and_then(|f| f.location());
        let text = entry.name().to_utf8(name).as_bytes();
        let (kind, album, at) = match (found, location) {
            (Found::Other, _) => return true,
            (Found::Track(codec), Some(loc)) if b.tracks as usize + f.n < self.h.cap[2] => {
                let artist = if tags.album_artist.is_empty() {
                    tags.artist.as_str()
                } else {
                    tags.album_artist.as_str()
                };
                let (title, album_name) = (tags.title.as_str(), tags.album.as_str());
                let texts = [album_name, artist, tags.genre.as_str()].map(str::as_bytes);
                let number = tags
                    .album_artist
                    .is_empty()
                    .then(|| match (tags.disc, tags.track) {
                        (_, None | Some(0)) => 0,
                        (disc, Some(track)) => {
                            disc.unwrap_or(1).wrapping_mul(40).wrapping_add(track)
                        }
                    });
                let album = self.album(index.a, out, texts, number);
                let codec_index = Codec::ALL.iter().position(|&c| c == codec).unwrap_or(0);
                let dir = self.dir.location().unwrap_or([0, 0]);
                let key = match self.from.take() {
                    Some(from) => entry_key_from(volume, from),
                    None => entry_key(volume, &self.dir, self.at),
                };
                let key = key.unwrap_or(0);
                let words = [
                    loc[0],
                    loc[1],
                    loc[2],
                    codec_index as u32
                        | tags.disc.unwrap_or(0).min(0xFF) << 8
                        | tags.track.unwrap_or(0).min(0xFFFF) << 16,
                    text.len() as u32 | (title.len() as u32) << 16,
                    album_name.len() as u32 | (artist.len() as u32) << 16,
                    tags.track_gain.map_or(i32::MIN, |g| g.max(i32::MIN + 1)) as u32,
                    tags.track_peak.map_or(u32::MAX, |p| p.min(u32::MAX - 1)),
                    tags.album_gain.map_or(i32::MIN, |g| g.max(i32::MIN + 1)) as u32,
                    tags.album_peak.map_or(u32::MAX, |p| p.min(u32::MAX - 1)),
                    dir[0],
                    dir[1],
                    self.at as u32,
                    key,
                ];
                let mut head = [0u8; TRACK_HEAD];
                for (chunk, w) in head.chunks_exact_mut(4).zip(words) {
                    chunk.copy_from_slice(&w.to_le_bytes());
                }
                let parts = [
                    &head[..],
                    text,
                    title.as_bytes(),
                    album_name.as_bytes(),
                    artist.as_bytes(),
                ];
                let Some(at) = self.heap_put(out, &parts) else {
                    index.h.built.dropped += 1;
                    return true;
                };
                (TRACK_KIND, album, at)
            }
            (Found::Playlist, Some(loc)) if (b.playlists as usize) < self.h.cap[1] => {
                let mut head = [0u8; LIST_HEAD];
                let words = [loc[0], loc[1], loc[2], text.len() as u32];
                for (chunk, w) in head.chunks_exact_mut(4).zip(words) {
                    chunk.copy_from_slice(&w.to_le_bytes());
                }
                let Some(at) = self.heap_put(out, &[&head, text]) else {
                    index.h.built.dropped += 1;
                    return true;
                };
                (0, NONE, at)
            }
            _ => {
                index.h.built.dropped += 1;
                return true;
            }
        };
        let i = f.item(f.n);
        let a = &mut *index.a;
        a[f.at + f.n] = f.n as u16;
        set32(a, i, at);
        set32(a, i + 2, self.ordinal);
        a[i + 4] = kind;
        a[i + 5] = album;
        set32(a, i + 6, ident(self.levels[self.depth - 1].ident, text));
        a[i + 8] = entry.created();
        put_key(
            a,
            i + FILE_FIXED,
            f.words - FILE_FIXED - 1,
            entry.name().units(),
        );
        self.files.n += 1;
        true
    }

    /// Notes a subfolder and writes its name to the heap.
    fn kid<D: BlockDevice>(
        &mut self,
        index: &mut Index,
        volume: &Volume<D>,
        out: &mut dyn Out,
        entry: &DirEntry,
        name: &mut [u8; NAME],
    ) -> bool {
        let level = self.depth - 1;
        let k = self.levels[level].kids;
        let location = volume.open_dir(entry).ok().and_then(|d| d.location());
        let (true, Some(location)) = (k.n < k.cap, location) else {
            index.h.built.dropped += 1;
            return true;
        };
        let text = entry.name().to_utf8(name).as_bytes();
        let len = (text.len() as u16).to_le_bytes();
        let Some(at) = self.heap_put(out, &[&len, text]) else {
            index.h.built.dropped += 1;
            return true;
        };
        let i = k.item(k.n);
        let a = &mut *index.a;
        a[k.at + k.n] = k.n as u16;
        set32(a, i, location[0]);
        set32(a, i + 2, location[1]);
        set32(a, i + 4, at);
        set32(a, i + 6, self.ordinal);
        set32(a, i + 8, ident(self.levels[level].ident, text));
        put_key(
            a,
            i + KID_FIXED,
            k.words - KID_FIXED - 1,
            entry.name().units(),
        );
        self.levels[level].kids.n += 1;
        true
    }

    /// Gives the folder's sorted files their library positions, and
    /// frees their scratch.
    fn emit(&mut self, index: &mut Index, out: &mut dyn Out) -> bool {
        let folder = usize::from(self.levels[self.depth - 1].folder);
        let f = self.files;
        let first = index.h.built.tracks as usize;
        let mut tracks = 0;
        for k in 0..f.n {
            let i = f.item(usize::from(index.a[f.at + k]));
            let at = get32(index.a, i);
            if index.a[i + 4] == TRACK_KIND {
                let position = first + tracks;
                let mut stamp = [0u8; STAMP_BYTES];
                stamp[..4].copy_from_slice(&at.to_le_bytes());
                stamp[4..8].copy_from_slice(&get32(index.a, i + 6).to_le_bytes());
                stamp[8..10].copy_from_slice(&index.a[i + 8].to_le_bytes());
                let to = self.h.table + (STAMP_BYTES * position) as u64;
                if !out.put(1, to, &stamp) {
                    return false;
                }
                index.a[self.h.albums_at() + position] = index.a[i + 5];
                tracks += 1;
            } else {
                let r = self.h.lists_at() + 4 * index.h.built.playlists as usize;
                index.a[r] = folder as u16;
                index.a[r + 1] = tracks as u16;
                set32(index.a, r + 2, at);
                index.h.built.playlists += 1;
            }
        }
        index.h.built.tracks += tracks as u32;
        let r = 6 * folder;
        index.a[r + 1] = first as u16;
        index.a[r + 2] = tracks as u16;
        index.a[r + 3] = f.words.saturating_sub(FILE_FIXED + 1) as u16;
        if f.cap > 0 {
            self.top = f.end();
        }
        self.files = Items::default();
        true
    }

    /// Opens the next sorted subfolder, or leaves the folder.
    fn descend<D: BlockDevice>(&mut self, index: &mut Index, volume: &mut Volume<D>) {
        let level = self.depth - 1;
        let l = self.levels[level];
        if l.next >= l.kids.n {
            self.top = l.mark;
            self.depth -= 1;
            return;
        }
        self.levels[level].next += 1;
        let i = l.kids.item(usize::from(index.a[l.kids.at + l.next]));
        let dir = volume.dir_at([get32(index.a, i), get32(index.a, i + 2)]);
        let folder = index.h.built.folders as usize;
        let Ok(dir) = dir else {
            index.h.built.skipped += 1;
            return;
        };
        if folder >= self.h.cap[0] {
            index.h.built.dropped += 1;
            return;
        }
        let r = 6 * folder;
        index.a[r..r + 4].copy_from_slice(&[l.folder, 0, 0, 0]);
        set32(index.a, r + 4, get32(index.a, i + 4));
        index.h.built.folders += 1;
        self.levels[self.depth] = Level {
            folder: folder as u16,
            ident: get32(index.a, i + 8),
            mark: self.top,
            ..Level::default()
        };
        self.depth += 1;
        self.cursor = Some(dir.cursor());
        self.dir = dir;
        self.phase = Phase::Count;
        self.counts = (0, 0);
        self.ordinal = 0;
    }

    /// Writes the header and the RAM image.
    fn finish(&mut self, index: &mut Index, out: &mut dyn Out) -> Step {
        let mut at = align(index.h.heap + self.heap);
        index.h.albums = self.album_count;
        // What matters more comes first: a card short of room keeps that.
        let songs = index.h.built.tracks as usize;
        let catalog = if songs > 0 {
            catalog::region(self.album_count, songs)
        } else {
            0
        };
        let h = &mut index.h;
        let regions = [&mut h.catalog, &mut h.marks, &mut h.tiles, &mut h.cache];
        let tiles = (self.tiles)(self.album_count);
        let cache = (self.cache)(self.album_count, self.free);
        let sizes = [catalog, self.marks, tiles, cache];
        for (region, len) in regions.into_iter().zip(sizes) {
            if at + len <= u64::from(u32::MAX) {
                *region = [at, len];
                at += len;
            }
        }
        let h = index.h;
        let mut head = [0u8; 512];
        for (chunk, w) in head.chunks_exact_mut(4).zip(h.words()) {
            chunk.copy_from_slice(&w.to_le_bytes());
        }
        if !out.put(2, 0, &head) || !out.put(2, IMAGE_AT, bytes(&index.a[..h.fixed()])) {
            return Step::Failed;
        }
        Step::Done(h.built)
    }
}

/// Where the marks are in an index file whose first bytes are `head`, and
/// their bytes, if it is of a version that keeps them there.
pub fn marks_in(head: &[u8; HEAD_BYTES]) -> Option<(u64, u64)> {
    let w = |i: usize| word_of(head, i);
    let sizes = [crate::marks::REGION, crate::marks::REGION_BEFORE];
    (w(0) == MAGIC && (5..=VERSION).contains(&w(1)) && sizes.contains(&w(17).into()))
        .then(|| (w(16).into(), w(17).into()))
}

/// Where the small covers are in it, and their bytes, the same way.
pub fn tiles_in(head: &[u8; HEAD_BYTES]) -> Option<(u64, u64)> {
    let w = |i: usize| word_of(head, i);
    let len = u64::from(w(22));
    #[cfg(feature = "map")]
    let len = if w(23) == MAPPED {
        len.saturating_sub(MAP_BYTES)
    } else {
        len
    };
    (w(0) == MAGIC && (6..=VERSION).contains(&w(1)) && len > 0).then(|| (w(21).into(), len))
}

/// Bytes of an index file [`marks_in`] and [`tiles_in`] look at.
pub const HEAD_BYTES: usize = 4 * WORDS;

fn word_of(head: &[u8; HEAD_BYTES], i: usize) -> u32 {
    u32::from_le_bytes([
        head[4 * i],
        head[4 * i + 1],
        head[4 * i + 2],
        head[4 * i + 3],
    ])
}

/// Empties `tags` field by field, so no whole `Tags` lands on the stack.
pub fn clear(tags: &mut Tags) {
    tags.title = Default::default();
    tags.artist = Default::default();
    tags.album = Default::default();
    tags.album_artist = Default::default();
    tags.genre = Default::default();
    (tags.track, tags.track_total, tags.disc, tags.disc_total) = (None, None, None, None);
    (tags.track_gain, tags.track_peak) = (None, None);
    (tags.album_gain, tags.album_peak) = (None, None);
    tags.cover = None;
    tags.lyrics = None;
}

/// A file read through its volume, for the probe and the tag readers.
pub struct VolumeFile<'v, D> {
    pub volume: &'v mut Volume<D>,
    pub file: File,
}

impl<D: BlockDevice> VolumeFile<'_, D> {
    fn read(&mut self, offset: u64, buf: &mut [u8]) -> Result<usize, neo_fs::Error<D::Error>> {
        self.file.seek(offset);
        self.volume.read(&mut self.file, buf)
    }
}

impl<D: BlockDevice> neo_link::Reader for VolumeFile<'_, D> {
    type Error = neo_fs::Error<D::Error>;
    fn size(&self) -> u64 {
        self.file.size()
    }
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<usize, Self::Error> {
        self.read(offset, buf)
    }
}

impl<D: BlockDevice> Source for VolumeFile<'_, D> {
    type Error = neo_fs::Error<D::Error>;
    fn size(&self) -> u64 {
        self.file.size()
    }
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<usize, Self::Error> {
        self.read(offset, buf)
    }
}

/// The device's inspector: `.m3u` and `.m3u8` are playlists; any other
/// file that `neo-link` recognises by content is a track, with its tags.
#[inline(never)]
pub fn inspect<D: BlockDevice>(volume: &mut Volume<D>, entry: &DirEntry, tags: &mut Tags) -> Found {
    if is_playlist_name(entry.name().units()) {
        return Found::Playlist;
    }
    let Ok(file) = volume.open_file(entry) else {
        return Found::Other;
    };
    let mut input = VolumeFile { volume, file };
    let Ok(codec) = probe(&mut input) else {
        return Found::Other;
    };
    read_tags(&mut input, tags);
    Found::Track(codec)
}

/// Reads `file`'s tags into `tags`, cover location included. One copy of
/// `neo_tags::read` for the walk and for the interface's cover lookup.
#[inline(never)]
pub fn read_tags<D: BlockDevice>(file: &mut VolumeFile<'_, D>, tags: &mut Tags) -> bool {
    let mut scratch = [0u8; 256];
    neo_tags::read(file, &mut scratch, tags).is_ok()
}
