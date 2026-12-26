//! The microSD card: its library, the play order built from it, and the
//! settings file, as the player's queue.
//!
//! When a card goes in (or is in at boot) it is opened, its volume
//! mounted, its root listed into [`Listing`] (a RAM buffer tagged
//! `NEOLIST1` that the emulation reads, and a debugger can), and
//! `/NEOCE.CFG` read (`neo_playback::settings`). The last track the
//! settings name starts at once, found by its path ([`Library::resume`]),
//! while the library comes up in slices of the thread's time
//! ([`Library::step`]): a census of the card's folders, then either the
//! RAM image of `/NEOCE.IDX`, when its fingerprint still matches, or a
//! build of the index (`neo_playback::library`) that writes a new
//! `/NEOCE.IDX`. Then the play order is arranged as the settings say and
//! the player renumbers the track it plays into it, without a break.
//!
//! Names and tags stay in `/NEOCE.IDX` and are read through [`IdxCard`], a
//! small cache of its sectors. Without card writes (the `read-only`
//! feature, an exFAT card, a full card) the index file is kept in the
//! upper part of the arena instead, so the library is bounded by RAM, as
//! before. The card is written only in its root, only those two files,
//! and only through `neo_fs`'s writer (firmware/DESIGN.md, "Card writes").
//!
//! The listener's queue ("Play next", "Add to queue") lives in the play
//! order itself (`neo_playback::upnext`) and in the settings, so it comes
//! back at power-on through `/NEOCE.CFG` alone. The interface asks for
//! changes ([`Library::edit_queue`]); the thread makes them between the
//! player's stream changes ([`Library::sync_queue`]).

use core::cell::UnsafeCell;
use core::fmt::Write;
use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicU32, Ordering};

use neo_cover::cache::{self, Identity};
#[cfg(feature = "shelf")]
use neo_cover::sleeve as thumb;
#[cfg(not(feature = "shelf"))]
use neo_cover::thumb;
use neo_fs::{File, Volume};
use neo_hal::card::{self, Detect, Drive, SdCard};
use neo_link::{Codec, Reader};
use neo_playback::Queue;
use neo_playback::catalog::{By, Catalog, Made, Making, Shelf};
use neo_playback::dsp::ReplayGain;
use neo_playback::library::{
    self, Builder, Card, Census, Counts, Found, Index, Item, Out, Scope, Step,
};
use neo_playback::marks::{self, Auto, Mark};
use neo_playback::settings::{MAX_BYTES, Path, QUEUE, ScopeKind, Settings};
use neo_playback::upnext::UpNext;
use neo_tags::Tags;

use crate::board::{Board, Slot};

const TEXT: usize = 4096;
/// The settings file, in the card's root.
pub const SETTINGS: &str = "/NEOCE.CFG";
/// The index file, in the card's root.
pub const INDEX: &str = "/NEOCE.IDX";
/// Words of RAM for the index and the play order: 160 KiB, 2 bytes a
/// track and 2 a place in the order, so about 36,000 tracks.
pub const ARENA_WORDS: usize = 80 * 1024;
/// Without card writes, the index file's tables take the arena from here.
const RAM_FILE_AT: usize = ARENA_WORDS / 4;
/// Directory records a census step reads (a long name and its 8.3
/// record are about 8; the directory cache holds 128), and a build
/// step's work.
const CENSUS_STEP: usize = 96;
const BUILD_STEP: usize = 4;
/// Sectors of a directory read at once, through one multiple-block read.
const DIR_SECTORS: usize = 8;
/// Tracks put into a made list at a time.
const KEEP: usize = 32;
/// The favourites, where [`Library::made_list`] takes a made list's number.
pub const FAVOURITES: u8 = u8::MAX;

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
/// library holds once it is up: folders, tracks, playlists, entries
/// dropped for want of room, and the arena words in use; `how` is 0 while
/// it comes up, 1 once loaded from the index file, 2 once built and
/// written there, 3 once built in RAM. `check` is 0 while a loaded index
/// waits for the census, 1 once the census agreed, 2 once it disagreed and
/// a build began. `ms` holds `board::now_ms` when the volume mounted, when
/// the library was up, and when the census ended.
#[repr(C)]
struct Listing {
    magic: [u8; 8],
    state: u32,
    code: u32,
    length: u32,
    entries: u32,
    text: [u8; TEXT],
    index: [u32; 5],
    how: u32,
    check: u32,
    ms: [u32; 3],
}

struct Shared<T>(UnsafeCell<T>);

// SAFETY: only `Library`, made once in `run`, and the queue inside the
// engine lock touch these.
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
    how: 0,
    check: 0,
    ms: [0; 3],
}));

static ARENA: Shared<[u16; ARENA_WORDS]> = Shared(UnsafeCell::new([0; ARENA_WORDS]));
/// The tracks of the list that fills itself opened last.
static LIST: Shared<[u16; marks::LIST]> = Shared(UnsafeCell::new([0; marks::LIST]));
/// `/NEOCE.CFG`'s text as read or about to be written: 4 KiB, too much for
/// the stack.
static CFG_TEXT: Shared<[u8; MAX_BYTES]> = Shared(UnsafeCell::new([0; MAX_BYTES]));

fn cfg_text() -> &'static mut [u8; MAX_BYTES] {
    // SAFETY: the thread's settings load and save, one call at a time,
    // are its only users.
    unsafe { &mut *CFG_TEXT.0.get() }
}

/// Blocks in a full `/NEOCE.CFG`.
const CFG_BLOCKS: usize = MAX_BYTES / 512;

/// FNV-1a of block `i` of the settings' text, to know a change without a
/// second copy of the settings.
fn block_hash(text: &[u8; MAX_BYTES], i: usize) -> u32 {
    text_hash(&text[i * 512..i * 512 + 512])
}

fn text_hash(text: &[u8]) -> u32 {
    text.iter().fold(0x811C_9DC5, |h, &b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    })
}

/// The volume's directory cache (`Volume::lend_dir_cache`).
static DIR_CACHE: Shared<[u8; DIR_SECTORS * 512]> = Shared(UnsafeCell::new([0; DIR_SECTORS * 512]));
/// The volume's FAT read-ahead (`Volume::lend_fat_cache`): four sectors,
/// 512 clusters' links on FAT32 in one multiple-block read.
#[unsafe(link_section = ".tail_ram")]
static FAT_CACHE: Shared<MaybeUninit<[u8; 4 * 512]>> =
    Shared(UnsafeCell::new(MaybeUninit::uninit()));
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
// the thread uses it only inside the engine lock, so no two uses overlap.
unsafe impl Sync for SharedVolume {}

static VOLUME: SharedVolume = SharedVolume {
    mounted: UnsafeCell::new(false),
    volume: UnsafeCell::new(MaybeUninit::uninit()),
};

/// The volume, for the length of one call: no caller keeps the reference
/// across another call that borrows it. The thread calls this only inside
/// the engine lock.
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

/// Where the index file is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Store {
    None,
    /// `/NEOCE.IDX`, open.
    File,
    /// The arena from [`RAM_FILE_AT`]: the file from its track table on.
    Ram(u64),
}

/// Bytes for the small covers of so many albums, and the city's map.
#[cfg(not(feature = "city"))]
const TILES: fn(usize) -> u64 = thumb::region;
#[cfg(feature = "city")]
const TILES: fn(usize) -> u64 = |albums| thumb::region(albums) + library::MAP_BYTES;
#[cfg(feature = "city")]
const _: () = assert!(library::MAP_BYTES == 512 * neo_city::plan::SECTORS as u64);

/// Sectors of the index file kept, and the one being written per stream.
const CACHED: usize = 4;

struct IdxState {
    store: Store,
    file: MaybeUninit<File>,
    /// (sector + 1, bytes) per slot, 0 for empty, and the slot used last.
    sectors: [(u32, [u8; 512]); CACHED],
    clock: [u32; CACHED],
    now: u32,
}

static IDX: Shared<IdxState> = Shared(UnsafeCell::new(IdxState {
    store: Store::None,
    file: MaybeUninit::uninit(),
    sectors: [(0, [0; 512]); CACHED],
    clock: [0; CACHED],
    now: 0,
}));

fn idx() -> &'static mut IdxState {
    // SAFETY: the queue (engine) and the thread inside the engine lock
    // are its only users, one at a time, each for one call.
    unsafe { &mut *IDX.0.get() }
}

/// The arena past [`RAM_FILE_AT`] as bytes: the index file without card
/// writes.
fn ram_file() -> &'static mut [u8] {
    // SAFETY: the index takes the arena below RAM_FILE_AT in this mode
    // (`Library::arena`), so this part has no other user.
    unsafe {
        let words = &mut (&mut *ARENA.0.get())[RAM_FILE_AT..];
        core::slice::from_raw_parts_mut(words.as_mut_ptr().cast(), words.len() * 2)
    }
}

/// [`IdxCard`] for the thread outside the engine lock: each read takes it,
/// so a long run of them leaves the engine room.
pub(crate) struct Shy;

impl Card for Shy {
    fn read(&mut self, at: u64, buf: &mut [u8]) -> bool {
        neo_rt::engine(|| IdxCard.read(at, buf))
    }
}

/// The index file through its sector cache.
pub struct IdxCard;

impl Card for IdxCard {
    fn read(&mut self, at: u64, buf: &mut [u8]) -> bool {
        let s = idx();
        if let Store::Ram(base) = s.store {
            let Some(src) = at
                .checked_sub(base)
                .and_then(|a| ram_file().get(a as usize..a as usize + buf.len()))
            else {
                return false;
            };
            buf.copy_from_slice(src);
            return true;
        }
        if s.store != Store::File {
            return false;
        }
        if at.is_multiple_of(512) && buf.len() >= 512 {
            // The RAM image: straight from the file, its run of clusters
            // in one multiple-block read.
            // SAFETY: Store::File means `file` was written.
            let file = unsafe { s.file.assume_init_mut() };
            file.seek(at);
            return volume().and_then(|vol| vol.read(file, buf).ok()) == Some(buf.len());
        }
        let mut done = 0;
        while done < buf.len() {
            let pos = at + done as u64;
            let sector = (pos / 512) as u32 + 1;
            let slot = match s.sectors.iter().position(|e| e.0 == sector) {
                Some(slot) => slot,
                None => {
                    let slot = (0..CACHED).min_by_key(|&i| s.clock[i]).unwrap_or(0);
                    s.sectors[slot].0 = 0;
                    // SAFETY: Store::File means `file` was written.
                    let file = unsafe { s.file.assume_init_mut() };
                    let Some(vol) = volume() else {
                        return false;
                    };
                    file.seek(u64::from(sector - 1) * 512);
                    let got = vol.read(file, &mut s.sectors[slot].1).unwrap_or(0);
                    if got == 0 {
                        return false;
                    }
                    s.sectors[slot].0 = sector;
                    slot
                }
            };
            s.now += 1;
            s.clock[slot] = s.now;
            let within = (pos % 512) as usize;
            let n = (512 - within).min(buf.len() - done);
            buf[done..done + n].copy_from_slice(&s.sectors[slot].1[within..within + n]);
            done += n;
        }
        true
    }
}

/// Writes whole sectors of one of the index file's regions in place.
#[cfg(not(feature = "read-only"))]
fn rewrite(at: u64, block: &[u8]) -> bool {
    let s = idx();
    let Some(vol) = volume().filter(|_| s.store == Store::File) else {
        return false;
    };
    // SAFETY: Store::File means `file` was written.
    let file = unsafe { s.file.assume_init_mut() };
    file.seek(at);
    vol.rewrite(file, block).is_ok()
}

