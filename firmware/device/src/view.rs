//! The interface on the panel: `neo-ui`'s screens over the player, the
//! card's library and the settings.
//!
//! The keys, the ladder and the wheel reach [`neo_ui::Ui`] as raw events,
//! with the millisecond the keys' handler saw them (`crate::input`); the
//! [`Command`]s it answers are applied to the player and the library here, inside the
//! engine lock, unless the keys' handler applied them already. The screens
//! read a [`Snap`] of the player taken inside the lock, and the library
//! directly (`crate::library::get`), so a frame renders with the engine
//! running. Every [`FRAME_MS`], and at once
//! after an input, the screen is described again from the app state and
//! only what changed since the last frame ([`Retained`]) is rendered, a
//! strip of each rectangle at a time into HIGH_RAM, with DMA sending one
//! strip to the panel's window while the next renders (`flush`). The fonts
//! and icons come from the package (`crate::assets`).
//!
//! The jump by letter reads a row's name only for the rows its binary
//! search looks at (`Initials for Browser`), each read inside the engine
//! lock; the window holds the visible rows only. The queue view's rows
//! come through the same window, read from the queued positions.
//!
//! The playing track's lyrics come the same way: found and parsed once
//! per track, their visible lines read outside the frames
//! (`crate::lyrics`).

use core::cell::UnsafeCell;
use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicU32, Ordering};

use neo_cover::cache::{self, Identity};
use neo_hal::backlight;
use neo_hal::dac::Filter;
use neo_hal::panel::Panel;
use neo_link::Codec;
use neo_playback::catalog::{self, By};
use neo_playback::dsp::Cross;
use neo_playback::library::{Index, Item, Scope};
use neo_playback::marks::{Auto, Heard};
use neo_playback::{Queue, Repeat, Transport};
use neo_tags::Location;
use neo_ui::gfx::{Damage, Framebuffer, Rect};
use neo_ui::input::{Button, Raw};
use neo_ui::scene::{Retained, Scene, render};
use neo_ui::screens::EqPart;
use neo_ui::state::Cover;
use neo_ui::state::{
    AppState, BtAutoOff, BtLink, BtView, Command, Crossfeed, DacFilter, Entry, EntryKind, Folder,
    Grid, Ground, Initial, Initials, NowPlaying, PlayMode, Playlist, PlaylistStats, PowerValues,
    Rows, SelfCheck, Settings, Tag,
};
use neo_ui::text::{Fonts, GlyphSource};
use neo_ui::ui::{FAVOURITES, LISTS};
use neo_ui::{Assets, Ui};

use crate::assets::FontB;
use crate::board::Board;
use crate::library::{Change, Edit};
use crate::{Play, Snap, bt, eq, input, library, lyrics};
use neo_bt::{Bt, Link, event};
use neo_eq::presets::Name;
use neo_playback::settings::BtDevice;

#[cfg(feature = "city")]
#[path = "city.rs"]
mod city;
#[cfg_attr(not(feature = "shelf"), path = "grid.rs")]
#[cfg_attr(feature = "shelf", path = "shelf.rs")]
mod grid;

// Nothing tells the frames from the panel's scan: stock never enables the
// ST7789V's tearing signal and wires no pin for it.
pub use neo_ui::ui::FRAME_MS;
/// The spectrum's bars move this often, and a cover's decode has until this
/// long after a frame, however soon the next may come: a frame can take
/// longer than the 8 ms of `panel-119hz`.
const STEP_MS: u32 = 16;
/// The browse window: the rows a list shows, and one either side.
const WINDOW: usize = 9;
const SUBFOLDERS: usize = 256;
const PLAYLISTS: usize = 32;

struct HighRam<T>(UnsafeCell<MaybeUninit<T>>);

// SAFETY: one thread, no interrupt handlers (crate::board); only `flush`
// borrows it, for one call.
unsafe impl<T> Sync for HighRam<T> {}

/// Words of WORK: 19,424 bytes, two strips of 20 rows when no cover
/// decodes.
const WORK_WORDS: usize = 4856;
const _: () = assert!(WORK_WORDS >= neo_cover::WORK && (WORK_WORDS - neo_cover::WORK) >= 2 * 240);

/// The cover decoder's work words (`neo_cover::Decoder::work_used` of
/// them while a cover decodes, kept between slices) and the two strips
/// the frames render into from the rest (`flush`).
#[unsafe(link_section = ".high_ram")]
static WORK: HighRam<[u32; WORK_WORDS]> = HighRam(UnsafeCell::new(MaybeUninit::uninit()));

/// The cover decode in progress, in `.bss`: zero bytes are an idle
/// decoder. Thread only.
static DECODER: HighRam<neo_cover::Decoder> = HighRam(UnsafeCell::new(MaybeUninit::zeroed()));

/// The playing track's cover, decoded to a box a little over the player's. A
/// progressive file keeps its coefficients here while it decodes.
const COVER_SIDE: u16 = 190;
#[unsafe(link_section = ".high_ram")]
static COVER: HighRam<[u16; COVER_SIDE as usize * COVER_SIDE as usize]> =
    HighRam(UnsafeCell::new(MaybeUninit::uninit()));

/// Covers whose decode started, whose decode finished, that came from the
/// cache, and that went into it, since boot (for the tests).
pub static COVERS: [AtomicU32; 4] = [
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
];

/// A cover is stored in the cache only if its decode took this long: a
/// small one decodes about as fast as the card gives it back, and is not
/// worth the 62 KB of card writes.
#[cfg(not(feature = "read-only"))]
const STORE_MIN_MS: u32 = 50;
/// Sectors of a cached cover read per engine lock: 4 KiB, one multiple-block
/// read.
const LOAD_SECTORS: usize = 8;

/// The longest a cover's slices may make a pass of the main loop, from
/// its start.
const PASS_MS: u32 = 5;
/// While the library comes up its slices may take the pass: the cover
/// gets this much of each anyway.
const SHARE_MS: u32 = 3;
/// Rows of the normal box fitted between checks of the clock.
const FIT_ROWS: u16 = 8;

type Step = fn(
    &mut neo_cover::Decoder,
    &mut Picture,
    &mut [u32],
    &mut [u16],
) -> Result<Option<(u16, u16)>, neo_cover::Error>;

struct CoverTable {
    step: Step,
    /// The cover cache (`neo_cover::cache`), which runs only after a track
    /// change too: the lookup of a track's cover, a slice of reading one
    /// back, and a step of writing one.
    find: fn(&Identity) -> Option<(u16, cache::Entry)>,
    load: fn(&mut View, u32),
    #[cfg(not(feature = "read-only"))]
    store: fn(&mut View),
    /// Makes a row of blocks of an album grid's small cover.
    tile: grid::Encode,
}

crate::overlay! {
    /// The cover decoder, a slice at a time: about 6 KB that runs only
    /// after a track change, and the cover cache.
    static DECODE: CoverTable = "cover", CoverTable {
        step: neo_cover::Decoder::step::<Picture>,
        find: cached,
        load: View::load_cached,
        #[cfg(not(feature = "read-only"))]
        store: View::store_step,
        tile: grid::ENCODE,
    };
}

/// The "browse" overlay's entry points.
struct BrowseTable {
    /// The lists' inputs and the jump by letter ([`Ui::lists_input`]).
    input: neo_ui::ui::ListsPart,
    /// The library's lists, Settings, the queue and Track info under their
    /// header (`View::frame`).
    screens: EqPart,
    /// [`Browser::follow`].
    follow: fn(&mut Browser, Command) -> Option<u16>,
    /// Looks for the shelf's next cover ([`View::album_find`]).
    #[cfg(feature = "shelf")]
    find: fn(&mut View, u16),
    /// Says what is in a room of the city: the names are Settings' ones.
    #[cfg(feature = "city")]
    room: city::Tell,
}

crate::overlay! {
    /// The screens that browse the library and Settings: code that runs
    /// only while one of them shows.
    static BROWSE: BrowseTable = "browse", BrowseTable {
        input: Ui::lists_input,
        screens: neo_ui::screens::browse_screens,
        follow: Browser::follow,
        #[cfg(feature = "shelf")]
        find: View::album_find,
        #[cfg(feature = "city")]
        room: city::tell,
    };
}

/// The "player" overlay's entry point.
struct PlayerTable {
    /// [`neo_ui::screens::player_screen`].
    screen: EqPart,
}

crate::overlay! {
    /// Now playing: the cover, the lyrics, the times and the bars.
    static PLAYER: PlayerTable = "player", PlayerTable {
        screen: neo_ui::screens::player_screen,
    };
}

/// Until [`View::start_lists`]: the boot overlay builds the view, and may
/// not name what loads an overlay.
fn no_lists(_: &mut Ui, _: neo_ui::input::Input, _: u32, _: &AppState) -> Option<Command> {
    None
}

/// [`Ui::lists_input`] in the "browse" overlay; no command if it did not
/// load.
fn lists_input(
    ui: &mut Ui,
    input: neo_ui::input::Input,
    now: u32,
    state: &AppState,
) -> Option<Command> {
    BROWSE.call(|t| (t.input)(ui, input, now, state)).flatten()
}

/// A cover on its way to the screen, which shows the no-art tile meanwhile.
enum Job {
    Decoding(Picture),
    /// Read back from the cover cache, a few sectors a slice. A slot that
    /// fails its checksum falls back to the decode.
    Loading(Load),
    /// An album's cover decoded for the grid, `row` rows of its blocks made.
    Tiling {
        width: u16,
        height: u16,
        row: usize,
    },
    /// Decoded, `row` rows of it fitted to the normal box.
    Fitting {
        width: u16,
        height: u16,
        top: Option<[u8; 3]>,
        row: u16,
    },
}

/// A cached cover being read into COVER.
struct Load {
    /// The track's cover picture, for the decode a bad slot falls back to.
    host: Picture,
    entry: cache::Entry,
    slot: u16,
    /// Sectors read, and the CRC-32 of the pixels so far.
    done: u16,
    crc: u32,
}

/// A decoded cover on its way into the cache, a sector a pass: the
/// slot's pixels first, its head last.
#[cfg(not(feature = "read-only"))]
struct Store {
    id: Identity,
    /// The cover's `Cover::serial`: the store ends when the cover changes.
    serial: u32,
    w: u16,
    h: u16,
    fitted: bool,
    frame: Option<[u8; 3]>,
    /// The slot, once the heads of the set said which, and the pixel
    /// sectors written with their CRC-32.
    slot: Option<u16>,
    done: u16,
    crc: u32,
}

/// The frame's nodes: 5.8 KB, too much for the stack beside the player's
/// deepest paths. Filled and emptied within one `View::frame`.
static SCENE: HighRam<Scene<'static>> = HighRam(UnsafeCell::new(MaybeUninit::uninit()));

/// What the browser shows: a folder of the card, the play order after a
/// playlist was chosen, a list that fills itself, every song, or what the
/// tags name.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    Folder(u32),
    Queue {
        playlist: u32,
        depth: u8,
    },
    List(Auto),
    /// Every song by its title.
    Songs,
    /// The artists, albums or genres; once `group` is open, that artist's
    /// or genre's albums; once `album` is, its tracks: rows of the
    /// catalog's tables.
    Tags {
        by: By,
        group: Option<u16>,
        album: Option<u16>,
    },
}

/// `list` as the interface names it.
fn shown(list: Auto) -> neo_ui::state::Auto {
    match list {
        Auto::Favourites => neo_ui::state::Auto::Favourites,
        Auto::Recent => neo_ui::state::Auto::Recent,
        Auto::Most => neo_ui::state::Auto::Most,
        Auto::Made(n) => neo_ui::state::Auto::Made(n),
    }
}

fn tag_of(by: By) -> Tag {
    match by {
        By::Artist => Tag::Artist,
        By::Album => Tag::Album,
        By::Genre => Tag::Genre,
    }
}

/// The string of an album's texts that is its artist, name or genre.
fn string_of(by: By) -> usize {
    match by {
        By::Artist => catalog::ARTIST,
        By::Album => catalog::NAMES,
        By::Genre => catalog::GENRE,
    }
}

struct Browser {
    place: Place,
    depth: u8,
    subfolders: [u32; SUBFOLDERS],
    folders: usize,
    playlists: [u32; PLAYLISTS],
    /// Each playlist's place among the folder's tracks.
    before: [u32; PLAYLISTS],
    lists: usize,
    tracks: core::ops::Range<usize>,
}

impl Browser {
    fn new() -> Self {
        Self {
            place: Place::Folder(0),
            depth: 0,
            subfolders: [0; SUBFOLDERS],
            folders: 0,
            playlists: [0; PLAYLISTS],
            before: [0; PLAYLISTS],
            lists: 0,
            tracks: 0..0,
        }
    }

