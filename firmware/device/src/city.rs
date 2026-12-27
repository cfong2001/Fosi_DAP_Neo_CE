//! The library as a city (`neo_city`): Music opens it, and what a key asks
//! of it goes to the player here. Its map is a region of the index file,
//! made the first time it opens, a slice at a time while the music goes on,
//! and changed in place as songs are played and lists grow.
//!
//! The player's cover gives COVER up while the city shows:
//!
//! ```text
//! COVER, 72,200 bytes
//!        0  LOTS lots, the three windows on the map
//!   45,056  the plate a frame is drawn with
//!   61,536  Here: the lists, and the town or its build
//! ```
//!
//! A build has all before `Here` for its tables.
//!
//! Eight overlays share the work. "intro" flies to the city as the player
//! starts, over the first of the others. "land" opens the map, and builds it with
//! "streets" and "map". "town"
//! has the keys, the next song and the eye's way over the map, and "city"
//! draws what the eye sees: a frame takes these two in turn, and between them
//! "light", which has the colours and the sky ready. "capital" puts up the
//! buildings that show the settings, where one sees them.

use core::cell::Cell;
use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicU32, Ordering};

use neo_city::build::{self, Album, Build, Head, Song, Source, Step, list_stamp};
use neo_city::fence;
use neo_city::maps::LOTS;
use neo_city::plan::{self, CITIES, LISTS, Plan, ROOM, Seed};
#[cfg(neo_hand)]
use neo_city::plate::hand::Sheet;
use neo_city::plate::hand::TILES;
use neo_city::plate::{Lot, Plate, Swell, Tile};
use neo_city::town::{self, Act, At, Key, Line, Now, Text, Town, World};
use neo_city::{COLS, Disk, HEIGHT, WIDTH};
use neo_intro::{Room, Shot};
use neo_playback::Repeat;
use neo_playback::catalog::{self, By, Catalog, Group};
use neo_playback::library::{Card, Item, Scope};
use neo_playback::marks::{self, Auto};
use neo_ui::Ui;
use neo_ui::gfx::{Damage, Rect};
use neo_ui::scene::{Align, Buf, Label, Overflow, Paint, Scene, WAVE_PERIOD, render};
use neo_ui::state::{AppState, Command};
use neo_ui::text::{Face, Fonts};
use neo_ui::ui::Goes;

use super::{Strip, View, WORK, cover_bytes, start};
use crate::board::{Board, now_ms};
#[cfg(neo_hand)]
use crate::hand::{HAND, Hand};
use crate::library::{self, Library, Shy};

const PLATE_AT: usize = 2 * LOTS;
const HERE_AT: usize = PLATE_AT + size_of::<Plate>();
const _: () = assert!(HERE_AT.is_multiple_of(4) && PLATE_AT.is_multiple_of(align_of::<Plate>()));
const _: () = assert!(
    HERE_AT + size_of::<Here>() <= 2 * super::COVER_SIDE as usize * super::COVER_SIDE as usize
);
/// A build's slice of a pass, by how much it is shorter while the flight at
/// the start goes on, and how often it says how far it is.
const SLICE_MS: u32 = 40;
const LESS_MS: u32 = 30;
const TELL_MS: u32 = 400;
/// Sectors of the map a frame reads at most.
const READS: usize = 12;
/// Rows of the panel, and its tiles' columns.
const ROWS: usize = HEIGHT as usize;
/// Pixels of a tile's buffer: two of them fit WORK, one going to the panel
/// while the next is drawn. [`Strip`]'s rows start at the panel's first
/// column, so a tile lies as far in as its own first column.
const TILE: usize = COLS * ROWS + WIDTH;
const _: () = assert!(size_of::<Tile>() == 2 * COLS * ROWS && 2 * TILE <= 2 * super::WORK_WORDS);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// Not on show.
    Off,
    /// Lists read so far, one a pass.
    Lists(u8),
    /// The map is to be opened.
    Map,
    /// The land is being made, then what stands on it.
    Land,
    /// Its streets.
    Streets,
    Build,
    /// It is whole.
    Enter,
    Town,
}

/// What of the city stays while others have COVER.
pub struct City {
    stage: Stage,
    /// The place in the play order it follows, and the song there.
    song: Option<(usize, usize)>,
    /// Where one stood when it was last left.
    within: Option<town::Place>,
    /// The song that was played, and the next city it grows in.
    grows: Option<(u16, u8)>,
    told: u32,
    /// The flight at the start: since when, or one of the below.
    flight: Cell<u32>,
    /// For how long it has waited before the planet.
    waited: Cell<u32>,
    /// A frame of it was past [`neo_intro::ROOM`]: no later one needs that
    /// memory, whatever the clock says by then.
    past: Cell<bool>,
}

/// It is over, it is to begin, a key ended it, and there is no city to fly to.
const OVER: u32 = 0;
const READY: u32 = 1;
const LEFT: u32 = 2;
const HOME: u32 = 3;

impl City {
    /// The flight at the start goes on.
    #[inline(always)]
    pub fn flies(&self) -> bool {
        self.flight.get() != OVER
    }

    #[inline(always)]
    pub fn shows(&self) -> bool {
        self.stage != Stage::Off
    }

    /// Makes it anew: the world is another one.
    pub fn again(&mut self) {
        *self = City::new();
        self.flight.set(OVER);
    }

    /// As the player starts.
    pub const fn new() -> City {
        City {
            stage: Stage::Off,
            song: None,
            within: None,
            grows: None,
            told: 0,
            flight: Cell::new(READY),
            waited: Cell::new(0),
            past: Cell::new(false),
        }
    }

    /// Another card, or another index: the map is opened again.
    pub fn forget(&mut self) {
        if self.stage != Stage::Off {
            self.stage = Stage::Lists(0);
        }
        self.within = None;
    }
}

struct Lists {
    songs: [[u16; ROOM]; LISTS],
    n: [u8; LISTS],
}

#[expect(clippy::large_enum_variant, reason = "one, in COVER")]
enum What {
    Build(Build),
    Town(Town),
}

struct Here {
    lists: Lists,
    /// When one came down to it out of the air.
    landed: u32,
    /// The map's, once it is whole.
    head: MaybeUninit<Head>,
    what: MaybeUninit<What>,
}

/// COVER's bytes before `Here`, and `Here`, whose lists may not have been
/// read yet: any bytes are a list.
fn parts() -> (&'static mut [u8], &'static mut Here) {
    // SAFETY: COVER's only borrow while the city shows, which `follow_city`
    // sees to; each caller drops it before it returns. It is word-aligned,
    // and `Here` fits (above).
    unsafe {
        let (before, here) = cover_bytes().split_at_mut(HERE_AT);
        (before, &mut *here.as_mut_ptr().cast())
    }
}

/// The library as the map's makers ask for it.
struct Lib<'a> {
    library: &'static Library,
    lists: Option<&'a Lists>,
    catalog: Option<Catalog>,
    map: u64,
    /// The artist of the album asked for last, and which one that is.
    artist: (usize, Option<Group>),
}

impl<'a> Lib<'a> {
    #[inline(always)]
    fn new(lists: Option<&'a Lists>) -> Option<Lib<'a>> {
        let library = library::get();
        Some(Lib {
            library,
            lists,
            catalog: library.catalog(),
            map: library.map_at()?,
            artist: (0, None),
        })
    }

    #[inline(always)]
    fn words<'b>(&self, item: Item, which: usize, out: &'b mut [u8]) -> &'b str {
        let bytes = neo_rt::engine(|| self.library.text(item, which, out));
        core::str::from_utf8(bytes).unwrap_or("")
    }
}

