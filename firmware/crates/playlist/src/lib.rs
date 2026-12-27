//! M3U and M3U8 playlist import, ported from CE's parser and resolver
//! (`patches/m3u/src/m3u.c`, rules in `patches/m3u/README.md`).
//!
//! - Encoding: UTF-8 with or without a BOM; any invalid UTF-8 switches the
//!   whole file to Windows-1252.
//! - Lines end in LF, CR or CRLF (and NEL, LS, PS in UTF-8). Blank lines
//!   and `#` comments are skipped, `#EXTINF` is kept for the next entry,
//!   and URLs are skipped.
//! - Each entry is tried relative to the playlist's folder, then from the
//!   card root with any drive letter (`D:\`) and leading separators dropped,
//!   then (only when the library lists its files) by the unique longest
//!   case- and accent-folded component suffix. Backslashes count as `/`,
//!   and `..` never climbs above the root.
//!
//! Stock's limits are gone: tracks stream to a sink, so there is no track
//! or folder cap, and `#EXTINF` text is not cut at 127 bytes. Two edge cases
//! differ from CE on purpose: a line longer than [`LINE_CAP`] or a path
//! longer than [`PATH_CAP`] never resolves (CE truncated it and could match
//! a different file), and suffix matching compares every component (CE
//! used the first 16).

#![no_std]

mod path;
mod text;

use path::{Path, collapse_dots, join, root_relative, suffix_score};
use text::{Decoder, LineEnd};

/// Longest decoded line, in UTF-8 bytes.
pub const LINE_CAP: usize = 2048;
/// Longest resolved path, in UTF-8 bytes.
pub const PATH_CAP: usize = 1024;

/// What a [`Library`] knows about one path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry<Id> {
    pub id: Id,
    pub is_dir: bool,
}

/// The file system as the importer sees it. Paths are UTF-8, absolute and
/// `/`-separated.
pub trait Library {
    /// The playback identity of a file.
    type Id: Copy;
    type File;

    fn open(&mut self, path: &str) -> Option<Self::File>;
    fn size(&mut self, file: &Self::File) -> u64;
    /// Reads at `offset` into `buf`, returning the bytes read.
    fn read(
        &mut self,
        file: &mut Self::File,
        offset: u64,
        buf: &mut [u8],
    ) -> Result<usize, ReadError>;
    fn close(&mut self, file: Self::File);
    /// Looks a path up the way FAT does: letter case does not matter.
    fn stat(&mut self, path: &str) -> Option<Entry<Self::Id>>;
    /// Files the suffix stage may search. Zero, the default, turns it off,
    /// as on CE's device.
    fn library_len(&mut self) -> u32 {
        0
    }
    /// The `n`th library file's absolute path, written into `out`, with
    /// its length.
    fn library_file(&mut self, n: u32, out: &mut [u8]) -> Option<(usize, Entry<Self::Id>)> {
        let _ = (n, out);
        None
    }
}

/// One resolved playlist entry. The text borrows the `#EXTINF` line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Track<'a, Id> {
    pub id: Id,
    /// An `#EXTINF` line preceded this entry.
    pub has_meta: bool,
    /// The `#EXTINF` duration in seconds, as written (`-1` usually means
    /// unknown). `None` when absent or out of range.
    pub duration: Option<i32>,
    pub artist: &'a str,
    pub title: &'a str,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Non-comment lines seen.
    pub entries: u32,
    /// Tracks the sink accepted.
    pub resolved: u32,
    /// Entries no stage could resolve.
    pub missing: u32,
    pub urls: u32,
    /// Tracks resolved but refused by the sink.
    pub refused: u32,
}

/// The playlist could not be opened or read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadError;