    /// Lists `folder` at `depth`.
    fn enter(&mut self, index: &Index, folder: u32, depth: u8) {
        self.place = Place::Folder(folder);
        self.depth = depth;
        self.folders = index.subfolders(folder, &mut self.subfolders).len();
        self.lists = index.playlists_in(folder, &mut self.playlists).len();
        self.tracks = index.tracks_in(folder);
        for k in 0..self.lists {
            self.before[k] = index.playlist_place(self.playlists[k]) as u32;
        }
    }

    fn root(&mut self, index: &Index) {
        match index.root() {
            Some(root) => self.enter(index, root, 0),
            None => {
                self.place = Place::Folder(0);
                (self.depth, self.folders, self.lists, self.tracks) = (0, 0, 0, 0..0);
            }
        }
    }

    fn len(&self, index: &Index) -> usize {
        match self.place {
            Place::Folder(_) => self.folders + self.lists + self.tracks.len(),
            Place::Queue { .. } => index.order_len(),
            Place::List(_) | Place::Tags { album: Some(_), .. } => library::get().listed().len(),
            Place::Songs => library::get().catalog().map_or(0, |c| c.songs.into()),
            Place::Tags { by, group, .. } => match library::get().catalog() {
                Some(_) if group.is_some() => self.tracks.len(),
                Some(c) if by == By::Album => c.albums.into(),
                Some(c) => c.groups(by),
                None => 0,
            },
        }
    }

    /// Opens the artist, the genre or the album of row `row`, or with
    /// `None` the list `by` itself. An album's tracks are read after:
    /// its id. Inside the engine lock.
    fn tags(&mut self, by: By, row: Option<usize>) -> Option<u16> {
        let (group, album) = match (self.place, row) {
            (Place::Tags { group: None, .. }, Some(row)) if by != By::Album => {
                let c = library::get().catalog()?;
                let g = c.group(&mut library::IdxCard, by, row)?;
                let first = usize::from(g.first);
                self.tracks = first..first + usize::from(g.count);
                (Some(row as u16), None)
            }
            (Place::Tags { group, .. }, Some(row)) => (group, Some(row as u16)),
            _ => (None, None),
        };
        self.place = Place::Tags { by, group, album };
        self.depth = u8::from(group.is_some()) + u8::from(album.is_some());
        self.album_id()
    }

    /// Follows `cmd` through what the tags name, in the "browse" overlay:
    /// the id of the album it opened, whose tracks are still to be read.
    fn follow(&mut self, cmd: Command) -> Option<u16> {
        match (cmd, self.place) {
            (Command::OpenTags(tag), _) => {
                let by = match tag {
                    Tag::Artist => By::Artist,
                    Tag::Album => By::Album,
                    Tag::Genre => By::Genre,
                    Tag::Song => {
                        (self.place, self.depth) = (Place::Songs, 0);
                        return None;
                    }
                };
                neo_rt::engine(|| self.tags(by, None))
            }
            (Command::OpenEntry(i), Place::Tags { by, .. }) => {
                neo_rt::engine(|| self.tags(by, Some(i)))
            }
            (_, Place::Tags { by, group, album }) => {
                self.place = Place::Tags {
                    by,
                    group: group.filter(|_| album.is_some()),
                    album: None,
                };
                self.depth = self.depth.saturating_sub(1);
                None
            }
            _ => None,
        }
    }

    /// It lists albums, which show as a grid of their covers.
    fn albums(&self) -> bool {
        matches!(self.place, Place::Tags { by, group, album: None }
            if by == By::Album || group.is_some())
    }

    /// The first row the window holds with row `top` first on screen: the
    /// one before it, except in the grid, which shows as many as fit.
    fn window(&self, top: u16) -> usize {
        usize::from(top).saturating_sub(usize::from(!self.albums()))
    }

    /// The id of the album open.
    fn album_id(&self) -> Option<u16> {
        let Place::Tags { album, .. } = self.place else {
            return None;
        };
        Some(self.album_row(album?.into())?.id)
    }

    /// The album of row `row` of the albums listed.
    fn album_row(&self, row: usize) -> Option<catalog::Album> {
        let Place::Tags { by, group, .. } = self.place else {
            return None;
        };
        let row = match group {
            Some(_) => self.tracks.clone().nth(row)?,
            None => row,
        };
        library::get()
            .catalog()?
            .album(&mut library::IdxCard, by, row)
    }

    /// The strings row `row`'s name and smaller line are, of an album's
    /// texts; `None` for a row that is not the tags'.
    fn strings(&self) -> Option<[Option<By>; 2]> {
        match self.place {
            Place::Tags { album: Some(_), .. } => None,
            Place::Tags {
                by, group: None, ..
            } if by != By::Album => Some([Some(by), None]),
            // An artist's albums do not each repeat the artist.
            Place::Tags { by: By::Artist, .. } => Some([Some(By::Album), None]),
            Place::Tags { .. } => Some([Some(By::Album), Some(By::Artist)]),
            _ => None,
        }
    }

    /// Entry `i`: a folder, a playlist, a track's library position, or an
    /// album's texts for what the tags name. Those are read from the card:
    /// inside the engine lock.
    fn entry(&self, index: &Index, i: usize) -> Option<(EntryKind, Item)> {
        if let Place::Queue { .. } = self.place {
            return Some((EntryKind::Track, Item::Track(index.order(i)?)));
        }
        if let Place::Songs = self.place {
            let song = library::get().catalog()?.song(&mut library::IdxCard, i)?;
            return Some((EntryKind::Track, Item::Track(song)));
        }
        if let Place::Tags {
            by,
            group,
            album: None,
        } = self.place
        {
            if by == By::Album || group.is_some() {
                return Some((EntryKind::Album, Item::Album(self.album_row(i)?.text)));
            }
            let c = library::get().catalog()?;
            let g = c.group(&mut library::IdxCard, by, i)?;
            return Some((EntryKind::Folder, Item::Album(g.text)));
        }
        if let Place::List(_) | Place::Tags { .. } = self.place {
            let position = usize::from(*library::get().listed().get(i)?);
            return Some((EntryKind::Track, Item::Track(position)));
        }
        if i < self.folders {
            return Some((EntryKind::Folder, Item::Folder(self.subfolders[i])));
        }
        let j = i - self.folders;
        let mut lists_before = 0;
        for k in 0..self.lists {
            let at = self.before[k] as usize + k;
            if at == j {
                return Some((EntryKind::Playlist, Item::Playlist(self.playlists[k])));
            }
            if at < j {
                lists_before += 1;
            }
        }
        let position = self.tracks.start + j - lists_before;
        (position < self.tracks.end).then_some((EntryKind::Track, Item::Track(position)))
    }

    /// The list's title: "Music" at the root, else the folder's or the
    /// playlist's name (without its extension), as the window read it.
    fn title<'a>(&self, window: &'a Window) -> &'a str {
        match self.place {
            Place::Folder(f) if self.depth == 0 => {
                if f == 0 {
                    "Folders"
                } else {
                    ""
                }
            }
            Place::List(list) => shown(list).name(),
            Place::Songs => Tag::Song.name(),
            Place::Tags {
                by, album: None, ..
            } if self.depth == 0 => tag_of(by).name(),
            _ => utf8(window.title.get(0)),
        }
    }

    /// Its tracks are by several artists, whom its rows name.
    fn mixed(&self) -> bool {
        matches!(
            self.place,
            Place::Queue { .. } | Place::List(_) | Place::Songs
        )
    }

    /// What names the list: its folder or playlist, or the album whose
    /// texts say so and which of them. Inside the engine lock.
    fn named(&self) -> Option<(Item, By)> {
        let item = match self.place {
            Place::Folder(f) => Item::Folder(f),
            Place::Queue { playlist, .. } => Item::Playlist(playlist),
            Place::List(_) | Place::Songs => return None,
            Place::Tags { album: Some(a), .. } => {
                return Some((Item::Album(self.album_row(a.into())?.text), By::Album));
            }
            Place::Tags { by, group, .. } => {
                let c = library::get().catalog()?;
                let g = c.group(&mut library::IdxCard, by, group?.into())?;
                return Some((Item::Album(g.text), by));
            }
        };
        (self.depth > 0 || matches!(item, Item::Playlist(_))).then_some((item, By::Album))
    }
}

/// UTF-8 bytes of a name the jump by letter reads: past any spaces,
/// article and digit run before its initial, in most names.
const INITIAL_BYTES: usize = 48;

impl Initials for Browser {
    /// Row `row`'s initial, from the name the list is sorted by (a song's
    /// title, else the file name), read from the index file in the lock.
    fn initial(&self, row: usize) -> Initial {
        neo_rt::engine(|| {
            let library = library::get();
            let mut name = [0u8; INITIAL_BYTES];
            let which = match self.strings() {
                Some([Some(by), _]) => string_of(by),
                _ => usize::from(self.place == Place::Songs),
            };
            let Some((_, item)) = self.entry(library.index(), row) else {
                return Initial::default();
            };
            let mut n = library.text(item, which, &mut name).len();
            if n == 0 && matches!(item, Item::Album(_)) {
                return Initial::LAST;
            }
            if n == 0 && which > 0 {
                n = library.text(item, 0, &mut name).len();
            }
            Initial::of_utf8(utf8(&name[..n]))
        })
    }
}

/// Text cut to fit the window: whole names of 255 single-byte
/// characters, and every interface field.
const CUT: usize = 255;

/// The wheel at rest this long has the made list looked at for what is
/// selected.
const REST_MS: u32 = 120;

/// A playlist's name on the Playlists screen.
const LIST_CUT: usize = 64;

/// Up to four strings read from the index file, each cut to `L` bytes.
#[derive(Clone, Copy)]
struct Texts<const N: usize, const L: usize = CUT> {
    lens: [u16; N],
    bytes: [[u8; L]; N],
}

impl<const N: usize, const L: usize> Texts<N, L> {
    const EMPTY: Self = Texts {
        lens: [0; N],
        bytes: [[0; L]; N],
    };

    fn get(&self, i: usize) -> &[u8] {
        &self.bytes[i][..usize::from(self.lens[i])]
    }

    /// Reads `item`'s first N strings (a folder's or playlist's name
    /// only), a playlist's without its extension when `bare`.
    fn fill(&mut self, item: Item, bare: bool) {
        let library = library::get();
        self.lens = [0; N];
        for i in 0..N {
            let mut n = library.text(item, i, &mut self.bytes[i]).len();
            if let (Item::Playlist(_), 0, true) = (item, i, bare) {
                let name = &self.bytes[0][..n];
                n = name.iter().rposition(|&b| b == b'.').unwrap_or(n);
            }
            self.lens[i] = n as u16;
            if !matches!(item, Item::Track(_)) {
                break;
            }
        }
    }

    /// Reads a track's title, or its file's name without one, and its artist.
    fn by_artist(&mut self, track: Item) {
        for (i, strings) in [[1, 0], [3, 3]].into_iter().enumerate() {
            let out = &mut self.bytes[i];
            let mut n = library::get().text(track, strings[0], out).len();
            if n == 0 {
                n = library::get().text(track, strings[1], out).len();
            }
            self.lens[i] = n as u16;
        }
    }

    /// Reads into string `i` what an album's texts say of `by`, or what
    /// stands for a name it does not have.
    fn tag(&mut self, i: usize, item: Item, by: By) {
        let out = &mut self.bytes[i];
        let mut n = library::get().text(item, string_of(by), out).len();
        if n == 0 {
            let name = tag_of(by).unnamed().as_bytes();
            out[..name.len()].copy_from_slice(name);
            n = name.len();
        }
        self.lens[i] = n as u16;
    }
}

/// What the screens show from the card, read through the index file's
/// cache inside the engine lock when the list or the track changes, so a
/// frame draws from RAM: the visible rows, the list's title, the
/// playlists' names and the playing track's strings. All zero when
/// empty, so it lives in .bss ([`WINDOW_RAM`]).
struct Window {
    /// What the rows hold, 0 for nothing yet: the list, its depth, its
    /// first row and the count of changes it was read at.
    key: [u32; 5],
    /// Each row's kind (its place in [`KINDS`]) and strings: a track's title,
    /// or the artist of an album or of a mixed list's track, is the second.
    rows: [(u8, Texts<2>); WINDOW],
    count: usize,
    title: Texts<1>,
    /// The artist of the album open.
    artist: Texts<1>,
    lists_read: bool,
    lists: usize,
    list_names: [Texts<1, LIST_CUT>; PLAYLISTS],
    /// The playing track's position plus one (0 for none), its strings
    /// and its codec's index.
    now: usize,
    now_text: Texts<4>,
    codec: u8,
    favourite: bool,
}

struct WindowRam(UnsafeCell<Window>);

// SAFETY: the view, in the thread, is its only user.
unsafe impl Sync for WindowRam {}