impl Disk for Lib<'_> {
    fn read(&mut self, sector: u32, out: &mut [u8]) -> bool {
        Shy.read(self.map + 512 * u64::from(sector), out)
    }

    fn write(&mut self, sector: u32, block: &[u8; 512]) -> bool {
        library::write_map(self.map + 512 * u64::from(sector), block)
    }

    #[inline(always)]
    fn put(&mut self, sector: u32, words: &[u16]) -> bool {
        // SAFETY: the same bytes; the core has a word's lower one first, as
        // the card does.
        let bytes = unsafe { core::slice::from_raw_parts(words.as_ptr().cast(), 2 * words.len()) };
        library::write_map(self.map + 512 * u64::from(sector), bytes)
    }
}

impl Source for Lib<'_> {
    fn songs(&self) -> usize {
        self.library.index().tracks()
    }

    fn albums(&self) -> usize {
        self.library.index().albums()
    }

    #[inline(always)]
    fn stamp(&self) -> u32 {
        // Another world is another map.
        let (number, warm, rain) = self.library.settings.look.world;
        self.library.fingerprint()
            ^ number.wrapping_mul(0x9E37_79B1)
            ^ u32::from_le_bytes([rain as u8, warm as u8, 0, 0]).wrapping_mul(0x85EB_CA77)
    }

    fn song(&mut self, at: usize) -> Option<Song> {
        let index = self.library.index();
        let (ident, day) = index.stamp(&mut Shy, at)?;
        let size = index.entry(&mut Shy, at)?.location[1];
        Some(Song { ident, day, size })
    }

    fn album_of(&self, at: usize) -> Option<u16> {
        self.library.index().album_of(at)
    }

    fn album(&mut self, row: usize) -> Option<Album> {
        let c = self.catalog?;
        let album = c.album(&mut Shy, By::Artist, row)?;
        // The rows are asked for in order: the artist is this or a later one.
        let (mut i, mut group) = self.artist;
        if group.is_none_or(|g| usize::from(g.first) > row) {
            (i, group) = (0, c.group(&mut Shy, By::Artist, 0));
        }
        while group.is_some_and(|g| usize::from(g.first) + usize::from(g.count) <= row) {
            i += 1;
            group = c.group(&mut Shy, By::Artist, i);
        }
        self.artist = (i, group);
        let mut text = [0; 64];
        let item = Item::Album(album.text);
        Some(Album {
            id: album.id,
            artist: i as u16,
            family: plan::family(self.words(item, catalog::GENRE, &mut text)),
            letter: plan::letter(self.words(item, catalog::ARTIST, &mut text)),
        })
    }

    fn marks(&mut self, part: usize, each: &mut dyn FnMut(u32, u16)) -> bool {
        let mut block = [0; 512];
        if let Some(at) = self.library.marks_at()
            && Shy.read(at + 512 * part as u64, &mut block)
        {
            marks::each(&block, each);
        }
        part + 1 < marks::SECTORS
    }

    #[inline(always)]
    fn list(&mut self, list: usize, out: &mut [u16]) -> usize {
        let Some(lists) = self.lists else {
            return 0;
        };
        let n = usize::from(lists.n[list]).min(out.len());
        out[..n].copy_from_slice(&lists.songs[list][..n]);
        n
    }
}

impl World for Lib<'_> {
    #[inline(always)]
    fn list(&mut self, list: usize, out: &mut [u16]) -> usize {
        Source::list(self, list, out)
    }

    fn name(&mut self, list: usize, out: &mut Line) {
        let name = match list {
            0 => neo_ui::state::Auto::Favourites,
            n => neo_ui::state::Auto::Made(n as u8 - 1),
        };
        out.put(name.name());
    }

    fn text(&mut self, song: u16, what: Text, out: &mut Line) {
        let mut text = [0; 63];
        let which = match what {
            Text::Title => 1,
            Text::Album => 2,
            Text::Artist => 3,
        };
        let song = Item::Track(song.into());
        out.put(match (self.words(song, which, &mut text), what) {
            ("", Text::Title) => self.words(song, 0, &mut text),
            (words, _) => words,
        });
    }
}

/// `list` as the marks name it: the favourites, then the made ones.
fn auto(list: u8) -> Auto {
    match list {
        0 => Auto::Favourites,
        n => Auto::Made(n - 1),
    }
}

crate::overlay! {
    /// The land the cities stand on, as it is made.
    static LAND: LandTable = "land", LandTable { list, open, build: earth, touch, shuffle };
}

struct LandTable {
    list: fn(u8),
    open: fn(u32) -> Stage,
    build: fn(u32) -> Stage,
    touch: fn(&mut City),
    shuffle: fn(u32) -> Option<usize>,
}

/// Blows the flight's name up, for its first frame. "intro" is full.
fn name() {
    // SAFETY: COVER before `Here`, of any bytes, and aligned as a `Room` is.
    let room = unsafe { &mut *parts().0.as_mut_ptr().cast::<Room>() };
    room.make();
}

crate::overlay! {
    /// The city's map: whether the card's is this library's, and its build.
    static MAP: MapTable = "map", MapTable { build };
}

struct MapTable {
    build: fn(u32) -> Stage,
}

crate::overlay! {
    /// The cities' streets, as they are laid out.
    static STREETS: StreetsTable = "streets", StreetsTable { build: lay };
}

struct StreetsTable {
    build: fn(u32) -> Stage,
}

/// Which part of the code goes on with a build.
#[inline(always)]
fn next(build: &Build) -> Stage {
    if build.on_land() {
        Stage::Land
    } else if build.on_streets() {
        Stage::Streets
    } else {
        Stage::Build
    }
}

/// Keeps the list opened last as list `n`.
fn list(n: u8) {
    let lists = &mut parts().1.lists;
    let songs = library::get().listed();
    let few = songs.len().min(ROOM);
    lists.songs[usize::from(n)][..few].copy_from_slice(&songs[..few]);
    lists.n[usize::from(n)] = few as u8;
}

/// Looks at the card's map: whole, or what there is to build.
fn open(now: u32) -> Stage {
    let (_, here) = parts();
    here.landed = now.wrapping_sub(MIST_MS);
    let Some(mut lib) = Lib::new(Some(&here.lists)) else {
        return Stage::Off;
    };
    // No song, no city: the lists say so.
    if Source::songs(&lib) == 0 {
        return Stage::Off;
    }
    let build = match read_head(&mut lib) {
        Some(head) => {
            here.head.write(head);
            let lists = &here.lists;
            let same = |l: usize| head.lists[l] == list_stamp(&lists.songs[l][..lists.n[l].into()]);
            let build = Build::villages(plan_of(&lib), head);
            if (0..LISTS).all(same) {
                here.what.write(What::Build(build));
                return Stage::Enter;
            }
            build
        }
        None => Build::new(plan_of(&lib), &lib),
    };
    here.what.write(What::Build(build));
    Stage::Build
}

/// The build and the memory it works in.
#[inline(always)]
fn building<'a>(
    before: &'a mut [u8],
    what: &'a mut MaybeUninit<What>,
) -> Option<(&'a mut Build, &'a mut [u16])> {
    // SAFETY: `open` wrote it, and COVER before `Here` is whole words of any
    // value.
    let (what, words) = unsafe {
        (
            what.assume_init_mut(),
            core::slice::from_raw_parts_mut(before.as_mut_ptr().cast(), HERE_AT / 2),
        )
    };
    match what {
        What::Build(build) => Some((build, words)),
        What::Town(_) => None,
    }
}

