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
//! drops. `/NEOCE.IDX` may hold an image of it: when the card's folders
//! still give the image's fingerprint, it is loaded instead of reading
//! every file again. With the `sd-write` feature the image (after a
//! rebuild) and the settings file are rewritten in place, so both files
//! must exist and be large enough (see [`Library::save`]).

use core::cell::UnsafeCell;
use core::fmt::Write;
use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicBool, Ordering};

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
/// The index image, in the card's root.
pub const INDEX: &str = "/NEOCE.IDX";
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

// SAFETY: the engine reads the playing file through it in its handler;
// the thread uses it only inside the engine lock, or while it walks the
// card with the engine kept off it ([`walking`]), so no two uses overlap.
unsafe impl Sync for SharedVolume {}

static VOLUME: SharedVolume = SharedVolume {
    mounted: UnsafeCell::new(false),
    volume: UnsafeCell::new(MaybeUninit::uninit()),
};

/// The volume, for the length of one call: no caller keeps the reference
/// across another call that borrows it. The thread calls this only inside
/// the engine lock (or during its walk).
pub fn volume() -> Option<&'static mut Sd> {
    // SAFETY: see above; no two contexts use it at once, and `mounted` is
    // set only while the volume is.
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

static LIBRARY: Slot<Library> = Slot::new();
/// The thread is walking the card: the index and the volume are its own.
static WALKING: AtomicBool = AtomicBool::new(false);

/// The library, for reading. The thread reads it at any time; the engine
/// only while no walk runs, and neither writes it then.
pub fn get() -> &'static Library {
    // SAFETY: filled by `start` before any context runs; writers are the
    // thread alone (`get_mut`), so shared readers never see a write.
    unsafe { LIBRARY.get() }
}

/// The library, for changing: the thread only, inside the engine lock, or
/// while it walks the card.
pub fn get_mut() -> &'static mut Library {
    // SAFETY: as in `get`; the engine lock (or the walk) keeps the engine,
    // the only other reader, out while this reference lives.
    unsafe { LIBRARY.get() }
}

pub fn walking() -> bool {
    WALKING.load(Ordering::Acquire)
}

/// The player's queue: the library's play order, read through [`get`].
/// Empty while the card is walked.
pub struct Tracks;

impl Queue for Tracks {
    type Input = SdFile;

    fn tracks(&self) -> usize {
        if walking() {
            0
        } else {
            get().index.order_len()
        }
    }

    fn open(&mut self, place: usize) -> Option<(Codec, SdFile)> {
        if walking() {
            return None;
        }
        let index = &get().index;
        let track = index.track(index.order(place)?)?;
        let file = index.open(volume()?, track)?;
        Some((index.codec(track), SdFile { file }))
    }

    fn replay_gain(&self, place: usize) -> ReplayGain {
        if walking() {
            return ReplayGain::default();
        }
        let index = &get().index;
        index
            .order(place)
            .and_then(|n| index.track(n))
            .map(|t| index.replay_gain(t))
            .unwrap_or_default()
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
    /// A path being built, here rather than on the stack, since what uses
    /// it (a playlist's import) goes deep.
    path: [u8; 384],
    /// The settings as the card holds them, so only a change is written.
    #[cfg_attr(not(feature = "sd-write"), allow(dead_code))]
    stored: Option<Settings>,
}

impl Library {
    /// Call once: it takes the listing and the arena, and stores the
    /// library where [`get`] finds it. [`Library::mount`] then indexes the
    /// card, once the player is built, so the walk does not share the
    /// stack with the player's construction.
    #[inline(never)]
    pub fn start(mut bus: Board, source: Source) {
        // SAFETY: called once from `run`, so these are the only references.
        let (listing, arena) = unsafe { (&mut *LISTING.0.get(), &mut *ARENA.0.get()) };
        listing.magic = MAGIC;
        let present = card::present(&mut bus);
        LIBRARY.put_with(|| Self {
            listing,
            index: Index::new(arena),
            tags: TAGS.put_with(Tags::default),
            bus,
            source,
            detect: Detect::new(present),
            card: None,
            settings: Settings::default(),
            path: [0; 384],
            stored: None,
        });
    }

    /// Indexes the card if one is in. The player must be stopped.
    pub fn mount(&mut self) {
        if card::present(&mut self.bus) {
            walk(|| self.insert());
        }
    }

