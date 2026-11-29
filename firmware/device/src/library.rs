//! The microSD card: its root directory, and the audio files in it as the
//! player's queue.
//!
//! At boot and whenever a card goes in, the card is opened, its volume
//! mounted and its root listed, in directory order. Each file whose first
//! bytes `neo_link::probe` recognises joins the queue. The listing also goes
//! into [`Listing`], a RAM buffer tagged `NEOLIST1` that the boot emulation
//! reads (and a debugger can, on hardware). A card taken out is powered off.

use core::cell::UnsafeCell;
use core::fmt::Write;
use core::mem::MaybeUninit;

use neo_fs::{File, Volume};
use neo_hal::card::{self, Detect, Drive, SdCard};
use neo_hal::mmc::Source;
use neo_link::probe::probe;
use neo_link::{Codec, Reader};
use neo_playback::Queue;

use crate::board::Board;

const TEXT: usize = 4096;
/// Root entries kept for the screen, and tracks kept for the queue.
pub const ENTRIES: usize = 64;
const NAME_BYTES: usize = 48;

/// The buffer's tag, written at boot so a reader can find it in RAM.
pub const MAGIC: [u8; 8] = *b"NEOLIST1";

/// What the listing holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum State {
    Empty = 0,
    Listed = 1,
    /// The card did not open; `code` is the driver error.
    CardFailed = 2,
    /// The card opened but no volume mounted or listed; `code` is the
    /// file system error.
    VolumeFailed = 3,
}

/// `text` holds one line per root entry: `D name` for a directory,
/// `F name size` for a file, in directory order.
#[repr(C)]
struct Listing {
    magic: [u8; 8],
    state: u32,
    code: u32,
    length: u32,
    entries: u32,
    text: [u8; TEXT],
}

struct Shared(UnsafeCell<Listing>);

// SAFETY: only `Library`, made once in `run`, touches the listing.
unsafe impl Sync for Shared {}

/// All zero, so it lives in .bss.
static LISTING: Shared = Shared(UnsafeCell::new(Listing {
    magic: [0; 8],
    state: 0,
    code: 0,
    length: 0,
    entries: 0,
    text: [0; TEXT],
}));

/// Appends to the listing's text, dropping what does not fit.
struct Text<'a>(&'a mut Listing);

impl Write for Text<'_> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let at = self.0.length as usize;
        let n = s.len().min(TEXT - at);
        self.0.text[at..at + n].copy_from_slice(&s.as_bytes()[..n]);
        self.0.length += n as u32;
        Ok(())
    }
}

type Sd = Volume<Drive<Board>>;

/// The mounted volume, shared by the library and every open file. It is
/// a static so an open file costs a few words, not a volume and its caches;
/// each user borrows it for one call (see `volume`). A flag, not an
/// `Option`, says whether it holds one, so it stays all zero in .bss.
struct SharedVolume {
    mounted: UnsafeCell<bool>,
    volume: UnsafeCell<MaybeUninit<Sd>>,
}

// SAFETY: one thread and no interrupt handlers (crate::board).
unsafe impl Sync for SharedVolume {}

static VOLUME: SharedVolume = SharedVolume {
    mounted: UnsafeCell::new(false),
    volume: UnsafeCell::new(MaybeUninit::uninit()),
};

/// The volume, for the length of one call: no caller keeps the reference
/// across another call that borrows it.
fn volume() -> Option<&'static mut Sd> {
    // SAFETY: see above; nothing runs concurrently, and `mounted` is set
    // only while the volume is.
    unsafe { (*VOLUME.mounted.get()).then(|| (*VOLUME.volume.get()).assume_init_mut()) }
}

fn set_volume(sd: Option<Sd>) {
    // SAFETY: as in `volume`. Volume has no Drop, so overwriting leaks nothing.
    unsafe {
        *VOLUME.mounted.get() = false;
        if let Some(sd) = sd {
            (*VOLUME.volume.get()).write(sd);
            *VOLUME.mounted.get() = true;
        }
    }
}

/// A root entry as the screen shows it.
#[derive(Clone, Copy)]
pub struct Entry {
    name: [u8; NAME_BYTES],
    len: u8,
    pub dir: bool,
    /// Its place in the queue, for a playable file.
    pub track: Option<u8>,
}

impl Entry {
    pub fn name(&self) -> &str {
        core::str::from_utf8(&self.name[..usize::from(self.len)]).unwrap_or("?")
    }
}

#[derive(Clone)]
struct Track {
    file: File,
    codec: Codec,
    entry: u8,
}

/// An open file on the card, as the link's input.
pub struct SdFile {
    file: File,
}

impl Reader for SdFile {
    type Error = neo_fs::Error<neo_hal::mmc::Error>;

    fn size(&self) -> u64 {
        self.file.size()
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<usize, Self::Error> {
        let volume = volume().ok_or(neo_fs::Error::Device(neo_hal::mmc::Error::NoCard))?;
        self.file.seek(offset);
        volume.read(&mut self.file, buf)
    }
}

/// The root's entries and tracks: the first `shown` and `count` are set.
struct Tables {
    entries: [MaybeUninit<Entry>; ENTRIES],
    tracks: [MaybeUninit<Track>; ENTRIES],
}

struct SharedTables(UnsafeCell<Tables>);

// SAFETY: only `Library`, made once in `run`, touches the tables.
unsafe impl Sync for SharedTables {}

/// Uninitialised, so it lives in .bss.
static TABLES: SharedTables = SharedTables(UnsafeCell::new(Tables {
    entries: [const { MaybeUninit::uninit() }; ENTRIES],
    tracks: [const { MaybeUninit::uninit() }; ENTRIES],
}));

pub struct Library {
    listing: &'static mut Listing,
    tables: &'static mut Tables,
    bus: Board,
    source: Source,
    detect: Detect,
    card: Option<SdCard>,
    shown: usize,
    count: usize,
}

impl Library {
    /// Call once: it takes the listing. Lists the card if one is in. Not
    /// inlined, so the listing's temporaries leave the stack with it.
    #[inline(never)]
    pub fn start(mut bus: Board, source: Source) -> Self {
        // SAFETY: called once from `run`, so these are the only references.
        let (listing, tables) = unsafe { (&mut *LISTING.0.get(), &mut *TABLES.0.get()) };
        listing.magic = MAGIC;
        let present = card::present(&mut bus);
        let mut library = Self {
            listing,
            tables,
            bus,
            source,
            detect: Detect::new(present),
            card: None,
            shown: 0,
            count: 0,
        };
        if present {
            library.insert();
        }
        library
    }