static WINDOW_RAM: WindowRam = WindowRam(UnsafeCell::new(Window {
    key: [0; 5],
    rows: [(0, Texts::EMPTY); WINDOW],
    count: 0,
    title: Texts::EMPTY,
    artist: Texts::EMPTY,
    lists_read: false,
    lists: 0,
    list_names: [Texts::EMPTY; PLAYLISTS],
    now: 0,
    now_text: Texts::EMPTY,
    codec: 0,
    favourite: false,
}));

/// The list of albums `place` is, or is an album of, and that album's row.
fn albums_of(place: Place) -> Option<(Place, Option<u16>)> {
    let Place::Tags { by, group, album } = place else {
        return None;
    };
    let albums = by == By::Album || group.is_some();
    let album_list = Place::Tags {
        by,
        group,
        album: None,
    };
    albums.then_some((album_list, album))
}

const KINDS: [EntryKind; 4] = [
    EntryKind::Folder,
    EntryKind::Track,
    EntryKind::Playlist,
    EntryKind::Album,
];

/// The window's key for the queue view's rows (a browser place is 1 for
/// a folder, 2 and up for a playlist's order), and for a list that fills
/// itself.
const QUEUE_ROWS: u32 = u32::MAX;
const LIST_ROWS: u32 = u32::MAX - 1;
/// For what the tags name, less the list (`By`).
const TAG_ROWS: u32 = u32::MAX - 2;

impl Window {
    fn forget(&mut self) {
        self.key[0] = 0;
        self.lists_read = false;
        self.now = 0;
    }

    fn first(&self) -> Option<usize> {
        (self.key[0] != 0).then_some(self.key[3] as usize)
    }

    fn kind(&self, row: usize) -> EntryKind {
        KINDS[usize::from(self.rows[row].0) % KINDS.len()]
    }

    fn codec(&self) -> Codec {
        Codec::ALL[usize::from(self.codec) % Codec::ALL.len()]
    }

    fn playing(&self) -> Option<usize> {
        self.now.checked_sub(1)
    }

    /// Reads what changed since the last call, inside the engine lock:
    /// the browser's rows, or with `queue` the player's place in the play
    /// order, those of what comes after it.
    #[inline(never)]
    fn refresh(
        &mut self,
        browser: &Browser,
        queue: Option<usize>,
        top: u16,
        serial: u32,
        playing: Option<usize>,
    ) {
        let first = if queue.is_some() {
            usize::from(top).saturating_sub(1)
        } else {
            browser.window(top)
        };
        let (place, value) = match browser.place {
            _ if queue.is_some() => (QUEUE_ROWS, queue.unwrap_or(0) as u32),
            Place::Folder(f) => (1, f),
            Place::Queue { playlist, depth } => (2 + u32::from(depth), playlist),
            Place::List(list) => (LIST_ROWS, list.id()),
            Place::Songs => (LIST_ROWS, u32::MAX),
            Place::Tags { by, group, album } => {
                let row = |r: Option<u16>| r.map_or(0, |r| u32::from(r) + 1);
                (TAG_ROWS - by as u32, row(group) << 16 | row(album))
            }
        };
        let key = [place, value, u32::from(browser.depth), first as u32, serial];
        let now = playing.map_or(0, |p| p + 1);
        if self.key == key && self.now == now && self.lists_read {
            return;
        }
        neo_rt::engine(|| {
            let index = library::get().index();
            if self.key != key {
                self.key = key;
                self.count = 0;
                for (i, row) in self.rows.iter_mut().enumerate() {
                    let entry = match queue {
                        None => browser.entry(index, first + i),
                        Some(place) => library::get()
                            .after(place, first + i)
                            .map(|p| (EntryKind::Track, Item::Track(p))),
                    };
                    let Some((kind, item)) = entry else {
                        break;
                    };
                    row.0 = KINDS.iter().position(|&k| k == kind).unwrap_or(0) as u8;
                    match browser.strings().filter(|_| queue.is_none()) {
                        Some(which) => {
                            row.1.lens = [0; 2];
                            for (i, by) in which.into_iter().enumerate() {
                                if let Some(by) = by {
                                    row.1.tag(i, item, by);
                                }
                            }
                        }
                        None if queue.is_some() || browser.mixed() => row.1.by_artist(item),
                        None => row.1.fill(item, false),
                    }
                    self.count += 1;
                }
                self.title.lens = [0];
                match browser.named() {
                    Some((item @ Item::Album(_), by)) => {
                        self.title.tag(0, item, by);
                        self.artist.tag(0, item, By::Artist);
                    }
                    Some((item, _)) => self.title.fill(item, true),
                    None => {}
                }
            }
            if !self.lists_read {
                self.lists_read = true;
                self.lists = 0;
                for (slot, p) in self.list_names.iter_mut().zip(index.playlists()) {
                    slot.fill(Item::Playlist(p), true);
                    self.lists += 1;
                }
            }
            if self.now != now {
                self.now = now;
                self.now_text.lens = [0; 4];
                self.favourite = false;
                if playing == Some(library::RESUMED) {
                    let t = &mut self.now_text;
                    for i in 0..4 {
                        let (text, codec) = library::get().resumed_text(i, &mut t.bytes[i]);
                        (t.lens[i], self.codec) = (text.len() as u16, codec);
                    }
                } else if let Some(p) = playing {
                    self.now_text.fill(Item::Track(p), false);
                    let entry = index.entry(&mut library::IdxCard, p);
                    self.codec = entry.map_or(0, |e| e.codec_index);
                    self.favourite = library::get().mark_of(p).favourite;
                }
            }
        });
    }
}

fn utf8(bytes: &[u8]) -> &str {
    match core::str::from_utf8(bytes) {
        Ok(s) => s,
        Err(e) => core::str::from_utf8(&bytes[..e.valid_up_to()]).unwrap_or(""),
    }
}

fn codec_name(codec: Codec) -> &'static str {
    match codec {
        Codec::Wav => "WAV",
        Codec::Flac => "FLAC",
        Codec::Mp3 => "MP3",
        Codec::Aac => "AAC",
        Codec::Vorbis => "OGG",
        Codec::Opus => "OPUS",
        Codec::Alac => "ALAC",
        Codec::Ape => "APE",
        Codec::Wma => "WMA",
        Codec::Dsd => "DSD",
    }
}

fn lossy(codec: Codec) -> bool {
    matches!(
        codec,
        Codec::Mp3 | Codec::Aac | Codec::Vorbis | Codec::Opus | Codec::Wma
    )
}

/// The backlight's low time for a brightness, by stock's five steps.
pub fn low_percent(brightness: u8) -> u32 {
    backlight::LOW_PERCENT[usize::from(brightness.clamp(1, 100) - 1) / 20]
}

