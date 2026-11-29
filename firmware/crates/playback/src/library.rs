//! The card's library: every folder, audio file and playlist on a volume,
//! with the tags the player needs, and the play order built from it.
//!
//! Everything lives in one arena of `u32` words that the caller lends, so
//! the library is as large as the RAM given to it, not a track count.
//! Records grow up from the start; the table of track records grows down
//! from the end; the play order sits in the free words between them.
//!
//! [`Index::build`] walks the volume depth first (at most [`DEPTH`]
//! folders deep) and asks an inspector what each file is: [`inspect`]
//! probes it with `neo-link` and reads its tags with `neo-tags`. Then the
//! tracks are sorted into library order: folders by path and files by
//! name, both with `neo-core`'s natural sort. A folder's tracks are then
//! one run of that order.
//!
//! A track is found again on the card by its folder chain and the
//! ordinal of each entry in its directory, so no file system handle is
//! kept per track. Playlist entries resolve against the index alone.
//!
//! The arena holds plain words, so the index is also a file image
//! ([`Index::image_word`], [`Index::restore`]): a header with the walk's
//! [`fingerprint`], then the records and the track table. A card whose
//! folders still give that fingerprint can load it instead of reading
//! every file's tags again.

use core::cmp::Ordering;

#[cfg(not(target_endian = "little"))]
compile_error!("Index::text borrows packed strings: little-endian targets only");

use neo_core::sort;
use neo_fs::{BlockDevice, DirEntry, File, Volume};
use neo_link::Codec;
use neo_link::probe::probe;
use neo_tags::{Source, Tags};

use crate::dsp::ReplayGain;

/// Folders deeper than this are not walked.
pub const DEPTH: usize = 24;
const NONE: u32 = u32::MAX;
const FOLDER: u32 = 1;
const TRACK: u32 = 2;
const ALBUM: u32 = 3;
const PLAYLIST: u32 = 4;
/// Name bytes kept, and units compared.
const NAME: usize = 255 * 3;
const UNITS: usize = 256;

/// What an inspector says a file is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Found {
    Other,
    /// Audio for this codec; the tags are in the builder's [`Tags`].
    Track(Codec),
    Playlist,
}

/// What [`Index::build`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Built {
    pub folders: u32,
    pub tracks: u32,
    pub playlists: u32,
    /// Entries dropped because the arena was full.
    pub dropped: u32,
    /// Folders not walked: too deep, or unreadable.
    pub skipped: u32,
    /// FNV-1a over every entry walked: names, sizes and kinds in order.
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
    /// A playlist's entries, in its order.
    Playlist(u32),
}

/// A record's place in the arena.
pub type Ref = u32;

pub struct Index<'a> {
    words: &'a mut [u32],
    used: usize,
    tracks: usize,
    order: usize,
    built: Built,
}

fn header(kind: u32, words: usize) -> u32 {
    kind | (words as u32) << 8
}

fn fnv(hash: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *hash ^= u64::from(b);
        *hash = hash.wrapping_mul(0x100_0000_01b3);
    }
}

/// UTF-8 into UTF-16 units, cut at [`UNITS`].
fn units<'b>(text: &[u8], out: &'b mut [u16; UNITS]) -> &'b [u16] {
    let text = core::str::from_utf8(text).unwrap_or("");
    let mut n = 0;
    for unit in text.encode_utf16().take(UNITS) {
        out[n] = unit;
        n += 1;
    }
    &out[..n]
}

/// Names equal as FAT compares them: letter case ignored.
fn same_name(a: &[u8], b: &str) -> bool {
    let a = core::str::from_utf8(a).unwrap_or("");
    a.chars()
        .flat_map(char::to_uppercase)
        .eq(b.chars().flat_map(char::to_uppercase))
}

/// Heapsort over `order`, a total order. One routine behind a `dyn`
/// comparator for every sort here: `sort_unstable_by` would build a
/// quicksort per call site (4.8 KB each on the device).
#[inline(never)]
fn sort_words(words: &mut [u32], order: &mut dyn FnMut(u32, u32) -> Ordering) {
    let mut sift = |words: &mut [u32], mut root: usize, end: usize| {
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
    };
    let n = words.len();
    for root in (0..n / 2).rev() {
        sift(words, root, n);
    }
    for end in (1..n).rev() {
        words.swap(0, end);
        sift(words, 0, end);
    }
}