/// [`rewrite`] for the city's map, from outside the engine lock.
#[cfg(feature = "city")]
pub fn write_map(at: u64, block: &[u8]) -> bool {
    neo_rt::engine(|| rewrite(at, block))
}

fn set_store(store: Store, file: Option<File>) {
    let s = idx();
    s.store = store;
    if let Some(mut f) = file {
        // Reads jump about the file: one run of clusters (as the writer
        // lays it on a card with room) finds each sector without a walk.
        if let Some(vol) = volume() {
            let _ = vol.straighten(&mut f);
        }
        s.file.write(f);
    }
    for e in &mut s.sectors {
        e.0 = 0;
    }
}

/// A track's file, and what its tags say of its cover and lyrics.
pub struct Media {
    pub file: File,
    pub cover: Option<neo_tags::Location>,
    pub lyrics: Option<neo_tags::Lyrics>,
}

/// An open file on the card, as the link's input.
pub struct SdFile {
    file: File,
    /// Names this open in [`AHEAD`]: never 0.
    id: u32,
}

/// Bytes of track data read ahead: eight sectors.
const AHEAD_BYTES: usize = 4096;

/// What [`AHEAD_BYTES`] holds: `len` bytes of open `id` from `at`, a
/// sector boundary; `id` 0 for nothing.
struct Ahead {
    id: u32,
    at: u64,
    len: usize,
}

static AHEAD: Shared<Ahead> = Shared(UnsafeCell::new(Ahead {
    id: 0,
    at: 0,
    len: 0,
}));
#[unsafe(link_section = ".tail_ram")]
static AHEAD_DATA: Shared<MaybeUninit<[u8; AHEAD_BYTES]>> =
    Shared(UnsafeCell::new(MaybeUninit::uninit()));
static OPENS: AtomicU32 = AtomicU32::new(0);

impl SdFile {
    fn new(file: File) -> Self {
        let id = OPENS.fetch_add(1, Ordering::Relaxed).wrapping_add(1).max(1);
        SdFile { file, id }
    }
}

impl Reader for SdFile {
    type Error = neo_fs::Error<neo_hal::mmc::Error>;

    fn size(&self) -> u64 {
        self.file.size()
    }

    /// The link reads 512 bytes at a time. Each read that [`AHEAD`]
    /// does not hold fills it with the eight sectors from the one that
    /// holds `offset`, one multiple-block read where the clusters follow
    /// each other: on a timed card 0.67 ms where eight single-block reads
    /// took 2.4 ms.
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<usize, Self::Error> {
        let volume = volume().ok_or(neo_fs::Error::Device(neo_hal::mmc::Error::NoCard))?;
        if buf.len() > AHEAD_BYTES / 2 {
            self.file.seek(offset);
            return volume.read(&mut self.file, buf);
        }
        // SAFETY: the engine, and the thread inside the engine lock, are
        // its only users, one call at a time, as for the volume; any bits
        // are bytes, and only the `len` a read wrote are copied out.
        let (ahead, data) =
            unsafe { (&mut *AHEAD.0.get(), (*AHEAD_DATA.0.get()).assume_init_mut()) };
        let end = offset + buf.len() as u64;
        if ahead.id != self.id || offset < ahead.at || end > ahead.at + ahead.len as u64 {
            let at = offset & !511;
            ahead.id = 0;
            self.file.seek(at);
            ahead.len = volume.read(&mut self.file, data)?;
            (ahead.id, ahead.at) = (self.id, at);
        }
        let from = ((offset - ahead.at) as usize).min(ahead.len);
        let n = buf.len().min(ahead.len - from);
        buf[..n].copy_from_slice(&data[from..from + n]);
        Ok(n)
    }
}

/// The "library" overlay's entry points: what a card's coming up runs once
/// it is open, to the last slice of the index's build.
struct Lifecycle {
    /// [`Library::resume`].
    resume: fn(&mut Library) -> bool,
    /// [`Library::step`].
    step: fn(&mut Library) -> Up,
    /// [`Library::give_way`].
    give_way: fn(&mut Library, usize) -> bool,
}

/// The "save" overlay's entry point.
struct Save {
    /// [`Settings::write`], once a save.
    write: fn(&Settings, &mut [u8]) -> Option<usize>,
}

type Imported = Result<neo_playlist::Stats, neo_playlist::ReadError>;

/// The "order" overlay's entry points: what makes the play order, from the
/// library's coming up to the listener's choice of a folder, a playlist or
/// the shuffle.
struct Order {
    /// [`Library::arrange`].
    arrange: fn(&mut Library) -> (usize, u64),
    /// [`Library::play_in`].
    play_in: fn(&mut Library, Scope, usize, u32) -> usize,
    /// [`Library::open_album`].
    open_album: fn(&mut Library, u16),
    /// [`Library::open_album_of`].
    open_album_of: fn(&mut Library, usize) -> Option<(u16, u16)>,
    /// [`Library::play_playlist`].
    play_playlist: fn(&mut Library, u32, u32) -> Option<usize>,
    /// [`Library::playlist_stats`].
    playlist_stats: fn(&mut Library, u32) -> neo_playlist::Stats,
    /// [`Library::reorder`].
    reorder: fn(&mut Library, usize, u32) -> usize,
    /// [`Library::open_list`].
    open_list: fn(&mut Library, Auto),
    /// [`Library::play_songs`].
    play_songs: fn(&mut Library, usize, u32) -> usize,
    /// [`Library::play_list`].
    play_list: fn(&mut Library, Auto, usize, u32) -> usize,
    /// [`Library::count_favourites`].
    count_favourites: fn(&mut Library),
    /// [`Library::change_mark`].
    change_mark: fn(&mut Library, usize, Change) -> Option<Mark>,
    /// [`Library::made_list`].
    made_list: fn(&mut Library, u8, Option<usize>, bool) -> Option<bool>,
    /// [`Library::clear_list`].
    clear_list: fn(&mut Library, u8),
    /// [`Library::ordered`].
    #[cfg(feature = "city")]
    ordered: fn(&mut Library, usize) -> usize,
}

/// A change to a track's mark.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// A favourite, or no longer one.
    Turn,
    /// Played once more.
    Played,
}

/// [`Index::import`]: a playlist's tracks, found in the index.
fn import(
    index: &mut Index<'static>,
    card: &mut dyn Card,
    vol: &mut Sd,
    path: &str,
    keep: bool,
) -> Imported {
    Index::import::<Drive<Board>>(index, card, vol, path, keep)
}

fn build_step(
    builder: &mut Builder,
    index: &mut Index<'static>,
    vol: &mut Sd,
    tags: &mut Tags,
    out: &mut Staged,
) -> Step {
    builder.step(index, vol, tags, out, BUILD_STEP, library::inspect)
}

crate::overlay! {
    /// A card's coming up: opening the card and listing it, the settings'
    /// parser, the resumed track, and the census and the index's build a
    /// slice at a time. Code that runs once a card goes in and while it is
    /// indexed. A build whose overlay does not load fails, and the
    /// library comes up empty.
    static LIFECYCLE: Lifecycle = "library", Lifecycle {
        resume: Library::resume,
        step: Library::step,
        give_way: Library::give_way,
    };
}

crate::overlay! {
    /// The play order: the choice of a folder or a playlist, the shuffle,
    /// and the playlists' import, which run when the listener chooses one,
    /// the order's arrangement once a card is indexed, and the lists that
    /// fill themselves with the marks they are drawn from.
    static ORDER: Order = "order", Order {
        arrange: Library::arrange,
        play_in: Library::play_in,
        open_album: Library::open_album,
        open_album_of: Library::open_album_of,
        play_playlist: Library::play_playlist,
        playlist_stats: Library::playlist_stats,
        reorder: Library::reorder,
        open_list: Library::open_list,
        play_list: Library::play_list,
        play_songs: Library::play_songs,
        count_favourites: Library::count_favourites,
        change_mark: Library::change_mark,
        made_list: Library::made_list,
        clear_list: Library::clear_list,
        #[cfg(feature = "city")]
        ordered: Library::ordered,
    };
}

/// What the "finish" overlay runs.
struct Finish {
    /// [`Library::save_index`].
    save_index: fn(&mut Library) -> Up,
}

crate::overlay! {
    /// The end of an index's build, once a card's files changed: its
    /// catalog, and the marks and small covers of the index it replaces.
    static FINISH: Finish = "finish", Finish {
        save_index: Library::save_index,
    };
}

crate::overlay! {
    /// The settings' writer: code that runs once a save.
    static SAVE: Save = "save", Save {
        write: Settings::write,
    };
}

static LIBRARY: Slot<Library> = Slot::new();

/// The library, for reading. The thread reads it at any time, the engine
/// (through the queue) only what the thread changes inside the lock.
pub fn get() -> &'static Library {
    // SAFETY: filled by `start` before any context runs; writers are the
    // thread alone (`get_mut`), inside the engine lock where the engine
    // could see it.
    unsafe { LIBRARY.get() }
}

/// The library, for changing: the thread only, inside the engine lock.
pub fn get_mut() -> &'static mut Library {
    // SAFETY: as in `get`.
    unsafe { LIBRARY.get() }
}

/// [`Library::mount`] in the "update" overlay, which opens volumes. The
/// library stays empty if it did not load.
pub fn mount() {
    let library = get_mut();
    crate::update::OVERLAY.call(|t| (t.mount)(library));
}

/// [`Library::follow_card`] in the "update" overlay.
pub fn follow_card(inserted: bool) {
    let library = get_mut();
    if crate::update::OVERLAY
        .call(|t| (t.follow_card)(library, inserted))
        .is_none()
        && inserted
    {
        library.remove();
    }
}

/// [`Library::resume`] in the "library" overlay.
pub fn resume() -> bool {
    let library = get_mut();
    LIFECYCLE.call(|t| (t.resume)(library)).unwrap_or(false)
}

/// [`Library::step`] in the "library" overlay, or [`Library::save_index`]
/// in "order". A library whose overlay does not load stays empty.
pub fn step() -> Up {
    let library = get_mut();
    if let Job::Save(..) = library.job {
        return FINISH.call(|t| (t.save_index)(library)).unwrap_or_else(|| {
            library.redo();
            Up::Busy
        });
    }
    LIFECYCLE.call(|t| (t.step)(library)).unwrap_or_else(|| {
        library.job = Job::Idle;
        Up::Busy
    })
}

/// [`Library::give_way`] in the "library" overlay: false if it did not
/// load, as for a track that does not need it.
fn give_way(library: &mut Library, cursor: usize) -> bool {
    LIFECYCLE
        .call(|t| (t.give_way)(library, cursor))
        .unwrap_or(false)
}

/// [`Library::arrange`] in the "order" overlay: the play order stays as it
/// was, and the first track starts, if it did not load.
pub fn arrange() -> (usize, u64) {
    let library = get_mut();
    ORDER.call(|t| (t.arrange)(library)).unwrap_or((0, 0))
}

/// [`Library::open_album`] in the "order" overlay: outside the engine
/// lock.
pub fn open_album(id: u16) {
    let library = get_mut();
    library.listed = 0;
    ORDER.call(|t| (t.open_album)(library, id));
}

/// [`Library::open_album_of`] in the "order" overlay: outside the engine
/// lock.
pub fn open_album_of(position: usize) -> Option<(u16, u16)> {
    let library = get_mut();
    ORDER
        .call(|t| (t.open_album_of)(library, position))
        .flatten()
}