/// Storage for the slices one [`AppState`] lends out, on the caller's
/// stack for one call.
struct Scratch<'a> {
    entries: [Entry<'a>; WINDOW],
    eq_rows: [&'a str; eq::ROWS],
    lists: [Playlist<'a>; PLAYLISTS],
    found: [&'a str; neo_bt::FOUND],
}

impl<'a> Scratch<'a> {
    fn new() -> Self {
        Self {
            entries: [Entry {
                kind: EntryKind::Track,
                file_name: "",
                title: None,
                sub: None,
            }; WINDOW],
            eq_rows: [""; eq::ROWS],
            lists: [Playlist {
                name: "",
                stats: PlaylistStats::default(),
            }; PLAYLISTS],
            found: [""; neo_bt::FOUND],
        }
    }
}

/// The track at the cursor, as the interface shows it: found again only
/// when the track changes.
#[derive(Clone, Copy)]
struct Now {
    position: usize,
    size: u64,
}

pub struct View {
    ui: Ui,
    retained: Retained,
    m: Model,
    last_frame: u32,
    /// Something happened that the next frame must show.
    pub urgent: bool,
    /// A cover's slice ran in this pass: the frame waits for the next.
    sliced: bool,
    seed: u32,
    /// The last frame showed the spectrum ([`Ui::hears`]).
    hears: bool,
    /// When the spectrum's bars last moved.
    #[cfg(feature = "panel-119hz")]
    heard: u32,
}

/// When the sleep timer switches off, in [`crate::board::now_ms`]'s
/// milliseconds, with bit 0 set; 0 while it is off.
static SLEEP_AT: AtomicU32 = AtomicU32::new(0);

fn set_sleep(minutes: u16, now: u32) {
    let at = match minutes {
        0 => 0,
        m => now.wrapping_add(u32::from(m) * 60_000) | 1,
    };
    SLEEP_AT.store(at, Ordering::Relaxed);
}

/// Minutes until the sleep timer switches off, rounded up; `None` while it
/// is off, 0 once it is time.
pub fn sleep_left(now: u32) -> Option<u16> {
    let at = SLEEP_AT.load(Ordering::Relaxed);
    let left = (at.wrapping_sub(now) as i32).max(0) as u32;
    (at != 0).then(|| left.div_ceil(60_000) as u16)
}

/// What a made list was asked about: the view's `changes`, the place
/// browsed, the row and the list.
type Asked = (u32, Place, u16, u8);

/// What the app state is made from, apart from the interface's own state.
struct Model {
    assets: Option<Assets<'static>>,
    font_b: Option<FontB>,
    browser: Browser,
    now: Option<Now>,
    /// The playlists' counts, once the Playlists screen asked for them.
    stats: [PlaylistStats; PLAYLISTS],
    counted: bool,
    /// The marks were, once the library was up.
    marked: bool,
    /// How much of the track was heard, for the play counts.
    heard: Heard,
    /// The EQ screens' own state.
    eq: eq::Screens,
    /// The spectrum's bars.
    levels: neo_core::spectrum::Levels,
    /// The Bluetooth link; when its step last ran, and whether the player
    /// played then.
    bt: Bt,
    bt_at: u32,
    bt_playing: bool,
    /// The clock: seconds since 2000 at a millisecond of `board::now_ms`,
    /// once the clock chip was read; and the peripheral clock its bus runs
    /// on.
    wall: Option<(u32, u32)>,
    pclk_hz: u32,
    /// The Self-check screen's results; while it runs, when it started,
    /// the clock chip's first reading and the banner bytes counted while
    /// it powered the Bluetooth module.
    check: SelfCheck,
    check_at: Option<u32>,
    check_seconds: Option<u32>,
    check_bytes: Option<u32>,
    /// The cover of `now`, its frame average taken once.
    cover: Option<Cover<'static>>,
    /// The cover of `now` while it decodes and fits, a slice a pass.
    job: Option<Job>,
    /// The cover of `now` in the cache's terms: its identity while it
    /// decodes, and the milliseconds the decode took.
    ident: Option<Identity>,
    spent: u32,
    /// The cover of `now`, going into the cache.
    #[cfg(not(feature = "read-only"))]
    store: Option<Store>,
    serial: u32,
    /// The album grid's covers, which take COVER while it shows.
    tiles: grid::Tiles,
    #[cfg(feature = "city")]
    city: city::City,
    /// What the screens show from the card, and the count of commands
    /// that may have changed it.
    window: &'static mut Window,
    changes: u32,
    /// Whether the made list being added to has what is selected, once
    /// looked up, and what it was asked.
    has: Option<(Asked, Option<bool>)>,
    lyrics: &'static mut lyrics::Lyrics,
}

/// Not inlined, so its copy on the stack is gone before the view's is made.
#[inline(never)]
fn make_scene() {
    // SAFETY: called once, by `View::new`, before any frame borrows SCENE.
    unsafe { Scene::make(&mut *SCENE.0.get()) };
}

impl View {
    pub fn new(assets: Option<Assets<'static>>, font_b: Option<FontB>) -> Self {
        make_scene();
        #[cfg_attr(not(feature = "city"), expect(unused_mut))]
        let mut ui = Ui::with_lists(0, no_lists);
        #[cfg(feature = "city")]
        ui.begin_in_city();
        Self {
            ui,
            retained: Retained::default(),
            m: Model {
                assets,
                font_b,
                browser: Browser::new(),
                now: None,
                stats: [PlaylistStats::default(); PLAYLISTS],
                has: None,
                counted: false,
                marked: false,
                heard: Heard::default(),
                eq: eq::Screens::new(),
                levels: neo_core::spectrum::Levels::REST,
                bt: Bt::OFF,
                bt_at: 0,
                bt_playing: false,
                wall: None,
                pclk_hz: 0,
                check: SelfCheck::default(),
                check_at: None,
                check_seconds: None,
                check_bytes: None,
                cover: None,
                job: None,
                ident: None,
                spent: 0,
                #[cfg(not(feature = "read-only"))]
                store: None,
                serial: 0,
                tiles: grid::Tiles::OFF,
                #[cfg(feature = "city")]
                city: city::City::new(),
                // SAFETY: made once, with the view; this is its only reference.
                window: unsafe { &mut *WINDOW_RAM.0.get() },
                changes: 0,
                lyrics: lyrics::ram(),
            },
            last_frame: 0,
            urgent: true,
            sliced: false,
            seed: 0x9E37_79B9,
            hears: false,
            #[cfg(feature = "panel-119hz")]
            heard: 0,
        }
    }

    pub fn has_assets(&self) -> bool {
        self.m.assets.is_some()
    }

    /// A cover is being decoded, fitted, read from the cache or written to
    /// it: the clocks stay at the top.
    pub fn decoding(&self) -> bool {
        #[cfg(not(feature = "read-only"))]
        if self.m.store.is_some() || self.m.tiles.storing() {
            return true;
        }
        self.m.job.is_some()
    }

    /// The city is on show: what it draws never rests.
    #[inline(always)]
    pub fn moves(&self) -> bool {
        #[cfg(feature = "city")]
        return self.m.city.shows();
        #[cfg(not(feature = "city"))]
        false
    }

    /// A card went in or out: browse its root, forget what was counted.
    pub fn card_changed(&mut self) {
        self.forget_card();
        self.follow_settings();
    }

    /// [`View::card_changed`] without the settings' follow-up, which loads
    /// an overlay: the USB session, itself in one, calls this, and the
    /// loop's own `card_changed` follows when the session ends.
    pub fn forget_card(&mut self) {
        let library = library::get();
        self.m.browser.root(library.index());
        self.m.eq.card_changed();
        self.m.now = None;
        self.m.tiles.forget();
        #[cfg(feature = "city")]
        self.m.city.forget();
        (self.m.counted, self.m.marked) = (false, false);
        self.m.window.forget();
        self.m.lyrics.forget();
        self.urgent = true;
    }

    /// Reads what the next app state shows from the card.
    fn refresh(&mut self, snap: &Snap) {
        let library = library::get();
        let playing = library.position_at(snap.place);
        let top = self.ui.level().top;
        let queue = (self.ui.screen() == neo_ui::Screen::Queue).then_some(snap.place);
        // The queue changes as tracks play too: its count goes in the key.
        let serial = self.m.changes ^ library.queue_serial << 16;
        let m = &mut self.m;
        m.window.refresh(&m.browser, queue, top, serial, playing);
    }
}

impl Model {
    fn fonts(&self) -> Fonts<'_> {
        Fonts {
            assets: self.assets.as_ref(),
            fallback: self.font_b.as_ref().map(|f| f as &dyn GlyphSource),
        }
    }

    /// The app state the screens read, from the player's snapshot and the
    /// card's index; `scratch` holds the visible entries, the presets and
    /// the playlists it lends.
    fn state<'a>(
        &'a self,
        snap: &Snap,
        headphones: bool,
        (top, queue): (u16, bool),
        scratch: &'a mut Scratch<'a>,
    ) -> AppState<'a> {
        let library = library::get();
        let index = library.index();
        let s = &library.settings;
        let look = s.look;
        let first = if queue {
            usize::from(top).saturating_sub(1)
        } else {
            self.browser.window(top)
        };
        let w = &*self.window;
        let n = if w.first() == Some(first) { w.count } else { 0 };
        for (i, (slot, (_, row))) in scratch.entries.iter_mut().zip(&w.rows[..n]).enumerate() {
            let more = (!row.get(1).is_empty()).then(|| utf8(row.get(1)));
            let kind = w.kind(i);
            let by = kind == EntryKind::Album || queue || self.browser.mixed();
            *slot = Entry {
                kind,
                file_name: utf8(row.get(0)),
                title: more.filter(|_| !by),
                sub: more.filter(|_| by),
            };
        }
        let eq_rows = self.eq.rows(s, &mut scratch.eq_rows);
        let bt = &self.bt;
        let found = bt.found();
        for (slot, d) in scratch.found.iter_mut().zip(found) {
            *slot = d.name();
        }

        let lists = w.lists;
        for (k, (slot, name)) in scratch
            .lists
            .iter_mut()
            .zip(&w.list_names[..lists])
            .enumerate()
        {
            *slot = Playlist {
                name: utf8(name.get(0)),
                stats: if self.counted {
                    self.stats[k]
                } else {
                    PlaylistStats::default()
                },
            };
        }
        let scratch: &'a Scratch<'a> = scratch;
        let rows = &scratch.entries[..n];
        let (entries, queued) = if queue {
            (&rows[..0], rows)
        } else {
            (rows, &rows[..0])
        };
        let wall = self.wall(crate::board::now_ms());
        let date = wall.map(|t| {
            let d = neo_hal::rtc::DateTime::from_seconds(t);
            (d.year, d.month, d.day)
        });
        let play_mode = match (s.shuffle, s.repeat) {
            (true, _) => PlayMode::Shuffle,
            (false, Repeat::Off) => PlayMode::Once,
            (false, Repeat::All) => PlayMode::All,
            (false, Repeat::One) => PlayMode::One,
        };
        AppState {
            clock: wall.map(|t| ((t / 3600 % 24) as u8, (t / 60 % 60) as u8)),
            date,
            battery: crate::input::battery(),
            headphones,
            bluetooth: bt.on(),
            bt: BtView {
                link: match bt.link {
                    Link::Off => BtLink::Off,
                    Link::Starting => BtLink::Starting,
                    Link::Idle => BtLink::Idle,
                    Link::Connecting => BtLink::Connecting,
                    Link::Connected => BtLink::Connected,
                },
                device: bt.device.as_ref().map(|d| d.name()),
                found: &scratch.found[..found.len()],
                scanning: bt.scanning,
            },
            library: Folder {
                title: self.browser.title(self.window),
                depth: self.browser.depth,
                len: self.browser.len(index),
                first,
                entries,
                // A playlist's own order has no letter order to jump in.
                split: match self.browser.place {
                    Place::Folder(_) => Some(self.browser.folders),
                    Place::Songs | Place::Tags { album: None, .. } => Some(0),
                    _ => None,
                },
                initials: Some(Rows(&self.browser)),
                grid: self.browser.albums().then_some(Grid(&self.tiles)),
                record: match self.browser.place {
                    Place::Tags {
                        album: Some(row), ..
                    } => Some(neo_ui::state::Record {
                        artist: utf8(w.artist.get(0)),
                        #[cfg(feature = "shelf")]
                        sleeve: neo_ui::state::Covers::sleeve(&self.tiles, row.into()),
                        #[cfg(not(feature = "shelf"))]
                        sleeve: None,
                        #[cfg(feature = "shelf")]
                        tile: neo_ui::state::Small::None,
                        #[cfg(not(feature = "shelf"))]
                        tile: neo_ui::state::Covers::small(&self.tiles, row.into()),
                    }),
                    _ => None,
                },
                mixed: self.browser.mixed(),
            },
            queue: Folder {
                title: "Up next",
                depth: 0,
                len: library.after_len(snap.place),
                first,
                entries: queued,
                split: None,
                initials: None,
                grid: None,
                record: None,
                mixed: true,
            },
            queued: library.queued().len(),
            shelf: cfg!(feature = "shelf"),
            playing: self.now_playing(snap),
            settings: Settings {
                dac_filter: DacFilter::ALL[usize::from(look.dac_filter.min(4))],
                power: PowerValues {
                    brightness_percent: look.brightness,
                    screen_off_s: look.screen_off_s,
                    power_off_min: look.power_off_min,
                },
                menu: Ground::from_index(look.menu),
                player: Ground::from_index(look.player),
                focus: look.focus,
                gain_high: look.dac_gain_high,
                balance: look.balance,
                crossfeed: Crossfeed::ALL[s.crossfeed as usize],
                play_mode,
                bt_auto_off: match look.bt_auto_off {
                    0 => BtAutoOff::Never,
                    1..=5 => BtAutoOff::Min5,
                    _ => BtAutoOff::Min10,
                },
                clock_24h: look.clock_24h,
                motion: look.motion,
                visualizer: look.visualizer,
                taught: look.taught,
            },
            eq: self.eq.view(s, &scratch.eq_rows[..eq_rows]),
            playlists: &scratch.lists[..lists],
            favourites: library.favourites(),
            made: library.made,
            opened: match self.browser.place {
                Place::List(Auto::Made(list)) => Some(list),
                _ => None,
            },
            has: self.has.and_then(|(_, has)| has),
            tags: library
                .catalog()
                .map(|c| [c.artists, c.albums, c.songs, c.genres]),
            check: neo_ui::state::SelfCheck {
                usb_audio: crate::usb::audio_counts(),
                ..self.check
            },
            // Until headphones connect, the DAC plays.
            volume: match bt.link {
                Link::Connected => s.bt_volume,
                _ => s.volume,
            }
            .min(neo_ui::state::VOLUME_MAX),
            sleep_min: sleep_left(crate::board::now_ms()),
            spectrum: self.levels.now,
        }
    }

    /// Seconds since 2000 at `now`, once the clock was read.
    fn wall(&self, now: u32) -> Option<u32> {
        let (seconds, at) = self.wall?;
        Some(seconds + now.wrapping_sub(at) / 1000)
    }

    fn now_playing(&self, snap: &Snap) -> Option<NowPlaying<'_>> {
        let place = snap.place;
        let position = library::get().position_at(place)?;
        let w = &*self.window;
        let t = (w.playing() == Some(position)).then_some(&w.now_text)?;
        let codec = w.codec();
        // Before its sound starts, a track has the rate it was opened with.
        let opened = snap.format.map_or(0, |(f, _)| f.rate);
        let rate = snap.audible.map_or(opened, |(rate, _)| rate);
        let (elapsed_ms, duration_ms) = times(snap);
        let size = self
            .now
            .filter(|n| n.position == position)
            .map_or(0, |n| n.size);
        let bits = match snap.format {
            Some((f, _)) if !lossy(codec) => f.bits,
            _ => 0,
        };
        let text = |i: usize| Some(t.get(i)).filter(|b| !b.is_empty()).map(utf8);
        Some(NowPlaying {
            track: position as u32,
            file_name: utf8(t.get(0)),
            title: text(1),
            artist: text(3),
            album: text(2),
            format: codec_name(codec),
            sample_rate: rate,
            bits,
            bitrate_kbps: if duration_ms > 0 {
                (size * 8 / u64::from(duration_ms)) as u32
            } else {
                0
            },
            size_bytes: size,
            elapsed_ms,
            duration_ms,
            playing: snap.transport == Transport::Playing,
            cover: self
                .cover
                .filter(|_| self.now.is_some_and(|n| n.position == position)),
            cover_pending: self.job.is_some() || self.now.is_none_or(|n| n.position != position),
            favourite: w.favourite,
            lyrics: self.lyrics.shown(position, elapsed_ms, duration_ms),
        })
    }
}

/// How far into its track the player is, as heard, and the track's
/// length, in milliseconds.
fn times(snap: &Snap) -> (u32, u32) {
    let (rate, frames) = snap.audible.unwrap_or((0, None));
    let heard = snap.frame.saturating_sub(snap.pending_frames);
    let per_s = u64::from(rate.max(1));
    let elapsed_ms = (heard * 1000 / per_s) as u32;
    let duration_ms = frames.map_or(0, |f| (u64::from(f) * 1000 / per_s) as u32);
    (elapsed_ms, duration_ms)
}

impl View {
    /// One raw input, seen by the keys' handler at `now`; applies the
    /// command it gives. Not inlined, so its app state leaves the stack before the
    /// thread goes deeper.
    #[inline(never)]
    pub fn input(&mut self, raw: Raw, now: u32, headphones: bool) {
        let cmd = {
            let snap = Snap::take();
            self.refresh(&snap);
            self.prepare(&snap);
            let mut scratch = Scratch::new();
            let state = self.m.state(&snap, headphones, self.list(), &mut scratch);
            self.ui.raw(raw, now, &state)
        };
        self.urgent = true;
        if let Some(cmd) = cmd {
            self.run(cmd, now);
        }
    }

    /// The EQ graph for what the EQ screens show, at the rate playing
    /// (44.1 kHz with nothing playing).
    fn prepare(&mut self, snap: &Snap) {
        let rate = snap.audible.map_or(44100, |(rate, _)| rate);
        let named = self.ui.screen() == neo_ui::Screen::Settings;
        self.m.eq.prepare(named, self.ui.eq_shown(), rate);
    }

    /// The list's top row, and whether it is the queue view's.
    fn list(&self) -> (u16, bool) {
        let queue = self.ui.screen() == neo_ui::Screen::Queue;
        (self.ui.level().top, queue)
    }

