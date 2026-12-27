//! The playing track's lyrics, for Now Playing.
//!
//! When Now Playing needs a track's words (`Ui::wants_words`), the "lyrics" overlay looks for a
//! sidecar file beside it, its name with `.lrc` in place of the
//! extension, else takes the lyrics its tags hold (located when the cover
//! was, [`Lyrics::tagged`]). It parses up to [`MAX_FILE`] bytes of them,
//! a [`neo_lyrics::CHUNK`] per engine lock, into [`TABLE`]: each line's
//! start time and where its text is, [`LINES`] of them in TAIL_RAM. The
//! table keeps no text.
//!
//! Module 0 keeps the binary search and the decoding. Outside the frames
//! ([`Lyrics::follow`]), each line of the window around the line playing
//! is read again from the card once, into a slot of a ring of
//! [`LYRIC_WINDOW`]; a frame finds the line playing in the table and
//! shows the slots that hold its window ([`Lyrics::shown`]).

use core::cell::UnsafeCell;
use core::mem::MaybeUninit;

use neo_fs::{Dir, DirEntry, File};
use neo_lyrics::{Encoding, Format, LINE_BYTES, LINES, Line, MAX_FILE, decode};
use neo_playback::library::Item;
use neo_ui::state::{LYRIC_BYTES, LYRIC_WINDOW, Lyrics as Shown};

use crate::library;

crate::overlay! {
    /// Finding a track's lyrics and parsing them, once per track, and
    /// reading the lines that come into view.
    pub(crate) static OVERLAY: Table = "lyrics", Table { load, read };
}

/// A track's file, and where its tags' lyrics are in it.
type Tagged = (File, neo_tags::Lyrics);

pub(crate) struct Table {
    load: fn(usize, Option<Tagged>, &mut [Line]) -> Option<Source>,
    read: fn(&mut Lyrics, usize),
}

/// The longest path the sidecar's name is made in, with room for `.lrc`.
const PATH: usize = 388;

/// RAM the view alone uses, written before it is read.
struct Ram<T>(UnsafeCell<MaybeUninit<T>>);

// SAFETY: the view, in the thread, is its only user.
unsafe impl<T> Sync for Ram<T> {}

/// The line table: 4 KiB, written by the overlay, read by the frames.
#[unsafe(link_section = ".tail_ram")]
static TABLE: Ram<[Line; LINES]> = Ram(UnsafeCell::new(MaybeUninit::uninit()));

fn table() -> &'static mut [Line; LINES] {
    // SAFETY: the view alone uses it, one call at a time; any bit pattern
    // is a Line, so the uninitialised RAM reads as some table, and only
    // the `len` lines a parse wrote are read.
    unsafe { (*TABLE.0.get()).assume_init_mut() }
}

/// Where a parse's lines are: their text is in `file` from `base`.
#[derive(Clone)]
struct Source {
    file: File,
    base: u64,
    parsed: neo_lyrics::Lyrics,
}

/// What the view keeps of the playing track's lyrics, in .bss
/// ([`LYRICS_RAM`]).
pub struct Lyrics {
    /// The track the lyrics were looked for at, plus one; 0 for none.
    track: usize,
    source: Option<Source>,
    /// The tags' lyrics of the last track whose cover was read.
    tags: Option<(usize, File, neo_tags::Lyrics)>,
    /// Each slot's line plus one (0 for empty), and where its decoded
    /// text starts in its bytes and how long it is.
    keys: [u16; LYRIC_WINDOW],
    spans: [(u8, u8); LYRIC_WINDOW],
    bytes: [[u8; LYRIC_BYTES]; LYRIC_WINDOW],
}

/// Uninitialised until [`ram`]: an empty `Option<File>` is not all
/// zero, so a value here would go to .data.
static LYRICS_RAM: Ram<Lyrics> = Ram(UnsafeCell::new(MaybeUninit::uninit()));