/// [`Library::play_in`] in the "order" overlay.
pub fn play_in(scope: Scope, position: usize, seed: u32) -> usize {
    let library = get_mut();
    ORDER
        .call(|t| (t.play_in)(library, scope, position, seed))
        .unwrap_or(0)
}

/// [`Library::play_playlist`] in the "order" overlay: none if it did not
/// load.
pub fn play_playlist(playlist: u32, seed: u32) -> Option<usize> {
    let library = get_mut();
    ORDER
        .call(|t| (t.play_playlist)(library, playlist, seed))
        .flatten()
}

/// [`Library::playlist_stats`] in the "order" overlay.
pub fn playlist_stats(playlist: u32) -> neo_playlist::Stats {
    let library = get_mut();
    ORDER
        .call(|t| (t.playlist_stats)(library, playlist))
        .unwrap_or_default()
}

/// [`Library::reorder`] in the "order" overlay.
pub fn reorder(position: usize, seed: u32) -> usize {
    let library = get_mut();
    ORDER
        .call(|t| (t.reorder)(library, position, seed))
        .unwrap_or(0)
}

/// [`Library::open_list`] in the "order" overlay: outside the engine lock.
pub fn open_list(list: Auto) {
    let library = get_mut();
    library.listed = 0;
    ORDER.call(|t| (t.open_list)(library, list));
}

/// [`Library::play_list`] in the "order" overlay.
pub fn play_list(list: Auto, row: usize, seed: u32) -> usize {
    let library = get_mut();
    ORDER
        .call(|t| (t.play_list)(library, list, row, seed))
        .unwrap_or(0)
}

/// [`Library::play_songs`] in the "order" overlay.
pub fn play_songs(position: usize, seed: u32) -> usize {
    let library = get_mut();
    ORDER
        .call(|t| (t.play_songs)(library, position, seed))
        .unwrap_or(0)
}

/// [`Library::count_favourites`] in the "order" overlay: outside the
/// engine lock.
pub fn count_favourites() {
    let library = get_mut();
    ORDER.call(|t| (t.count_favourites)(library));
}

/// [`Library::ordered`] in the "order" overlay.
#[cfg(feature = "city")]
pub fn ordered(songs: usize) -> usize {
    let library = get_mut();
    ORDER.call(|t| (t.ordered)(library, songs)).unwrap_or(0)
}

/// [`Library::change_mark`] in the "order" overlay: outside the engine
/// lock.
pub fn change_mark(position: usize, change: Change) -> Option<Mark> {
    let library = get_mut();
    ORDER
        .call(|t| (t.change_mark)(library, position, change))
        .flatten()
}

/// [`Library::made_list`] in the "order" overlay: outside the engine lock.
pub fn made_list(list: u8, track: Option<usize>, turn: bool) -> Option<bool> {
    let library = get_mut();
    ORDER
        .call(|t| (t.made_list)(library, list, track, turn))
        .flatten()
}

/// [`Library::clear_list`] in the "order" overlay: outside the engine lock.
pub fn clear_list(list: u8) {
    let library = get_mut();
    ORDER.call(|t| (t.clear_list)(library, list));
}

/// The track that plays while the library comes up: the settings' last
/// track, found by its path.
#[derive(Clone)]
struct Resumed {
    file: File,
    codec: Codec,
    rg: ReplayGain,
    /// Its file name, title, album and artist for Now Playing, cut to
    /// [`RESUMED_TEXT`] bytes.
    text: [[u8; RESUMED_TEXT]; 4],
    lens: [u8; 4],
    /// The queue place it plays at: 0 at power-on, the player's cursor
    /// when a changed card's index gives way to a build.
    place: usize,
}

/// Bytes of each string Now Playing shows of the resumed track.
const RESUMED_TEXT: usize = 128;

/// A queue place's library position while the resumed track plays
/// outside the play order (see [`Library::position_at`]).
pub const RESUMED: usize = usize::MAX;

/// The player's queue: the library's play order, or the resumed track
/// alone while the library comes up.
pub struct Tracks;

impl Queue for Tracks {
    type Input = SdFile;

    fn tracks(&self) -> usize {
        let library = get();
        match (&library.resumed, library.ready) {
            (Some(r), _) => r.place + 1,
            (None, true) => library.index.order_len(),
            (None, false) => 0,
        }
    }

    fn open(&mut self, place: usize) -> Option<(Codec, SdFile)> {
        let library = get();
        if let Some(r) = &library.resumed {
            let mut file = r.file.clone();
            file.seek(0);
            return Some((r.codec, SdFile::new(file)));
        }
        let index = &library.index;
        let position = index.order(place)?;
        let entry = index.entry(&mut IdxCard, position)?;
        let file = library.open_track(position)?;
        Some((entry.codec(), SdFile::new(file)))
    }

    fn replay_gain(&self, place: usize) -> ReplayGain {
        let library = get();
        if let Some(r) = &library.resumed {
            return r.rg;
        }
        let index = &library.index;
        index
            .order(place)
            .and_then(|n| index.entry(&mut IdxCard, n))
            .map(|e| e.rg)
            .unwrap_or_default()
    }
}

/// What brings the library up. It lives in the library's static, one
/// job at a time, so its size is the largest job's either way.
#[allow(clippy::large_enum_variant)]
/// Clusters a step takes for the cover cache. Each step holds the card for
/// at most two sectors of each FAT, which an output ring outlasts at any
/// rate; all of them at once are thousands on a card of small ones. The city's
/// flight waits for them, so it takes a sector's worth.
#[cfg(not(feature = "read-only"))]
const RESERVE_STEP: u32 = if cfg!(feature = "city") { 128 } else { 64 };

enum Job {
    Idle,
    /// No index file to load: counting the card for a build.
    Census(Census),
    /// The index file is loaded and in use: the census checks that it
    /// still fits the card.
    Check(Census),
    /// It does not: the build waits for the player to settle
    /// ([`Library::sync_queue`]).
    Stale(Counts),
    Build(Counts, Builder),
    /// Built: the file takes its regions' clusters, a few a step, then the
    /// marks and small covers of the index it replaces, a sector a step, then its catalog,
    /// a few albums a step, then becomes the card's index. An index in RAM
    /// takes its catalog alone.
    Save(Counts, library::Built, Carry),
    /// It could not: build in RAM.
    Redo(Counts),
}

/// The marks and the small covers on their way from the old index file to
/// the new one: the marks' sectors done, and once looked for, the old file
/// and where they are in it.
#[derive(Clone, Default)]
#[cfg_attr(feature = "read-only", allow(dead_code))]
struct Carry {
    done: usize,
    from: Option<File>,
    marks: Option<(u64, u64)>,
    /// Where the old file's small covers are and how many slots they have,
    /// the slot being looked at, and the sectors of it copied and the slot
    /// they go to.
    tiles: Option<(u64, usize)>,
    slot: usize,
    copied: usize,
    to: usize,
    making: Making,
}

/// Slots of the old index's small covers a step looks at.
#[cfg(not(feature = "read-only"))]
const SLOTS_STEP: usize = 4;

/// Albums whose names a step of the catalog's making reads.
const CATALOG_STEP: usize = 8;

/// The index file being written: a stage of one sector per stream.
struct Staged {
    #[cfg(not(feature = "read-only"))]
    file: Option<neo_fs::NewFile>,
    stage: [(u64, [u8; 512]); 3],
    /// The stage read last.
    recent: usize,
    /// A sector did not go to the card or did not come back from it, which
    /// may have put names out of order: the file is not committed.
    failed: bool,
    /// The file's bytes once all of the build is written: the stages then
    /// hold sectors read back ([`Card`]).
    sealed: Option<u64>,
}

impl Card for Staged {
    fn read(&mut self, at: u64, buf: &mut [u8]) -> bool {
        if let Store::Ram(_) = idx().store {
            return IdxCard.read(at, buf);
        }
        // Whole sectors, which only the catalog reads, go past the stages.
        #[cfg(not(feature = "read-only"))]
        if at.is_multiple_of(512) && buf.len() >= 512 && buf.len().is_multiple_of(512) {
            return match (self.file.as_mut(), volume()) {
                (Some(file), Some(vol)) => {
                    let read = vol.read_back(file, at, buf).is_ok();
                    self.failed |= !read;
                    read
                }
                _ => false,
            };
        }
        let mut done = 0;
        while done < buf.len() {
            let pos = at + done as u64;
            let sector = pos / 512 + 1;
            let slot = match self.stage.iter().position(|s| s.0 == sector) {
                Some(slot) => slot,
                None => {
                    // Not the one read last: a list and the names it
                    // points at are read by turns.
                    let slot = (self.recent + 1) % 3;
                    self.stage[slot].0 = 0;
                    #[cfg(not(feature = "read-only"))]
                    if let (Some(file), Some(vol)) = (self.file.as_mut(), volume()) {
                        let to = &mut self.stage[slot].1;
                        if vol.read_back(file, (sector - 1) * 512, to).is_ok() {
                            self.stage[slot].0 = sector;
                        }
                    }
                    if self.stage[slot].0 == 0 {
                        self.failed = true;
                        return false;
                    }
                    slot
                }
            };
            self.recent = slot;
            let within = (pos % 512) as usize;
            let n = (512 - within).min(buf.len() - done);
            buf[done..done + n].copy_from_slice(&self.stage[slot].1[within..within + n]);
            done += n;
        }
        true
    }
}

impl Shelf for Staged {
    fn write(&mut self, at: u64, sector: &[u8; 512]) -> bool {
        if let Store::Ram(_) = idx().store {
            return self.put(0, at, sector);
        }
        #[cfg(not(feature = "read-only"))]
        if let (Some(file), Some(vol)) = (self.file.as_mut(), volume())
            // A card without room for it keeps an index without a catalog.
            && at < file.allocated(vol)
        {
            self.failed |= vol.write_at(file, at, sector).is_err();
            return !self.failed;
        }
        false
    }
}

impl Out for Staged {
    fn put(&mut self, stream: usize, at: u64, data: &[u8]) -> bool {
        if let Store::Ram(base) = idx().store {
            if stream == 2 {
                // The header and the RAM image stay in RAM.
                return true;
            }
            let Some(dst) = at
                .checked_sub(base)
                .and_then(|a| ram_file().get_mut(a as usize..a as usize + data.len()))
            else {
                return false;
            };
            dst.copy_from_slice(data);
            return true;
        }
        let mut done = 0;
        while done < data.len() {
            let pos = at + done as u64;
            let sector = pos / 512 + 1;
            if self.stage[stream].0 != sector {
                if !self.flush(stream) {
                    self.failed = true;
                }
                if self.failed {
                    return false;
                }
                self.stage[stream].0 = sector;
                self.stage[stream].1.fill(0);
            }
            let within = (pos % 512) as usize;
            let n = (512 - within).min(data.len() - done);
            self.stage[stream].1[within..within + n].copy_from_slice(&data[done..done + n]);
            done += n;
        }
        true
    }
}

impl Staged {
    /// Writes what the build left staged, once.
    fn seal(&mut self) {
        if self.sealed.is_some() {
            return;
        }
        let end = self.stage.iter().map(|s| s.0).max().unwrap_or(0) * 512;
        if idx().store == Store::None {
            self.failed |= !(0..3).all(|s| self.flush(s));
        }
        for stage in &mut self.stage {
            stage.0 = 0;
        }
        self.sealed = Some(end);
    }