/// [`build`] while it is at the land.
fn earth(now: u32) -> Stage {
    ground(now, Build::on_land, Build::earth)
}

/// [`build`] while it is at the streets.
fn lay(now: u32) -> Stage {
    ground(now, Build::on_streets, Build::lay)
}

/// A slice of steps that need nothing of the library.
#[inline(always)]
fn ground(
    now: u32,
    on: fn(&Build) -> bool,
    step: fn(&mut Build, &mut dyn Disk, &mut [u16]) -> Step,
) -> Stage {
    let (before, here) = parts();
    let (Some(mut disk), Some((build, words))) = (Lib::new(None), building(before, &mut here.what))
    else {
        return Stage::Off;
    };
    while on(build) && now_ms().wrapping_sub(now) < SLICE_MS {
        if step(build, &mut disk, words) == Step::Failed {
            return Stage::Off;
        }
    }
    next(build)
}

/// Goes on with the build that [`open`] began, for a slice from `now` on.
fn build(now: u32) -> Stage {
    let (before, here) = parts();
    let (Some(mut source), Some(mut disk)) =
        (Lib::new(Some(&here.lists)), Lib::new(Some(&here.lists)))
    else {
        return Stage::Off;
    };
    let Some((build, words)) = building(before, &mut here.what) else {
        return Stage::Off;
    };
    while next(build) == Stage::Build {
        match build.step(&mut source, &mut disk, words) {
            Step::Working if now_ms().wrapping_sub(now) < SLICE_MS => {}
            Step::Working => return Stage::Build,
            Step::Done => {
                return match read_head(&mut disk) {
                    Some(head) => {
                        here.head.write(head);
                        Stage::Enter
                    }
                    None => Stage::Off,
                };
            }
            Step::Failed => return Stage::Off,
        }
    }
    next(build)
}

#[inline(always)]
fn plan_of(lib: &Lib) -> Plan {
    let (number, warm, rain) = lib.library.settings.look.world;
    let number = if number == 0 {
        lib.library.card()
    } else {
        number
    };
    let seed = Seed {
        number,
        warm: warm.into(),
        rain: rain.into(),
    };
    Plan::new(Source::songs(lib), seed)
}

/// The head of the card's map, if it is this library's.
#[inline(always)]
fn read_head(lib: &mut Lib) -> Option<Head> {
    let (stamp, songs) = (Source::stamp(lib), Source::songs(lib));
    Head::read(lib).filter(|h| h.stamp == stamp && h.songs as usize == songs)
}

/// Now, and the music's levels while it is heard. Says what to do next.
type Go = fn(u32, Option<&[u8; neo_city::plate::BANDS]>) -> u8;

/// The capital has something to put up, or a neighborhood no dots round it.
const RISES: u8 = 1;
/// A room needs its words, which show in the next frame.
const ASKS: u8 = 2;

struct TownTable {
    enter: fn(&mut City, u32),
    follow: fn(&City, u32),
    go: Go,
    key: fn(&mut City, Key, u32) -> Act,
}

crate::overlay! {
    /// The city's keys, its songs and its shuffle, and the eye's way over it
    /// from frame to frame.
    static TOWN: TownTable = "town", TownTable {
        enter,
        follow,
        go,
        key,
    };
}

/// The town in place of the build, whose plan it takes. Its own function, so
/// that what it needs of the stack is free again once the town reads the card.
#[inline(never)]
fn raise<'a>(
    head: &MaybeUninit<Head>,
    what: &'a mut MaybeUninit<What>,
    now: u32,
) -> Option<&'a mut Town> {
    // SAFETY: `Stage::Enter` comes after both were written.
    let (head, was) = unsafe { (head.assume_init_ref(), what.assume_init_ref()) };
    let plan = match was {
        What::Build(build) => build.plan,
        What::Town(town) => town.plan,
    };
    match what.write(What::Town(Town::new(&plan, head, now))) {
        What::Town(town) => Some(town),
        What::Build(_) => None,
    }
}

/// The map is whole: the town over it.
fn enter(city: &mut City, now: u32) {
    let (_, here) = parts();
    city.stage = Stage::Off;
    let Some(mut lib) = Lib::new(Some(&here.lists)) else {
        return;
    };
    let Some(town) = raise(&here.head, &mut here.what, now) else {
        return;
    };
    town.enter(&mut lib);
    city.stage = Stage::Town;
    if let Some(place) = city.within {
        town.resume(place, city.song.is_some(), &mut lib);
    }
    follow_song(city, town, &mut lib, now);
    town.arrive();
}

/// Another song plays, or this one in another order.
fn follow(city: &City, now: u32) {
    let (_, here) = parts();
    // SAFETY: called in `Stage::Town` alone.
    if let (What::Town(town), Some(mut lib)) = (
        unsafe { here.what.assume_init_mut() },
        Lib::new(Some(&here.lists)),
    ) {
        follow_song(city, town, &mut lib, now);
    }
}

#[inline(never)]
fn follow_song(city: &City, town: &mut Town, lib: &mut Lib, now: u32) {
    if let Some((place, song)) = city.song {
        let next = library::get().position_at(place + 1);
        let next = next.filter(|&n| n < Source::songs(lib)).map(|n| n as u16);
        town.follow(song as u16, next, now, lib);
    }
}

/// Moves the eye and the lights on to `now`, reads what it comes to see, and
/// has the words written. What to do next.
fn go(now: u32, levels: Option<&[u8; neo_city::plate::BANDS]>) -> u8 {
    #[cfg(feature = "meter")]
    meter::mark(0);
    let (lots, here) = parts();
    // SAFETY: called in `Stage::Town` alone; LOTS lots of any
    // value, and WORK as bytes: no cover decodes while the city has COVER, and
    // the last frame's strips have gone.
    let (what, lots, buffer) = unsafe {
        (
            here.what.assume_init_mut(),
            core::slice::from_raw_parts_mut(lots.as_mut_ptr().cast::<Lot>(), LOTS),
            core::slice::from_raw_parts_mut((*WORK.0.get()).as_mut_ptr().cast::<u8>(), 512 * READS),
        )
    };
    if let (What::Town(town), Some(mut lib)) = (what, Lib::new(Some(&here.lists))) {
        if town.asks(now) {
            return ASKS;
        }
        town.frame(&Now { now, levels }, &mut lib, lots, buffer);
        let more = town.rises() || town.unfenced();
        return if more { RISES } else { 0 };
    }
    0
}

fn key(city: &mut City, key: Key, now: u32) -> Act {
    let (_, here) = parts();
    let Some(mut lib) = Lib::new(Some(&here.lists)) else {
        return Act::Home;
    };
    // SAFETY: `View::city_key` calls this in `Stage::Town` alone.
    match unsafe { here.what.assume_init_mut() } {
        What::Town(town) => {
            let act = town.key(key, now, &mut lib);
            city.within = Some(town.place());
            act
        }
        What::Build(_) => Act::Home,
    }
}