fn natural(a: &[u8], b: &[u8]) -> Ordering {
    let (mut ua, mut ub) = ([0; UNITS], [0; UNITS]);
    sort::compare(units(a, &mut ua), units(b, &mut ub))
}

impl<'a> Index<'a> {
    pub fn new(words: &'a mut [u32]) -> Self {
        Index {
            words,
            used: 0,
            tracks: 0,
            order: 0,
            built: Built::default(),
        }
    }

    pub fn built(&self) -> Built {
        self.built
    }

    pub fn tracks(&self) -> usize {
        self.tracks
    }

    /// Words in use for records and the track table.
    pub fn words_used(&self) -> usize {
        self.used + self.tracks
    }

    pub fn clear(&mut self) {
        (self.used, self.tracks, self.order) = (0, 0, 0);
        self.built = Built::default();
    }

    fn kind(&self, at: Ref) -> u32 {
        self.words[at as usize] & 0xFF
    }

    fn len(&self, at: Ref) -> usize {
        (self.words[at as usize] >> 8) as usize
    }

    fn word(&self, at: Ref, i: usize) -> u32 {
        self.words[at as usize + i]
    }

    fn free(&self) -> usize {
        self.words.len() - self.tracks - self.used
    }

    /// Appends a record of `fields` and up to two strings, or `None` when
    /// it does not fit beside `reserve` more words.
    fn push(
        &mut self,
        kind: u32,
        fields: &[u32],
        strings: [&[u8]; 2],
        reserve: usize,
    ) -> Option<Ref> {
        let bytes = strings[0].len() + strings[1].len();
        let words = 1 + fields.len() + 1 + bytes.div_ceil(4);
        if words + reserve > self.free() {
            return None;
        }
        let at = self.used;
        self.words[at] = header(kind, words);
        self.words[at + 1..at + 1 + fields.len()].copy_from_slice(fields);
        let lens = at + 1 + fields.len();
        self.words[lens] = strings[0].len() as u32 | (strings[1].len() as u32) << 16;
        let text = &mut self.words[lens + 1..at + words];
        text.fill(0);
        for (i, &b) in strings[0].iter().chain(strings[1]).enumerate() {
            text[i / 4] |= u32::from(b) << (8 * (i % 4));
        }
        self.used += words;
        Some(at as Ref)
    }