    /// Applies `cmd` inside the engine lock, unless the keys' handler
    /// already did. The EQ's commands run their overlay first, outside
    /// it; Bluetooth's and the clock's run in theirs.
    fn run(&mut self, cmd: Command, now: u32) {
        #[cfg(feature = "city")]
        if let Command::City(key) = cmd {
            self.city_key(key, now);
            return;
        }
        if self.setup(cmd, now) {
            return;
        }
        if let Some(change) = self.m.eq.command(cmd) {
            if let Some(change) = change {
                crate::with_player(|player| change.apply(player));
            }
            crate::settings_changed();
            return;
        }
        let browser = &mut self.m.browser;
        if match cmd {
            Command::OpenTags(_) => true,
            Command::OpenEntry(_) => browser.strings().is_some(),
            Command::ParentFolder => matches!(browser.place, Place::Tags { .. }),
            _ => false,
        } {
            let album = BROWSE.call(|t| (t.follow)(browser, cmd)).flatten();
            self.open_tracks(album);
            return;
        }
        if let Command::Enqueue {
            entry: Some(entry),
            next,
        } = cmd
            && browser.albums()
        {
            if let Some(album) = neo_rt::engine(|| browser.album_row(entry)) {
                library::open_album(album.id);
                if !library::get_mut().queue_listed(next) {
                    self.ui.full(now);
                }
                crate::with_player(crate::sync_queue);
            }
            return;
        }
        // The track playing is not known until the library is.
        if let Command::Enqueue { entry: None, .. }
        | Command::Keep { entry: None, .. }
        | Command::Favourite(None) = cmd
            && self.track(None).is_none()
        {
            self.ui.reading(now);
            return;
        }
        // The marks and their lists read more of the card than one hold of
        // the engine may last.
        match cmd {
            Command::OpenAuto(list) => {
                let list = match list {
                    neo_ui::state::Auto::Favourites => Auto::Favourites,
                    neo_ui::state::Auto::Recent => Auto::Recent,
                    neo_ui::state::Auto::Most => Auto::Most,
                    neo_ui::state::Auto::Made(n) => Auto::Made(n),
                };
                library::open_list(list);
                (self.m.browser.place, self.m.browser.depth) = (Place::List(list), 0);
                self.m.changes = self.m.changes.wrapping_add(1);
            }
            Command::Keep { list, entry } => {
                let has = self.keeps(list, entry, true);
                self.ui.kept(now, has);
                self.m.has = None;
                // The list on show is the one that changed.
                if self.m.browser.place == Place::List(Auto::Made(list)) {
                    library::open_list(Auto::Made(list));
                    self.m.changes = self.m.changes.wrapping_add(1);
                }
            }
            Command::Clear(list) => {
                library::clear_list(list);
                self.m.changes = self.m.changes.wrapping_add(1);
            }
            Command::OpenPlaying => {
                let playing = self.m.window.playing();
                let (row, at) = playing.and_then(library::open_album_of).unzip();
                self.ui.land(at.unwrap_or(0), now);
                let browser = &mut self.m.browser;
                if row.is_some() {
                    browser.place = Place::Tags {
                        by: By::Album,
                        group: None,
                        album: row,
                    };
                    browser.depth = 0;
                } else {
                    browser.root(library::get().index());
                }
                self.m.changes = self.m.changes.wrapping_add(1);
            }
            Command::Favourite(entry) => {
                let has = self.keeps(library::FAVOURITES, entry, true);
                self.ui.marked(now, has);
                self.m.has = None;
                if let Some(p) = self.track(None) {
                    self.m.window.favourite =
                        neo_rt::engine(|| library::get().mark_of(p).favourite);
                }
            }
            _ if input::applied(cmd, now) => {}
            _ => crate::with_player(|player| self.apply(cmd, player)),
        }
        // A list that fills itself, put in order for a change of the play
        // mode, was read where an album's tracks are.
        if let (Command::SetPlayMode(_), Place::Tags { album: Some(_), .. }) =
            (cmd, self.m.browser.place)
        {
            let row = neo_rt::engine(|| self.m.browser.album_id());
            self.open_tracks(row);
        }
    }

    /// The track at row `entry`, or with `None` the one playing.
    fn track(&self, entry: Option<usize>) -> Option<usize> {
        let Some(entry) = entry else {
            return self.m.window.playing().filter(|&p| p != library::RESUMED);
        };
        let row = neo_rt::engine(|| self.m.browser.entry(library::get().index(), entry));
        match row {
            Some((_, Item::Track(p))) => Some(p),
            _ => None,
        }
    }

    /// [`library::made_list`] for row `entry`, a track or an album, or with
    /// `None` for the track playing.
    fn keeps(&mut self, list: u8, entry: Option<usize>, turn: bool) -> Option<bool> {
        let browser = &self.m.browser;
        let track = if let Some(entry) = entry.filter(|_| browser.albums()) {
            library::open_album(neo_rt::engine(|| browser.album_row(entry))?.id);
            None
        } else {
            Some(self.track(entry)?)
        };
        library::made_list(list, track, turn)
    }

    /// Whether Add's destination has what is selected, once the wheel
    /// rests on it.
    pub fn look(&mut self, now: u32) {
        let Some(dest) = self.ui.adding() else {
            self.m.has = None;
            return;
        };
        let row = match self.ui.screen() {
            // The track, which goes by itself.
            neo_ui::Screen::NowPlaying => self.m.window.playing().unwrap_or(0) as u16,
            _ => self.ui.level().cursor,
        };
        let at = (self.m.changes, self.m.browser.place, row, dest);
        if self.m.has.is_some_and(|(of, _)| of == at) {
            return;
        }
        self.m.has = None;
        if self.ui.scroll_elapsed(now) < REST_MS {
            return;
        }
        self.m.has = Some((at, None));
        let entry = match self.ui.screen() {
            neo_ui::Screen::Browse => Some(usize::from(row)),
            neo_ui::Screen::NowPlaying => None,
            _ => return,
        };
        let has = match dest.checked_sub(LISTS) {
            Some(list) => self.keeps(list, entry, false),
            None if dest == FAVOURITES => self.keeps(library::FAVOURITES, entry, false),
            None => None,
        };
        self.m.has = Some((at, has));
        self.urgent = true;
    }

    /// Reads the tracks of the album opened.
    fn open_tracks(&mut self, album: Option<u16>) {
        if let Some(id) = album {
            library::open_album(id);
            self.m.changes = self.m.changes.wrapping_add(1);
        }
    }

    /// Counts a play of the track heard, once enough of it was.
    pub fn count_play(&mut self, snap: &Snap) {
        let playing = snap.transport == Transport::Playing;
        let library = library::get();
        let Some(track) = library.position_at(snap.place).filter(|_| playing) else {
            return;
        };
        let (elapsed, duration) = times(snap);
        if track != library::RESUMED && self.m.heard.follow(track, elapsed, duration) {
            library::change_mark(track, Change::Played);
            #[cfg(feature = "city")]
            self.city_played(track);
        }
    }

    /// Hands the lists' inputs to the "browse" overlay, once at boot after
    /// the boot overlay built the view.
    pub fn start_lists(&mut self) {
        self.ui.set_lists(lists_input);
    }

    /// Reads the clock chip, once at boot: before the engine runs, the bus
    /// at the peripheral clock `pclk_hz`.
    pub fn start_clock(&mut self, pclk_hz: u32) {
        self.m.pclk_hz = pclk_hz;
        if let Some(seconds) = bt::SETUP.call(|t| (t.read_clock)(pclk_hz)).flatten() {
            self.m.wall = Some((seconds, crate::board::now_ms()));
        }
    }

    /// Bluetooth's and the clock's commands, in the "setup" overlay; false
    /// for another command.
    fn setup(&mut self, cmd: Command, now: u32) -> bool {
        let m = &mut self.m;
        let e = match cmd {
            Command::ToggleBluetooth
            | Command::BtScan(_)
            | Command::BtPair(_)
            | Command::BtReconnect
            | Command::BtForget => bt::SETUP.call(|t| (t.command)(&mut m.bt, cmd, now)),
            Command::SelfCheck => {
                let known = bt::Known {
                    pclk_hz: m.pclk_hz,
                    card: library::volume().is_some(),
                    headphones: input::PLUGGED.load(Ordering::Relaxed),
                };
                let (c, link) = (&mut m.check, &m.bt);
                m.check_seconds = bt::SETUP
                    .call(|t| (t.check_start)(c, link, known))
                    .flatten();
                m.check_bytes = (!m.bt.on()).then_some(0);
                m.check_at = Some(now);
                None
            }
            Command::SetClock(c) => {
                let pclk = m.pclk_hz;
                if let Some(s) = bt::SETUP.call(|t| (t.set_clock)(pclk, c)).flatten() {
                    m.wall = Some((s, now));
                }
                None
            }
            _ => return false,
        };
        self.follow_link(e.unwrap_or(0));
        true
    }

    /// Once a pass: what the module sent, playback's start or stop, and,
    /// once a second, the link's timers, in the "setup" overlay. Nothing
    /// while Bluetooth is off.
    pub fn wireless(&mut self, now: u32) {
        let mut rx = [0u8; 64];
        let mut n = 0;
        while n < rx.len()
            && let Some(b) = bt::RX.pop()
        {
            rx[n] = b;
            n += 1;
        }
        let m = &mut self.m;
        if let Some(bytes) = &mut m.check_bytes {
            *bytes += n as u32;
        }
        // The check ends once the clock chip had time to count and the
        // module's banner came, or at the banner's limit.
        let waited = |at: u32| now.wrapping_sub(at);
        if let Some(at) = m.check_at
            && waited(at) >= bt::CHECK_MS
            && (m.check_bytes.is_none_or(|n| n > 0) || waited(at) >= bt::CHECK_MAX_MS)
        {
            let (c, link) = (&mut m.check, &m.bt);
            let (pclk, seconds, bytes) = (m.pclk_hz, m.check_seconds, m.check_bytes);
            bt::SETUP.call(|t| (t.check_finish)(c, link, pclk, seconds, bytes));
            (m.check_at, m.check_bytes) = (None, None);
            self.urgent = true;
        }
        let m = &mut self.m;
        if !m.bt.on() {
            return;
        }
        let playing = crate::with_player(|p| p.transport() == Transport::Playing);
        if n == 0 && playing == m.bt_playing && now.wrapping_sub(m.bt_at) < 1000 {
            return;
        }
        (m.bt_at, m.bt_playing) = (now, playing);
        let auto_off = u32::from(library::get().settings.look.bt_auto_off) * 60_000;
        let rx = &rx[..n];
        let e = bt::SETUP.call(|t| (t.step)(&mut m.bt, now, rx, playing, auto_off));
        self.follow_link(e.unwrap_or(0));
    }

    /// What a step of the link asks for ([`event`]): the settings saved,
    /// the stream routed, a headphone key's command; and a new frame.
    fn follow_link(&mut self, e: u8) {
        self.urgent = true;
        let bt = self.m.bt;
        if e & event::SAVE != 0 {
            let s = &mut library::get_mut().settings;
            s.look.bluetooth = bt.on();
            s.bt_device = bt.device.map(|d| BtDevice {
                address: d.address,
                name: Name::new(d.name()),
            });
            crate::settings_changed();
        }
        if e & event::ROUTE != 0 {
            let linked = bt.link == Link::Connected;
            crate::with_player(|p| p.sink_mut().route(linked));
        }
        for (bit, cmd) in [
            (event::NEXT, Command::Next),
            (event::PREVIOUS, Command::Prev),
            (event::PLAY_PAUSE, Command::TogglePause),
        ] {
            if e & bit != 0 {
                crate::with_player(|player| self.apply(cmd, player));
            }
        }
    }

    /// A card's settings: the saved device, and the module on or off as
    /// they say.
    fn follow_settings(&mut self) {
        let s = &library::get().settings;
        self.m.bt.device = s
            .bt_device
            .map(|d| neo_bt::Device::new(d.address, d.name.as_str().as_bytes()));
        if s.look.bluetooth != self.m.bt.on() {
            self.setup(Command::ToggleBluetooth, crate::board::now_ms());
        }
    }

    /// What the keys' handler must know of the interface to act on a key
    /// before it does.
    /// The player is closed: the keys only play, skip and set the volume.
    pub fn closed(&self) -> bool {
        self.ui.locked()
    }

    pub fn close(&mut self, closed: bool) {
        self.ui.close(closed);
    }

    pub fn publish(&self, seen: u32) {
        let s = &library::get().settings;
        input::publish(input::Mode {
            on: self.ui.on(),
            jack_pause: s.jack_pause,
            seen,
        });
    }

    /// Long presses and timers; then a frame, if one is due. Each step is
    /// its own call, so their stack frames never add up.
    pub fn tick(&mut self, now: u32, headphones: bool, bus: &mut Board, panel: &Panel) {
        self.timers(now, headphones);
        let listing = self.ui.screen() == neo_ui::Screen::Playlists;
        // Home says how many lists there are, so the made ones are counted
        // as soon as the library is up.
        if !self.m.marked && library::get().ready() {
            self.m.marked = true;
            library::count_favourites();
            self.urgent = true;
        }
        if listing && !self.m.counted {
            self.count_playlists();
        }
        let due = self.urgent || now.wrapping_sub(self.last_frame) >= FRAME_MS;
        if due && !self.sliced {
            self.urgent = false;
            self.last_frame = now;
            self.frame(now, headphones, bus, panel);
        }
    }