/// The view's lyrics, empty. Call once. Field by field, so no whole
/// `Lyrics` lands on the stack.
pub fn ram() -> &'static mut Lyrics {
    let p = LYRICS_RAM.0.get().cast::<Lyrics>();
    // SAFETY: called once, with the view; this is its only reference. The
    // reset path zeroes .bss, and zero bytes are valid keys, spans and
    // text; the other fields are written here.
    unsafe {
        (&raw mut (*p).track).write(0);
        (&raw mut (*p).source).write(None);
        (&raw mut (*p).tags).write(None);
        &mut *p
    }
}

impl Lyrics {
    /// The card changed: its files are gone.
    pub fn forget(&mut self) {
        self.track = 0;
        self.source = None;
        self.tags = None;
    }

    /// The tags of the track at `position` were read, for its cover.
    pub fn tagged(&mut self, position: usize, file: File, lyrics: Option<neo_tags::Lyrics>) {
        self.tags = lyrics.map(|l| (position, file, l));
    }

    /// Follows the track at `position`, `elapsed_ms` into `duration_ms`:
    /// with `on` (the screen needs them), finds and parses its lyrics once, then reads the
    /// window's lines that changed. True when what shows changed.
    #[inline(never)]
    pub fn follow(
        &mut self,
        position: Option<usize>,
        on: bool,
        (elapsed_ms, duration_ms): (u32, u32),
    ) -> bool {
        let Some(position) = position else {
            let had = self.track != 0;
            (self.track, self.source) = (0, None);
            return had;
        };
        if !on {
            return false;
        }
        let mut changed = false;
        if self.track != position.wrapping_add(1) {
            self.track = position.wrapping_add(1);
            self.keys = [0; LYRIC_WINDOW];
            let tags = match self.tags.take() {
                Some((p, file, l)) if p == position => Some((file, l)),
                _ => neo_rt::engine(|| library::get_mut().media_of(position))
                    .and_then(|m| Some((m.file, m.lyrics?))),
            };
            self.source = OVERLAY
                .call(|t| (t.load)(position, tags, table()))
                .flatten();
            changed = true;
        }
        let Some(source) = &mut self.source else {
            return changed;
        };
        let lines = &table()[..source.parsed.len];
        let current = source.parsed.find(lines, elapsed_ms, duration_ms);
        let first = Shown::window(current);
        let lacks = |i: usize| usize::from(self.keys[i % LYRIC_WINDOW]) != i + 1;
        if (first..lines.len().min(first + LYRIC_WINDOW)).any(lacks) {
            changed |= OVERLAY.call(|t| (t.read)(self, first)).is_some();
        }
        changed
    }

    /// Where the line `steps` after the one playing starts, ms.
    pub fn line_start(&self, steps: i8, (elapsed_ms, duration_ms): (u32, u32)) -> Option<u32> {
        let source = self.source.as_ref()?;
        let lines = &table()[..source.parsed.len];
        let current = source.parsed.find(lines, elapsed_ms, duration_ms);
        let to = current.map_or(-1, |c| c as i32) + i32::from(steps);
        let to = to.clamp(0, lines.len() as i32 - 1) as usize;
        Some(source.parsed.start(lines, to, duration_ms))
    }

    /// What Now Playing shows of the lyrics of the track at `position`,
    /// `elapsed_ms` into `duration_ms`: the window's lines that are read.
    pub fn shown(&self, position: usize, elapsed_ms: u32, duration_ms: u32) -> Option<Shown<'_>> {
        let source = self
            .source
            .as_ref()
            .filter(|_| self.track == position.wrapping_add(1))?;
        let lines = &table()[..source.parsed.len];
        let current = source.parsed.find(lines, elapsed_ms, duration_ms);
        let first = Shown::window(current);
        let mut shown = [""; LYRIC_WINDOW];
        for (k, text) in shown.iter_mut().enumerate() {
            let i = first + k;
            let slot = i % LYRIC_WINDOW;
            if usize::from(self.keys[slot]) == i + 1 {
                let (start, len) = self.spans[slot];
                let bytes = &self.bytes[slot][usize::from(start)..][..usize::from(len)];
                *text = core::str::from_utf8(bytes).unwrap_or("");
            }
        }
        Some(Shown {
            len: source.parsed.len,
            current,
            first,
            lines: shown,
        })
    }
}