/// The song in `City::grows` was played: its building grows in the next city
/// if the city is on show, or a frame would take as long as three, and
/// otherwise in all that are left. Before the start's flight it makes that
/// its name.
#[inline(never)]
fn touch(city: &mut City) {
    if city.flight.get() == READY {
        name();
    }
    let Some((song, from)) = city.grows.take() else {
        return;
    };
    // No list is asked for: COVER may be another's.
    let Some(mut lib) = Lib::new(None) else {
        return;
    };
    if city.stage == Stage::Town {
        // SAFETY: the stage says a town is there. It has the plan,
        // whose coast takes 8 ms to make, and the head was looked at.
        if let What::Town(town) = unsafe { parts().1.what.assume_init_mut() }
            && let Some((spot, _)) =
                build::touch(&mut lib, &town.plan, from.into(), song.into(), true)
        {
            town.changed_at(spot);
        }
        city.grows = (from + 1 < CITIES as u8).then_some((song, from + 1));
    } else if read_head(&mut lib).is_some() {
        let plan = plan_of(&lib);
        for order in from.into()..CITIES {
            build::touch(&mut lib, &plan, order, song.into(), true);
        }
    }
}

/// Puts a shuffle by neighborhood past the play order, for
/// [`library::ordered`]: how many songs. A large library is hundreds of reads,
/// so outside the engine lock. Of one too large for two orders it is a part.
fn shuffle(seed: u32) -> Option<usize> {
    let (_, here) = parts();
    let mut lib = Lib::new(Some(&here.lists))?;
    // SAFETY: called in `Stage::Town` alone.
    let What::Town(Town { plan, head, .. }) = (unsafe { here.what.assume_init_ref() }) else {
        return None;
    };
    let spare = library::get_mut().spare();
    let songs = (plan.songs as usize).min(spare.len() / 4 * 3);
    let (out, scratch) = spare.split_at_mut(songs);
    if scratch.is_empty() {
        return None;
    }
    town::shuffle(&mut lib, plan, head, seed, scratch, out)
}

struct LightTable {
    start: for<'a> fn(&mut Scene<'a>, &AppState<'a>),
    wait: fn(&mut Scene<'_>, bool),
}

crate::overlay! {
    /// The colours of a frame, its sky, and what hangs in it.
    static LIGHT: LightTable = "light", LightTable {
        start: light,
        wait,
    };
}

/// The screen while there is no town yet: how far its build is, if it is
/// `ready` to say. Its words are copied, as the overlay goes before they show.
fn wait(scene: &mut Scene<'_>, ready: bool) {
    // SAFETY: the caller's `ready` says a build or a town is there.
    let part = match ready.then(|| unsafe { parts().1.what.assume_init_ref() }) {
        Some(What::Build(build)) => build.part(),
        _ => 0,
    };
    scene.push(Rect::SCREEN, Paint::Fill(0));
    for (y, words, face, color) in [
        (132, "Building your city", Face::Body, 0xFFFF),
        (182, "Once for this card", Face::Small, 0x8C71),
    ] {
        let words = Label::Buf(Buf::format(format_args!("{words}")));
        centred(scene, y, words, face, color);
    }
    scene.push(Rect::new(40, 164, 160, 6), Paint::Fill(0x2945));
    let done = (160 * part / 256) as i16;
    scene.push(Rect::new(40, 164, done.max(2), 6), Paint::Fill(0xFEE0));
}

/// Has the plate and the words ready for the frame that follows.
fn light<'a>(scene: &mut Scene<'a>, state: &AppState<'a>) {
    #[cfg(feature = "meter")]
    meter::mark(1);
    let (before, here) = parts();
    let (lots, plate) = before.split_at_mut(PLATE_AT);
    // SAFETY: called in `Stage::Town` alone; LOTS lots, a `Plate` and, behind the
    // tiles, a `Swell` of any value: WORK is free as in `frame`.
    let (lots, plate, swell, what) = unsafe {
        let work = (*WORK.0.get()).as_mut_ptr().cast::<u8>();
        (
            core::slice::from_raw_parts(lots.as_ptr().cast::<Lot>(), LOTS),
            &mut *plate.as_mut_ptr().cast::<Plate>(),
            &mut *work.add(SHOT_AT).cast::<Swell>(),
            here.what.assume_init_mut(),
        )
    };
    if let What::Town(town) = what {
        town.label();
        let mut seen = town.scene(lots);
        seen.1 = seen.1.back(mist(here.landed));
        plate.roll(&seen.2, swell);
        town.trail(&seen.0, plate);
        plate.start(&seen.0, &seen.1, &seen.2);
        words(scene, town, state);
    }
    // What a frame takes turns with, then what some of them need.
    let library = library::get_mut();
    if library.ready() {
        crate::overlay::keep(
            &["town", "city", "light", "capital", "browse"],
            library.spare(),
        );
    }
    #[cfg(feature = "meter")]
    meter::show(scene);
}

struct IntroTable {
    fly: Fly,
}

type Fly = fn(&City, u32, &Fonts, &mut Scene<'_>, (&mut Board, &neo_hal::panel::Panel));

crate::overlay! {
    /// The flight at the start: `neo_intro`.
    static INTRO: IntroTable = "intro", IntroTable { fly: flight };
}

/// Behind the two tiles in WORK: the moment of the flight that is drawn, and
/// later the sea's waves as they are worked out.
const SHOT_AT: usize = (4 * TILE).next_multiple_of(4);
const _: () = assert!(size_of::<Room>() <= HERE_AT && align_of::<Room>() <= 4);
const _: () = assert!(SHOT_AT + size_of::<Shot>() <= 4 * super::WORK_WORDS);
const _: () = assert!(SHOT_AT + size_of::<Swell>() <= 4 * super::WORK_WORDS);
const _: () = assert!(512 * READS <= SHOT_AT && size_of::<fence::Room>() <= SHOT_AT);

/// When the last frame of the city was, in half milliseconds, and in the
/// lowest bit which half of its columns it drew ([`frame`]).
static LAST: AtomicU32 = AtomicU32::new(0);
/// A frame no longer ago is still on the panel.
const FRESH_MS: u32 = 150;

/// How long the map takes to come out of the air.
const MIST_MS: u32 = 960;

/// How much of 32 of the air is still over the map.
#[inline(always)]
fn mist(landed: u32) -> i32 {
    MIST_MS
        .saturating_sub(now_ms().wrapping_sub(landed))
        .div_ceil(MIST_MS / 32) as i32
}

/// A frame of the flight.
#[cfg_attr(all(target_os = "none", not(clippy)), optimize(size))]
fn flight(
    city: &City,
    now: u32,
    fonts: &Fonts,
    scene: &mut Scene<'_>,
    (bus, panel): (&mut Board, &neo_hal::panel::Panel),
) {
    let library = library::get();
    let was = city.flight.get();
    let next = if !library.ready() && !library.coming_up() {
        // No card.
        HOME
    } else if was == LEFT || !library.settings.look.motion {
        OVER
    } else {
        was.max(HOME + 1)
    };
    city.flight.set(next);
    if next <= HOME {
        return;
    }
    // SAFETY: COVER before `Here`, of any bytes, and aligned as a `Room` is:
    // `follow_city` has no build there before `ROOM`.
    let room = unsafe { &mut *parts().0.as_mut_ptr().cast::<Room>() };
    if was == READY {
        city.flight.set(now.max(HOME + 1));
    }
    // It waits before the planet until there is a city to come down to.
    let waited = city.waited.get();
    let mut ms = now.wrapping_sub(city.flight.get() + waited) as i32;
    let more = if city.stage == Stage::Town {
        0
    } else {
        (ms - neo_intro::NEAR).max(0)
    };
    ms -= more;
    let waited = waited + more as u32;
    city.waited.set(waited);
    let (_, here) = parts();
    if ms >= neo_intro::END {
        here.landed = now;
        city.flight.set(OVER);
        return;
    }
    scene.clear();
    if more > 0 && waited > 700 {
        let part = match city.stage {
            // SAFETY: these stages come after `open` wrote it.
            Stage::Land | Stage::Streets | Stage::Build => {
                match unsafe { here.what.assume_init_ref() } {
                    What::Build(build) => Some(build.part()),
                    What::Town(_) => None,
                }
            }
            _ => None,
        };
        let text = if part.is_some() {
            "Building your city"
        } else {
            "Reading your card"
        };
        centred(scene, 262, Label::Str(text), Face::Body, BRIGHT);
        if let Some(part) = part {
            scene.push(Rect::new(40, 292, 160, 4), Paint::Fill(0x2945));
            let done = (160 * part / 256) as i16;
            scene.push(Rect::new(40, 292, done.max(2), 4), Paint::Fill(0xFEE0));
        }
    }
    // SAFETY: WORK is free, as no cover decodes while the city has COVER, and
    // the last frame's strips have gone. Two tiles, and a `Shot` whose
    // zeros are one.
    let (pixels, shot) = unsafe {
        let work = (*WORK.0.get()).as_mut_ptr().cast::<u8>();
        let shot = work.add(SHOT_AT).cast::<Shot>();
        shot.write_bytes(0, 1);
        (
            core::slice::from_raw_parts_mut(work.cast::<u16>(), 2 * TILE),
            &mut *shot,
        )
    };
    city.past.set(ms >= neo_intro::ROOM);
    shot.set(ms, waited as i32, room);
    let mut edges = neo_intro::NO_EDGES;
    let mut tiles = pixels.split_at_mut(TILE);
    for tile in 0..TILES {
        let left = tile as usize * COLS;
        shot.draw(room, &mut edges, left, tile_at(tiles.0, tile));
        put(scene, fonts, (&mut *bus, panel), left, tiles.0);
        tiles = (tiles.1, tiles.0);
    }
    panel.idle(bus);
    scene.clear();
}

struct CityTable {
    frame: Frame,
}

/// The app state, the panel, and whether `Here` has a build or a town. Says
/// whether core 1 waits for the drawing code.
type Frame = for<'a> fn(
    &Ui,
    &AppState<'a>,
    u32,
    &Fonts,
    &mut Scene<'a>,
    (&mut Board, &neo_hal::panel::Panel),
    bool,
) -> bool;