    /// Long presses and focus mode's timer, as of `now`.
    #[inline(never)]
    pub fn timers(&mut self, now: u32, headphones: bool) {
        let cmd = {
            let snap = Snap::take();
            self.refresh(&snap);
            self.prepare(&snap);
            let mut scratch = Scratch::new();
            let state = self.m.state(&snap, headphones, self.list(), &mut scratch);
            self.ui.tick(now, &state)
        };
        if let Some(cmd) = cmd {
            self.urgent = true;
            self.run(cmd, now);
        }
    }

    /// What each playlist resolves to, for the Playlists screen: read once
    /// per card, when the screen first shows, a playlist per lock.
    #[inline(never)]
    fn count_playlists(&mut self) {
        self.m.counted = true;
        for k in 0..PLAYLISTS {
            let Some(record) = library::get().index().playlists().nth(k) else {
                break;
            };
            self.m.stats[k] = neo_rt::engine(|| library::playlist_stats(record));
        }
        self.urgent = true;
    }

    /// The spectrum's next step, while the screen shows it. Its samples
    /// take 2 KiB of stack, which it gives back before the frame.
    #[inline(never)]
    fn listen(&mut self, snap: &Snap) {
        let levels = &mut self.m.levels;
        match (snap.transport, snap.audible) {
            (Transport::Playing, Some((rate, _))) if !levels.skip => {
                levels.to = crate::output::spectrum(rate);
            }
            (Transport::Playing, Some(_)) => {}
            _ => levels.to = [0; neo_core::spectrum::BANDS],
        }
        levels.step();
    }

    /// Whether the spectrum's bars move in the frame at `now`: in each one,
    /// unless they come faster than [`STEP_MS`].
    #[cfg(not(feature = "panel-119hz"))]
    fn bars_due(&mut self, _now: u32) -> bool {
        const { assert!(FRAME_MS == STEP_MS) };
        true
    }
    #[cfg(feature = "panel-119hz")]
    fn bars_due(&mut self, now: u32) -> bool {
        let due = now.wrapping_sub(self.heard) >= STEP_MS;
        if due {
            self.heard = now;
        }
        due
    }

