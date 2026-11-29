//! The microSD card: its library index, the play order built from it, and
//! the settings file, as the player's queue.
//!
//! At boot and whenever a card goes in, the card is opened and its volume
//! mounted. The root is listed into [`Listing`], a RAM buffer tagged
//! `NEOLIST1` that the boot emulation reads (and a debugger can, on
//! hardware). Then `neo_playback::library` walks every folder into the
//! index: each file `neo_link::probe` recognises by content is a track,
//! with its tags; `.m3u` and `.m3u8` files are playlists. `/NEOCE.CFG`,
//! if present, gives the settings (`neo_playback::settings`), and the
//! play order follows them: all tracks, the last track's folder or album,
//! or a playlist, shuffled or not. A card taken out is powered off.
//!
//! The index lives in `ARENA`, so its size is bounded by that RAM, not by
//! a track count; on a full arena the walk goes on and counts what it
//! drops. It is rebuilt at every insertion. With the `sd-write` feature
//! the settings file is rewritten in place (see [`Library::save`]).

use core::cell::UnsafeCell;
use core::fmt::Write;
use core::mem::MaybeUninit;

use neo_fs::{File, Volume};
use neo_hal::card::{self, Detect, Drive, SdCard};
use neo_hal::mmc::Source;
use neo_link::{Codec, Reader};
use neo_playback::Queue;
use neo_playback::dsp::ReplayGain;
use neo_playback::library::{self, Index, Scope};
use neo_playback::settings::{MAX_BYTES, ScopeKind, Settings};
use neo_tags::Tags;

use crate::board::{Board, Slot};

const TEXT: usize = 4096;
/// The settings file, in the card's root.
pub const SETTINGS: &str = "/NEOCE.CFG";
/// Words of RAM for the index and the play order: 176 KiB.
pub const ARENA_WORDS: usize = 44 * 1024;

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
/// `F name size` for a file, in directory order. `index` says what the
/// library holds: folders, tracks, playlists, entries dropped for want of
/// room, and the arena words in use.
#[repr(C)]
struct Listing {
    magic: [u8; 8],
    state: u32,
    code: u32,
    length: u32,
    entries: u32,
    text: [u8; TEXT],
    index: [u32; 5],
}

struct Shared<T>(UnsafeCell<T>);

// SAFETY: only `Library`, made once in `run`, touches these.
unsafe impl<T> Sync for Shared<T> {}

/// All zero, so it lives in .bss.
static LISTING: Shared<Listing> = Shared(UnsafeCell::new(Listing {
    magic: [0; 8],
    state: 0,
    code: 0,
    length: 0,
    entries: 0,
    text: [0; TEXT],
    index: [0; 5],
}));

static ARENA: Shared<[u32; ARENA_WORDS]> = Shared(UnsafeCell::new([0; ARENA_WORDS]));
static TAGS: Slot<Tags> = Slot::new();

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

pub struct Library {
    listing: &'static mut Listing,
    index: Index<'static>,
    tags: &'static mut Tags,
    bus: Board,
    source: Source,
    detect: Detect,
    card: Option<SdCard>,
    /// The card's settings file, or the defaults.
    pub settings: Settings,
    /// The settings as the card holds them, so only a change is written.
    #[cfg_attr(not(feature = "sd-write"), allow(dead_code))]
    stored: Option<Settings>,
}

impl Library {
    /// Call once: it takes the listing and the arena. [`Library::mount`]
    /// then indexes the card, once the player holds the library, so the
    /// walk does not share the stack with the player's construction.
    pub fn start(mut bus: Board, source: Source) -> Self {
        // SAFETY: called once from `run`, so these are the only references.
        let (listing, arena) = unsafe { (&mut *LISTING.0.get(), &mut *ARENA.0.get()) };
        listing.magic = MAGIC;
        let present = card::present(&mut bus);
        Self {
            listing,
            index: Index::new(arena),
            tags: TAGS.put_with(Tags::default),
            bus,
            source,
            detect: Detect::new(present),
            card: None,
            settings: Settings::default(),
            stored: None,
        }
    }