crate::overlay! {
    /// A frame of the city.
    static CITY: CityTable = "city", CityTable { frame };
}

/// The last tiles of a frame, which core 0 leaves to core 1.
#[cfg(neo_hand)]
const NEAR: u32 = 3;

#[inline(never)]
fn frame<'a>(
    ui: &Ui,
    state: &AppState<'a>,
    now: u32,
    fonts: &Fonts,
    scene: &mut Scene<'a>,
    (bus, panel): (&mut Board, &neo_hal::panel::Panel),
    ready: bool,
) -> bool {
    let (before, here) = parts();
    let (lots, plate) = before.split_at_mut(PLATE_AT);
    // SAFETY: LOTS lots of any value, a `Plate` that [`light`] filled before
    // this, both aligned (above); WORK is free, as no cover decodes while
    // the city has COVER, and the last frame's strips have gone.
    let (lots, plate, work) = unsafe {
        (
            core::slice::from_raw_parts_mut(lots.as_mut_ptr().cast::<Lot>(), LOTS),
            &mut *plate.as_mut_ptr().cast::<Plate>(),
            &mut *(*WORK.0.get()).as_mut_ptr(),
        )
    };
    let mist = mist(here.landed);
    // SAFETY: the caller's `ready` says a build or a town is there.
    let what = ready.then(|| unsafe { here.what.assume_init_mut() });
    let mut seen = match what {
        Some(What::Town(town)) => {
            let town = &*town;
            let mut seen = town.scene(lots);
            seen.1 = seen.1.back(mist);
            // Its string would leave with the overlay the other words are of.
            if town.says(now) {
                scene.push(Rect::new(14, 8, 212, 28), Paint::Fill(0x0841));
                centred(scene, 12, Label::Str(town::EMPTY), Face::Body, BRIGHT);
            }
            Some(seen)
        }
        _ => None,
    };
    if mist > 0 && seen.is_some() {
        // The names are not where they will be.
        scene.clear();
    }
    neo_ui::screens::over_city(scene, ui, state, now);
    // SAFETY: WORK again, now for two tiles, each written before it is sent,
    // and sent before it is written again.
    let pixels =
        unsafe { core::slice::from_raw_parts_mut(work.as_mut_ptr().cast::<u16>(), 2 * TILE) };
    let mut tiles = pixels.split_at_mut(TILE);
    #[cfg(neo_hand)]
    let mut hand = seen.as_ref().and_then(|(city, eye, shine)| {
        let sheet = Sheet::new(city, eye, shine);
        Hand::lend(bus, plate, &sheet, city.grids.map(|g| g.lots))
    });
    // Alone, core 0 draws every other column, and in the next frame those
    // between: the panel keeps what it is not sent.
    let last = LAST.load(Ordering::Relaxed);
    let mut half = 0;
    if let Some((_, _, shine)) = &mut seen {
        #[cfg(neo_hand)]
        let alone = hand.is_none();
        #[cfg(not(neo_hand))]
        let alone = true;
        if alone && !shine.coarse && (now << 1).wrapping_sub(last) < 2 * FRESH_MS {
            half = 1 + (last & 1) as u8;
        }
        shine.half = half;
        LAST.store(now << 1 | !last & 1, Ordering::Relaxed);
    }
    let misty = mist > 0 && seen.is_some();
    let mut lines = Lines::NONE;
    let finish = |tile: u32, pixels: &mut [u16]| {
        if misty {
            neo_intro::mist(tile_at(pixels, tile), mist as u32);
        }
        words_over(scene, fonts, tile as usize * COLS, pixels);
    };
    let whole = |bus: &mut Board, tile: u32, pixels: &mut [u16]| {
        let left = tile as usize * COLS;
        let at = pixels[left..].as_ptr() as u32;
        panel.send(bus, left as u16, 0, COLS as u16, ROWS as u16, at);
    };
    // Core 1's tiles come from the first on, core 0's from the last back.
    #[cfg_attr(not(neo_hand), allow(unused_mut))]
    let (mut first, mut last) = (0, TILES);
    while first < last {
        #[cfg(neo_hand)]
        if let Some(h) = &mut hand {
            if h.take(bus, first, tile_at(tiles.0, first)) {
                finish(first, tiles.0);
                whole(bus, first, tiles.0);
                first += 1;
                tiles = (tiles.1, tiles.0);
                continue;
            }
            // Core 1 is quicker at the last few than core 0 would be, unless
            // its decoder keeps it.
            let near = last - first <= NEAR && !h.slow();
            if near || !h.leaves(last - 1) {
                if h.lost(bus) {
                    hand = None;
                }
                continue;
            }
        }
        last -= 1;
        if let Some((city, eye, shine)) = &seen {
            let left = last as usize * COLS;
            plate.draw((city, eye, shine), left, tile_at(tiles.0, last), || {
                lines.send(bus, panel);
                // The panel does not wait for this one: what core 1 has done
                // by now goes to it.
                #[cfg(neo_hand)]
                if let Some(h) = &mut hand
                    && first < last
                    && !panel.busy(bus)
                    && h.take(bus, first, tile_at(tiles.1, first))
                {
                    finish(first, tiles.1);
                    whole(bus, first, tiles.1);
                    first += 1;
                }
            });
        }
        finish(last, tiles.0);
        if half == 0 {
            whole(bus, last, tiles.0);
            tiles = (tiles.1, tiles.0);
        } else {
            lines.all(bus, panel);
            let left = last as usize * COLS;
            lines = Lines::of(tile_at(tiles.0, last), left, half, tiles.1);
        }
    }
    lines.all(bus, panel);
    scene.clear();
    ready && wanted(bus)
}