    pub fn state(&self) -> (State, u32) {
        let state = match self.listing.state {
            1 => State::Listed,
            2 => State::CardFailed,
            3 => State::VolumeFailed,
            _ => State::Empty,
        };
        (state, self.listing.code)
    }

    pub fn entries(&self) -> impl Iterator<Item = &Entry> {
        // SAFETY: the first `shown` entries are set.
        self.tables.entries[..self.shown]
            .iter()
            .map(|e| unsafe { e.assume_init_ref() })
    }

    fn track(&self, track: usize) -> Option<&Track> {
        // SAFETY: the first `count` tracks are set.
        (track < self.count).then(|| unsafe { self.tables.tracks[track].assume_init_ref() })
    }

    /// The root entry of queue position `track`.
    pub fn entry_of(&self, track: usize) -> Option<usize> {
        self.track(track).map(|t| usize::from(t.entry))
    }

    /// Follows card detect: `Some(true)` once a card went in and was
    /// listed, `Some(false)` once one came out.
    pub fn poll(&mut self, elapsed_ms: u32) -> Option<bool> {
        let change = self
            .detect
            .update(card::present(&mut self.bus), elapsed_ms)?;
        if change {
            self.insert();
        } else {
            self.remove();
        }
        Some(change)
    }

    fn set(&mut self, state: State, code: u32) {
        self.listing.state = state as u32;
        self.listing.code = code;
    }

    fn remove(&mut self) {
        set_volume(None);
        self.shown = 0;
        self.count = 0;
        if let Some(card) = self.card.take() {
            card.close(&mut self.bus);
        }
        self.listing.length = 0;
        self.listing.entries = 0;
        self.set(State::Empty, 0);
    }

    fn insert(&mut self) {
        self.remove();
        match SdCard::open(&mut self.bus, self.source) {
            Ok(sd) => {
                self.card = Some(sd);
                match self.list(sd) {
                    Ok(()) => self.set(State::Listed, 0),
                    Err(code) => self.set(State::VolumeFailed, code),
                }
            }
            Err(error) => self.set(State::CardFailed, error_code(error)),
        }
    }

    fn list(&mut self, sd: SdCard) -> Result<(), u32> {
        let drive = Drive {
            bus: self.bus,
            card: sd.0,
        };
        set_volume(Some(Volume::mount(drive).map_err(fs_code)?));
        let mut cursor = volume().map(|v| v.root().cursor()).ok_or(0u32)?;
        loop {
            let Some(vol) = volume() else {
                return Ok(());
            };
            let Some(entry) = vol.next_entry(&mut cursor).map_err(fs_code)? else {
                return Ok(());
            };
            let file = (!entry.is_dir())
                .then(|| vol.open_file(&entry).ok())
                .flatten();
            let mut text = Text(self.listing);
            let _ = if entry.is_dir() {
                writeln!(text, "D {}", entry.name())
            } else {
                writeln!(text, "F {} {}", entry.name(), entry.size())
            };
            self.listing.entries += 1;
            if self.shown == ENTRIES || entry.is_hidden() {
                continue;
            }
            let mut name = [0u8; NAME_BYTES];
            let len = entry.name().to_utf8(&mut name).len() as u8;
            let mut track = None;
            if let Some(file) = file {
                let mut input = SdFile { file: file.clone() };
                if let Ok(codec) = probe(&mut input) {
                    track = Some(self.count as u8);
                    self.tables.tracks[self.count].write(Track {
                        file,
                        codec,
                        entry: self.shown as u8,
                    });
                    self.count += 1;
                }
            }
            self.tables.entries[self.shown].write(Entry {
                name,
                len,
                dir: entry.is_dir(),
                track,
            });
            self.shown += 1;
        }
    }
}

impl Queue for Library {
    type Input = SdFile;

    fn tracks(&self) -> usize {
        self.count
    }

    fn open(&mut self, track: usize) -> Option<(Codec, SdFile)> {
        let t = self.track(track)?;
        Some((
            t.codec,
            SdFile {
                file: t.file.clone(),
            },
        ))
    }
}

fn error_code(error: neo_hal::mmc::Error) -> u32 {
    use neo_hal::mmc::Error::*;
    match error {
        NoCard => 1,
        Timeout => 2,
        Crc => 3,
        Data(_) => 4,
        Busy => 5,
        Card(_) => 6,
        Locked => 7,
        Range => 8,
    }
}

fn fs_code(error: neo_fs::Error<neo_hal::mmc::Error>) -> u32 {
    use neo_fs::Error::*;
    match error {
        Device(error) => 0x100 | error_code(error),
        NoFilesystem => 1,
        Corrupt => 2,
        NotFound => 3,
        NotADirectory => 4,
        NotAFile => 5,
    }
}