    /// Indexes the card if one is in.
    pub fn mount(&mut self) {
        if card::present(&mut self.bus) {
            self.insert();
        }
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

    /// Writes the name of queue place `i`: its title, else its file name.
    pub fn name_of<'b>(&self, i: usize, out: &'b mut [u8]) -> &'b str {
        let Some(track) = self.index.order(i).and_then(|n| self.index.track(n)) else {
            return "";
        };
        let mut len = self.index.title(track, out).len();
        if len == 0 {
            len = self.index.name(track, out).len();
        }
        core::str::from_utf8(&out[..len]).unwrap_or("?")
    }

    /// The path of queue place `i`.
    pub fn path_of<'b>(&self, i: usize, out: &'b mut [u8]) -> &'b str {
        match self.index.order(i).and_then(|n| self.index.track(n)) {
            Some(track) => self.index.path(track, out),
            None => "",
        }
    }

    /// Follows card detect: `Some(true)` once a card went in and was
    /// indexed, `Some(false)` once one came out.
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
        self.index.clear();
        if let Some(card) = self.card.take() {
            card.close(&mut self.bus);
        }
        self.listing.length = 0;
        self.listing.entries = 0;
        self.listing.index = [0; 5];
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

    #[inline(never)]
    fn list(&mut self, sd: SdCard) -> Result<(), u32> {
        let drive = Drive {
            bus: self.bus,
            card: sd.0,
        };
        set_volume(Some(Volume::mount(drive).map_err(fs_code)?));
        let vol = volume().ok_or(0u32)?;
        let mut cursor = vol.root().cursor();
        while let Some(entry) = vol.next_entry(&mut cursor).map_err(fs_code)? {
            let mut text = Text(self.listing);
            let _ = if entry.is_dir() {
                writeln!(text, "D {}", entry.name())
            } else {
                writeln!(text, "F {} {}", entry.name(), entry.size())
            };
            self.listing.entries += 1;
        }
        let built = self.index.build(vol, self.tags, library::inspect);
        self.listing.index = [
            built.folders,
            built.tracks,
            built.playlists,
            built.dropped,
            self.index.words_used() as u32,
        ];
        self.settings = read_settings().unwrap_or_default();
        self.stored = Some(self.settings);
        Ok(())
    }

    /// Builds the play order from the settings, around the last track if
    /// it is still on the card. Returns the place to start from and the
    /// frame to seek to.
    #[inline(never)]
    pub fn arrange(&mut self, seed: u32) -> (usize, u64) {
        let s = &self.settings;
        let last = self
            .index
            .find(s.last.as_str())
            .filter(|&r| self.index.is_track(r))
            .map(|r| self.index.position_of(r));
        let playlist = (s.scope == ScopeKind::Playlist)
            .then(|| self.index.find(s.playlist.as_str()))
            .flatten()
            .filter(|&r| !self.index.is_folder(r) && !self.index.is_track(r));
        let mut place = match (s.scope, playlist, volume()) {
            (ScopeKind::Playlist, Some(list), Some(vol)) => {
                let _ = self.index.import(vol, list);
                last.and_then(|l| {
                    (0..self.index.order_len()).find(|&i| self.index.order(i) == Some(l))
                })
            }
            (ScopeKind::Folder, ..) => self.index.set_scope(Scope::Folder, last),
            (ScopeKind::Album, ..) => self.index.set_scope(Scope::Album, last),
            _ => self.index.set_scope(Scope::All, last),
        };
        if self.settings.shuffle {
            self.index.shuffle(seed, place);
            place = place.map(|_| 0);
        }
        match place {
            Some(p) => (p, self.settings.last_frame),
            None => (0, 0),
        }
    }

    /// Rewrites `/NEOCE.CFG` in place when the settings changed: the
    /// sectors that hold its bytes, found by reading each one through a
    /// fresh mount that records the block it fetched. The FAT, the
    /// directory and the file's size never change, so the file must exist
    /// and be at least as long as the text; the rest is newlines.
    #[cfg(feature = "sd-write")]
    #[inline(never)]
    pub fn save(&mut self) -> bool {
        if self.stored == Some(self.settings) {
            return true;
        }
        let Some(sd) = self.card else {
            return false;
        };
        let last = core::cell::Cell::new(None);
        let drive = Drive {
            bus: self.bus,
            card: sd.0,
        };
        let mut text = [b'\n'; MAX_BYTES];
        let mut bus = self.bus;
        let settings = self.settings;
        let saved = (|| {
            let mut vol = Volume::mount(Recorder { drive, last: &last }).ok()?;
            let entry = vol.stat(SETTINGS).ok()?;
            let size = (entry.size() as usize).min(MAX_BYTES);
            settings.write(&mut text[..size])?;
            let mut file = vol.open_file(&entry).ok()?;
            for (k, sector) in text[..size.div_ceil(512) * 512].chunks(512).enumerate() {
                last.set(None);
                file.seek(k as u64 * 512);
                vol.read(&mut file, &mut [0u8; 1]).ok()?;
                sd.write(&mut bus, last.get()?, sector).ok()?;
            }
            Some(())
        })();
        if saved.is_some() {
            self.stored = Some(self.settings);
        }
        saved.is_some()
    }

    #[cfg(not(feature = "sd-write"))]
    pub fn save(&mut self) -> bool {
        false
    }
}

#[inline(never)]
fn read_settings() -> Option<Settings> {
    let vol = volume()?;
    let entry = vol.stat(SETTINGS).ok()?;
    let mut file = vol.open_file(&entry).ok()?;
    let mut text = [0u8; MAX_BYTES];
    let n = vol.read(&mut file, &mut text).ok()?;
    Some(Settings::parse(&text[..n]))
}

/// A drive that remembers the last block it read, so a file's sectors can
/// be found without parsing the file system twice.
#[cfg(feature = "sd-write")]
struct Recorder<'c> {
    drive: Drive<Board>,
    last: &'c core::cell::Cell<Option<u32>>,
}

#[cfg(feature = "sd-write")]
impl neo_fs::BlockDevice for Recorder<'_> {
    type Error = neo_hal::mmc::Error;
    fn read(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), Self::Error> {
        self.last
            .set(u32::try_from(lba + (buf.len() / 512) as u64 - 1).ok());
        self.drive.read(lba, buf)
    }
}

impl Queue for Library {
    type Input = SdFile;

    fn tracks(&self) -> usize {
        self.index.order_len()
    }

    fn open(&mut self, place: usize) -> Option<(Codec, SdFile)> {
        let track = self.index.track(self.index.order(place)?)?;
        let file = self.index.open(volume()?, track)?;
        Some((self.index.codec(track), SdFile { file }))
    }

    fn replay_gain(&self, place: usize) -> ReplayGain {
        self.index
            .order(place)
            .and_then(|n| self.index.track(n))
            .map(|t| self.index.replay_gain(t))
            .unwrap_or_default()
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