    /// The path of queue place `i`.
    pub fn path_of<'b>(&self, i: usize, out: &'b mut [u8]) -> &'b str {
        match self.index.order(i).and_then(|n| self.index.track(n)) {
            Some(track) => self.index.path(track, out),
            None => "",
        }
    }

    /// Follows card detect: `Some(true)` once a card went in, `Some(false)`
    /// once one came out. Only the detect pin: call inside the engine lock.
    pub fn card_change(&mut self, elapsed_ms: u32) -> Option<bool> {
        self.detect.update(card::present(&mut self.bus), elapsed_ms)
    }

    /// Indexes the card that went in, or forgets the one that came out.
    /// The walk runs with the engine kept off the card and the index
    /// ([`walking`]), however long it takes; the keys stay live. Call with
    /// the player stopped.
    pub fn follow_card(&mut self, inserted: bool) {
        walk(|| {
            if inserted {
                self.insert();
            } else {
                self.remove();
            }
        });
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
        let fingerprint = library::fingerprint(vol);
        let built = match load_index(&mut self.index, fingerprint) {
            Some(built) => built,
            None => {
                let built = self.index.build(vol, self.tags, library::inspect);
                if built.dropped == 0 {
                    self.save_index();
                }
                built
            }
        };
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
            (ScopeKind::Playlist, Some(_), Some(vol)) => {
                let _ = self.index.import(vol, s.playlist.as_str());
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

    /// The index, for the interface to browse.
    pub fn index(&self) -> &Index<'static> {
        &self.index
    }

    /// Plays the folder of library position `position` from it (the
    /// interface's choice of a track): returns its place in the order.
    #[inline(never)]
    pub fn play_folder(&mut self, position: usize, seed: u32) -> usize {
        self.settings.scope = ScopeKind::Folder;
        let place = self.index.set_scope(Scope::Folder, Some(position));
        self.shuffled(place, seed)
    }

    /// Plays the playlist `record`; `None` if it holds no track.
    #[inline(never)]
    pub fn play_playlist(&mut self, record: library::Ref, seed: u32) -> Option<usize> {
        let path = self.index.path(record, &mut self.path);
        let vol = volume()?;
        self.index.import(vol, path).ok()?;
        if self.index.order_len() == 0 {
            return None;
        }
        self.settings.scope = ScopeKind::Playlist;
        self.settings.playlist = neo_playback::settings::Path::new(path);
        Some(self.shuffled(Some(0), seed))
    }

    /// What playlist `record` resolves to, leaving the order alone.
    #[inline(never)]
    pub fn playlist_stats(&mut self, record: library::Ref) -> neo_playlist::Stats {
        let path = self.index.path(record, &mut self.path);
        match volume() {
            Some(vol) => self.index.count_playlist(vol, path).unwrap_or_default(),
            None => neo_playlist::Stats::default(),
        }
    }

    /// Shuffles the order or restores it (as the settings now say),
    /// keeping library position `position`: its new place.
    #[inline(never)]
    pub fn reorder(&mut self, position: usize, seed: u32) -> usize {
        let place = match self.settings.scope {
            ScopeKind::Playlist => {
                let path = self.settings.playlist;
                if let Some(vol) = volume() {
                    let _ = self.index.import(vol, path.as_str());
                }
                (0..self.index.order_len()).find(|&i| self.index.order(i) == Some(position))
            }
            ScopeKind::Folder => self.index.set_scope(Scope::Folder, Some(position)),
            ScopeKind::Album => self.index.set_scope(Scope::Album, Some(position)),
            ScopeKind::All => self.index.set_scope(Scope::All, Some(position)),
        };
        self.shuffled(place, seed)
    }

    fn shuffled(&mut self, place: Option<usize>, seed: u32) -> usize {
        if self.settings.shuffle {
            self.index.shuffle(seed, place);
            return 0;
        }
        place.unwrap_or(0)
    }

    /// The file at library position `position` and where its cover
    /// picture is, read from its tags again (the index keeps no cover).
    #[inline(never)]
    pub fn cover_of(&mut self, position: usize) -> Option<(File, neo_tags::Location)> {
        let track = self.index.track(position)?;
        let vol = volume()?;
        let file = self.index.open(vol, track)?;
        let mut source = library::VolumeFile { volume: vol, file };
        library::clear(self.tags);
        if !library::read_tags(&mut source, self.tags) {
            return None;
        }
        let cover = self.tags.cover.take()?;
        Some((source.file, cover.location))
    }

    /// The size of the file at library position `position`.
    pub fn file_size(&self, position: usize) -> u64 {
        let track = self.index.track(position);
        match (track, volume()) {
            (Some(t), Some(vol)) => self.index.open(vol, t).map_or(0, |f| f.size()),
            _ => 0,
        }
    }

    /// Rewrites `/NEOCE.CFG` in place when the settings changed.
    #[cfg(feature = "sd-write")]
    #[inline(never)]
    pub fn save(&mut self) -> bool {
        if self.stored == Some(self.settings) {
            return true;
        }
        // The text, then newlines; the reader looks at MAX_BYTES at most.
        let mut text = [b'\n'; MAX_BYTES];
        let Some(len) = self.settings.write(&mut text) else {
            return false;
        };
        let saved = write_in_place(
            self.bus,
            self.card,
            SETTINGS,
            |size| (size >= len).then_some(size.min(MAX_BYTES)),
            |sector, out| out.copy_from_slice(&text[sector * 512..sector * 512 + 512]),
        );
        if saved {
            self.stored = Some(self.settings);
        }
        saved
    }

    #[cfg(not(feature = "sd-write"))]
    pub fn save(&mut self) -> bool {
        false
    }

    /// Writes the index image into `/NEOCE.IDX`, if it is large enough.
    #[cfg(feature = "sd-write")]
    #[inline(never)]
    fn save_index(&mut self) {
        let words = self.index.image_len();
        let index = &self.index;
        let _ = write_in_place(
            self.bus,
            self.card,
            INDEX,
            |size| (size >= words * 4).then_some(words * 4),
            |sector, out| {
                for (i, word) in out.chunks_exact_mut(4).enumerate() {
                    let at = sector * 128 + i;
                    let w = if at < words { index.image_word(at) } else { 0 };
                    word.copy_from_slice(&w.to_le_bytes());
                }
            },
        );
    }

    #[cfg(not(feature = "sd-write"))]
    fn save_index(&mut self) {}
}