/// Whether a program waits for the code that draws on core 1.
#[inline(always)]
fn wanted(bus: &mut Board) -> bool {
    #[cfg(neo_hand)]
    return Hand::wanted(bus);
    #[cfg(not(neo_hand))]
    {
        _ = bus;
        false
    }
}

/// Every other column of a tile on its way to the panel, each a transfer.
struct Lines {
    /// The next one's column of the panel, and where they end.
    next: usize,
    end: usize,
    /// The next one's address.
    at: u32,
}

impl Lines {
    const NONE: Lines = Lines {
        next: 0,
        end: 0,
        at: 0,
    };

    /// Has them all sent, and waits for the panel.
    #[inline(always)]
    fn all(&mut self, bus: &mut Board, panel: &neo_hal::panel::Panel) {
        while self.send(bus, panel) {}
        panel.idle(bus);
    }

    /// Puts the columns of `half` one after another in `to`: half the screen
    /// goes this way each frame, so four rows a turn and two pixels a word.
    #[inline(always)]
    fn of(tile: &Tile, left: usize, half: u8, to: &mut [u16]) -> Lines {
        const ROW: usize = size_of::<[u16; COLS]>();
        let first = usize::from(half) - 1;
        assert!(to.len() >= COLS / 2 * ROWS);
        let mut out = to.as_mut_ptr().cast::<u32>();
        for x in (first..COLS).step_by(2) {
            let from = tile.as_ptr().cast::<u16>();
            // SAFETY: column `x` of ROWS rows, and as much of `to`, which is
            // of whole words.
            unsafe {
                core::arch::asm!(
                    "2:",
                    "ldrh {a}, [{from}]",
                    "ldrh {b}, [{from}, #{row}]",
                    "ldrh {c}, [{from}, #2 * {row}]",
                    "ldrh {d}, [{from}, #3 * {row}]",
                    "adds {from}, #4 * {row}",
                    "orr {a}, {a}, {b}, lsl #16",
                    "orr {c}, {c}, {d}, lsl #16",
                    "strd {a}, {c}, [{out}], #8",
                    "subs {n}, #4",
                    "bne 2b",
                    from = inout(reg) from.add(x) => _,
                    out = inout(reg) out,
                    n = inout(reg) ROWS => _,
                    a = out(reg) _, b = out(reg) _, c = out(reg) _, d = out(reg) _,
                    row = const ROW,
                    options(nostack),
                );
            }
        }
        Lines {
            next: left + first,
            end: left + COLS,
            at: to.as_ptr() as u32,
        }
    }

    /// Has the next one sent if the panel takes it. Whether there was one.
    #[inline(never)]
    fn send(&mut self, bus: &mut Board, panel: &neo_hal::panel::Panel) -> bool {
        if self.next >= self.end {
            return false;
        }
        if !panel.busy(bus) {
            panel.send(bus, self.next as u16, 0, 1, ROWS as u16, self.at);
            self.next += 2;
            self.at += 2 * ROWS as u32;
        }
        true
    }
}

/// A tile in its buffer: where [`Strip`] looks for it.
fn tile_at(pixels: &mut [u16], tile: u32) -> &mut Tile {
    let left = tile as usize * COLS;
    let tile = &mut pixels[left..left + COLS * ROWS];
    // SAFETY: as many pixels, and arrays of arrays of them have no gaps.
    unsafe { &mut *tile.as_mut_ptr().cast::<Tile>() }
}

/// [`over`], out of line.
#[inline(never)]
fn words_over(scene: &Scene<'_>, fonts: &Fonts, left: usize, pixels: &mut [u16]) {
    over(scene, fonts, left, pixels);
}

/// Puts the words over a tile and has the DMA send it.
#[inline(always)]
fn put(
    scene: &Scene<'_>,
    fonts: &Fonts,
    (bus, panel): (&mut Board, &neo_hal::panel::Panel),
    left: usize,
    pixels: &mut [u16],
) {
    let address = pixels[left..].as_ptr() as u32;
    over(scene, fonts, left, pixels);
    panel.send(bus, left as u16, 0, COLS as u16, ROWS as u16, address);
}

/// The words over a tile.
#[inline(always)]
fn over(scene: &Scene<'_>, fonts: &Fonts, left: usize, pixels: &mut [u16]) {
    let mut one = Damage::default();
    one.add(Rect::new(left as i16, 0, COLS as i16, ROWS as i16));
    let mut strip = Strip {
        top: 0,
        rows: ROWS as i16,
        width: COLS,
        pixels,
    };
    render(scene, &one, &mut strip, fonts);
}

/// A line of words in the middle. Two overlays have it, each its own.
#[inline(always)]
fn centred<'a>(scene: &mut Scene<'a>, y: i16, text: Label<'a>, face: Face, color: u16) {
    scene.push(
        Rect::new(12, y, 216, 22),
        Paint::Text {
            text,
            face,
            color,
            align: Align::Center,
            overflow: Overflow::Ellipsis,
        },
    );
}

const BRIGHT: u16 = 0xFFFF;

/// A line of words with a dark edge, as what is behind them may be bright.
#[inline(never)]
fn edged<'a>(scene: &mut Scene<'a>, at: Rect, text: Label<'a>, face: Face, align: Align) {
    // The three dark ones are on every side of the bright one.
    for (x, y, color) in [(-1, -1, 0), (1, 0, 0), (0, 1, 0), (0, 0, BRIGHT)] {
        scene.push(
            Rect::new(at.x + x, at.y + y, at.w, at.h),
            Paint::Text {
                text,
                face,
                color,
                align,
                overflow: Overflow::Ellipsis,
            },
        );
    }
}

/// Room for a line in the middle of `x`, its letters `wide` at most: no wider
/// than it needs, as each tile it is in measures it again.
#[inline(always)]
fn around(x: i16, y: i16, text: &str, wide: i16) -> Rect {
    let w = (text.len() as i16 * wide).min(228);
    Rect::new(x - w / 2, y, w, 22)
}