    /// String `which` (0 or 1) of the record at `at`, whose fields are
    /// `fields` words.
    fn string<'b>(&self, at: Ref, fields: usize, which: usize, out: &'b mut [u8]) -> &'b [u8] {
        let lens = self.word(at, 1 + fields);
        let (l0, l1) = ((lens & 0xFFFF) as usize, (lens >> 16) as usize);
        let (from, n) = if which == 0 { (0, l0) } else { (l0, l1) };
        let n = n.min(out.len());
        let base = at as usize + 2 + fields;
        for (i, o) in out[..n].iter_mut().enumerate() {
            let k = from + i;
            *o = (self.words[base + k / 4] >> (8 * (k % 4))) as u8;
        }
        &out[..n]
    }

    fn records(&self) -> impl Iterator<Item = Ref> + '_ {
        let mut at = 0;
        core::iter::from_fn(move || {
            (at < self.used).then(|| {
                let r = at as Ref;
                at += self.len(r).max(1);
                r
            })
        })
    }

    fn table(&self, i: usize) -> usize {
        self.words.len() - 1 - i
    }

    /// The record of track `n` in library order.
    pub fn track(&self, n: usize) -> Option<Ref> {
        (n < self.tracks).then(|| self.words[self.table(n)])
    }

    // Folders: [parent, ordinal, rank], name.

    pub fn parent(&self, folder: Ref) -> Option<Ref> {
        Some(self.word(folder, 1)).filter(|&p| p != NONE)
    }

    fn depth(&self, mut folder: Ref) -> usize {
        let mut depth = 0;
        while let Some(p) = self.parent(folder) {
            folder = p;
            depth += 1;
        }
        depth
    }

    fn ancestor(&self, mut folder: Ref, up: usize) -> Ref {
        for _ in 0..up {
            folder = self.parent(folder).unwrap_or(folder);
        }
        folder
    }

    pub fn folder_name<'b>(&self, folder: Ref, out: &'b mut [u8]) -> &'b [u8] {
        self.string(folder, 3, 0, out)
    }

    /// Orders folders by path, comparing names with the natural sort.
    #[inline(never)]
    fn compare_folders(&self, a: Ref, b: Ref) -> Ordering {
        let (da, db) = (self.depth(a), self.depth(b));
        let (mut x, mut y) = (a, b);
        if da > db {
            x = self.ancestor(a, da - db);
            if x == b {
                return Ordering::Greater;
            }
        } else if db > da {
            y = self.ancestor(b, db - da);
            if y == a {
                return Ordering::Less;
            }
        }
        if x == y {
            return Ordering::Equal;
        }
        while self.parent(x) != self.parent(y) {
            x = self.parent(x).unwrap_or(x);
            y = self.parent(y).unwrap_or(y);
        }
        let (mut na, mut nb) = ([0; NAME], [0; NAME]);
        natural(self.folder_name(x, &mut na), self.folder_name(y, &mut nb))
            .then(self.word(x, 2).cmp(&self.word(y, 2)))
    }

    // Tracks: [folder, ordinal, album, tg, tp, ag, ap, number | disc << 16
    // | codec << 24, library position], name, title.

    pub fn folder_of(&self, track: Ref) -> Ref {
        self.word(track, 1)
    }

    pub fn ordinal(&self, record: Ref) -> u32 {
        self.word(record, 2)
    }

    pub fn album_of(&self, track: Ref) -> Option<Ref> {
        Some(self.word(track, 3)).filter(|&a| a != NONE)
    }

    pub fn codec(&self, track: Ref) -> Codec {
        Codec::ALL[(self.word(track, 8) >> 24) as usize % Codec::ALL.len()]
    }

    /// Disc and track number, 0 when untagged.
    pub fn numbers(&self, track: Ref) -> (u32, u32) {
        let w = self.word(track, 8);
        ((w >> 16) & 0xFF, w & 0xFFFF)
    }

    pub fn replay_gain(&self, track: Ref) -> ReplayGain {
        let gain = |i| Some(self.word(track, i) as i32).filter(|&g| g != i32::MIN);
        let peak = |i| Some(self.word(track, i)).filter(|&p| p != NONE);
        ReplayGain {
            track_gain: gain(4),
            track_peak: peak(5),
            album_gain: gain(6),
            album_peak: peak(7),
        }
    }

    pub fn name<'b>(&self, track: Ref, out: &'b mut [u8]) -> &'b [u8] {
        self.string(track, 9, 0, out)
    }

    pub fn title<'b>(&self, track: Ref, out: &'b mut [u8]) -> &'b [u8] {
        self.string(track, 9, 1, out)
    }

    /// The library position of a track record.
    pub fn position_of(&self, track: Ref) -> usize {
        self.word(track, 9) as usize
    }

    // Albums: name, artist. Playlists: [folder, ordinal], name.

    pub fn album_name<'b>(&self, album: Ref, out: &'b mut [u8]) -> &'b [u8] {
        self.string(album, 0, 0, out)
    }

    pub fn album_artist<'b>(&self, album: Ref, out: &'b mut [u8]) -> &'b [u8] {
        self.string(album, 0, 1, out)
    }

    pub fn playlists(&self) -> impl Iterator<Item = Ref> + '_ {
        self.records().filter(|&r| self.kind(r) == PLAYLIST)
    }

    pub fn playlist_name<'b>(&self, playlist: Ref, out: &'b mut [u8]) -> &'b [u8] {
        self.string(playlist, 2, 0, out)
    }

    // Browsing: a folder's subfolders, playlists and run of tracks.

    /// The root folder, once something is indexed.
    pub fn root(&self) -> Option<Ref> {
        (self.used > 0 && self.kind(0) == FOLDER).then_some(0)
    }

    /// The folder a playlist is in.
    pub fn playlist_folder(&self, playlist: Ref) -> Ref {
        self.word(playlist, 1)
    }

    pub fn is_playlist(&self, record: Ref) -> bool {
        (record as usize) < self.used && self.kind(record) == PLAYLIST
    }

    /// The folders directly in `folder`, in path order.
    pub fn subfolders<'b>(&self, folder: Ref, out: &'b mut [Ref]) -> &'b [Ref] {
        let mut n = 0;
        for r in self.records() {
            if n < out.len() && self.kind(r) == FOLDER && self.parent(r) == Some(folder) {
                out[n] = r;
                n += 1;
            }
        }
        let rank = |r: Ref| self.word(r, 3);
        sort_words(&mut out[..n], &mut |a, b| rank(a).cmp(&rank(b)));
        &out[..n]
    }

    /// The playlists directly in `folder`, by name in natural order.
    pub fn playlists_in<'b>(&self, folder: Ref, out: &'b mut [Ref]) -> &'b [Ref] {
        let mut n = 0;
        for r in self.records() {
            if n < out.len() && self.kind(r) == PLAYLIST && self.word(r, 1) == folder {
                out[n] = r;
                n += 1;
            }
        }
        sort_words(&mut out[..n], &mut |a, b| {
            natural(self.text(a).0, self.text(b).0)
        });
        &out[..n]
    }

    /// The library positions of the tracks directly in `folder`: one run,
    /// in name order.
    pub fn tracks_in(&self, folder: Ref) -> core::ops::Range<usize> {
        let of = |n: usize| self.track(n).map(|t| self.folder_of(t));
        let start = (0..self.tracks).find(|&n| of(n) == Some(folder));
        let Some(start) = start else {
            return 0..0;
        };
        let end = (start..self.tracks)
            .find(|&n| of(n) != Some(folder))
            .unwrap_or(self.tracks);
        start..end
    }

    /// How many tracks of `run` sort before `name` (natural order).
    pub fn tracks_before(&self, run: core::ops::Range<usize>, name: &[u8]) -> usize {
        let (mut lo, mut hi) = (run.start, run.end);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let t = self.track(mid).map_or(&[][..], |t| self.text(t).0);
            if natural(t, name) == Ordering::Less {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo - run.start
    }

    /// A folder's, track's or playlist's name and its second string (a
    /// track's title, else empty), borrowed from the arena.
    pub fn text(&self, record: Ref) -> (&[u8], &[u8]) {
        let fields = match self.kind(record) {
            FOLDER => 3,
            TRACK => 9,
            PLAYLIST => 2,
            _ => 0,
        };
        let lens = self.word(record, 1 + fields);
        let (l0, l1) = ((lens & 0xFFFF) as usize, (lens >> 16) as usize);
        let base = record as usize + 2 + fields;
        let words = &self.words[base..record as usize + self.len(record)];
        // SAFETY: the string bytes are packed little end first into these
        // words (`push`), so on a little-endian target their memory is the
        // string; the slice stays inside `words`.
        let bytes =
            unsafe { core::slice::from_raw_parts(words.as_ptr().cast::<u8>(), words.len() * 4) };
        (&bytes[..l0], &bytes[l0..l0 + l1])
    }

    /// The album record for (name, artist), added if new.
    #[inline(never)]
    fn album(&mut self, last: &mut Option<Ref>, name: &[u8], artist: &[u8]) -> Option<Ref> {
        let same = |index: &Self, a: Ref| {
            let (mut n, mut r) = ([0; 512], [0; 512]);
            index.album_name(a, &mut n) == name && index.album_artist(a, &mut r) == artist
        };
        if let Some(a) = *last
            && same(self, a)
        {
            return Some(a);
        }
        let found = self
            .records()
            .find(|&r| self.kind(r) == ALBUM && same(self, r));
        let album = found.or_else(|| self.push(ALBUM, &[], [name, artist], 1))?;
        *last = Some(album);
        Some(album)
    }

    /// Walks `volume` and indexes what `inspect` recognises, then sorts the
    /// tracks into library order.
    #[inline(never)]
    pub fn build<D: BlockDevice>(
        &mut self,
        volume: &mut Volume<D>,
        tags: &mut Tags,
        mut inspect: impl FnMut(&mut Volume<D>, &DirEntry, &mut Tags) -> Found,
    ) -> Built {
        self.clear();
        let mut built = Built {
            fingerprint: 0xcbf2_9ce4_8422_2325,
            ..Built::default()
        };
        let Some(root) = self.push(FOLDER, &[NONE, 0, 0], [b"", b""], 0) else {
            return built;
        };
        built.folders = 1;
        let mut stack = [const { None }; DEPTH];
        stack[0] = Some((volume.root().cursor(), root, 0u32));
        let mut depth = 1;
        let mut last_album = None;
        let mut name = [0u8; NAME];
        while depth > 0 {
            let Some((cursor, folder, ordinal)) = stack[depth - 1].as_mut() else {
                break;
            };
            let folder = *folder;
            let entry = match volume.next_entry(cursor) {
                Ok(Some(entry)) => entry,
                Ok(None) => {
                    depth -= 1;
                    continue;
                }
                Err(_) => {
                    built.skipped += 1;
                    depth -= 1;
                    continue;
                }
            };
            let at = *ordinal;
            *ordinal += 1;
            let text = entry.name().to_utf8(&mut name).as_bytes();
            fnv(&mut built.fingerprint, text);
            fnv(&mut built.fingerprint, &entry.size().to_le_bytes());
            fnv(&mut built.fingerprint, &[u8::from(entry.is_dir())]);
            if entry.is_hidden() || text.starts_with(b".") {
                continue;
            }
            let text_len = text.len();
            if entry.is_dir() {
                let child = self.push(FOLDER, &[folder, at, 0], [&name[..text_len], b""], 0);
                match (child, volume.open_dir(&entry)) {
                    (None, _) => built.dropped += 1,
                    (Some(_), _) if depth == DEPTH => built.skipped += 1,
                    (Some(child), Ok(dir)) => {
                        built.folders += 1;
                        stack[depth] = Some((dir.cursor(), child, 0));
                        depth += 1;
                    }
                    (Some(_), Err(_)) => built.skipped += 1,
                }
                continue;
            }
            clear(tags);
            match inspect(volume, &entry, tags) {
                Found::Other => {}
                Found::Playlist => {
                    match self.push(PLAYLIST, &[folder, at], [&name[..text_len], b""], 0) {
                        Some(_) => built.playlists += 1,
                        None => built.dropped += 1,
                    }
                }
                Found::Track(codec) => {
                    let artist = if tags.album_artist.is_empty() {
                        tags.artist.as_str()
                    } else {
                        tags.album_artist.as_str()
                    };
                    let album = if tags.album.is_empty() {
                        Some(NONE)
                    } else {
                        self.album(
                            &mut last_album,
                            tags.album.as_str().as_bytes(),
                            artist.as_bytes(),
                        )
                    };
                    let codec_index = Codec::ALL.iter().position(|&c| c == codec).unwrap_or(0);
                    let fields = [
                        folder,
                        at,
                        album.unwrap_or(NONE),
                        tags.track_gain.map_or(i32::MIN, |g| g.max(i32::MIN + 1)) as u32,
                        tags.track_peak.map_or(NONE, |p| p.min(NONE - 1)),
                        tags.album_gain.map_or(i32::MIN, |g| g.max(i32::MIN + 1)) as u32,
                        tags.album_peak.map_or(NONE, |p| p.min(NONE - 1)),
                        tags.track.unwrap_or(0).min(0xFFFF)
                            | tags.disc.unwrap_or(0).min(0xFF) << 16
                            | (codec_index as u32) << 24,
                        0,
                    ];
                    let title = tags.title.as_str().as_bytes();
                    match album
                        .and_then(|_| self.push(TRACK, &fields, [&name[..text_len], title], 1))
                    {
                        Some(track) => {
                            self.tracks += 1;
                            let slot = self.table(self.tracks - 1);
                            self.words[slot] = track;
                            built.tracks += 1;
                        }
                        None => built.dropped += 1,
                    }
                }
            }
        }
        self.sort();
        self.built = built;
        built
    }

    /// Ranks folders by path, then sorts the track table by folder rank
    /// and name.
    #[inline(never)]
    fn sort(&mut self) {
        // The folder records' refs, in the free words, sorted by path.
        let base = self.used;
        let mut count = 0;
        let mut at = 0;
        while at < self.used {
            if self.kind(at as Ref) == FOLDER && base + count < self.words.len() - self.tracks {
                self.words[base + count] = at as Ref;
                count += 1;
            }
            at += self.len(at as Ref).max(1);
        }
        {
            let (records, rest) = self.words.split_at_mut(base);
            let index = Index {
                words: records,
                used: base,
                tracks: 0,
                order: 0,
                built: Built::default(),
            };
            sort_words(&mut rest[..count], &mut |a, b| index.compare_folders(a, b));
            for (rank, &folder) in rest[..count].iter().enumerate() {
                records[folder as usize + 3] = rank as u32;
            }
        }
        let tracks = self.tracks;
        let start = self.words.len() - tracks;
        let (records, table) = self.words.split_at_mut(start);
        let index = Index {
            words: records,
            used: base,
            tracks: 0,
            order: 0,
            built: Built::default(),
        };
        // The table runs from the end down: reverse it so that index 0,
        // the last word, is the first track.
        sort_words(table, &mut |a, b| index.compare_tracks(a, b).reverse());
        for (i, &track) in table.iter().enumerate() {
            records[track as usize + 9] = (tracks - 1 - i) as u32;
        }
    }

    #[inline(never)]
    fn compare_tracks(&self, a: Ref, b: Ref) -> Ordering {
        let rank = |t: Ref| self.word(self.folder_of(t), 3);
        let (mut na, mut nb) = ([0; NAME], [0; NAME]);
        rank(a)
            .cmp(&rank(b))
            .then_with(|| natural(self.name(a, &mut na), self.name(b, &mut nb)))
            .then(self.ordinal(a).cmp(&self.ordinal(b)))
    }

    // The play order: library positions in the free words.

    pub fn order_len(&self) -> usize {
        self.order
    }

    /// The library position at place `i` of the play order.
    pub fn order(&self, i: usize) -> Option<usize> {
        (i < self.order).then(|| self.words[self.used + i] as usize)
    }

    fn order_room(&self) -> usize {
        self.free()
    }

    fn order_push(&mut self, position: usize) -> bool {
        if self.order >= self.order_room() {
            return false;
        }
        self.words[self.used + self.order] = position as u32;
        self.order += 1;
        true
    }

    /// Fills the play order with `scope`, around library position
    /// `current` (for a folder or an album). Returns where `current` is
    /// in it.
    #[inline(never)]
    pub fn set_scope(&mut self, scope: Scope, current: Option<usize>) -> Option<usize> {
        self.order = 0;
        let current_ref = current.and_then(|n| self.track(n));
        match scope {
            Scope::All => {
                for n in 0..self.tracks {
                    self.order_push(n);
                }
            }
            Scope::Folder => {
                let folder = current_ref.map(|t| self.folder_of(t));
                for n in 0..self.tracks {
                    if folder.is_none() || self.track(n).map(|t| self.folder_of(t)) == folder {
                        self.order_push(n);
                    }
                }
            }
            Scope::Album => {
                let album = current_ref.and_then(|t| self.album_of(t));
                for n in 0..self.tracks {
                    let t = self.track(n).map(|t| self.album_of(t));
                    let keep = match (album, current_ref) {
                        (Some(a), _) => t == Some(Some(a)),
                        (None, Some(c)) => self.track(n) == Some(c),
                        (None, None) => true,
                    };
                    if keep {
                        self.order_push(n);
                    }
                }
                let (used, order) = (self.used, self.order);
                let (records, rest) = self.words.split_at_mut(used);
                let tracks = self.tracks;
                let table_start = rest.len() - tracks;
                let (order_words, table) = rest.split_at_mut(table_start);
                let index = Index {
                    words: records,
                    used,
                    tracks: 0,
                    order: 0,
                    built: Built::default(),
                };
                let track_at = |n: u32| table[tracks - 1 - n as usize];
                sort_words(&mut order_words[..order], &mut |a, b| {
                    let (ta, tb) = (track_at(a), track_at(b));
                    index.numbers(ta).cmp(&index.numbers(tb)).then(a.cmp(&b))
                });
            }
            Scope::Playlist(_) => {}
        }
        current.and_then(|c| (0..self.order).find(|&i| self.order(i) == Some(c)))
    }

    /// Adds a resolved playlist entry to the play order.
    pub fn push_order(&mut self, position: usize) -> bool {
        position < self.tracks && self.order_push(position)
    }

    /// Shuffles the play order with `seed`, keeping place `first` first.
    pub fn shuffle(&mut self, seed: u32, first: Option<usize>) {
        let base = self.used;
        let order = &mut self.words[base..base + self.order];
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

    /// The record of the entry at `path` (absolute, `/`-separated, case
    /// ignored): a folder, a track or a playlist.
    #[inline(never)]
    pub fn find(&self, path: &str) -> Option<Ref> {
        let mut folder = self.records().next().filter(|&r| self.kind(r) == FOLDER)?;
        let mut parts = path.split('/').filter(|p| !p.is_empty()).peekable();
        let mut buf = [0u8; NAME];
        while let Some(part) = parts.next() {
            let last = parts.peek().is_none();
            let found = self.records().find(|&r| match self.kind(r) {
                FOLDER => {
                    self.parent(r) == Some(folder) && same_name(self.folder_name(r, &mut buf), part)
                }
                TRACK if last => {
                    self.folder_of(r) == folder && same_name(self.name(r, &mut buf), part)
                }
                PLAYLIST if last => {
                    self.word(r, 1) == folder && same_name(self.playlist_name(r, &mut buf), part)
                }
                _ => false,
            })?;
            if last {
                return Some(found);
            }
            if self.kind(found) != FOLDER {
                return None;
            }
            folder = found;
        }
        Some(folder)
    }

    pub fn is_folder(&self, record: Ref) -> bool {
        self.kind(record) == FOLDER
    }

    pub fn is_track(&self, record: Ref) -> bool {
        self.kind(record) == TRACK
    }

    /// Writes the absolute path of a track, folder or playlist into `out`.
    #[inline(never)]
    pub fn path<'b>(&self, record: Ref, out: &'b mut [u8]) -> &'b str {
        let (folder, name_fields) = match self.kind(record) {
            TRACK => (Some(self.folder_of(record)), Some(9)),
            PLAYLIST => (Some(self.word(record, 1)), Some(2)),
            _ => (Some(record), None),
        };
        fn put(bytes: &[u8], out: &mut [u8], len: &mut usize) {
            let n = bytes.len().min(out.len() - *len);
            out[*len..*len + n].copy_from_slice(&bytes[..n]);
            *len += n;
        }
        let mut len = 0;
        if let Some(f) = folder {
            let depth = self.depth(f);
            for up in (0..depth).rev() {
                let mut name = [0u8; NAME];
                put(b"/", out, &mut len);
                put(
                    self.folder_name(self.ancestor(f, up), &mut name),
                    out,
                    &mut len,
                );
            }
        }
        if let Some(fields) = name_fields {
            let mut name = [0u8; NAME];
            put(b"/", out, &mut len);
            put(self.string(record, fields, 0, &mut name), out, &mut len);
        }
        if len == 0 {
            put(b"/", out, &mut len);
        }
        core::str::from_utf8(&out[..len]).unwrap_or("")
    }

    /// Opens a track or playlist file: its folder chain, then its entry,
    /// each by ordinal.
    #[inline(never)]
    pub fn open<D: BlockDevice>(&self, volume: &mut Volume<D>, record: Ref) -> Option<File> {
        let folder = match self.kind(record) {
            TRACK => self.folder_of(record),
            PLAYLIST => self.word(record, 1),
            _ => return None,
        };
        let depth = self.depth(folder);
        let mut dir = volume.root();
        for up in (0..depth).rev() {
            let entry = nth(volume, &dir, self.ordinal(self.ancestor(folder, up)))?;
            dir = volume.open_dir(&entry).ok()?;
        }
        let entry = nth(volume, &dir, self.ordinal(record))?;
        volume.open_file(&entry).ok()
    }
}