    /// Writes a stream's staged sector.
    fn flush(&mut self, stream: usize) -> bool {
        let (sector, block) = &self.stage[stream];
        if *sector == 0 {
            return true;
        }
        #[cfg(not(feature = "read-only"))]
        if let (Some(file), Some(vol)) = (self.file.as_mut(), volume()) {
            return vol.write_at(file, (sector - 1) * 512, block).is_ok();
        }
        let _ = block;
        false
    }
}

/// A change to the queue the interface asked for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Edit {
    /// Library position `position`, at the queue's head when `next`.
    Put { position: u16, next: bool },
    /// The queue's track `i`, library position `position`, leaves it.
    Remove { i: u8, position: u16 },
}

/// Queue changes waiting for the player to settle: an album that fills the
/// queue, and more besides than a listener makes between two passes of the
/// main loop.
const EDITS: usize = QUEUE + 4;

const _: () = assert!(
    neo_ui::state::QUEUE == QUEUE,
    "the interface lists the whole queue"
);

pub struct Library {
    listing: &'static mut Listing,
    index: Index<'static>,
    tags: &'static mut Tags,
    bus: Board,
    detect: Detect,
    card: Option<SdCard>,
    job: Job,
    staged: Staged,
    /// The index is up and the play order is the queue.
    ready: bool,
    /// The index was built from this card or the census found it
    /// unchanged: a track opens without checking its directory records.
    checked: bool,
    /// What the next [`Library::step`] reports first: the index loaded
    /// at mount, or a loaded index given up for a build.
    news: Option<Up>,
    resumed: Option<Resumed>,
    /// The card's settings file, or the defaults.
    pub settings: Settings,
    /// A path being built, here rather than on the stack, since what uses
    /// it (a playlist's import) goes deep.
    path: [u8; 384],
    /// The hash of each block of `/NEOCE.CFG` as the card holds it, 0 where
    /// not known, so only a changed block is written.
    #[cfg_attr(feature = "read-only", allow(dead_code))]
    on_card: [u32; CFG_BLOCKS],
    /// The length of the settings' text [`Library::render`] left in the
    /// save's buffer.
    #[cfg_attr(feature = "read-only", allow(dead_code))]
    rendered: Option<usize>,
    /// The index's card, as `Census::fingerprint` (low word): a queue the
    /// settings keep is of this card's library positions only.
    fingerprint: u32,
    /// Where the queued tracks stand in the play order.
    up_next: UpNext,
    edits: [Option<Edit>; EDITS],
    /// Counts the queue's changes, for the interface's view of it.
    pub queue_serial: u32,
    /// How many tracks [`LIST`] holds.
    listed: usize,
    /// The favourites on the card, as last counted.
    favourites: u16,
    /// The tracks of each made list, counted then too.
    pub made: [u16; marks::MADE],
    catalog: Option<Catalog>,
}

/// What [`Library::step`] reports.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Up {
    /// Still coming up, or nothing to do.
    Busy,
    /// The library is up: arrange the play order.
    Ready,
    /// The loaded index did not fit the card and is gone while a build
    /// runs: the screens must leave what they showed of it.
    Dropped,
}

impl Library {
    /// Call once: it takes the listing and the arena, and stores the
    /// library where [`get`] finds it.
    #[inline(never)]
    pub fn start(mut bus: Board) {
        // SAFETY: called once from `run`, so these are the only references.
        let (listing, arena) = unsafe { (&mut *LISTING.0.get(), &mut *ARENA.0.get()) };
        listing.magic = MAGIC;
        let present = card::present(&mut bus);
        LIBRARY.put_with(|| Self {
            listing,
            index: Index::new(arena),
            tags: TAGS.put_with(Tags::default),
            bus,
            detect: Detect::new(present),
            card: None,
            job: Job::Idle,
            staged: Staged {
                #[cfg(not(feature = "read-only"))]
                file: None,
                stage: [(0, [0; 512]); 3],
                recent: 0,
                failed: false,
                sealed: None,
            },
            ready: false,
            checked: false,
            news: None,
            resumed: None,
            settings: Settings::default(),
            path: [0; 384],
            on_card: [0; CFG_BLOCKS],
            rendered: None,
            fingerprint: 0,
            up_next: UpNext::new(),
            edits: [None; EDITS],
            queue_serial: 0,
            listed: 0,
            favourites: 0,
            made: [0; marks::MADE],
            catalog: None,
        });
    }

    /// Opens the card if one is in. The player must be stopped.
    pub fn mount(&mut self) {
        if card::present(&mut self.bus) {
            self.insert();
        }
    }

    /// The library is coming up: [`Library::step`] has work.
    /// Queue edits wait for the player to settle ([`Library::sync_queue`]).
    pub fn edits_waiting(&self) -> bool {
        self.edits.iter().any(Option::is_some)
    }

    pub fn coming_up(&self) -> bool {
        !matches!(self.job, Job::Idle)
    }