/// Rewrites the first sectors of the file at `path`: `bytes(size)` says
/// how many bytes to write, or that the file is too small, and `fill`
/// gives each sector. The FAT, the directories and the file's size never
/// change. Each sector is found by reading it through a fresh mount that
/// records the block it fetched.
#[cfg(feature = "sd-write")]
fn write_in_place(
    mut bus: Board,
    card: Option<SdCard>,
    path: &str,
    bytes: impl FnOnce(usize) -> Option<usize>,
    mut fill: impl FnMut(usize, &mut [u8; 512]),
) -> bool {
    let Some(sd) = card else {
        return false;
    };
    let last = core::cell::Cell::new(None);
    let drive = Drive { bus, card: sd.0 };
    (|| {
        let mut vol = Volume::mount(Recorder { drive, last: &last }).ok()?;
        let entry = vol.stat(path).ok()?;
        let size = bytes(entry.size() as usize)?;
        let mut file = vol.open_file(&entry).ok()?;
        let mut block = [0u8; 512];
        for sector in 0..size.div_ceil(512) {
            fill(sector, &mut block);
            last.set(None);
            file.seek(sector as u64 * 512);
            vol.read(&mut file, &mut [0u8; 1]).ok()?;
            sd.write(&mut bus, last.get()?, &block).ok()?;
        }
        Some(())
    })()
    .is_some()
}

/// Loads `/NEOCE.IDX` if it holds an image with this fingerprint.
#[inline(never)]
fn load_index(index: &mut Index<'static>, fingerprint: u64) -> Option<library::Built> {
    let vol = volume()?;
    let entry = vol.stat(INDEX).ok()?;
    let mut file = vol.open_file(&entry).ok()?;
    index.restore(fingerprint, |at, out| {
        let mut bytes = [0u8; 512];
        let mut done = 0;
        while done < out.len() {
            let n = (out.len() - done).min(128);
            file.seek((at + done) as u64 * 4);
            if vol.read(&mut file, &mut bytes[..n * 4]).ok() != Some(n * 4) {
                return false;
            }
            for (w, b) in out[done..done + n].iter_mut().zip(bytes.chunks_exact(4)) {
                *w = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
            }
            done += n;
        }
        true
    })
}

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

/// Runs `f` with the engine kept off the card and the index.
fn walk(f: impl FnOnce()) {
    WALKING.store(true, Ordering::Release);
    f();
    WALKING.store(false, Ordering::Release);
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