/// What stands over the city: the other places' names, the words on the one
/// one is at, and of the song playing how far it is. No string of its own,
/// which would leave with the overlay.
#[inline(never)]
fn words<'a>(scene: &mut Scene<'a>, town: &'static Town, state: &AppState<'a>) {
    let mut say = |x: i16, y: i16, text: &'static str, face: Face, wide: i16| {
        let at = around(x, y, text, wide);
        edged(scene, at, Label::Str(text), face, Align::Center);
    };
    for (name, x, y) in town.signs() {
        say(x, y, name, Face::Small, 10);
    }
    // From the last line up.
    let (x, mut y) = town.tag;
    for (i, line) in town.words.iter().enumerate().rev() {
        if i == 0 {
            say(x, y - 21, line.as_str(), Face::Body, 14);
        } else if !line.is_empty() {
            y -= 17;
            say(x, y, line.as_str(), Face::Small, 10);
        }
    }
    if town.at() == At::Playing && state.playing.as_ref().is_some_and(|np| !np.playing) {
        // Copied, as this overlay goes before the words show.
        let text = Label::Buf(Buf::format(format_args!("Paused")));
        let at = around(x, y - 38, "Paused", 10);
        edged(scene, at, text, Face::Small, Align::Center);
    }
    if let Some(time) = neo_ui::screens::clock(state) {
        let at = Rect::new(12, 6, 80, 18);
        edged(scene, at, Label::Buf(time), Face::Small, Align::Left);
    }
    if let Some(b) = state.battery {
        for (by, ink) in [(1, 0), (0, BRIGHT)] {
            scene.push(
                Rect::new(201 + by, 8 + by, 27, 13),
                Paint::Battery {
                    percent: b.percent,
                    charging: b.charging,
                    ink,
                },
            );
        }
    }
    if let (At::Playing, Some(np)) = (town.at(), &state.playing) {
        let all = np.duration_ms.max(1);
        let part = np.elapsed_ms.min(all);
        for (by, played, unplayed) in [(1, 0, 0), (0, BRIGHT, 0xBDF7)] {
            scene.push(
                Rect::new(14 + by, 288 + by, 212, 12),
                Paint::Wave {
                    fraction: (u64::from(part) * 1_000 / u64::from(all)) as u16,
                    phase: (part / 40 % WAVE_PERIOD as u32) as u8,
                    swell: if np.playing { 255 } else { 0 },
                    played,
                    unplayed,
                },
            );
        }
        for (ms, x, align) in [(part, 14, Align::Left), (np.duration_ms, 166, Align::Right)] {
            let s = ms / 1_000;
            let time = Buf::format(format_args!("{}:{:02}", s / 60, s % 60));
            let at = Rect::new(x, 301, 60, 18);
            edged(scene, at, Label::Buf(time), Face::Small, align);
        }
    }
}

impl View {
    /// Whether the city has COVER: it does while it shows. Then reads, makes
    /// or follows what it needs, a slice a pass.
    pub(super) fn follow_city(&mut self, song: Option<usize>, place: usize) -> bool {
        let on = self.ui.city() && !self.ui.locked();
        let city = &mut self.m.city;
        if city.grows.is_some() || on && city.flight.get() == READY {
            LAND.call(|t| (t.touch)(city));
        }
        if !on {
            (city.stage, city.song) = (Stage::Off, None);
            return false;
        }
        let now = now_ms();
        if city.stage == Stage::Off {
            self.m.job = None;
            self.m.cover = None;
            self.m.store = None;
            city.stage = Stage::Lists(0);
            city.told = now.wrapping_sub(TELL_MS);
        }
        let flight = city.flight.get();
        'at: {
            if flight == HOME {
                city.stage = Stage::Off;
                break 'at;
            }
            if !library::get().ready() {
                return true;
            }
            let song = song.filter(|&s| s != library::RESUMED).map(|s| (place, s));
            let new = city.song != song;
            match city.stage {
                Stage::Lists(n) if usize::from(n) < LISTS => {
                    library::open_list(auto(n));
                    LAND.call(|t| (t.list)(n));
                    city.stage = Stage::Lists(n + 1);
                    return true;
                }
                Stage::Lists(_) => city.stage = Stage::Map,
                _ => {}
            }
            city.song = song;
            let stage = city.stage;
            // The way there takes its time: a build has less of each pass until
            // the flight waits for it, and none while the flight's name is
            // where it has its tables.
            let slice = if flight > HOME && city.waited.get() == 0 {
                now.wrapping_sub(LESS_MS)
            } else {
                now
            };
            if flight > HOME
                && !city.past.get()
                && matches!(stage, Stage::Land | Stage::Streets | Stage::Build)
            {
                return true;
            }
            let done = match stage {
                Stage::Town if new => TOWN.call(|t| (t.follow)(city, now)),
                Stage::Town => Some(()),
                Stage::Enter => TOWN.call(|t| (t.enter)(city, now)),
                Stage::Land => LAND.call(|t| city.stage = (t.build)(slice)),
                Stage::Streets => STREETS.call(|t| city.stage = (t.build)(slice)),
                Stage::Build => MAP.call(|t| city.stage = (t.build)(slice)),
                _ => LAND.call(|t| city.stage = (t.open)(now)),
            };
            if done.is_none() {
                city.stage = Stage::Off;
            }
        }
        if city.stage == Stage::Off {
            // No map: the library as text.
            self.ui.without_city(!city.flies(), now);
            city.flight.set(OVER);
            self.urgent = true;
            return false;
        }
        true
    }

    /// A key of the city, and what it asks of the player.
    #[inline(never)]
    pub(super) fn city_key(&mut self, key: Key, now: u32) {
        if self.m.city.flies() {
            self.m.city.flight.set(LEFT);
            return;
        }
        // No town yet: Back alone does something.
        let act = if self.m.city.stage == Stage::Town {
            TOWN.call(|t| (t.key)(&mut self.m.city, key, now))
        } else {
            (key != Key::Back).then_some(Act::None)
        }
        .unwrap_or(Act::Home);
        let seed = self.next_seed();
        let goes = match act {
            Act::Room(mark, n) => Goes::Room(mark, n),
            Act::Player => Goes::Player,
            _ => Goes::Out,
        };
        match act {
            Act::None => {}
            Act::Home | Act::Room(..) | Act::Player => self.ui.from_city(goes),
            Act::Toggle => crate::with_player(|p| self.apply(Command::TogglePause, p)),
            Act::Skip(n) => {
                let cmd = if n > 0 { Command::Next } else { Command::Prev };
                crate::with_player(|p| self.apply(cmd, p));
            }
            Act::Play(song) => {
                crate::with_player(|p| start(p, library::play_in(Scope::Album, song.into(), seed)));
            }
            Act::PlayList(list, row) => {
                library::open_list(auto(list));
                crate::with_player(|p| start(p, library::play_list(auto(list), row.into(), seed)));
            }
            Act::Shuffle => {
                if let Some(songs) = LAND.call(|t| (t.shuffle)(seed)).flatten() {
                    crate::with_player(|p| {
                        p.set_repeat(Repeat::All);
                        start(p, library::ordered(songs));
                    });
                }
            }
        }
        if matches!(act, Act::Play(_) | Act::PlayList(..) | Act::Shuffle) {
            crate::settings_changed();
        }
    }

    /// `song` was played to where it counts: `follow_city` has it grow.
    pub(super) fn city_played(&mut self, song: usize) {
        self.m.city.grows = Some((song as u16, 0));
    }
}

pub type Tell = fn(&AppState);

crate::overlay! {
    /// The capital's buildings, by the settings.
    static CAPITAL: CapitalTable = "capital", CapitalTable { raise: build_capital };
}

struct CapitalTable {
    raise: Tell,
}