/// Words before the records in an index image.
pub const HEADER: usize = 16;
const IMAGE_MAGIC: u32 = u32::from_le_bytes(*b"NIX1");
const IMAGE_VERSION: u32 = 1;

impl Index<'_> {
    /// Words in the index's file image: the header, the records, the
    /// track table.
    pub fn image_len(&self) -> usize {
        HEADER + self.used + self.tracks
    }

    /// Word `i` of the file image.
    pub fn image_word(&self, i: usize) -> u32 {
        let b = self.built;
        let header = [
            IMAGE_MAGIC,
            IMAGE_VERSION,
            b.fingerprint as u32,
            (b.fingerprint >> 32) as u32,
            self.used as u32,
            self.tracks as u32,
            b.folders,
            b.tracks,
            b.playlists,
            b.dropped,
            b.skipped,
        ];
        match i {
            _ if i < HEADER => header.get(i).copied().unwrap_or(0),
            _ if i < HEADER + self.used => self.words[i - HEADER],
            _ => self.words[self.words.len() - self.tracks + (i - HEADER - self.used)],
        }
    }

    /// Loads a file image read by `read` (which fills a slice of words
    /// from the image's word offset), if its header is this version, its
    /// fingerprint is `fingerprint` and it fits. On `None` the index is
    /// empty.
    pub fn restore(
        &mut self,
        fingerprint: u64,
        mut read: impl FnMut(usize, &mut [u32]) -> bool,
    ) -> Option<Built> {
        self.clear();
        let mut h = [0u32; HEADER];
        if !read(0, &mut h)
            || h[..2] != [IMAGE_MAGIC, IMAGE_VERSION]
            || u64::from(h[2]) | u64::from(h[3]) << 32 != fingerprint
        {
            return None;
        }
        let (used, tracks) = (h[4] as usize, h[5] as usize);
        if used + tracks > self.words.len() {
            return None;
        }
        let start = self.words.len() - tracks;
        let ok =
            read(HEADER, &mut self.words[..used]) && read(HEADER + used, &mut self.words[start..]);
        if !ok {
            return None;
        }
        (self.used, self.tracks) = (used, tracks);
        self.built = Built {
            folders: h[6],
            tracks: h[7],
            playlists: h[8],
            dropped: h[9],
            skipped: h[10],
            fingerprint,
        };
        Some(self.built)
    }

    /// Fills the play order with the entries of the playlist at `path`
    /// (absolute) that are tracks in the index, in its order, as many as
    /// fit.
    #[inline(never)]
    pub fn import<D: BlockDevice>(
        &mut self,
        volume: &mut Volume<D>,
        path: &str,
    ) -> Result<neo_playlist::Stats, neo_playlist::ReadError> {
        self.import_as(volume, path, true)
    }

    /// What importing the playlist at `path` would give, leaving the play
    /// order as it is.
    pub fn count_playlist<D: BlockDevice>(
        &mut self,
        volume: &mut Volume<D>,
        path: &str,
    ) -> Result<neo_playlist::Stats, neo_playlist::ReadError> {
        self.import_as(volume, path, false)
    }

    #[inline(never)]
    fn import_as<D: BlockDevice>(
        &mut self,
        volume: &mut Volume<D>,
        path: &str,
        keep: bool,
    ) -> Result<neo_playlist::Stats, neo_playlist::ReadError> {
        let (used, tracks) = (self.used, self.tracks);
        let (records, rest) = self.words.split_at_mut(used);
        let room = rest.len() - tracks;
        let order = &mut rest[..room];
        let mut lib = Playlists {
            index: Index {
                words: records,
                used,
                tracks: 0,
                order: 0,
                built: Built::default(),
            },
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

/// The index as `neo-playlist` sees the card: lookups in RAM, the playlist
/// file itself read from the volume.
struct Playlists<'r, 'v, D> {
    index: Index<'r>,
    volume: &'v mut Volume<D>,
}

impl<D: BlockDevice> neo_playlist::Library for Playlists<'_, '_, D> {
    type Id = u32;
    type File = File;

    fn open(&mut self, path: &str) -> Option<File> {
        let record = self.index.find(path)?;
        self.index.open(self.volume, record)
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

    fn stat(&mut self, path: &str) -> Option<neo_playlist::Entry<u32>> {
        let record = self.index.find(path)?;
        Some(match self.index.kind(record) {
            TRACK => neo_playlist::Entry {
                id: self.index.position_of(record) as u32,
                is_dir: false,
            },
            FOLDER => neo_playlist::Entry {
                id: NONE,
                is_dir: true,
            },
            _ => return None,
        })
    }
}

/// The fingerprint [`Index::build`] reports for `volume`, from its
/// directories alone: the same walk, reading no file.
#[inline(never)]
pub fn fingerprint<D: BlockDevice>(volume: &mut Volume<D>) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325;
    let mut stack = [const { None }; DEPTH];
    stack[0] = Some(volume.root().cursor());
    let mut depth = 1;
    let mut name = [0u8; NAME];
    while depth > 0 {
        let Some(cursor) = stack[depth - 1].as_mut() else {
            break;
        };
        let entry = match volume.next_entry(cursor) {
            Ok(Some(entry)) => entry,
            _ => {
                depth -= 1;
                continue;
            }
        };
        let text = entry.name().to_utf8(&mut name).as_bytes();
        fnv(&mut hash, text);
        fnv(&mut hash, &entry.size().to_le_bytes());
        fnv(&mut hash, &[u8::from(entry.is_dir())]);
        if entry.is_hidden() || text.starts_with(b".") || !entry.is_dir() || depth == DEPTH {
            continue;
        }
        if let Ok(dir) = volume.open_dir(&entry) {
            stack[depth] = Some(dir.cursor());
            depth += 1;
        }
    }
    hash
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
}

/// Entry `ordinal` of `dir`, counting as the walk does.
fn nth<D: BlockDevice>(
    volume: &mut Volume<D>,
    dir: &neo_fs::Dir,
    ordinal: u32,
) -> Option<DirEntry> {
    let mut cursor = dir.cursor();
    for _ in 0..ordinal {
        volume.next_entry(&mut cursor).ok()??;
    }
    volume.next_entry(&mut cursor).ok()?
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
    let units = entry.name().units();
    let ends = |ext: &[u8]| {
        units.len() > ext.len()
            && units[units.len() - ext.len() - 1] == u16::from(b'.')
            && units[units.len() - ext.len()..]
                .iter()
                .zip(ext)
                .all(|(&u, &e)| u8::try_from(u).is_ok_and(|u| u.eq_ignore_ascii_case(&e)))
    };
    if ends(b"m3u") || ends(b"m3u8") {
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