/// Reads from `file` at `at`, inside the engine lock; 0 at the end or on
/// an error.
fn read_at(file: &mut File, at: u64, buf: &mut [u8]) -> usize {
    neo_rt::engine(|| {
        let volume = library::volume()?;
        file.seek(at);
        volume.read(file, buf).ok()
    })
    .unwrap_or(0)
}

/// The overlay's other entry: reads the lines of the window from `first` on
/// that are not there yet.
fn read(lyrics: &mut Lyrics, first: usize) {
    let Some(source) = &mut lyrics.source else {
        return;
    };
    let lines = &table()[..source.parsed.len];
    let mut raw = [0u8; LINE_BYTES];
    for (i, line) in lines.iter().enumerate().skip(first).take(LYRIC_WINDOW) {
        let slot = i % LYRIC_WINDOW;
        let key = (i + 1) as u16;
        if lyrics.keys[slot] == key {
            continue;
        }
        let raw = &mut raw[..line.len()];
        let got = read_at(&mut source.file, source.base + u64::from(line.at()), raw);
        let out = &mut lyrics.bytes[slot];
        let base = out.as_ptr() as usize;
        let text = decode(&raw[..got], source.parsed.encoding, out);
        lyrics.spans[slot] = ((text.as_ptr() as usize - base) as u8, text.len() as u8);
        lyrics.keys[slot] = key;
    }
}

/// The overlay's entry: the lyrics of the track at `position`, from its
/// sidecar file, else from `tags`, parsed into `lines`.
fn load(position: usize, tags: Option<Tagged>, lines: &mut [Line]) -> Option<Source> {
    let (file, base, size, format, declared) = match sidecar(position) {
        Some(file) => {
            let size = file.size();
            (file, 0, size, Format::Lrc, None)
        }
        None => {
            let (file, l) = tags?;
            let format = if l.synced { Format::Sylt } else { Format::Lrc };
            (
                file,
                l.offset,
                l.len,
                format,
                Some(Encoding::from_id3(l.encoding)),
            )
        }
    };
    let size = size.min(u64::from(MAX_FILE)) as u32;
    let mut reader = file.clone();
    let parsed = neo_lyrics::read(format, declared, size, lines, |at, buf| {
        read_at(&mut reader, base + u64::from(at), buf)
    });
    (parsed.len > 0).then_some(Source { file, base, parsed })
}

/// The `.lrc` file beside the track at `position`, by the track's name
/// with `.lrc` in place of its extension (case ignored).
fn sidecar(position: usize) -> Option<File> {
    let mut path = [0u8; PATH];
    let n = neo_rt::engine(|| {
        let index = library::get().index();
        let item = Item::Track(position);
        index
            .path(&mut library::IdxCard, item, &mut path[..PATH - 4])
            .len()
    });
    let name = path[..n]
        .iter()
        .rposition(|&b| b == b'/')
        .map_or(0, |i| i + 1);
    let stem = path[name..n]
        .iter()
        .rposition(|&b| b == b'.')
        .map_or(n, |i| name + i);
    if stem == name {
        return None;
    }
    path[stem..stem + 4].copy_from_slice(b".lrc");
    let path = core::str::from_utf8(&path[..stem + 4]).ok()?;
    let mut dir = neo_rt::engine(|| Some(library::volume()?.root()))?;
    let mut found: Option<DirEntry> = None;
    for part in path.split('/').filter(|p| !p.is_empty()) {
        if let Some(folder) = found.take() {
            dir = neo_rt::engine(|| library::volume()?.open_dir(&folder).ok())?;
        }
        found = Some(find(dir, part)?);
    }
    let entry = found?;
    neo_rt::engine(|| library::volume()?.open_file(&entry).ok())
}

/// The entry named `name` in `dir`, case ignored: an entry per engine
/// lock, so a large folder never holds the engine off for long.
fn find(dir: Dir, name: &str) -> Option<DirEntry> {
    let mut cursor = dir.cursor();
    loop {
        let entry = neo_rt::engine(|| library::volume()?.next_entry(&mut cursor).ok())??;
        if entry.name().eq_ignore_case(name) {
            return Some(entry);
        }
    }
}