    #[inline(never)]
    fn frame(&mut self, now: u32, headphones: bool, bus: &mut Board, panel: &Panel) {
        #[cfg(feature = "city")]
        let town = self.ui.city() && !self.ui.locked();
        #[cfg(feature = "city")]
        if town && !city::due(&mut self.m.city, now) {
            return;
        }
        let snap = Snap::take();
        self.refresh(&snap);
        self.prepare(&snap);
        if self.hears && self.bars_due(now) {
            self.listen(&snap);
        }
        let mut scratch = Scratch::new();
        let state = self.m.state(&snap, headphones, self.list(), &mut scratch);
        let fonts = self.m.fonts();
        // SAFETY: `new` initialised SCENE and this is its only borrow. A
        // Scene's lifetime only bounds what its nodes borrow; it is cleared
        // before the borrow ends, so no node outlives what it points at.
        let scene = unsafe { &mut *(*SCENE.0.get()).as_mut_ptr().cast::<Scene<'_>>() };
        self.hears = self.ui.hears(&state);
        let retained = &mut self.retained;
        let ui = &self.ui;
        #[cfg(feature = "city")]
        if town {
            retained.invalidate();
            let m = &self.m;
            let out = (&mut *bus, panel);
            if city::paint(
                &m.city,
                (ui, &state),
                now,
                &fonts,
                scene,
                &m.levels.now,
                out,
            ) {
                return;
            }
        }
        // The words a cover's decode keeps between slices; none once it
        // ended, was dropped, or before its first slice.
        let used = match &self.m.job {
            // SAFETY: no slice runs during a frame.
            Some(Job::Decoding(host)) if host.until != 0 => unsafe {
                (*(*DECODER.0.get()).as_ptr()).work_used()
            },
            _ => 0,
        };
        let mut paint = |eq: EqPart| {
            neo_ui::screens::build_with(ui, &state, now, &fonts, scene, eq);
            let damage = retained.update(scene);
            flush(scene, &damage, &fonts, bus, panel, used);
            scene.clear();
        };
        // Every screen but the closed player's has its code in an overlay
        // ("player", "eq", "setup" or "browse"): it is built and painted, and the scene
        // cleared, while the overlay is in the window, so no node outlives
        // it. Without the overlay the screen shows its header.
        let drawn = if ui.locked() {
            false
        } else if !ui.overlaid() {
            PLAYER.call(|t| paint(t.screen)).is_some()
        } else if ui.setup() {
            bt::SETUP.call(|t| paint(t.screens)).is_some()
        } else if ui.browse() {
            BROWSE.call(|t| paint(t.screens)).is_some()
        } else {
            crate::eq::EQ.call(|t| paint(t.screens)).is_some()
        };
        if !drawn {
            paint(no_eq);
        }
    }

    /// A frame built by `build` instead of the interface's screens, on
    /// the same app state, painted where it differs from the last: the
    /// USB screen. Generic, so its code goes with its caller's overlay.
    pub fn paint_with(
        &mut self,
        headphones: bool,
        bus: &mut Board,
        panel: &Panel,
        build: impl for<'a> FnOnce(&mut Scene<'a>, &AppState<'a>, &Fonts),
    ) {
        // Not `prepare`: the EQ's state, which can load its overlay.
        let snap = Snap::take();
        self.refresh(&snap);
        let mut scratch = Scratch::new();
        let state = self.m.state(&snap, headphones, self.list(), &mut scratch);
        let fonts = self.m.fonts();
        // SAFETY: as in `frame`: the only borrow, cleared before it ends.
        let scene = unsafe { &mut *(*SCENE.0.get()).as_mut_ptr().cast::<Scene<'_>>() };
        // The words a cover's decode keeps, as in `frame`.
        let used = match &self.m.job {
            // SAFETY: no slice runs during a frame.
            Some(Job::Decoding(host)) if host.until != 0 => unsafe {
                (*(*DECODER.0.get()).as_ptr()).work_used()
            },
            _ => 0,
        };
        build(scene, &state, &fonts);
        let damage = self.retained.update(scene);
        flush(scene, &damage, &fonts, bus, panel, used);
        scene.clear();
        self.urgent = true;
    }

    /// Follows the track the player stands at: its cover, and its lyrics
    /// when they show; then decodes the cover for the rest of the pass
    /// that started at `pass` (`slice`).
    pub fn follow(&mut self, pass: u32) {
        let snap = Snap::take();
        let library = library::get();
        let position = library.position_at(snap.place);
        // The grid has COVER while it shows, and the player's cover comes
        // back after it.
        #[cfg(feature = "city")]
        let city = self.follow_city(position, snap.place);
        #[cfg(not(feature = "city"))]
        let city = false;
        if city || self.follow_grid() {
            self.m.now = None;
        } else {
            self.follow_cover(position);
        }
        // The resumed track has no place in the index yet, nor lyrics. Its
        // words are read once the screen needs them, after a frame that is
        // due: finding them takes 150 ms in a folder of 1,000 songs.
        let position = position.filter(|&p| p != library::RESUMED);
        let taught = library.settings.look.taught;
        let on = !self.urgent && self.ui.wants_words(taught, pass);
        if self.m.lyrics.follow(position, on, times(&snap)) {
            self.urgent = true;
        }
        self.sliced = self.slice(pass);
        #[cfg(not(feature = "read-only"))]
        if !self.sliced
            && !self.urgent
            && self.m.store.is_some()
            && self.ui.eq_shown().is_none()
            && DECODE.call(|t| (t.store)(self)).is_none()
        {
            self.m.store = None;
        }
    }

    /// Decodes, then fits, the cover on its way for the rest of the pass
    /// that started at `pass`: until [`PASS_MS`] after it (at least
    /// [`SHARE_MS`] while the library comes up), and a millisecond before
    /// the next frame is due ([`STEP_MS`]), so the frames keep their pace and a pass
    /// stays short. Not while a frame must be drawn at once, nor on the
    /// EQ screens, whose frames need their own overlay. Whether it ran.
    #[inline(never)]
    fn slice(&mut self, pass: u32) -> bool {
        let grid = self.m.tiles.on();
        if (self.m.job.is_none() && !grid) || self.urgent || self.ui.eq_shown().is_some() {
            return false;
        }
        let now = crate::board::now_ms();
        let before = |a: u32, b: u32| (a.wrapping_sub(b) as i32) < 0;
        let mut until = pass.wrapping_add(PASS_MS);
        if library::get().coming_up() && before(until, now.wrapping_add(SHARE_MS)) {
            until = now.wrapping_add(SHARE_MS);
        }
        let frame = self.last_frame.wrapping_add(STEP_MS - 1);
        if before(frame, until) {
            until = frame;
        }
        if !before(now, until) {
            return false;
        }
        if grid && !matches!(self.m.job, Some(Job::Decoding(_))) {
            return self.tiles_step(until);
        }
        match &mut self.m.job {
            Some(Job::Decoding(host)) => {
                if host.until == 0 {
                    // SAFETY: DECODER's only borrow; zero bytes are idle.
                    let decoder = unsafe { &mut *(*DECODER.0.get()).as_mut_ptr() };
                    if grid {
                        decoder.start(grid::SIDE as u16);
                    } else {
                        decoder.start_shown(neo_ui::screens::ART.w as u16);
                    }
                }
                host.until = until.max(1);
                // SAFETY: the only borrows of DECODER, WORK and COVER
                // while a cover decodes: no frame is being drawn, and the
                // last cover's slice went with `self.m.cover`.
                let (decoder, work, pixels) = unsafe {
                    (
                        &mut *(*DECODER.0.get()).as_mut_ptr(),
                        &mut *(*WORK.0.get()).as_mut_ptr(),
                        &mut *(*COVER.0.get()).as_mut_ptr(),
                    )
                };
                // The grid's covers on show stay where they are.
                let pixels = if grid {
                    &mut pixels[grid::SPARE..]
                } else {
                    &mut pixels[..]
                };
                let from = crate::board::now_ms();
                let stepped = DECODE.call(|t| (t.step)(decoder, host, work, pixels));
                self.m.spent = self
                    .m
                    .spent
                    .saturating_add(crate::board::now_ms().wrapping_sub(from));
                match stepped {
                    Some(Ok(None)) => {}
                    Some(Ok(Some((width, height)))) if grid => {
                        self.m.job = Some(Job::Tiling {
                            width,
                            height,
                            row: 0,
                        });
                    }
                    Some(Err(e)) if grid => {
                        self.m.job = None;
                        self.no_tile(e == neo_cover::Error::Unsupported);
                    }
                    Some(Ok(Some((w, h)))) => {
                        COVERS[1].fetch_add(1, Ordering::Relaxed);
                        let top = decoder.frame();
                        if decoder.toned() {
                            self.show(w, h, top, Some(neo_ui::screens::ART), true);
                        } else {
                            // Smaller than the player's box: fitted to it
                            // first, so no frame at rest scales it.
                            self.m.job = Some(Job::Fitting {
                                width: w,
                                height: h,
                                top,
                                row: 0,
                            });
                        }
                    }
                    // The no-art tile stays.
                    _ => self.m.job = None,
                }
            }
            Some(Job::Loading(_)) => {
                if DECODE.call(|t| (t.load)(self, until)).is_none() {
                    self.m.job = None;
                }
            }
            Some(Job::Fitting {
                width,
                height,
                top,
                row,
            }) => {
                let (width, height, top) = (*width, *height, *top);
                // SAFETY: COVER's only borrow: no frame is being drawn and
                // no cover shows from it while it fits.
                let pixels = unsafe { &mut *(*COVER.0.get()).as_mut_ptr() };
                let art = neo_ui::screens::ART;
                loop {
                    let rows = *row..row.saturating_add(FIT_ROWS);
                    *row = rows.end;
                    let fitted =
                        neo_ui::gfx::fit_cover_rows(pixels, width, height, art, rows.clone());
                    match fitted {
                        Some((w, h)) if rows.end >= h => {
                            self.show(w, h, top, Some(art), true);
                            break;
                        }
                        Some(_) => {}
                        None => {
                            self.show(width, height, top, None, true);
                            break;
                        }
                    }
                    if !before(crate::board::now_ms(), until) {
                        break;
                    }
                }
            }
            Some(Job::Tiling { .. }) | None => {}
        }
        true
    }

    /// Reads the cover being loaded from the cache into COVER, as many
    /// 4 KiB reads as fit before `until`. The CRC-32 of what was read is
    /// checked at the end: only a cover that passes is shown, and one
    /// that fails, or a card that does not answer, decodes as if the cache
    /// had missed.
    #[inline(never)]
    fn load_cached(&mut self, until: u32) {
        let Some(Job::Loading(mut load)) = self.m.job.take() else {
            return;
        };
        let want = load.entry.sectors();
        // SAFETY: no cover shows from COVER while one loads, and nothing
        // else borrows it: the thread's only borrow, for this call.
        let bytes = unsafe { cover_bytes() };
        let mut sound = true;
        while sound && usize::from(load.done) < want {
            let n = (want - usize::from(load.done)).min(LOAD_SECTORS);
            let from = usize::from(load.done) * 512;
            let chunk = &mut bytes[from..from + n * 512];
            let head = usize::from(load.slot) * cache::SLOT_SECTORS;
            let sector = head + 1 + usize::from(load.done);
            sound = neo_rt::engine(|| library::get_mut().cover_read(sector, chunk));
            let kept = (load.entry.bytes() - from).min(n * 512);
            load.crc = cache::crc32(load.crc, &chunk[..kept]);
            load.done += n as u16;
            if (crate::board::now_ms().wrapping_sub(until) as i32) >= 0 {
                break;
            }
        }
        if sound && usize::from(load.done) < want {
            self.m.job = Some(Job::Loading(load));
        } else if sound && load.crc == load.entry.crc {
            let e = load.entry;
            COVERS[2].fetch_add(1, Ordering::Relaxed);
            self.m.ident = None;
            self.show(
                e.w,
                e.h,
                e.frame,
                e.fitted.then_some(neo_ui::screens::ART),
                false,
            );
        } else {
            // A bad slot is a miss: decode, and the store that follows
            // takes the same slot.
            COVERS[0].fetch_add(1, Ordering::Relaxed);
            self.m.job = Some(Job::Decoding(load.host));
        }
    }

    /// Writes the cover just shown into the cache, one sector a call, after
    /// a first call that reads the heads of its set to choose the slot.
    /// The pixels go into the slot first and its head last, so a cut at any
    /// point leaves the old head or the new one, and an old head over half
    /// new pixels fails its checksum when they are read. The store ends
    /// when the cover changes, or when a read or a write fails.
    #[cfg(not(feature = "read-only"))]
    #[inline(never)]
    fn store_step(&mut self) {
        let Some(mut st) = self.m.store.take() else {
            return;
        };
        if self.m.cover.map(|c| c.serial) != Some(st.serial) {
            return;
        }
        let n = usize::from(st.w) * usize::from(st.h) * 2;
        // SAFETY: the cover's pixels are COVER's first `n` bytes, shared
        // with the frame that draws them; read here only.
        let pixels = unsafe { &cover_bytes_shared()[..n] };
        let mut block = [0u8; 512];
        let Some(slot) = st.slot else {
            st.slot = choose(&st.id).map(|c| c.slot as u16);
            if st.slot.is_some() {
                self.m.store = Some(st);
            }
            return;
        };
        let head = usize::from(slot) * cache::SLOT_SECTORS;
        if usize::from(st.done) * 512 < n {
            let from = usize::from(st.done) * 512;
            let part = &pixels[from..(from + 512).min(n)];
            block[..part.len()].copy_from_slice(part);
            st.crc = cache::crc32(st.crc, part);
            let sector = head + 1 + usize::from(st.done);
            if neo_rt::engine(|| library::get_mut().cover_write(sector, &block)) {
                st.done += 1;
                self.m.store = Some(st);
            }
            return;
        }
        // The set's heads again, for a serial above theirs.
        let Some(choice) = choose(&st.id) else {
            return;
        };
        let entry = cache::Entry {
            id: st.id,
            crc: st.crc,
            seq: choice.seq,
            w: st.w,
            h: st.h,
            fitted: st.fitted,
            frame: st.frame,
        };
        entry.write(&mut block);
        if neo_rt::engine(|| library::get_mut().cover_write(head, &block)) {
            COVERS[3].fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Shows the `w` x `h` cover in COVER, in one frame; a cover that
    /// was decoded (`fresh`) and took long enough goes into the cache.
    fn show(&mut self, w: u16, h: u16, top: Option<[u8; 3]>, fitted: Option<Rect>, fresh: bool) {
        self.m.job = None;
        self.m.serial = self.m.serial.wrapping_add(1);
        let n = usize::from(w) * usize::from(h);
        // SAFETY: written above; shared from here until the next cover.
        let pixels: &'static [u16] = unsafe { &(&*(*COVER.0.get()).as_ptr())[..n] };
        self.m.cover = Some(Cover {
            width: w,
            height: h,
            pixels,
            frame: top,
            serial: self.m.serial,
            fitted,
        });
        self.urgent = true;
        #[cfg(not(feature = "read-only"))]
        if fresh
            && let Some(id) = self.m.ident.take()
            && self.m.spent >= STORE_MIN_MS
            && n <= cache::MAX_PIXELS
        {
            self.m.store = Some(Store {
                id,
                serial: self.m.serial,
                w,
                h,
                fitted: fitted.is_some(),
                frame: top,
                slot: None,
                done: 0,
                crc: 0,
            });
        }
        #[cfg(feature = "read-only")]
        let _ = fresh;
    }

    /// Notes the track at `position`, once per track, and starts its
    /// cover's decode, which `slice` runs a slice a pass. The decode runs
    /// with the engine on: only its reads of the card take the engine
    /// lock, one at a time.
    #[inline(never)]
    fn follow_cover(&mut self, position: Option<usize>) {
        let library = library::get();
        let Some(position) = position else {
            self.m.now = None;
            self.m.job = None;
            return;
        };
        if self.m.now.is_some_and(|n| n.position == position) {
            return;
        }
        self.m.now = Some(Now {
            position,
            size: neo_rt::engine(|| library.file_size(position)),
        });
        self.urgent = true;
        self.m.cover = None;
        self.m.job = None;
        self.m.ident = None;
        self.m.spent = 0;
        #[cfg(not(feature = "read-only"))]
        {
            self.m.store = None;
        }
        let Some(media) = neo_rt::engine(|| library::get_mut().media_of(position)) else {
            return;
        };
        let file = media.file.clone();
        self.m.lyrics.tagged(position, media.file, media.lyrics);
        let Some(location) = media.cover else {
            return;
        };
        let host = Picture::of(file, location);
        let id = neo_rt::engine(|| library::get().cover_identity(position));
        if let Some(id) = id {
            self.m.ident = Some(id);
            if let Some((slot, entry)) = DECODE.call(|t| (t.find)(&id)).flatten() {
                self.m.job = Some(Job::Loading(Load {
                    host,
                    entry,
                    slot,
                    done: 0,
                    crc: 0,
                }));
                return;
            }
        }
        // The first slice starts DECODER: until then the frames have all
        // of WORK.
        self.m.job = Some(Job::Decoding(host));
        COVERS[0].fetch_add(1, Ordering::Relaxed);
    }

    fn next_seed(&mut self) -> u32 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 17;
        self.seed ^= self.seed << 5;
        self.seed
    }

    /// What a command does to the player, the library and the settings.
    #[inline(never)]
    fn apply(&mut self, cmd: Command, player: &mut Play) {
        let seed = self.next_seed();
        match cmd {
            Command::OpenEntry(i) => {
                let index = library::get().index();
                let Some((kind, record)) = self.m.browser.entry(index, i) else {
                    return;
                };
                // Until then the catalog is made where the play order goes.
                if !matches!(record, Item::Folder(_)) && !library::get().ready() {
                    self.ui.reading(crate::board::now_ms());
                    return;
                }
                match (record, self.m.browser.place) {
                    (Item::Folder(f), _) => {
                        let depth = self.m.browser.depth + 1;
                        self.m.browser.enter(index, f, depth);
                    }
                    (Item::Playlist(p), _) => {
                        let depth = self.m.browser.depth + 1;
                        if let Some(place) = library::play_playlist(p, seed) {
                            start(player, place);
                        }
                        self.m.browser.place = Place::Queue { playlist: p, depth };
                        self.m.browser.depth = depth;
                    }
                    (Item::Track(_), Place::Queue { .. }) => start(player, i),
                    (Item::Track(_), Place::List(list)) => {
                        let place = library::play_list(list, i, seed);
                        start(player, place);
                    }
                    (Item::Track(position), Place::Songs) => {
                        let place = library::play_songs(position, seed);
                        start(player, place);
                    }
                    (Item::Track(position), Place::Folder(_)) => {
                        let place = library::play_in(Scope::Folder, position, seed);
                        start(player, place);
                    }
                    (Item::Track(position), Place::Tags { .. }) => {
                        let place = library::play_in(Scope::Album, position, seed);
                        start(player, place);
                    }
                    (Item::Album(_), _) => {}
                }
                let _ = kind;
            }
            // [`View::run`] has these.
            #[cfg(feature = "city")]
            Command::City(_) => {}
            #[cfg(feature = "city")]
            Command::NewWorld => {
                library::get_mut().settings.look.world.0 = crate::board::now_ms() | 1;
                self.m.city.again();
            }
            Command::ParentFolder => {
                let index = library::get().index();
                match self.m.browser.place {
                    Place::Queue { playlist, depth } => {
                        let folder = index.playlist_folder(playlist);
                        self.m.browser.enter(index, folder, depth.saturating_sub(1));
                    }
                    Place::Folder(f) => match index.parent(f) {
                        Some(p) => self.m.browser.enter(index, p, self.m.browser.depth - 1),
                        None => self.m.browser.root(index),
                    },
                    Place::List(_) | Place::Songs | Place::Tags { .. } => {
                        self.m.browser.root(index)
                    }
                }
            }
            // `View::run`'s.
            Command::OpenAuto(_)
            | Command::OpenTags(_)
            | Command::OpenPlaying
            | Command::Keep { .. }
            | Command::Clear(_)
            | Command::Favourite(_) => {}
            Command::BrowseRoot => self.m.browser.root(library::get().index()),
            Command::OpenPlaylist(i) => {
                let record = library::get().index().playlists().take(PLAYLISTS).nth(i);
                if let Some(record) = record {
                    if let Some(place) = library::play_playlist(record, seed) {
                        start(player, place);
                    }
                    self.m.browser.place = Place::Queue {
                        playlist: record,
                        depth: 0,
                    };
                    self.m.browser.depth = 0;
                }
            }
            Command::TogglePause => match player.transport() {
                Transport::Playing => player.pause(),
                Transport::Paused => player.play(),
                Transport::Stopped => {
                    if player.position().0 + 1 >= player.queue().tracks() {
                        player.jump(0);
                    }
                    player.play();
                }
            },
            Command::Next => player.next(),
            Command::Prev => player.previous(),
            Command::SeekLine(steps) => {
                if let Some((rate, frames)) = player.audible() {
                    let per_s = u64::from(rate.max(1));
                    let heard = player
                        .position()
                        .1
                        .saturating_sub(player.sink().pending_frames());
                    let ms = |f: u64| (f * 1000 / per_s) as u32;
                    let at = (ms(heard), frames.map_or(0, |f| ms(u64::from(f))));
                    if let Some(to) = self.m.lyrics.line_start(steps, at) {
                        player.seek((u64::from(to) * per_s).div_ceil(1000) as u32);
                    }
                }
            }
            Command::Seek(seconds) => {
                if let Some((rate, _)) = player.audible() {
                    let at = player.position().1 as i64 + i64::from(seconds) * i64::from(rate);
                    player.seek(at.clamp(0, i64::from(u32::MAX)) as u32);
                }
            }
            Command::Volume(steps) => {
                for _ in 0..steps.unsigned_abs() {
                    crate::step_volume(player, steps > 0);
                }
            }
            // `View::run` applies these.
            Command::SetEq(_)
            | Command::AuditionEq(_)
            | Command::RestoreEq
            | Command::EditEq(_)
            | Command::CompareEq(_) => {}
            Command::SetDacFilter(f) => {
                let i = DacFilter::ALL.iter().position(|&g| g == f).unwrap_or(0);
                library::get_mut().settings.look.dac_filter = i as u8;
                player.sink_mut().set_filter(Filter::ALL[i]);
            }
            Command::SetPower(p) => {
                let v = p.values();
                let look = &mut library::get_mut().settings.look;
                look.brightness = v.brightness_percent;
                look.screen_off_s = v.screen_off_s;
                look.power_off_min = v.power_off_min;
                self.urgent = true;
            }
            Command::SetMenu(g) => library::get_mut().settings.look.menu = g as u8,
            Command::SetPlayer(g) => library::get_mut().settings.look.player = g as u8,
            Command::SetFocus(on) => library::get_mut().settings.look.focus = on,
            Command::SetMotion(on) => library::get_mut().settings.look.motion = on,
            Command::SetVisualizer(on) => library::get_mut().settings.look.visualizer = on,
            Command::Taught(level) => library::get_mut().settings.look.taught = level,
            Command::SetSleep(minutes) => set_sleep(minutes, crate::board::now_ms()),
            Command::SetGain(high) => {
                library::get_mut().settings.look.dac_gain_high = high;
                player.sink_mut().set_gain(high);
            }
            Command::SetBalance(b) => {
                library::get_mut().settings.look.balance = b;
                player.sink_mut().set_balance(b);
            }
            Command::SetCrossfeed(c) => {
                let cross = Cross::ALL[c as usize];
                library::get_mut().settings.crossfeed = cross;
                player.set_crossfeed(cross);
            }
            Command::SetBtAutoOff(v) => {
                library::get_mut().settings.look.bt_auto_off = match v {
                    BtAutoOff::Min5 => 5,
                    BtAutoOff::Min10 => 10,
                    BtAutoOff::Never => 0,
                }
            }
            Command::SetClock24(on) => library::get_mut().settings.look.clock_24h = on,
            // `View::setup` applies these.
            Command::ToggleBluetooth
            | Command::BtScan(_)
            | Command::BtPair(_)
            | Command::BtReconnect
            | Command::BtForget
            | Command::SetClock(_)
            | Command::SelfCheck => {}
            Command::Enqueue { entry, next } => {
                let playing = self.m.window.playing();
                let library = library::get_mut();
                let item = match entry {
                    Some(entry) => self.m.browser.entry(library.index(), entry).map(|r| r.1),
                    None => playing.map(Item::Track),
                };
                if let Some(Item::Track(p)) = item {
                    let position = p as u16;
                    library.edit_queue(Edit::Put { position, next });
                }
                crate::sync_queue(player);
            }
            Command::Unqueue(i) => {
                // A queued track may have begun since: then the rows are
                // one up from the queue.
                crate::sync_queue(player);
                let library = library::get_mut();
                if let Some(&position) = library.settings.queue.tracks().get(i) {
                    library.edit_queue(Edit::Remove {
                        i: i as u8,
                        position,
                    });
                }
                crate::sync_queue(player);
            }
            Command::PlayAhead(i) => {
                let place = library::get_mut().play_ahead(player.position().0, i);
                if let Some(place) = place {
                    start(player, place);
                }
            }
            Command::ShuffleAll => {
                let library = library::get_mut();
                if !library.ready() {
                    self.ui.reading(crate::board::now_ms());
                    return;
                }
                if let Some(first) = (seed as usize).checked_rem(library.index().tracks()) {
                    library.settings.shuffle = true;
                    library.settings.repeat = Repeat::All;
                    player.set_repeat(Repeat::All);
                    start(player, library::play_songs(first, seed));
                }
            }
            Command::SetPlayMode(mode) => {
                let (shuffle, repeat) = match mode {
                    PlayMode::Once => (false, Repeat::Off),
                    PlayMode::All => (false, Repeat::All),
                    PlayMode::One => (false, Repeat::One),
                    PlayMode::Shuffle => (true, Repeat::All),
                };
                let settings = &mut library::get_mut().settings;
                let reshuffle = settings.shuffle != shuffle;
                settings.shuffle = shuffle;
                settings.repeat = repeat;
                player.set_repeat(repeat);
                if reshuffle
                    && library::get().ready()
                    && let Some(position) = self.m.now.map(|n| n.position)
                {
                    let place = library::reorder(position, seed);
                    // The track goes on without a break, or, in the middle
                    // of a change, from where it is heard.
                    if !player.requeue(place) {
                        let (_, frame) = player.position();
                        let heard = frame.saturating_sub(player.sink().pending_frames());
                        player.jump(place);
                        player.seek(heard as u32);
                    }
                }
            }
        }
        self.m.changes = self.m.changes.wrapping_add(1);
        crate::settings_changed();
    }

    /// The backlight level the settings ask for.
    pub fn brightness() -> u32 {
        low_percent(library::get().settings.look.brightness)
    }

    pub fn screen_off_ms() -> u32 {
        u32::from(library::get().settings.look.screen_off_s) * 1000
    }

    pub fn power_off_ms() -> u32 {
        u32::from(library::get().settings.look.power_off_min) * 60_000
    }
}

/// COVER as bytes, for reading a cached cover into it.
///
/// # Safety
/// No other reference to COVER may live while the result does.
unsafe fn cover_bytes() -> &'static mut [u8] {
    // SAFETY: the caller's; COVER is `COVER_SIDE` squared u16.
    unsafe {
        core::slice::from_raw_parts_mut(
            (*COVER.0.get()).as_mut_ptr().cast::<u8>(),
            usize::from(COVER_SIDE) * usize::from(COVER_SIDE) * 2,
        )
    }
}

/// COVER as bytes, shared: what the cover on show is written to the cache
/// from.
///
/// # Safety
/// Nothing may write COVER while the result lives.
#[cfg(not(feature = "read-only"))]
unsafe fn cover_bytes_shared() -> &'static [u8] {
    // SAFETY: the caller's.
    unsafe {
        core::slice::from_raw_parts(
            (*COVER.0.get()).as_ptr().cast::<u8>(),
            usize::from(COVER_SIDE) * usize::from(COVER_SIDE) * 2,
        )
    }
}

/// Reads the head of the cover cache's slot `slot`.
#[inline(never)]
fn read_head(slot: usize, sector: &mut [u8; 512]) -> bool {
    let at = slot * cache::SLOT_SECTORS;
    neo_rt::engine(|| library::get_mut().cover_read(at, sector))
}

/// Which slot a store of `id` takes, from the heads of its set.
#[cfg(not(feature = "read-only"))]
#[inline(never)]
fn choose(id: &Identity) -> Option<cache::Choice> {
    let slots = library::get().cover_slots();
    if slots == 0 {
        return None;
    }
    let mut choice = cache::Choice::new(*id, slots);
    let mut sector = [0u8; 512];
    for way in 0..cache::WAYS {
        let slot = cache::place(id, slots, way);
        if !read_head(slot, &mut sector) {
            return None;
        }
        choice.see(slot, cache::Entry::read(&sector));
    }
    Some(choice)
}

/// The cover cache's slot and head for `id`, if it holds one.
#[inline(never)]
fn cached(id: &Identity) -> Option<(u16, cache::Entry)> {
    let slots = library::get().cover_slots();
    if slots == 0 {
        return None;
    }
    let mut sector = [0u8; 512];
    for way in 0..cache::WAYS {
        let slot = cache::place(id, slots, way);
        if !read_head(slot, &mut sector) {
            return None;
        }
        if let Some(entry) = cache::Entry::read(&sector)
            && entry.id == *id
        {
            return Some((slot as u16, entry));
        }
    }
    None
}

/// A track's file, each read of it inside its own engine lock.
struct Locked(neo_fs::File);

impl neo_tags::Source for Locked {
    type Error = ();
    fn size(&self) -> u64 {
        self.0.size()
    }
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<usize, ()> {
        let file = &mut self.0;
        neo_rt::engine(|| {
            let volume = library::volume()?;
            file.seek(offset);
            volume.read(file, buf).ok()
        })
        .ok_or(())
    }
}

/// A cover picture's bytes in the track's file, as the decoder reads
/// them, each read inside the engine lock, and when its slice ends.
struct Picture {
    file: Locked,
    bytes: neo_tags::Stream,
    /// The millisecond the slice ends.
    until: u32,
}

impl Picture {
    /// The picture at `location` of `file`, to be read from its start.
    fn of(file: neo_fs::File, location: Location) -> Self {
        Self {
            file: Locked(file),
            bytes: neo_tags::Stream::new(location),
            until: 0,
        }
    }
}

impl neo_cover::Host for Picture {
    /// The picture's bytes, base64 or not: at most what one read of the
    /// card gives (`neo_tags::Stream`).
    fn read(&mut self, buf: &mut [u8]) -> usize {
        self.bytes.read(&mut self.file, buf).unwrap_or(0)
    }