fn build_capital(state: &AppState) {
    let (before, here) = parts();
    let (lots, plate) = before.split_at_mut(PLATE_AT);
    // SAFETY: called in `Stage::Town` alone; LOTS lots and a `Plate` of any
    // value, and WORK is free as in `go`.
    let (lots, plate, room, what) = unsafe {
        (
            core::slice::from_raw_parts_mut(lots.as_mut_ptr().cast::<Lot>(), LOTS),
            &mut *plate.as_mut_ptr().cast::<Plate>(),
            &mut *(*WORK.0.get()).as_mut_ptr().cast::<fence::Room>(),
            here.what.assume_init_mut(),
        )
    };
    if let What::Town(town) = what {
        if town.unfenced()
            && let Some(mut lib) = Lib::new(None)
        {
            town.fence(&mut lib, lots, room);
        }
        if town.rises() {
            town.raise(&neo_ui::rooms::dials(state), lots, plate);
        }
    }
}

/// The words over the room one is before. In the "browse" overlay.
pub fn tell(state: &AppState) {
    // SAFETY: called in `Stage::Town` alone.
    let What::Town(town) = (unsafe { parts().1.what.assume_init_mut() }) else {
        return;
    };
    let (name, value) = neo_ui::rooms::room(state, (town.mark(), town.room()));
    town.words[0].put(name);
    town.words[1].put(value.as_str());
}

/// What the frames take, for the first runs on a player: the emulated one's
/// times are estimates.
#[cfg(feature = "meter")]
mod meter {
    use super::*;
    use neo_hal_regs::{Bus, syst};

    /// When this frame began, had its eye moved, had its light, and was drawn:
    /// the milliseconds, and what was left of the timer that counts them.
    static AT: [[AtomicU32; 2]; 4] = [const { [const { AtomicU32::new(0) }; 2] }; 4];
    /// The sums of FRAMES of them, and what is on the screen: a frame, its
    /// eye, its light and its tiles in us, core 1's tiles, the longest frame.
    static SUM: [AtomicU32; 6] = [const { AtomicU32::new(0) }; 6];
    static SHOWN: [AtomicU32; 6] = [const { AtomicU32::new(0) }; 6];
    static COUNT: AtomicU32 = AtomicU32::new(0);
    const FRAMES: u32 = 32;

    /// Notes the moment.
    #[inline(always)]
    pub fn mark(n: usize) {
        // SAFETY: the board is there since boot, and this drops the handle.
        let left = unsafe { Board::shared() }.read(syst::CVR);
        AT[n][0].store(crate::board::now_ms(), Ordering::Relaxed);
        AT[n][1].store(left, Ordering::Relaxed);
    }

    /// Two lines of the last FRAMES. A frame's times are known in the next.
    pub fn show(scene: &mut Scene<'_>) {
        static LAST: [AtomicU32; 3] = [const { AtomicU32::new(0) }; 3];
        let get = |a: &AtomicU32| a.load(Ordering::Relaxed);
        // SAFETY: as in `mark`.
        let all = unsafe { Board::shared() }.read(syst::RVR) + 1;
        // A moment in ticks of the timer.
        let at = |n: usize| {
            let ms = get(&AT[n][0]).wrapping_add(1);
            ms.wrapping_mul(all).wrapping_sub(get(&AT[n][1]))
        };
        let [began, eye] = [0, 1].map(at);
        let [was, was_eye, was_light] = [0, 1, 2].map(|n| get(&LAST[n]));
        let frame = began.wrapping_sub(was);
        let now = [
            frame,
            was_eye,
            was_light,
            at(3).wrapping_sub(was).wrapping_sub(was_eye + was_light),
            crate::hand::drew(),
        ];
        let us = all / 1_000 + 1;
        // Away from the city for a while: that was no frame.
        if frame / us < 500_000 {
            for (sum, v) in SUM.iter().zip(now) {
                sum.fetch_add(v, Ordering::Relaxed);
            }
            SUM[5].fetch_max(frame, Ordering::Relaxed);
            if COUNT.fetch_add(1, Ordering::Relaxed) + 1 >= FRAMES {
                COUNT.store(0, Ordering::Relaxed);
                for (n, (sum, shown)) in SUM.iter().zip(&SHOWN).enumerate() {
                    let v = sum.swap(0, Ordering::Relaxed);
                    let v = match n {
                        4 => v / FRAMES,
                        5 => v / us,
                        _ => v / FRAMES / us,
                    };
                    shown.store(v, Ordering::Relaxed);
                }
            }
        }
        mark(2);
        LAST[0].store(began, Ordering::Relaxed);
        LAST[1].store(eye.wrapping_sub(began), Ordering::Relaxed);
        LAST[2].store(at(2).wrapping_sub(eye), Ordering::Relaxed);
        let ten = |n: usize| get(&SHOWN[n]) / 100;
        let part = |n: usize| (ten(n) / 10, ten(n) % 10);
        let [a, b, c, d, e] = [part(0), part(5), part(1), part(2), part(3)];
        let status = if neo_hal::panel::deaf() { "deaf" } else { "ok" };
        scene.push(Rect::new(0, 0, 240, 40), Paint::Fill(0x0841));
        for (y, text) in [
            (
                2,
                format_args!("{}.{} ms, most {}.{}, panel {status}", a.0, a.1, b.0, b.1),
            ),
            (
                20,
                format_args!(
                    "eye {}.{} light {}.{} tiles {}.{} core 1 {}",
                    c.0,
                    c.1,
                    d.0,
                    d.1,
                    e.0,
                    e.1,
                    get(&SHOWN[4])
                ),
            ),
        ]
        .map(|(y, t)| (y, Label::Buf(Buf::format(t))))
        {
            centred(scene, y, text, Face::Small, 0xFFFF);
        }
    }
}

/// A frame of the city, if one is due while it is built. False when its
/// overlay did not load.
#[inline(always)]
pub fn paint<'a>(
    city: &City,
    (ui, state): (&Ui, &AppState<'a>),
    now: u32,
    fonts: &Fonts,
    scene: &mut Scene<'a>,
    levels: &[u8; neo_city::plate::BANDS],
    out: (&mut Board, &neo_hal::panel::Panel),
) -> bool {
    if city.flies() {
        if INTRO
            .call(|t| (t.fly)(city, now, fonts, scene, out))
            .is_none()
        {
            city.flight.set(OVER);
        }
        return true;
    }
    scene.clear();
    let heard = state.playing.as_ref().is_some_and(|p| p.playing);
    let ready = matches!(
        city.stage,
        Stage::Land | Stage::Streets | Stage::Build | Stage::Enter | Stage::Town
    );
    if city.stage == Stage::Town {
        // It asks once a frame at most.
        loop {
            match TOWN.call(|t| (t.go)(now, heard.then_some(levels))) {
                Some(ASKS) => _ = super::BROWSE.call(|t| (t.room)(state)),
                Some(RISES) => {
                    CAPITAL.call(|t| (t.raise)(state));
                    break;
                }
                _ => break,
            }
        }
        LIGHT.call(|t| (t.start)(scene, state));
    } else {
        LIGHT.call(|t| (t.wait)(scene, ready));
    }
    let drawn = CITY.call(|t| (t.frame)(ui, state, now, fonts, scene, out, ready));
    #[cfg(feature = "meter")]
    meter::mark(3);
    #[cfg(neo_hand)]
    if drawn == Some(true) {
        HAND.call(|t| (t.place)());
    }
    drawn.is_some()
}

/// Whether a frame at `now` would show anything new.
pub fn due(city: &mut City, now: u32) -> bool {
    let due = city.stage == Stage::Town || city.flies() || now.wrapping_sub(city.told) >= TELL_MS;
    if due {
        city.told = now;
    }
    due
}