    /// The path of queue place `i`.
    pub fn path_of<'b>(&self, i: usize, out: &'b mut [u8]) -> &'b str {
        if self.resumed.is_some() {
            let last = self.settings.last.as_str();
            out[..last.len()].copy_from_slice(last.as_bytes());
            return core::str::from_utf8(&out[..last.len()]).unwrap_or("");
        }
        match self.index.order(i) {
            Some(n) => self.index.path(&mut IdxCard, Item::Track(n), out),
            None => "",
        }
    }

    /// Follows card detect: `Some(true)` once a card went in, `Some(false)`
    /// once one came out. Only the detect pin: call inside the engine lock.
    pub fn card_change(&mut self, elapsed_ms: u32) -> Option<bool> {
        self.detect.update(card::present(&mut self.bus), elapsed_ms)
    }

    /// Opens the card that went in, or forgets the one that came out.
    /// Call inside the engine lock with the player stopped.
    pub fn follow_card(&mut self, inserted: bool) {
        if inserted {
            self.insert();
        } else {
            self.remove();
        }
    }

    fn set(&mut self, state: State, code: u32) {
        self.listing.state = state as u32;
        self.listing.code = code;
    }

    fn remove(&mut self) {
        self.abandon();
        set_volume(None);
        set_store(Store::None, None);
        self.index.clear();
        self.up_next.forget();
        self.edits = [None; EDITS];
        (self.ready, self.resumed, self.job) = (false, None, Job::Idle);
        (self.checked, self.news, self.catalog) = (false, None, None);
        self.listing.check = 0;
        if let Some(card) = self.card.take() {
            card.close(&mut self.bus);
        }
        self.listing.length = 0;
        self.listing.entries = 0;
        self.listing.index = [0; 5];
        self.listing.how = 0;
        self.set(State::Empty, 0);
    }

    fn insert(&mut self) {
        self.remove();
        match SdCard::open(&mut self.bus) {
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
        self.listing.ms = [crate::board::now_ms(), 0, 0];
        // SAFETY: the volume it was lent to before is gone; this is the
        // only volume that uses it.
        vol.lend_dir_cache(unsafe { &mut *DIR_CACHE.0.get() });
        // SAFETY: as for DIR_CACHE; any bits are bytes, and the volume
        // reads only the sectors it wrote there.
        vol.lend_fat_cache(unsafe { (*FAT_CACHE.0.get()).assume_init_mut() });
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
        // In place: a Settings by value would cost the mount's stack its
        // size twice over.
        self.on_card = [0; CFG_BLOCKS];
        if !read_settings(&mut self.settings, &mut self.on_card) {
            parse_settings(&mut self.settings, b"");
        }
        let census = Census::new(vol);
        // An index file whose header is sound is used at once, before the
        // census says whether it still fits the card.
        self.job = match open_root(INDEX) {
            Some(file) => {
                let size = file.size();
                set_store(Store::File, Some(file));
                match self.index.restore(&mut IdxCard, None, size) {
                    Some(built) => {
                        self.news = Some(self.up(built, 1));
                        Job::Check(census)
                    }
                    None => Job::Census(census),
                }
            }
            None => Job::Census(census),
        };
        Ok(())
    }

    /// Finds the settings' last track by its path, to play it while the
    /// library comes up. False if there is none.
    #[inline(never)]
    pub fn resume(&mut self) -> bool {
        // With the index loaded at mount the play order starts it instead,
        // found through the index ([`Library::arrange`]).
        let Some(vol) = volume().filter(|_| !self.ready) else {
            return false;
        };
        let Ok(entry) = vol.stat(self.settings.last.as_str()) else {
            return false;
        };
        library::clear(self.tags);
        let Found::Track(codec) = library::inspect(vol, &entry, self.tags) else {
            return false;
        };
        let Ok(file) = vol.open_file(&entry) else {
            return false;
        };
        let t = &self.tags;
        let last = self.settings.last.as_str().as_bytes();
        let name = &last[last.iter().rposition(|&b| b == b'/').map_or(0, |i| i + 1)..];
        let album = t.album.as_str();
        let artist = match (album.is_empty(), t.album_artist.is_empty()) {
            (true, _) => "",
            (false, true) => t.artist.as_str(),
            (false, false) => t.album_artist.as_str(),
        };
        let mut r = Resumed {
            file,
            codec,
            rg: ReplayGain {
                track_gain: t.track_gain,
                track_peak: t.track_peak,
                album_gain: t.album_gain,
                album_peak: t.album_peak,
            },
            text: [[0; RESUMED_TEXT]; 4],
            lens: [0; 4],
            place: 0,
        };
        // A string cut inside a character shows up to it (view.rs, utf8).
        let strings = [
            name,
            t.title.as_str().as_bytes(),
            album.as_bytes(),
            artist.as_bytes(),
        ];
        for (i, s) in strings.into_iter().enumerate() {
            let n = s.len().min(RESUMED_TEXT);
            r.text[i][..n].copy_from_slice(&s[..n]);
            r.lens[i] = n as u8;
        }
        self.resumed = Some(r);
        true
    }

    /// String `which` of the resumed track (as `Index::text` numbers them)
    /// and its codec's index.
    pub fn resumed_text<'b>(&self, which: usize, out: &'b mut [u8]) -> (&'b [u8], u8) {
        let Some(r) = &self.resumed else {
            return (&out[..0], 0);
        };
        let n = usize::from(r.lens[which % 4]).min(out.len());
        out[..n].copy_from_slice(&r.text[which % 4][..n]);
        let codec = Codec::ALL.iter().position(|&c| c == r.codec).unwrap_or(0);
        (&out[..n], codec as u8)
    }

    /// The library position at queue place `place`: none while the
    /// resumed track plays outside the play order.
    pub fn position_at(&self, place: usize) -> Option<usize> {
        match self.resumed {
            Some(_) => Some(RESUMED),
            None => self.index.order(place),
        }
    }

    /// The resumed track is playing, outside the play order.
    pub fn resuming(&self) -> bool {
        self.resumed.is_some()
    }

    /// Hands the queue from the resumed track to the play order: true
    /// once `requeue` (the player's, inside the same lock) took it.
    pub fn adopt(&mut self, requeue: impl FnOnce() -> bool) -> bool {
        let resumed = self.resumed.take();
        if requeue() {
            return true;
        }
        self.resumed = resumed;
        false
    }

    /// One slice of bringing the library up: call inside the engine lock
    /// while [`Library::coming_up`].
    #[inline(never)]
    pub fn step(&mut self) -> Up {
        if let Some(news) = self.news.take() {
            return news;
        }
        let Some(vol) = volume() else {
            return Up::Busy;
        };
        match &mut self.job {
            Job::Idle | Job::Stale(_) => return Up::Busy,
            Job::Census(census) | Job::Check(census) => {
                if !census.step(vol, CENSUS_STEP) {
                    return Up::Busy;
                }
                let mut counts = census.counts();
                // The other image's covers have slots of another size, and its
                // region is too small for these: a new index.
                if cfg!(feature = "shelf") {
                    counts.fingerprint ^= thumb::SLOT as u64;
                }
                self.listing.ms[2] = crate::board::now_ms();
                if !matches!(self.job, Job::Check(_)) {
                    self.begin(counts, true);
                } else if counts.fingerprint == self.index.built().fingerprint {
                    (self.job, self.checked, self.listing.check) = (Job::Idle, true, 1);
                } else {
                    self.job = Job::Stale(counts);
                }
            }
            Job::Build(counts, builder) => {
                let counts = *counts;
                let (index, tags, staged) = (&mut self.index, &mut *self.tags, &mut self.staged);
                let step = build_step(builder, index, vol, tags, staged);
                match step {
                    Step::Working => {}
                    Step::Done(built) => {
                        self.job = Job::Save(counts, built, Carry::default());
                    }
                    Step::Failed if matches!(idx().store, Store::Ram(_)) => {
                        self.index.clear();
                        return self.up(library::Built::default(), 3);
                    }
                    Step::Failed => {
                        self.abandon();
                        self.begin(counts, false);
                    }
                }
            }
            // [`Library::save_index`]'s.
            Job::Save(..) => {}
            Job::Redo(counts) => {
                let counts = *counts;
                self.begin(counts, false);
            }
        }
        Up::Busy
    }

    /// One slice of making a finished build the card's index: what
    /// [`step`] runs for [`Job::Save`].
    #[inline(never)]
    pub fn save_index(&mut self) -> Up {
        self.staged.seal();
        if self.reserve() || self.carry() || self.carry_tiles() {
            return Up::Busy;
        }
        let Job::Save(_, built, carry) = &mut self.job else {
            return Up::Busy;
        };
        let built = *built;
        let making = &mut carry.making;
        if making.step(&mut self.index, &mut self.staged, CATALOG_STEP) == Made::Working {
            return Up::Busy;
        }
        if let Store::Ram(_) = idx().store {
            return self.up(built, 3);
        }
        if self.commit() {
            return self.up(built, 2);
        }
        self.redo();
        Up::Busy
    }

    /// Gives a finished build's file up, for a build in RAM.
    fn redo(&mut self) {
        if let Job::Save(counts, ..) = &self.job {
            let counts = *counts;
            self.abandon();
            self.job = Job::Redo(counts);
        }
    }

    /// Copies the next sector of the marks from the index file this one
    /// replaces, or starts it empty. Whether there are more to copy.
    #[cfg(not(feature = "read-only"))]
    fn carry(&mut self) -> bool {
        let (Job::Save(_, _, carry), Some((at, len)), Some(file), Some(vol)) = (
            &mut self.job,
            self.index.marks(),
            self.staged.file.as_mut(),
            volume(),
        ) else {
            return false;
        };
        if carry.done == marks::ALL || file.allocated(vol) < at + len {
            return false;
        }
        if carry.done == 0 {
            let mut head = [0u8; library::HEAD_BYTES];
            carry.from = vol
                .stat(INDEX)
                .and_then(|entry| vol.open_file(&entry))
                .ok()
                .filter(|old| {
                    let mut old = old.clone();
                    vol.read(&mut old, &mut head).ok() == Some(head.len())
                });
            if carry.from.is_some() {
                carry.marks = library::marks_in(&head);
                carry.tiles =
                    library::tiles_in(&head).map(|(at, len)| (at, len as usize / thumb::SLOT));
            }
        }
        let within = 512 * carry.done as u64;
        let mut sector = [0u8; 512];
        if let (Some(old), Some((from, len))) = (&mut carry.from, carry.marks)
            && within < len
        {
            old.seek(from + within);
            if vol.read(old, &mut sector).ok() != Some(512) {
                sector.fill(0);
            }
        }
        marks::carry(&mut sector);
        carry.done += 1;
        if vol.write_at(file, at + within, &sector).is_err() {
            self.staged.failed = true;
        }
        true
    }

    #[cfg(feature = "read-only")]
    fn carry(&mut self) -> bool {
        false
    }

    /// Looks for the next small cover in the index file this one replaces,
    /// or copies the next sector of the one found to where it goes now.
    /// Whether there are more. What the old file's slots do not hold whole
    /// is left there.
    #[cfg(not(feature = "read-only"))]
    fn carry_tiles(&mut self) -> bool {
        let (Job::Save(_, _, carry), Some((at, len)), Some(file), Some(vol)) = (
            &mut self.job,
            self.index.tiles(),
            self.staged.file.as_mut(),
            volume(),
        ) else {
            return false;
        };
        let (Some(old), Some((from, slots))) = (&mut carry.from, carry.tiles) else {
            return false;
        };
        if file.allocated(vol) < at + len {
            return false;
        }
        let mut sector = [0u8; 512];
        let mut read = |vol: &mut Sd, slot: usize, i: usize, sector: &mut [u8; 512]| {
            old.seek(from + (slot * thumb::SLOT + 512 * i) as u64);
            vol.read(old, sector).ok() == Some(512)
        };
        if carry.copied == 0 {
            for _ in 0..SLOTS_STEP {
                if carry.slot == slots {
                    return false;
                }
                let id = read(vol, carry.slot, 0, &mut sector)
                    .then(|| thumb::whose(&sector))
                    .flatten();
                if let Some(id) = id {
                    let many = len as usize / thumb::SLOT;
                    carry.to = thumb::place(&id, many, 0);
                    // The first of its slots without a cover of another's.
                    for way in 0..thumb::WAYS {
                        let slot = thumb::place(&id, many, way);
                        let place = at + (slot * thumb::SLOT) as u64;
                        let free = vol.read_back(file, place, &mut sector).is_ok()
                            && thumb::whose(&sector).is_none_or(|other| other == id);
                        if free {
                            carry.to = slot;
                            break;
                        }
                    }
                    break;
                }
                carry.slot += 1;
                if carry.slot % SLOTS_STEP == 0 {
                    return true;
                }
            }
        }
        // The slot's first sector says the rest is there: last.
        let i = (carry.copied + 1) % thumb::SECTORS;
        let whole = read(vol, carry.slot, i, &mut sector);
        let place = at + (carry.to * thumb::SLOT + 512 * i) as u64;
        if whole && vol.write_at(file, place, &sector).is_err() {
            self.staged.failed = true;
        }
        carry.copied += 1;
        if !whole || carry.copied == thumb::SECTORS {
            (carry.copied, carry.slot) = (0, carry.slot + 1);
        }
        true
    }

    #[cfg(feature = "read-only")]
    fn carry_tiles(&mut self) -> bool {
        false
    }

    /// Takes the next clusters of the regions for the new index file: the
    /// marks', then the cover cache's. Whether there are more to take: a
    /// card without room ends it, and [`Library::commit`] then drops what
    /// it has none for.
    #[cfg(not(feature = "read-only"))]
    fn reserve(&mut self) -> bool {
        match (
            self.index.regions_end(),
            self.staged.file.as_mut(),
            volume(),
        ) {
            (Some(end), Some(file), Some(vol)) => {
                matches!(vol.grow(file, end, RESERVE_STEP), Ok(false))
            }
            _ => false,
        }
    }

    #[cfg(feature = "read-only")]
    fn reserve(&mut self) -> bool {
        false
    }

    /// Starts a build: into a new `/NEOCE.IDX` when `file` and the card
    /// takes writes, else into RAM.
    fn begin(&mut self, counts: Counts, file: bool) {
        let Some(vol) = volume() else {
            return;
        };
        for stage in &mut self.staged.stage {
            stage.0 = 0;
        }
        // Read before the new file takes its first cluster, which leaves
        // the count unknown until it is committed.
        #[cfg(not(feature = "read-only"))]
        let free = vol.free_mib();
        #[cfg(feature = "read-only")]
        let free = 0;
        #[cfg(not(feature = "read-only"))]
        {
            self.staged.file = file.then(|| vol.create(b"NEOCE   IDX").ok()).flatten();
        }
        #[cfg(feature = "read-only")]
        let _ = file;
        #[cfg(not(feature = "read-only"))]
        let on_card = self.staged.file.is_some();
        #[cfg(feature = "read-only")]
        let on_card = false;
        // SAFETY: the old index, the only other user of the arena, goes
        // with this one.
        let arena = unsafe { &mut (&mut *ARENA.0.get())[..] };
        let arena = if on_card {
            arena
        } else {
            &mut arena[..RAM_FILE_AT]
        };
        self.index = Index::new(arena);
        self.catalog = None;
        let builder = Builder::new(vol, &counts, &mut self.index);
        // The marks' room and the cover cache's follow the heap, in a file
        // on the card.
        let builder = if on_card {
            builder
                .with_marks(marks::REGION)
                .with_cache(free, cache::region)
                .with_tiles(TILES)
        } else {
            builder
        };
        // Nothing reads a new index file until it is committed and opened.
        let store = if on_card {
            Store::None
        } else {
            Store::Ram(self.index.file_start())
        };
        set_store(store, None);
        (self.staged.failed, self.staged.sealed) = (false, None);
        self.job = Job::Build(counts, builder);
    }

    /// Writes what is staged and makes the new `/NEOCE.IDX` the card's.
    #[cfg(not(feature = "read-only"))]
    fn commit(&mut self) -> bool {
        let staged = &mut self.staged;
        let (Some(mut file), Some(vol)) = (staged.file.take(), volume()) else {
            return false;
        };
        let mut size = staged.sealed.unwrap_or(0).min(file.allocated(vol));
        if staged.failed {
            return false;
        }
        if let Some(end) = self.index.regions_end() {
            // [`Library::reserve`] took the regions' clusters; what the
            // cache's hold, a checked slot does not trust. A card with no
            // room for the cache gives back what it had of it and keeps an
            // index without one, and so for the marks and the catalog.
            let has = file.allocated(vol);
            if has >= end {
                size = end;
            } else {
                while let Some(end) = self.index.regions_end() {
                    if has >= end {
                        size = end;
                        break;
                    }
                    self.index.drop_last();
                }
                if vol.truncate(&mut file, size).is_err() {
                    let _ = vol.discard(file);
                    return false;
                }
            }
        }
        if vol.commit(file, size).is_err() {
            return false;
        }
        match open_root(INDEX) {
            Some(f) => {
                set_store(Store::File, Some(f));
                // Its room may hold the head of an old one.
                #[cfg(feature = "city")]
                if let Some(at) = self.index.map() {
                    let none = [0; 512];
                    rewrite(at, &none);
                }
                true
            }
            None => false,
        }
    }

    #[cfg(feature = "read-only")]
    fn commit(&mut self) -> bool {
        false
    }

    /// Gives back a half-written index file's clusters.
    fn abandon(&mut self) {
        #[cfg(not(feature = "read-only"))]
        if let (Some(file), Some(vol)) = (self.staged.file.take(), volume()) {
            let _ = vol.discard(file);
        }
    }

    fn up(&mut self, built: library::Built, how: u32) -> Up {
        self.job = Job::Idle;
        self.ready = true;
        self.catalog = Catalog::open(&self.index, &mut IdxCard);
        // A loaded index is checked by the census; a built one is the card's.
        self.checked = how != 1;
        self.listing.ms[1] = crate::board::now_ms();
        self.fingerprint = built.fingerprint as u32;
        self.up_next.forget();
        self.listing.index = [
            built.folders,
            built.tracks,
            built.playlists,
            built.dropped,
            self.index.words_used() as u32,
        ];
        self.listing.how = how;
        Up::Ready
    }

    /// Builds the play order from the settings, around the last track if
    /// it is still on the card, and with the shuffle the settings keep.
    /// Returns the place to start from and the frame to seek to.
    #[inline(never)]
    pub fn arrange(&mut self) -> (usize, u64) {
        let s = &self.settings;
        let card = &mut IdxCard;
        let track = |index: &Index, path: &str| match index.find(&mut IdxCard, path) {
            Some(Item::Track(p)) => Some(p),
            _ => None,
        };
        let last = track(&self.index, s.last.as_str());
        let first = track(&self.index, s.order_first.as_str());
        let playlist = (s.scope == ScopeKind::Playlist)
            .then(|| self.index.find(card, s.playlist.as_str()))
            .flatten();
        let at = |index: &Index, p: Option<usize>| {
            p.and_then(|p| (0..index.order_len()).find(|&i| index.order(i) == Some(p)))
        };
        let place = match (s.scope, playlist, volume()) {
            (ScopeKind::Playlist, Some(Item::Playlist(_)), Some(vol)) => {
                let _ = import(&mut self.index, card, vol, s.playlist.as_str(), true);
                at(&self.index, last)
            }
            (ScopeKind::Folder, ..) => self.index.set_scope(card, Scope::Folder, last),
            (ScopeKind::Album, ..) => self.index.set_scope(card, Scope::Album, last),
            (ScopeKind::Auto(list), ..) => self.order_list(list, last),
            (ScopeKind::Songs, ..) => self.order_songs(last),
            _ => self.index.set_scope(card, Scope::All, last),
        };
        let s = &self.settings;
        let place = if s.shuffle {
            let seed = s.order_seed;
            let first = at(&self.index, first).or(place);
            self.index.shuffle(seed, first);
            at(&self.index, last)
        } else {
            place
        };
        let queue = &mut self.settings.queue;
        if queue.index != self.fingerprint {
            queue.clear();
        }
        self.splice(place.unwrap_or(0));
        match place {
            Some(p) => (p, self.settings.last_frame),
            None => (0, 0),
        }
    }

    /// The play order was made afresh, the player to start at `place`:
    /// the queue goes back in after it.
    fn splice(&mut self, place: usize) -> usize {
        let tracks = self.index.tracks();
        let before = self.settings.queue;
        if self.index.order_len() > 0 {
            self.up_next
                .splice(&mut self.index, &mut self.settings.queue, place, tracks);
        }
        self.queue_changed(&before);
        place
    }

    fn queue_changed(&mut self, before: &neo_playback::settings::Queued) {
        if self.settings.queue != *before {
            self.queue_serial = self.queue_serial.wrapping_add(1);
            crate::settings_changed();
        }
    }

    /// Asks for a change to the queue, made at the next
    /// [`Library::sync_queue`]. False when too many wait.
    pub fn edit_queue(&mut self, edit: Edit) -> bool {
        match self.edits.iter_mut().find(|e| e.is_none()) {
            Some(slot) => {
                *slot = Some(edit);
                true
            }
            None => false,
        }
    }

    /// The tracks queued, by library position, in turn.
    pub fn queued(&self) -> &[u16] {
        self.settings.queue.tracks()
    }

    /// How many tracks play after place `at` of the play order: none before
    /// the order is up.
    pub fn after_len(&self, at: usize) -> usize {
        if self.ready && self.resumed.is_none() {
            self.index.order_len().saturating_sub(at + 1)
        } else {
            0
        }
    }

    /// The library position of track `i` of those.
    pub fn after(&self, at: usize, i: usize) -> Option<usize> {
        (i < self.after_len(at)).then(|| self.index.order(at + 1 + i))?
    }

    /// Puts track `i` after the player's `cursor` before the rest of the
    /// queue, and gives the place to jump to.
    pub fn play_ahead(&mut self, cursor: usize, i: usize) -> Option<usize> {
        self.after(cursor, i)?;
        let before = self.settings.queue;
        let queue = &mut self.settings.queue;
        self.up_next.follow(&mut self.index, queue, cursor);
        let place = self.up_next.ahead(&mut self.index, queue, i);
        self.queue_changed(&before);
        Some(place)
    }

    /// Follows the player's cursor and makes the changes asked for, when
    /// the player is `settled` (`Player::settled`). True when the places
    /// after the cursor changed: the player must requeue at `cursor`.
    /// Before the play order is up, the changes go to the settings alone;
    /// while the player is not settled, only the tracks it reached leave.
    #[inline(never)]
    pub fn sync_queue(&mut self, settled: bool, cursor: usize) -> bool {
        if settled && self.resumed.is_none() && matches!(self.job, Job::Stale(_)) {
            // The edits name positions of the index that goes.
            self.edits = [None; EDITS];
            return give_way(self, cursor);
        }
        let up = self.ready && self.resumed.is_none();
        let before = self.settings.queue;
        if up && !settled {
            self.up_next.passed(&mut self.settings.queue, cursor);
            self.queue_changed(&before);
            return false;
        }
        let queue = &mut self.settings.queue;
        let mut moved = up && self.up_next.follow(&mut self.index, queue, cursor);
        let mut came = 0;
        'edits: for slot in 0..EDITS {
            let Some(edit) = self.edits[slot].take() else {
                continue;
            };
            let order = &mut self.index;
            match edit {
                Edit::Put { position, next } if up => {
                    moved |= self.up_next.put(order, queue, usize::from(position), next);
                    queue.index = self.fingerprint;
                    came += usize::from(next);
                }
                // The index is up, and its play order comes soon.
                Edit::Put { .. } if self.ready => self.edits[slot] = Some(edit),
                Edit::Put { .. } => {}
                Edit::Remove { i, position } => {
                    // Since it was asked for, tracks may have left from
                    // before it, and `came` have come there.
                    let mut k = usize::from(i) + came;
                    while queue.tracks().get(k) != Some(&position) {
                        if k == 0 {
                            continue 'edits;
                        }
                        k -= 1;
                    }
                    if up {
                        moved |= self.up_next.remove(order, queue, k);
                    } else {
                        queue.remove(k);
                    }
                }
            }
        }
        self.queue_changed(&before);
        moved
    }

    /// The census found that the loaded index no longer fits the card:
    /// the track at the player's `cursor` plays on alone, as at power-on,
    /// while a build replaces the index. True when the player must
    /// requeue at `cursor` (`Player::requeue`); call with it settled.
    #[inline(never)]
    fn give_way(&mut self, cursor: usize) -> bool {
        let Job::Stale(counts) = self.job else {
            return false;
        };
        self.resumed = self
            .index
            .order(cursor)
            .and_then(|position| self.resumed_at(position, cursor));
        (self.ready, self.listing.how, self.listing.check) = (false, 0, 2);
        self.up_next.forget();
        self.begin(counts, true);
        self.news = Some(Up::Dropped);
        self.resumed.is_some()
    }

    /// The track at library position `position` as the resumed track, at
    /// queue place `place`; the settings' last track becomes its path.
    fn resumed_at(&mut self, position: usize, place: usize) -> Option<Resumed> {
        let entry = self.index.entry(&mut IdxCard, position)?;
        let mut r = Resumed {
            file: self.open_track(position)?,
            codec: entry.codec(),
            rg: entry.rg,
            text: [[0; RESUMED_TEXT]; 4],
            lens: [0; 4],
            place,
        };
        for (i, text) in r.text.iter_mut().enumerate() {
            r.lens[i] = self
                .index
                .text(&mut IdxCard, Item::Track(position), i, text)
                .len() as u8;
        }
        let path = self
            .index
            .path(&mut IdxCard, Item::Track(position), &mut self.path);
        self.settings.last = Path::new(path);
        Some(r)
    }

    /// Opens the track at library position `position`; until the census
    /// has checked a loaded index, only if its directory records are still
    /// the ones the index was built from (`Index::open_checked`).
    pub fn open_track(&self, position: usize) -> Option<File> {
        let vol = volume()?;
        if self.checked {
            self.index.open(&mut IdxCard, vol, Item::Track(position))
        } else {
            self.index.open_checked(&mut IdxCard, vol, position)
        }
    }

    /// The index, for the interface to browse.
    pub fn index(&self) -> &Index<'static> {
        &self.index
    }

    /// A string of `item` (see `Index::text`), through the cache.
    pub fn text<'b>(&self, item: Item, which: usize, out: &'b mut [u8]) -> &'b [u8] {
        self.index.text(&mut IdxCard, item, which, out)
    }

    /// Plays the folder or the album of library position `position` from it
    /// (the interface's choice of a track): returns its place in the order.
    #[inline(never)]
    pub fn play_in(&mut self, scope: Scope, position: usize, seed: u32) -> usize {
        self.settings.scope = match scope {
            Scope::Album => ScopeKind::Album,
            _ => ScopeKind::Folder,
        };
        let place = self.index.set_scope(&mut IdxCard, scope, Some(position));
        let place = self.shuffled(place, seed);
        self.splice(place)
    }

    /// Plays the playlist `playlist`; `None` if it holds no track.
    #[inline(never)]
    pub fn play_playlist(&mut self, playlist: u32, seed: u32) -> Option<usize> {
        let path = self
            .index
            .path(&mut IdxCard, Item::Playlist(playlist), &mut self.path);
        let vol = volume()?;
        import(&mut self.index, &mut IdxCard, vol, path, true).ok()?;
        if self.index.order_len() == 0 {
            return None;
        }
        self.settings.scope = ScopeKind::Playlist;
        self.settings.playlist = Path::new(path);
        let place = self.shuffled(Some(0), seed);
        Some(self.splice(place))
    }

    /// Where the marks start in the index file, when the card keeps them.
    pub(crate) fn marks_at(&self) -> Option<u64> {
        let (at, _) = self.index.marks()?;
        (idx().store == Store::File).then_some(at)
    }

    /// Where the city's map starts in the index file, when the card keeps
    /// one.
    #[cfg(feature = "city")]
    #[inline(always)]
    pub fn map_at(&self) -> Option<u64> {
        self.index.map().filter(|_| idx().store == Store::File)
    }

    /// The number the card was formatted with.
    #[cfg(feature = "city")]
    pub fn card(&self) -> u32 {
        neo_rt::engine(|| volume().map_or(0, |v| v.serial()))
    }

    /// Says which files the card had when it was indexed.
    #[cfg(feature = "city")]
    pub fn fingerprint(&self) -> u32 {
        self.fingerprint
    }

    /// The arena past the play order: outside the engine lock.
    #[cfg(feature = "city")]
    #[inline(always)]
    pub fn spare(&mut self) -> &mut [u16] {
        self.index.with_spare().1
    }

    /// The play order is the `songs` put in [`Library::spare`], to play from
    /// its start: a shuffle without an end.
    #[cfg(feature = "city")]
    fn ordered(&mut self, songs: usize) -> usize {
        self.settings.scope = ScopeKind::Songs;
        self.settings.shuffle = true;
        self.settings.repeat = neo_playback::Repeat::All;
        self.index.set_order_next(songs);
        self.splice(0)
    }

    /// The favourites on the card, as last counted; `None` when it keeps
    /// none.
    pub fn favourites(&self) -> Option<u16> {
        self.marks_at().map(|_| self.favourites)
    }

    /// Counts the favourites and the made lists' tracks, 96 sectors, each in
    /// its own engine lock.
    #[inline(never)]
    pub fn count_favourites(&mut self) {
        if let Some(at) = self.marks_at() {
            self.favourites = marks::favourites(&mut Shy, at);
            for (list, n) in (0..).zip(&mut self.made) {
                *n = marks::made(&mut Shy, at, list, &[]).0;
            }
        }
    }

    /// The tracks of the list that fills itself opened last.
    pub fn listed(&self) -> &'static [u16] {
        // SAFETY: written only by `gather`, in the thread, whose callers hold
        // no slice of it.
        unsafe { &(&*LIST.0.get())[..self.listed] }
    }

    /// Reads `list`'s tracks into [`LIST`].
    fn gather(&mut self, card: &mut dyn Card, list: Auto) {
        let region = self.marks_at();
        // SAFETY: as in `listed`.
        let out = unsafe { &mut *LIST.0.get() };
        let (index, spare) = self.index.with_spare();
        self.listed = marks::collect(&index, card, region, list, spare, out);
    }

    /// Lists album `id`'s tracks for the browser, by disc and number: call
    /// outside the engine lock.
    #[inline(never)]
    pub fn open_album(&mut self, id: u16) {
        // SAFETY: as in `listed`.
        let out = unsafe { &mut *LIST.0.get() };
        self.listed = self.index.album_tracks(&mut Shy, id, out);
    }

    /// Lists the album the track at `position` is on: its row among the
    /// albums by name, and the track's among its own.
    #[inline(never)]
    pub fn open_album_of(&mut self, position: usize) -> Option<(u16, u16)> {
        let (id, c) = (self.index.album_of(position)?, self.catalog?);
        self.open_album(id);
        let row = (0..c.albums).find(|&row| {
            c.album(&mut Shy, By::Album, row.into())
                .is_some_and(|a| a.id == id)
        })?;
        let mut tracks = self.listed().iter();
        let at = tracks.position(|&p| position == p.into())?;
        Some((row, at as u16))
    }

    /// The index is whole, and its arena free for a play order.
    pub fn ready(&self) -> bool {
        self.ready
    }

    /// The albums, artists and genres, if the index has them.
    pub fn catalog(&self) -> Option<Catalog> {
        self.catalog
    }

    /// Lists a list that fills itself, for the browser, the sound going on:
    /// call outside the engine lock.
    #[inline(never)]
    pub fn open_list(&mut self, list: Auto) {
        if self.ready {
            self.gather(&mut Shy, list);
        }
    }

    /// Plays the list opened last, `list`, from its row `row`.
    #[inline(never)]
    pub fn play_list(&mut self, list: Auto, row: usize, seed: u32) -> usize {
        self.settings.scope = ScopeKind::Auto(list);
        self.index.set_order(self.listed());
        let place = self.shuffled(Some(row), seed);
        self.splice(place)
    }

    /// The play order is `list` as it is now: where `current` is in it. A
    /// track it no longer holds plays on in its folder.
    fn order_list(&mut self, list: Auto, current: Option<usize>) -> Option<usize> {
        self.gather(&mut Shy, list);
        self.index.set_order(self.listed());
        let order = &self.index;
        (0..order.order_len())
            .find(|&i| order.order(i) == current)
            .or_else(|| self.index.set_scope(&mut IdxCard, Scope::Folder, current))
    }

    /// Plays every song by its title from the one at `position`.
    #[inline(never)]
    pub fn play_songs(&mut self, position: usize, seed: u32) -> usize {
        self.settings.scope = ScopeKind::Songs;
        let place = self.order_songs(Some(position));
        let place = self.shuffled(place, seed);
        self.splice(place)
    }

    /// The play order is every song by its title, or in library order from
    /// an index without that: where `current` is in it.
    fn order_songs(&mut self, current: Option<usize>) -> Option<usize> {
        let songs = self
            .catalog
            .is_some_and(|c| self.index.set_songs(&mut Shy, &c));
        if !songs {
            return self.index.set_scope(&mut Shy, Scope::All, current);
        }
        let order = &self.index;
        (0..order.order_len()).find(|&i| current.is_some() && order.order(i) == current)
    }

    /// What is kept of the track at `position`: inside the engine lock.
    pub fn mark_of(&self, position: usize) -> Mark {
        let mut sector = [0u8; 512];
        self.marks_at()
            .and_then(|at| {
                let ident = self.index.ident(&mut IdxCard, position)?;
                let at = at + 512 * marks::sector_of(ident) as u64;
                IdxCard
                    .read(at, &mut sector)
                    .then(|| marks::find(&sector, ident))
            })
            .unwrap_or_default()
    }

    /// Changes the mark of the track at `position`, in its sector alone:
    /// the mark now, `None` when it cannot be kept. Call outside the engine
    /// lock.
    #[cfg(not(feature = "read-only"))]
    #[inline(never)]
    pub fn change_mark(&mut self, position: usize, change: Change) -> Option<Mark> {
        let region = self.marks_at()?;
        let ident = neo_rt::engine(|| self.index.ident(&mut IdxCard, position))?;
        let at = region + 512 * marks::sector_of(ident) as u64;
        let mut sector = [0u8; 512];
        if !Shy.read(at, &mut sector) {
            return None;
        }
        let mut mark = marks::find(&sector, ident);
        match change {
            Change::Turn if mark.favourite => {
                mark.favourite = false;
                self.favourites = self.favourites.saturating_sub(1);
            }
            Change::Turn => {
                self.count_favourites();
                if usize::from(self.favourites) >= marks::LIST {
                    return None;
                }
                mark.favourite = true;
                self.favourites += 1;
            }
            Change::Played => mark.plays = mark.plays.saturating_add(1),
        }
        let kept = marks::set(&mut sector, ident, mark) && neo_rt::engine(|| rewrite(at, &sector));
        kept.then_some(mark)
    }

    #[cfg(feature = "read-only")]
    #[inline(never)]
    pub fn change_mark(&mut self, _: usize, _: Change) -> Option<Mark> {
        None
    }

    /// Queues the album listed, at the queue's head when `next`: its tracks
    /// by themselves, since another list may be on show once the player
    /// settles. False when the queue has no room for them all.
    pub fn queue_listed(&mut self, next: bool) -> bool {
        let waiting = self.edits.iter().flatten();
        let puts = waiting.filter(|e| matches!(e, Edit::Put { .. })).count();
        let room = QUEUE.saturating_sub(self.settings.queue.len() + puts);
        let n = self.listed.min(room);
        for i in 0..n {
            // The next one goes in last.
            let i = if next { n - 1 - i } else { i };
            let position = self.listed()[i];
            self.edit_queue(Edit::Put { position, next });
        }
        n == self.listed
    }

    /// Whether made list `list` has the track at library position `track`,
    /// or with `None` every track of the album listed last. With `turn` it
    /// first takes them in, or gives them up if it had them all. `None`
    /// when the card cannot keep them or the list has no room for them all.
    #[inline(never)]
    pub fn made_list(&mut self, list: u8, track: Option<usize>, turn: bool) -> Option<bool> {
        if list == FAVOURITES {
            return self.favourites_have(track, turn);
        }
        let region = self.marks_at()?;
        let one = [track.unwrap_or(0) as u16];
        let tracks = if track.is_some() {
            &one[..]
        } else {
            self.listed()
        };
        let idents = |tracks: &[u16], out: &mut [u32; KEEP]| {
            for (p, ident) in tracks.iter().zip(out) {
                *ident = neo_rt::engine(|| self.index.ident(&mut IdxCard, usize::from(*p)))?;
            }
            Some(tracks.len())
        };
        let mut ids = [0; KEEP];
        let mut found = 0;
        for some in tracks.chunks(KEEP) {
            let n = idents(some, &mut ids)?;
            found += marks::made(&mut Shy, region, list, &ids[..n]).1;
        }
        let all = !tracks.is_empty() && found == tracks.len();
        #[cfg(not(feature = "read-only"))]
        if turn {
            let held = usize::from(marks::made(&mut Shy, region, list, &[]).0);
            if !all && held + tracks.len() - found > marks::PARTS * marks::SONGS {
                return None;
            }
            let mut write = |at: u64, b: &[u8; 512]| neo_rt::engine(|| rewrite(at, b));
            let mut kept = true;
            for some in tracks.chunks(KEEP) {
                let n = idents(some, &mut ids)?;
                kept &= marks::change(&mut Shy, &mut write, region, list, &mut ids[..n], !all);
            }
            let n = marks::made(&mut Shy, region, list, &[]).0;
            self.made[usize::from(list)] = n;
            self.let_go(list);
            return kept.then_some(!all);
        }
        #[cfg(feature = "read-only")]
        if turn {
            return None;
        }
        Some(all)
    }

    /// [`Library::made_list`] for the favourites, which are marks.
    fn favourites_have(&mut self, track: Option<usize>, turn: bool) -> Option<bool> {
        self.marks_at()?;
        let n = if track.is_some() { 1 } else { self.listed };
        let mut found = 0;
        // Counts them, then with `turn` changes those that differ.
        for change in [false, true] {
            if change && !turn {
                break;
            }
            let all = found == n;
            for i in 0..n {
                let p = track.unwrap_or_else(|| usize::from(self.listed()[i]));
                let is = neo_rt::engine(|| self.mark_of(p).favourite);
                if !change {
                    found += usize::from(is);
                } else if is == all {
                    self.change_mark(p, Change::Turn)?;
                }
            }
            if change {
                return Some(!all);
            }
        }
        Some(n > 0 && found == n)
    }

    /// An empty made list is gone, and the next one made takes its number:
    /// it is not what plays now.
    #[cfg(not(feature = "read-only"))]
    fn let_go(&mut self, list: u8) {
        if self.made[usize::from(list)] == 0
            && matches!(self.settings.scope, ScopeKind::Auto(Auto::Made(own)) if own == list)
        {
            self.settings.scope = ScopeKind::All;
            crate::settings_changed();
        }
    }

    /// Takes every track out of made list `list`: it is gone.
    #[inline(never)]
    pub fn clear_list(&mut self, list: u8) {
        #[cfg(not(feature = "read-only"))]
        if let Some(region) = self.marks_at() {
            let mut write = |at: u64, b: &[u8; 512]| neo_rt::engine(|| rewrite(at, b));
            marks::clear(&mut write, region, list);
            self.made[usize::from(list)] = marks::made(&mut Shy, region, list, &[]).0;
            self.let_go(list);
        }
        #[cfg(feature = "read-only")]
        let _ = list;
    }

    /// What playlist `playlist` resolves to, leaving the order alone.
    #[inline(never)]
    pub fn playlist_stats(&mut self, playlist: u32) -> neo_playlist::Stats {
        let path = self
            .index
            .path(&mut IdxCard, Item::Playlist(playlist), &mut self.path);
        match volume() {
            Some(vol) => {
                import(&mut self.index, &mut IdxCard, vol, path, false).unwrap_or_default()
            }
            None => neo_playlist::Stats::default(),
        }
    }

    /// Shuffles the order or restores it (as the settings now say),
    /// keeping library position `position`: its new place.
    #[inline(never)]
    pub fn reorder(&mut self, position: usize, seed: u32) -> usize {
        let card = &mut IdxCard;
        let place = match self.settings.scope {
            ScopeKind::Playlist => {
                let path = self.settings.playlist;
                if let Some(vol) = volume() {
                    let _ = import(&mut self.index, card, vol, path.as_str(), true);
                }
                (0..self.index.order_len()).find(|&i| self.index.order(i) == Some(position))
            }
            ScopeKind::Folder => self.index.set_scope(card, Scope::Folder, Some(position)),
            ScopeKind::Album => self.index.set_scope(card, Scope::Album, Some(position)),
            ScopeKind::Auto(list) => self.order_list(list, Some(position)),
            ScopeKind::Songs => self.order_songs(Some(position)),
            ScopeKind::All => self.index.set_scope(card, Scope::All, Some(position)),
        };
        let place = self.shuffled(place, seed);
        self.splice(place)
    }

    /// Shuffles with `seed`, the track at `place` first, and keeps both in
    /// the settings so the order comes back at power-on.
    fn shuffled(&mut self, place: Option<usize>, seed: u32) -> usize {
        if !self.settings.shuffle {
            return place.unwrap_or(0);
        }
        let first = place.and_then(|p| self.index.order(p));
        let path = match first {
            Some(n) => self
                .index
                .path(&mut IdxCard, Item::Track(n), &mut self.path),
            None => "",
        };
        self.settings.order_first = Path::new(path);
        self.settings.order_seed = seed;
        self.index.shuffle(seed, place);
        0
    }

    /// The file at library position `position`, where its cover picture
    /// is and where its tags' lyrics are, read from its tags again (the
    /// index keeps neither).
    #[inline(never)]
    pub fn media_of(&mut self, position: usize) -> Option<Media> {
        let file = self.open_track(position)?;
        let vol = volume()?;
        let mut source = library::VolumeFile { volume: vol, file };
        library::clear(self.tags);
        if !library::read_tags(&mut source, self.tags) {
            return None;
        }
        Some(Media {
            file: source.file,
            cover: self.tags.cover.take().map(|c| c.location),
            lyrics: self.tags.lyrics.take(),
        })
    }

    /// Whose cover the track at `position` has, for the cover cache: its
    /// entry's location and the key of its directory records, which any
    /// change of the file changes. `None` for a track with no entry (the
    /// resumed one) or when the index file has no cache region.
    pub fn cover_identity(&self, position: usize) -> Option<Identity> {
        if idx().store != Store::File || self.index.cache().is_none() {
            return None;
        }
        self.identity(position)
    }

    /// Whose cover is album `id`'s, and that track: the album's first in
    /// the library's order.
    pub fn album_cover(&self, id: u16) -> Option<(usize, Identity)> {
        let first = (0..self.index.tracks()).find(|&p| self.index.album_of(p) == Some(id))?;
        Some((first, self.identity(first)?))
    }

    /// The small covers' region: where it is and its slots. None with an
    /// index in RAM.
    fn tiles(&self) -> Option<(u64, usize)> {
        let (at, len) = self.index.tiles()?;
        (idx().store == Store::File).then_some((at, len as usize / thumb::SLOT))
    }

    /// Slot `way` of the ones the shelf's cover of `id` may be in.
    #[cfg(feature = "shelf")]
    pub fn sleeve_slot(&self, id: &Identity, way: usize) -> Option<u16> {
        let (_, slots) = self.tiles()?;
        Some(thumb::place(id, slots, way) as u16)
    }

    /// Reads a slot's sectors from `i` on.
    #[cfg(feature = "shelf")]
    pub fn sleeve_read(&self, slot: u16, i: usize, buf: &mut [u8]) -> bool {
        self.tiles().is_some_and(|(at, _)| {
            IdxCard.read(at + (usize::from(slot) * thumb::SLOT + 512 * i) as u64, buf)
        })
    }

    /// Writes sector `i` of a slot in place, as [`Library::cover_write`]
    /// does.
    #[cfg(all(feature = "shelf", not(feature = "read-only")))]
    pub fn sleeve_write(&self, slot: u16, i: usize, block: &[u8; 512]) -> bool {
        self.tiles().is_some_and(|(at, _)| {
            rewrite(
                at + (usize::from(slot) * thumb::SLOT + 512 * i) as u64,
                block,
            )
        })
    }

    /// Reads slot `way` of the ones the small cover of `id` may be in.
    #[cfg(not(feature = "shelf"))]
    pub fn tile_read(&self, id: &Identity, way: usize, slot: &mut [u8; thumb::SLOT]) -> bool {
        self.tiles().is_some_and(|(at, slots)| {
            let place = thumb::place(id, slots, way) * thumb::SLOT;
            IdxCard.read(at + place as u64, slot)
        })
    }

    /// Writes sector `i` of that slot in place, as [`Library::cover_write`]
    /// does.
    #[cfg(not(any(feature = "read-only", feature = "shelf")))]
    pub fn tile_write(&self, id: &Identity, way: usize, i: usize, block: &[u8; 512]) -> bool {
        self.tiles().is_some_and(|(at, slots)| {
            let place = thumb::place(id, slots, way) * thumb::SLOT + 512 * i;
            rewrite(at + place as u64, block)
        })
    }

    fn identity(&self, position: usize) -> Option<Identity> {
        let e = self.index.entry(&mut IdxCard, position)?;
        Some(Identity([
            e.location[0],
            e.location[1],
            e.location[2],
            e.key,
        ]))
    }

    /// Slots of the cover cache's region.
    #[inline(always)]
    pub fn cover_slots(&self) -> usize {
        self.index
            .cache()
            .map_or(0, |(_, len)| len as usize / cache::SLOT)
    }

    /// Sectors of the cover cache's region from `sector`: `buf`'s length,
    /// a multiple of 512, in one read when the file's clusters follow each
    /// other.
    pub fn cover_read(&mut self, sector: usize, buf: &mut [u8]) -> bool {
        let Some((at, len)) = self.index.cache() else {
            return false;
        };
        let from = sector as u64 * 512;
        buf.len().is_multiple_of(512)
            && from + buf.len() as u64 <= len
            && IdxCard.read(at + from, buf)
    }

    /// Writes one sector of the cover cache's region in place: no FAT or
    /// directory sector changes, so the volume is as sound after it as
    /// before, and a cut leaves the sector old or new.
    #[cfg(not(feature = "read-only"))]
    pub fn cover_write(&mut self, sector: usize, block: &[u8; 512]) -> bool {
        let from = sector as u64 * 512;
        match self.index.cache() {
            Some((at, len)) if from + 512 <= len => rewrite(at + from, block),
            _ => false,
        }
    }

    /// The size of the file at library position `position`.
    pub fn file_size(&self, position: usize) -> u64 {
        self.index.entry(&mut IdxCard, position).map_or(0, |e| {
            u64::from(e.location[1]) | u64::from(e.location[2] & 0xFF) << 32
        })
    }

    /// Writes `/NEOCE.CFG` when the settings changed: in place when the
    /// file is large enough, else as a new 4 KiB file. A half-written
    /// index file blocks the second way until it is done (one new file
    /// at a time), so it is tried again later.
    #[cfg(not(feature = "read-only"))]
    #[inline(never)]
    pub fn save(&mut self) -> bool {
        self.render();
        loop {
            match self.save_step() {
                Some(true) => return true,
                Some(false) => {}
                None => return false,
            }
        }
    }

    /// Writes the first block of `/NEOCE.CFG` that differs from the
    /// settings, so a caller can take the engine lock a block at a time:
    /// Some(true) once the card holds them, None on a failure.
    #[cfg(not(feature = "read-only"))]
    pub fn save_step(&mut self) -> Option<bool> {
        let (text, len) = self.settings_text()?;
        let vol = volume()?;
        match open_root(SETTINGS) {
            Some(mut file) if file.size() >= len as u64 => {
                let end = (file.size() as usize).min(MAX_BYTES).div_ceil(512);
                let Some(i) = (0..end).find(|&i| block_hash(text, i) != self.on_card[i]) else {
                    return Some(true);
                };
                let block: &[u8; 512] = text[i * 512..i * 512 + 512].try_into().ok()?;
                file.seek((i * 512) as u64);
                vol.rewrite(&mut file, block).ok()?;
                self.on_card[i] = block_hash(text, i);
                Some(false)
            }
            _ if self.staged.file.is_none() => {
                vol.create(b"NEOCE   CFG")
                    .and_then(|mut file| {
                        vol.write_at(&mut file, 0, &text[..])?;
                        vol.commit(file, MAX_BYTES as u64)
                    })
                    .ok()?;
                for (i, hash) in self.on_card.iter_mut().enumerate() {
                    *hash = block_hash(text, i);
                }
                Some(true)
            }
            _ => None,
        }
    }

    /// Writes the settings' text, then newlines to MAX_BYTES (the reader
    /// looks at that much at most), into the save's buffer: in the save
    /// overlay, so on the thread and outside the engine lock, once a save.
    #[cfg_attr(feature = "read-only", allow(dead_code))]
    pub fn render(&mut self) {
        let settings = &self.settings;
        self.rendered = SAVE.call(|t| (t.write)(settings, cfg_text())).flatten();
    }

    /// The text [`Library::render`] made, and its length.
    #[cfg_attr(feature = "read-only", allow(dead_code))]
    fn settings_text(&self) -> Option<(&'static mut [u8; MAX_BYTES], usize)> {
        Some((cfg_text(), self.rendered?))
    }

    #[cfg(feature = "read-only")]
    pub fn save(&mut self) -> bool {
        false
    }

    #[cfg(feature = "read-only")]
    pub fn save_step(&mut self) -> Option<bool> {
        None
    }

    /// Before the power goes: a half-written index file gives its
    /// clusters back, then the settings are written.
    pub fn power_off(&mut self) {
        self.abandon();
        self.save();
    }

    /// Before a computer takes the card over USB: as at power off, then
    /// the card is closed and forgotten as if it came out. Card detect
    /// keeps its state; [`Library::follow_card`] opens the card again.
    /// Call inside the engine lock with the player stopped.
    pub fn eject(&mut self) {
        self.power_off();
        self.remove();
    }

    /// The index's RAM as bytes, for a USB session's transfers, which
    /// run with the card ejected and no index.
    pub fn lend_arena(&mut self) -> &mut [u8] {
        let words = self.index.lend();
        // SAFETY: u8 has no alignment, and the bytes are the words'.
        unsafe { core::slice::from_raw_parts_mut(words.as_mut_ptr().cast(), words.len() * 2) }
    }
}

/// One of the image's files in the card's root, open.
#[inline(never)]
fn open_root(path: &str) -> Option<File> {
    let vol = volume()?;
    let entry = vol.stat(path).ok()?;
    vol.open_file(&entry).ok()
}

/// Reads `/NEOCE.CFG` into `into` and the hash of each of its blocks
/// into `on_card`; false, leaving both as they were, without one.
fn read_settings(into: &mut Settings, on_card: &mut [u32; CFG_BLOCKS]) -> bool {
    let Some(mut file) = open_root(SETTINGS) else {
        return false;
    };
    let Some(vol) = volume() else {
        return false;
    };
    let text = cfg_text();
    let Ok(n) = vol.read(&mut file, text) else {
        return false;
    };
    for (i, hash) in on_card.iter_mut().enumerate().take(n / 512) {
        *hash = block_hash(text, i);
    }
    parse_settings(into, &text[..n]);
    true
}

/// [`Settings::read`], which runs once a mount.
fn parse_settings(into: &mut Settings, text: &[u8]) {
    Settings::read(into, text);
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
        Full => 6,
        Unsupported => 7,
    }
}