    fn skip(&mut self, n: u32) -> bool {
        self.bytes.skip(u64::from(n))
    }

    fn more(&mut self) -> bool {
        (crate::board::now_ms().wrapping_sub(self.until) as i32) < 0
    }
}

fn start(player: &mut Play, place: usize) {
    player.jump(place);
    player.play();
}

/// A dirty rectangle's rows packed end to end, as the panel's window takes
/// them: screen row `y` is the 240 pixels from `(y - top) * width`, so the
/// rectangle's columns `x..x + width` of consecutive rows are contiguous
/// from `pixels[x]`. Rows overlap outside those columns, which the
/// renderer never writes: it clips every pixel to the rectangle.
struct Strip<'a> {
    top: i16,
    rows: i16,
    width: usize,
    pixels: &'a mut [u16],
}

impl Framebuffer for Strip<'_> {
    fn rows(&self) -> core::ops::Range<i16> {
        self.top..self.top + self.rows
    }

    fn row_mut(&mut self, y: i16) -> &mut [u16] {
        let start = (y - self.top) as usize * self.width;
        &mut self.pixels[start..start + 240]
    }

    fn fill_span(&mut self, y: i16, x0: usize, x1: usize, color: u16) {
        self.fill_pattern(y, x0, x1, [color; 4]);
    }

    /// Eight pixels a store multiple: the screens' grounds and panels are
    /// most of a frame's pixels.
    fn fill_pattern(&mut self, y: i16, x0: usize, x1: usize, four: [u16; 4]) {
        let row = &mut self.row_mut(y)[x0..x1];
        // SAFETY: any bits are a valid u32, and a word covers two pixels.
        let (head, body, tail) = unsafe { row.align_to_mut::<u32>() };
        if let [p] = head {
            *p = four[x0 & 3];
        }
        if let [p] = tail {
            *p = four[(x1 - 1) & 3];
        }
        let at = x0 + head.len();
        let pair =
            |i: usize| u32::from(four[(at + i) & 3]) | u32::from(four[(at + i + 1) & 3]) << 16;
        let (a, b) = (pair(0), pair(2));
        let blocks = body.len() / 4;
        if blocks > 0 {
            // SAFETY: `blocks` stores of four words stay inside `body`.
            unsafe {
                core::arch::asm!(
                    "1:",
                    "stmia {p}!, {{r0, r1, r2, r3}}",
                    "subs {n}, #1",
                    "bne 1b",
                    p = inout(reg) body.as_mut_ptr() => _,
                    n = inout(reg) blocks => _,
                    in("r0") a,
                    in("r1") b,
                    in("r2") a,
                    in("r3") b,
                    options(nostack),
                );
            }
        }
        for (i, w) in body[blocks * 4..].iter_mut().enumerate() {
            *w = if i % 2 == 0 { a } else { b };
        }
    }
}

/// Renders `damage` a strip at a time and has the DMA send each strip
/// straight to the panel's window while the next renders.
#[inline(never)]
/// The EQ screens with their overlay missing: nothing under the header.
fn no_eq(_: &mut Scene<'_>, _: &Ui, _: &AppState<'_>, _: u32, _: &Fonts) {}

fn flush(
    scene: &Scene,
    damage: &Damage,
    fonts: &Fonts,
    bus: &mut Board,
    panel: &Panel,
    used: usize,
) {
    // SAFETY: the only borrow of WORK past the `used` words a cover's
    // decode keeps, for this call (no cover decodes during a
    // frame), which waits for the last transfer before it ends; WORK is
    // word-aligned, and every pixel sent is written by `fill` first.
    let free = unsafe {
        let work = &mut *(*WORK.0.get()).as_mut_ptr();
        let free = &mut work[used..];
        core::slice::from_raw_parts_mut(free.as_mut_ptr().cast::<u16>(), free.len() * 2)
    };
    // Two strips of an even number of pixels, each a row at least.
    let strip = (free.len() / 2) & !1;
    let mut strips = free.split_at_mut(strip);
    for &r in damage.rects() {
        // Even columns and widths: two pixels a DMA word, word-aligned.
        let x = r.x & !1;
        let width = ((r.right() + 1) & !1).min(240) - x;
        let (x, width) = (x as usize, width as usize);
        let most = ((strip - 240) / width + 1) as i16;
        let mut top = r.y;
        while top < r.bottom() {
            let rows = (r.bottom() - top).min(most);
            let pixels = &mut *strips.0;
            pixels[x..x + rows as usize * width].fill(0);
            let mut one = Damage::default();
            one.add(Rect::new(x as i16, top, width as i16, rows));
            let mut strip = Strip {
                top,
                rows,
                width,
                pixels,
            };
            render(scene, &one, &mut strip, fonts);
            let address = strip.pixels[x..].as_ptr() as u32;
            panel.send(
                bus,
                x as u16,
                top as u16,
                width as u16,
                rows as u16,
                address,
            );
            strips = (strips.1, strips.0);
            top += rows;
        }
    }
    panel.idle(bus);
}

/// Maps the Neo's keys onto the interface's buttons.
pub fn ladder_button(key: neo_hal::adc::Key) -> Button {
    match key {
        neo_hal::adc::Key::Up => Button::VolUp,
        neo_hal::adc::Key::Down => Button::VolDown,
    }
}