/// Imports the playlist at `playlist` (absolute), giving each resolved
/// entry to `sink` in playlist order, duplicates kept. Unresolvable entries
/// are counted and skipped. The sink returns false to refuse a track.
pub fn import<L: Library>(
    library: &mut L,
    playlist: &str,
    mut sink: impl FnMut(Track<'_, L::Id>) -> bool,
) -> Result<Stats, ReadError> {
    let folder = match playlist.rfind('/') {
        Some(cut) if cut > 0 => &playlist[..cut],
        _ => "/",
    };
    let file = library.open(playlist).ok_or(ReadError)?;
    let mut decoder = Decoder::new(library, file);
    let mut stats = Stats::default();
    let mut line = Line::new();
    let mut meta_line = Line::new();
    let mut meta: Option<Meta> = None;
    let result = loop {
        match decoder.line(&mut line) {
            Err(ReadError) => break Err(ReadError),
            Ok(LineEnd::Eof) => break Ok(stats),
            Ok(LineEnd::Line) => {}
        }
        let text = line.as_str();
        if text.is_empty() {
            continue;
        }
        if text.starts_with('#') {
            if text.starts_with("#EXTINF:") {
                meta_line.copy_from(&line);
                meta = Some(Meta::parse(meta_line.as_str()));
            }
            continue;
        }
        stats.entries += 1;
        let meta = meta.take();
        // An address, "://" in it: `contains` would bring a string search in.
        if text.split(':').skip(1).any(|rest| rest.starts_with("//")) {
            stats.urls += 1;
            continue;
        }
        let found = if line.overflowed {
            None
        } else {
            resolve(decoder.library(), folder, text)
        };
        let Some(id) = found else {
            stats.missing += 1;
            continue;
        };
        let meta_text = meta_line.as_str();
        let track = match &meta {
            Some(meta) => Track {
                id,
                has_meta: true,
                duration: meta.duration,
                artist: &meta_text[meta.artist.0..meta.artist.1],
                title: &meta_text[meta.title.0..meta.title.1],
            },
            None => Track {
                id,
                has_meta: false,
                duration: None,
                artist: "",
                title: "",
            },
        };
        if sink(track) {
            stats.resolved += 1;
        } else {
            stats.refused += 1;
        }
    };
    decoder.close();
    result
}

/// A decoded line: whole code points only, trimmed at both ends.
struct Line {
    bytes: [u8; LINE_CAP],
    len: usize,
    overflowed: bool,
}

impl Line {
    fn new() -> Self {
        Self {
            bytes: [0; LINE_CAP],
            len: 0,
            overflowed: false,
        }
    }

    fn as_str(&self) -> &str {
        // Only whole encoded chars are ever pushed.
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }

    fn copy_from(&mut self, other: &Line) {
        self.bytes[..other.len].copy_from_slice(&other.bytes[..other.len]);
        self.len = other.len;
        self.overflowed = other.overflowed;
    }
}

/// `#EXTINF:<duration>,<artist> - <title>`, as byte ranges of its line.
struct Meta {
    duration: Option<i32>,
    artist: (usize, usize),
    title: (usize, usize),
}

impl Meta {
    fn parse(line: &str) -> Self {
        let bytes = line.as_bytes();
        let mut at = "#EXTINF:".len();
        let negative = bytes.get(at) == Some(&b'-');
        if matches!(bytes.get(at), Some(b'-' | b'+')) {
            at += 1;
        }
        let limit: i64 = if negative { 1 << 31 } else { (1 << 31) - 1 };
        let (mut value, mut any, mut overflow) = (0i64, false, false);
        while let Some(digit @ b'0'..=b'9') = bytes.get(at) {
            value = value * 10 + i64::from(digit - b'0');
            overflow |= value > limit;
            if overflow {
                value = 0;
            }
            any = true;
            at += 1;
        }
        let duration = (any && !overflow).then(|| (if negative { -value } else { value }) as i32);
        let empty = (line.len(), line.len());
        let Some(comma) = line[at..].find(',') else {
            return Self {
                duration,
                artist: empty,
                title: empty,
            };
        };
        let mut start = at + comma + 1;
        while matches!(bytes.get(start), Some(b' ' | b'\t')) {
            start += 1;
        }
        let (artist, title_start) = match line[start..].find(" - ") {
            Some(sep) => ((start, start + sep), start + sep + 3),
            None => (empty, start),
        };
        let title_end = title_start + line[title_start..].trim_end_matches([' ', '\t']).len();
        Self {
            duration,
            artist,
            title: (title_start, title_end),
        }
    }
}

/// CE's three stages for one entry.
fn resolve<L: Library>(library: &mut L, folder: &str, raw: &str) -> Option<L::Id> {
    let mut entry = Path::new();
    for c in raw.chars() {
        entry.push_char(if c == '\\' { '/' } else { c });
    }
    if entry.overflowed() {
        return None;
    }
    let entry = entry.as_str();
    let mut file = |path: &Path| {
        if path.overflowed() {
            return None;
        }
        library
            .stat(path.as_str())
            .filter(|found| !found.is_dir)
            .map(|found| found.id)
    };
    if !entry.starts_with('/')
        && !path::has_drive(entry)
        && let Some(id) = file(&join(folder, entry))
    {
        return Some(id);
    }
    let mut absolute = Path::new();
    absolute.push_str("/");
    absolute.push_str(root_relative(entry));
    if let Some(id) = file(&collapse_dots(absolute.as_str())) {
        return Some(id);
    }
    resolve_suffix(library, entry)
}

/// Stage 3: the unique library file sharing the longest folded component
/// suffix with the entry. A tie for the best score resolves nothing.
fn resolve_suffix<L: Library>(library: &mut L, entry: &str) -> Option<L::Id> {
    let (mut best_score, mut best_count, mut best) = (0, 0, None);
    let mut buf = [0u8; PATH_CAP];
    for n in 0..library.library_len() {
        let Some((len, found)) = library.library_file(n, &mut buf) else {
            continue;
        };
        let Some(candidate) = buf.get(..len).and_then(|b| core::str::from_utf8(b).ok()) else {
            continue;
        };
        if found.is_dir {
            continue;
        }
        let score = suffix_score(entry, candidate);
        if score == 0 {
            continue;
        }
        if score > best_score {
            (best_score, best_count, best) = (score, 1, Some(found.id));
        } else if score == best_score {
            best_count += 1;
        }
    }
    if best_count == 1 { best } else { None }
}
