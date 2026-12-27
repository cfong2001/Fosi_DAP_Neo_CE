//! What the keys do in the city, and what there is to see of it: which place
//! one is at, the song under the eye, the words about it, and the lights.
//!
//! The wheel moves, OK goes in and at a song plays it, holding OK goes back
//! out: the map, a city's neighborhoods, an artist's songs, a song, and the
//! song playing. All that is read for that is read as a key is pressed; a
//! frame ([`Town::frame`]) reads tiles alone.

use core::fmt::Write;

use crate::build::{Head, Place as Row, Quarter, Reader, place, rank};
use crate::capital::{ALL, Dials};
use crate::fence::{Fence, PARTS};
use crate::fly::{Flight, View};
use crate::maps::Maps;
use crate::marks::{CAPITAL, COUNT, NAMES, room};
use crate::plan::{
    ADDED, AREAS, ARTIST, CITIES, FAMILIES, GENRE, LISTS, Plan, ROOM, SLOT, floors, grown, tower,
};
use crate::plate::{BANDS, DOTS, Eye, FLOOR, HUES, LOT, Lot, Plate, Shine, Spot, middle};
use crate::streets::PLACES;
use crate::{Disk, Rgb, WIDTH, sin};

/// What a town asks of the player and its library.
pub trait World: Disk {
    /// The songs of the favourites (0) or of made list `list - 1`.
    fn list(&mut self, list: usize, out: &mut [u16]) -> usize;
    fn name(&mut self, list: usize, out: &mut Line);
    fn text(&mut self, song: u16, what: Text, out: &mut Line);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Text {
    Title,
    Artist,
    Album,
}

/// A line of words, cut at a character if it is too long.
#[derive(Clone, Copy, Debug)]
pub struct Line {
    bytes: [u8; 63],
    len: u8,
}

impl Line {
    pub const EMPTY: Line = Line {
        bytes: [0; 63],
        len: 0,
    };

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..usize::from(self.len)]).unwrap_or("")
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn put(&mut self, words: &str) {
        self.len = 0;
        let _ = self.write_str(words);
    }

    fn set(&mut self, words: core::fmt::Arguments) {
        self.len = 0;
        let _ = self.write_fmt(words);
    }
}

impl Write for Line {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for c in s.chars() {
            let at = usize::from(self.len);
            let Some(to) = self.bytes.get_mut(at..at + c.len_utf8()) else {
                return Err(core::fmt::Error);
            };
            c.encode_utf8(to);
            self.len += c.len_utf8() as u8;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Turn(i8),
    Ok,
    Back,
    /// Power tapped.
    Mode,
}

/// What a key asks of the player.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    None,
    /// Out of the city.
    Home,
    /// What is in a room of a landmark.
    Room(u8, u8),
    /// The cover, the times and the modes of the song playing.
    Player,
    /// Pause, or go on.
    Toggle,
    Skip(i8),
    /// Plays this song, and its album after it.
    Play(u16),
    /// Plays the song at this place of a list: see [`World::list`].
    PlayList(u8, u16),
    /// Plays the order of [`shuffle`].
    Shuffle,
}

/// Where one is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum At {
    #[default]
    Map,
    /// Over a city's neighborhoods.
    Above,
    Artist,
    Song,
    /// Before a room of a landmark.
    Room,
    Playing,
}

/// Where one stands, small enough to keep while others have the memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    at: At,
    shuffled: bool,
    area: u8,
    /// The neighborhood, and the song or the room.
    q: u16,
    i: u16,
    /// How the capital was drawn.
    dials: Dials,
}

/// The songs heard that glow, and beams over songs.
const HEARD: usize = 24;
const BEAMS: usize = 40;
const BEAMS_SHOWN: usize = 48;
/// The neighborhoods with their names over them.
const ROUND: usize = 5;
/// How many on each side in the order may be among them.
const NEAR: usize = 12;
/// The rows of the music, each this many milliseconds.
pub const ROWS: usize = 6;
const ROW_MS: u32 = 60;
/// What OK on a village without songs says. Whoever draws it names it: a
/// string that `Town` pointed to would leave with the overlay it came in.
pub const EMPTY: &str = "Add songs to build here";
/// How long it shows.
const SAID_MS: u32 = 1_800;

/// The colours of the 16 families, and of other neighborhoods.
pub const COLOURS: [Rgb; HUES] = [
    [70, 110, 255],
    [255, 214, 120],
    [240, 150, 60],
    [125, 130, 150],
    [40, 215, 200],
    [165, 85, 235],
    [230, 170, 50],
    [255, 120, 40],
    [90, 130, 250],
    [70, 215, 95],
    [255, 85, 175],
    [190, 160, 130],
    [245, 90, 215],
    [240, 45, 80],
    [255, 140, 110],
    [238, 240, 246],
];

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

pub struct Town {
    pub plan: Plan,
    pub head: Head,
    pub(crate) maps: Maps,
    fly: Flight,
    pub(crate) eye: Eye,
    pub(crate) at: At,
    /// The place on the map: a city, then the slots.
    pub(crate) area: usize,
    /// The neighborhood, and which it is.
    q: usize,
    pub(crate) quarter: Quarter,
    /// The song's place in the order, or in the list, and the places that
    /// are its artist's, or the list's.
    pub(crate) i: usize,
    run: (usize, usize),
    song: u16,
    list: [u16; ROOM],
    listed: usize,
    /// The song playing and the area it was played in, and its spot.
    playing: Option<(u16, usize)>,
    /// Whether there is sound: a paused song has none.
    plays: bool,
    here: Option<Spot>,
    /// Where the first of the run's songs stand, the one in its middle, and
    /// the song one is at.
    homes: [Spot; BEAMS_SHOWN],
    mid: Spot,
    home: Spot,
    /// The room one is before.
    door: Option<Spot>,
    tall: i32,
    shuffled: bool,
    heard: [Spot; HEARD],
    hearing: usize,
    beams: [(Spot, u8); BEAMS],
    beaming: usize,
    favourites: [u16; BEAMS],
    favoured: usize,
    pub words: [Line; 3],
    pub names: [Line; AREAS],
    said: Option<u32>,
    // What frames keep.
    lift: i32,
    light: [i32; HUES],
    glow: [u8; HUES],
    wave: [[u8; BANDS]; ROWS],
    due: u32,
    turns: u32,
    hop: u32,
    fast: u32,
    since: u32,
    pub(crate) last: u32,
    air: Rgb,
    pub(crate) rise: i32,
    line: i32,
    pub(crate) levels: [u8; BANDS],
    /// Each band's level over the last half second, in 256ths.
    rest: [i32; BANDS],
    // And what the last one showed: beams, and signs.
    shown: [(Spot, u8); BEAMS_SHOWN],
    showing: usize,
    signs: [(u8, i16, i16); AREAS],
    signed: usize,
    /// Where the words are: their middle's column, and the row they end at.
    pub tag: (i16, i16),
    /// Over a city, the neighborhood one is at and the ones nearest to it:
    /// what they are called, and where.
    round: [(Line, Spot); ROUND],
    rounds: usize,
    /// The dots round the one, whether they were worked out, and when.
    pub(crate) dots: Fence,
    pub(crate) posts: usize,
    /// How far the eye still has to go, in lots.
    far: i32,
    /// The building it should see whole, and its floors.
    stands: Option<(Spot, i32)>,
    pub(crate) ready: bool,
    pub(crate) fenced: bool,
    pub(crate) drawn: u32,
    // The capital: the settings it was drawn by, whether something there still
    // grows, when it last did, and how many of its tiles are still to draw.
    pub(crate) dials: Dials,
    pub(crate) rising: bool,
    pub(crate) raised: u32,
    pub(crate) left: u8,
    /// One is just back in it.
    pub(crate) back: bool,
    /// When [`Town::asks`] last did.
    asked: u32,
}

/// The colour of the air at the horizon.
const AIR: Rgb = [120, 168, 214];

/// [`tower`], this part's copy.
#[inline(never)]
fn stand(n: usize) -> (i32, i32) {
    tower(n)
}

/// The view of the map over an area.
fn map_of(plan: &Plan, area: usize) -> View {
    let wide = if area < CITIES {
        // The city, the coast round it and what is next to it.
        plan.city * 15 / 4 + 90
    } else {
        165
    };
    View::map(middle_of(plan, area), wide)
}

/// [`room`], this part's copy.
#[inline(never)]
fn stand_in(mark: usize, n: usize) -> ((i32, i32), i32) {
    room(mark, n)
}

impl Town {
    /// It is large: this writes it where the caller wants it, and has no
    /// second one on the stack.
    #[inline(always)]
    pub fn new(plan: &Plan, head: &Head, now: u32) -> Town {
        Town {
            plan: *plan,
            head: *head,
            maps: Maps::default(),
            fly: Flight::new(map_of(plan, GENRE), now),
            eye: Eye::default(),
            at: At::Map,
            area: GENRE,
            q: 0,
            quarter: Quarter::default(),
            i: 0,
            run: (0, 0),
            song: 0,
            list: [0; ROOM],
            listed: 0,
            playing: None,
            plays: false,
            here: None,
            homes: [(0, 0); BEAMS_SHOWN],
            mid: (0, 0),
            home: (0, 0),
            door: None,
            tall: 0,
            shuffled: false,
            heard: [(0, 0); HEARD],
            hearing: 0,
            beams: [((0, 0), 0); BEAMS],
            beaming: 0,
            favourites: [0; BEAMS],
            favoured: 0,
            words: [Line::EMPTY; 3],
            names: [Line::EMPTY; AREAS],
            said: None,
            lift: 0,
            light: [90; HUES],
            glow: [90; HUES],
            wave: [[0; BANDS]; ROWS],
            due: 0,
            turns: 0,
            hop: now,
            fast: 0,
            since: now,
            last: now,
            air: AIR,
            rise: 4,
            line: 256,
            levels: [0; BANDS],
            rest: [0; BANDS],
            shown: [((0, 0), 0); BEAMS_SHOWN],
            showing: 0,
            signs: [(0, 0, 0); AREAS],
            tag: (WIDTH as i16 / 2, 120),
            signed: 0,
            round: [(Line::EMPTY, (0, 0)); ROUND],
            dots: [[0; 2]; DOTS],
            posts: 0,
            far: 0,
            stands: None,
            ready: false,
            fenced: false,
            drawn: now,
            rounds: 0,
            dials: Dials::default(),
            rising: false,
            raised: now,
            left: 0,
            back: false,
            asked: now.wrapping_sub(1),
        }
    }

    pub fn at(&self) -> At {
        self.at
    }

    pub fn place(&self) -> Place {
        Place {
            at: self.at,
            shuffled: self.shuffled,
            area: self.area as u8,
            q: self.q as u16,
            i: self.i as u16,
            dials: self.dials,
        }
    }

    /// Back to a place of [`Town::place`]. The song playing is followed
    /// after this ([`Town::follow`]), and without one, one is on the map.
    pub fn resume(&mut self, to: Place, plays: bool, world: &mut dyn World) {
        (self.area, self.q, self.i) = (to.area.into(), to.q.into(), to.i.into());
        self.shuffled = to.shuffled;
        self.at = match to.at {
            At::Playing if !plays => At::Map,
            at => at,
        };
        match self.village() {
            Some(_) if self.at == At::Song => self.read_list(world),
            None if matches!(self.at, At::Artist | At::Song) => {
                let quarter = self.read_quarter(self.area, self.q, world);
                self.quarter = quarter.unwrap_or_default();
                self.find_run(self.i, world);
            }
            _ => {}
        }
        if !self.there(self.area) {
            (self.area, self.at) = (GENRE, At::Map);
        }
        self.show(world);
        (self.dials, self.back) = (to.dials, self.within());
    }

    /// The eye comes down to where one is, and not from the first city.
    #[inline(always)]
    pub fn arrive(&mut self) {
        self.fly = Flight::new(self.view().0, self.last);
    }

    /// Reads the village's list; without a song, one is on the map.
    fn read_list(&mut self, world: &mut dyn World) {
        let list = self.village().unwrap_or(0);
        self.listed = world.list(list, &mut self.list).min(ROOM);
        self.run = (0, self.listed);
        self.i = self.i.min(self.listed.saturating_sub(1));
        if self.listed == 0 {
            self.at = At::Map;
        }
    }

    /// The place on the map: a city, then the villages and the towers.
    pub fn area(&self) -> usize {
        self.area
    }

    /// Reads what the map says. Call once, and as a list changes.
    pub fn enter(&mut self, world: &mut dyn World) {
        for (area, name) in self.names.iter_mut().enumerate() {
            match area {
                GENRE => name.set(format_args!("Genres")),
                ARTIST => name.set(format_args!("Artists")),
                ADDED => name.set(format_args!("Added")),
                _ if area >= CITIES + LISTS => name.put(NAMES[area - CITIES - LISTS]),
                _ => {
                    name.len = 0;
                    world.name(area - CITIES, name);
                }
            }
        }
        self.favoured = world.list(0, &mut self.favourites).min(BEAMS);
        self.show(world);
    }

    /// The villages were drawn again, or a song's building was.
    pub fn changed(&mut self, head: Head) {
        self.head = head;
        self.maps.stale();
    }

    /// A building on the card changed.
    pub fn changed_at(&mut self, spot: Spot) {
        self.maps.stale_at(spot);
    }

    /// The city whose streets one is in, or that songs are looked up in.
    pub fn order(&self) -> usize {
        if self.area < CITIES { self.area } else { GENRE }
    }

    /// The list of the village one is at.
    fn village(&self) -> Option<usize> {
        self.area.checked_sub(CITIES).filter(|&l| l < LISTS)
    }

    fn towers(&self, list: usize) -> usize {
        self.head.towers[list].into()
    }

    fn map(&self) -> View {
        map_of(&self.plan, self.area)
    }

    /// Whether [`EMPTY`] still shows.
    pub fn says(&self, now: u32) -> bool {
        self.said.is_some_and(|t| now.wrapping_sub(t) < SAID_MS)
    }

    fn there(&self, area: usize) -> bool {
        there(&self.head, area)
    }

    pub fn key(&mut self, key: Key, now: u32, world: &mut dyn World) -> Act {
        self.said = None;
        let act = match key {
            Key::Turn(n) => self.turn(i32::from(n), now, world),
            Key::Ok => self.ok(now, world),
            Key::Back => self.back(world),
            Key::Mode if self.at == At::Playing => Act::Player,
            // What one hears is not lost to a tap: the next one opens it.
            Key::Mode if self.plays && self.find(world) => Act::None,
            Key::Mode => {
                self.shuffled = true;
                self.at = At::Playing;
                self.area = GENRE;
                Act::Shuffle
            }
        };
        self.show(world);
        act
    }

    fn turn(&mut self, n: i32, now: u32, world: &mut dyn World) -> Act {
        let round = |v: usize, most: usize| (v as i32 + n).rem_euclid(most.max(1) as i32) as usize;
        match self.at {
            At::Map => {
                for _ in 0..n.abs() {
                    loop {
                        self.area =
                            (self.area as i32 + n.signum()).rem_euclid(AREAS as i32) as usize;
                        if self.there(self.area) {
                            break;
                        }
                    }
                }
            }
            At::Above => {
                self.q = round(self.q, self.head.quarters[self.area].into());
            }
            At::Artist => {
                let (first, end) = self.bounds();
                for _ in 0..n.abs() {
                    let to = if n > 0 {
                        if self.run.1 < end { self.run.1 } else { first }
                    } else if self.run.0 > first {
                        self.run.0 - 1
                    } else {
                        // None, when the card failed.
                        end.max(first + 1) - 1
                    };
                    self.find_run(to, world);
                }
                self.i = self.run.0;
            }
            At::Song => {
                let (first, end) = self.run;
                self.i = first + round(self.i - first, end - first);
            }
            At::Room => self.i = round(self.i, COUNT[self.mark()].into()),
            At::Playing => {
                let _ = now;
                return Act::Skip(n.signum() as i8);
            }
        }
        Act::None
    }

    fn ok(&mut self, now: u32, world: &mut dyn World) -> Act {
        match self.at {
            At::Map => match self.area.checked_sub(CITIES) {
                None => {
                    self.at = At::Above;
                    self.q = 0;
                    let order = self.area;
                    let song = self.playing.map(|(song, _)| song);
                    let at = song.and_then(|s| self.rank(order, s, world));
                    if let Some(at) = at {
                        self.q = self.quarter_of(at.into(), world);
                    }
                }
                Some(LISTS..) => {
                    (self.at, self.i) = (At::Room, 0);
                }
                Some(_) => {
                    (self.at, self.i) = (At::Song, 0);
                    self.read_list(world);
                    if self.listed == 0 {
                        self.said = Some(now);
                    }
                }
            },
            At::Above => {
                self.at = At::Artist;
                self.find_run(self.quarter.first.into(), world);
                self.i = self.run.0;
            }
            At::Artist => self.at = At::Song,
            At::Song => {
                self.shuffled = false;
                self.at = At::Playing;
                return match self.village() {
                    Some(list) => Act::PlayList(list as u8, self.i as u16),
                    None => Act::Play(self.song),
                };
            }
            At::Room => return Act::Room(self.mark() as u8, self.i as u8),
            At::Playing => return Act::Toggle,
        }
        Act::None
    }

    fn back(&mut self, world: &mut dyn World) -> Act {
        self.at = match self.at {
            At::Map => return Act::Home,
            At::Above | At::Room => At::Map,
            At::Artist => At::Above,
            At::Song if self.village().is_some() => At::Map,
            At::Song => At::Artist,
            At::Playing if self.shuffled => {
                self.q = self.quarter_of(self.i, world);
                At::Above
            }
            At::Playing => At::Song,
        };
        Act::None
    }

    /// To the song playing, wherever one is; whether there is one.
    fn find(&mut self, world: &mut dyn World) -> bool {
        let Some((song, area)) = self.playing else {
            return false;
        };
        self.at = At::Playing;
        self.go_to(song, area, world);
        true
    }

    /// Stands at the song playing in `area`, so that Back goes to it there:
    /// a list that it has left has it no more.
    fn go_to(&mut self, song: u16, area: usize, world: &mut dyn World) {
        self.area = area;
        if self.village().is_some() {
            self.read_list(world);
            self.at = At::Playing;
            match self.list[..self.listed].iter().position(|&s| s == song) {
                // The list may have it twice.
                Some(_) if self.list[self.i] == song => {}
                Some(i) => self.i = i,
                None => self.area = GENRE,
            }
        }
        if self.area < CITIES
            && let Some(i) = self.rank(self.area, song, world)
        {
            self.i = i.into();
            self.q = self.quarter_of(self.i, world);
            self.quarter = self
                .read_quarter(self.area, self.q, world)
                .unwrap_or_default();
            self.find_run(self.i, world);
        }
        self.show(world);
    }

    /// The neighborhood's places.
    fn bounds(&self) -> (usize, usize) {
        let q = &self.quarter;
        (q.first.into(), usize::from(q.first) + usize::from(q.count))
    }

    /// The landmark one is at.
    pub fn mark(&self) -> usize {
        self.area.saturating_sub(CITIES + LISTS)
    }

    /// The room of it.
    pub fn room(&self) -> usize {
        self.i
    }

    /// The neighborhood of a place in the order.
    // Copies of the readers for this part of the code (`Build::spot`).
    #[inline(never)]
    fn rank(&self, order: usize, song: u16, world: &mut dyn World) -> Option<u16> {
        rank(world, &self.plan, order, song.into())
    }

    #[inline(never)]
    fn read_quarter(&self, order: usize, i: usize, world: &mut dyn World) -> Option<Quarter> {
        Quarter::read(world, &self.plan, order, i)
    }

    fn quarter_of(&self, i: usize, world: &mut dyn World) -> usize {
        let (mut lo, mut hi) = (0, usize::from(self.head.quarters[self.order()]));
        while hi - lo > 1 {
            let mid = (lo + hi) / 2;
            match self.read_quarter(self.order(), mid, world) {
                Some(q) if usize::from(q.first) <= i => lo = mid,
                Some(_) => hi = mid,
                None => return 0,
            }
        }
        lo
    }

    fn row(&self, i: usize, read: &mut Reader, world: &mut dyn World) -> Option<Row> {
        let sector = self.plan.places_at(self.order()) + (i / PLACES) as u32;
        read.get(world, sector).map(|b| place(b, i))
    }

    /// Finds the places round `i` that are one artist's.
    fn find_run(&mut self, i: usize, world: &mut dyn World) {
        let mut read = Reader::new();
        // Past `i` even when its neighborhood was not read.
        let end = self.bounds().1.max(i + 1);
        let Some(row) = self.row(i, &mut read, world) else {
            self.run = (i, i + 1);
            return;
        };
        // In steps that double, then in halves.
        let (mut lo, mut step) = (i, 1);
        let mut hi = loop {
            let to = (i + step).min(end);
            if to == end {
                break end;
            }
            match self.row(to, &mut read, world) {
                Some(r) if r.run == row.run => (lo, step) = (to, step * 2),
                _ => break to,
            }
        };
        while hi - lo > 1 {
            let mid = (lo + hi) / 2;
            match self.row(mid, &mut read, world) {
                Some(r) if r.run == row.run => lo = mid,
                _ => hi = mid,
            }
        }
        self.run = (row.run.into(), hi);
    }

    /// Finds where the songs of the run stand; the song one is at.
    fn find_homes(&mut self, world: &mut dyn World) -> u16 {
        let mut read = Reader::new();
        let mut row = |i: usize| self.row(i, &mut read, world).unwrap_or_default();
        let of = |row: Row| row.spot(&self.plan, self.order());
        let mut homes = self.homes;
        for (i, home) in (self.run.0..self.run.1).zip(&mut homes) {
            *home = of(row(i));
        }
        let mid = of(row(usize::midpoint(self.run.0, self.run.1)));
        let own = row(self.i);
        let home = of(own);
        (self.homes, self.mid, self.home) = (homes, mid, home);
        own.song
    }

    /// Where a song stands in the area `area`.
    fn spot_of(&self, song: u16, area: usize, world: &mut dyn World) -> Option<(Spot, i32)> {
        if let Some(list) = area.checked_sub(CITIES).filter(|&l| l < LISTS) {
            // A village has a tower for each of its first songs.
            let mut songs = [0; ROOM];
            let count = world.list(list, &mut songs).min(ROOM);
            if let Some(n) = songs[..count].iter().position(|&s| s == song) {
                return Some(self.tower(list, n, song, world));
            }
        }
        let order = if area < CITIES { area } else { GENRE };
        let i = self.rank(order, song, world)?;
        let mut b = [0; 512];
        let sector = self.plan.places_at(order) + (usize::from(i) / PLACES) as u32;
        world.read(sector, &mut b).then(|| {
            let row = place(&b, i.into());
            (row.spot(&self.plan, order), row.lot.floors())
        })
    }

    fn tower(&self, list: usize, n: usize, song: u16, world: &mut dyn World) -> (Spot, i32) {
        let count = self.towers(list);
        let ((x, z), (dx, dz)) = (self.plan.slot(list), stand(n));
        let look = crate::build::look(world, &self.plan, song.into()).unwrap_or(Lot::GROUND);
        (((x + dx) as i16, (z + dz) as i16), floors(look, count))
    }

    /// Another song plays: `next` comes after it.
    pub fn follow(&mut self, song: u16, next: Option<u16>, now: u32, world: &mut dyn World) {
        // It stays in its village as long as the list plays.
        let area = match self.playing {
            _ if self.shuffled => GENRE,
            _ if self.at == At::Playing => self.area,
            Some((_, area)) => area,
            None => self.order(),
        };
        self.playing = Some((song, area));
        let here = self.spot_of(song, area, world);
        (self.here, self.tall) = here.map_or((None, 1), |(spot, tall)| (Some(spot), tall));
        if let Some(spot) = self.here
            && (self.hearing == 0 || self.heard[0] != spot)
        {
            self.heard.copy_within(..HEARD - 1, 1);
            self.heard[0] = spot;
            self.hearing = (self.hearing + 1).min(HEARD);
            self.hop = now;
        }
        self.beaming = 0;
        for song in next
            .into_iter()
            .chain(self.favourites)
            .take(1 + self.favoured)
        {
            if self.beaming < BEAMS
                && let Some((spot, _)) = self.spot_of(song, self.order(), world)
            {
                self.beams[self.beaming] = (spot, 120);
                self.beaming += 1;
            }
        }
        match self.at {
            At::Playing => self.go_to(song, area, world),
            // Its words say whether it plays.
            At::Song => self.show(world),
            _ => {}
        }
    }

    /// Reads what there is to say of the place one is at.
    fn show(&mut self, world: &mut dyn World) {
        let s = |n: usize| if n == 1 { "" } else { "s" };
        for line in &mut self.words {
            line.len = 0;
        }
        (self.fenced, self.posts, self.far) = (false, 0, i32::MAX);
        if self.area < CITIES && self.at != At::Map {
            let quarter = self.read_quarter(self.area, self.q, world);
            self.quarter = quarter.unwrap_or_default();
        }
        if matches!(self.at, At::Artist | At::Song) {
            self.song = if self.village().is_some() {
                self.list[self.i.min(ROOM - 1)]
            } else {
                self.find_homes(world)
            };
        }
        let rooms = usize::from(COUNT[self.mark()]);
        let [a, b, c] = &mut self.words;
        match self.at {
            At::Map => {
                let _ = a.write_str(self.names[self.area].as_str());
                let n = self.plan.songs as usize;
                match self.area.checked_sub(CITIES) {
                    None => b.set(format_args!("{n} song{}", s(n))),
                    Some(LISTS..) => {
                        let n = rooms;
                        let what = if self.area == CAPITAL {
                            "setting"
                        } else {
                            "room"
                        };
                        b.set(format_args!("{n} {what}s"));
                    }
                    Some(list) => match usize::from(self.head.towers[list]) {
                        0 => b.set(format_args!("No songs yet")),
                        n => b.set(format_args!("A {} of {n} song{}", grown(n).0, s(n))),
                    },
                }
                let places = |to: usize| (0..to).filter(|&a| there(&self.head, a)).count();
                let (n, all) = (places(self.area + 1), places(AREAS));
                let _ = write!(b, ", {n} of {all}");
            }
            At::Above => {
                let n = usize::from(self.quarter.count);
                let all = usize::from(self.head.quarters[self.area]).max(1);
                b.set(format_args!("{n} song{}, {} of {all}", s(n), self.q + 1));
                call(self.area, self.quarter.name.into(), a);
                self.round[0].1 = self.quarter.middle;
                // Of those near it in the order, the ones near it on the
                // ground: those that show with it.
                let (x, z) = self.quarter.middle;
                let mut best = [(i32::MAX, Quarter::default()); ROUND - 1];
                for q in self.q.saturating_sub(NEAR)..(self.q + NEAR).min(all) {
                    let quarter = Quarter::read(world, &self.plan, self.area, q);
                    let quarter = quarter.unwrap_or_default();
                    let (u, v) = quarter.middle;
                    let far = i32::from(u.abs_diff(x)) + i32::from(v.abs_diff(z));
                    if q != self.q && quarter.count > 0 && far < best[ROUND - 2].0 {
                        best[ROUND - 2] = (far, quarter);
                        best.sort_unstable_by_key(|b| b.0);
                    }
                }
                self.rounds = 1;
                for ((_, q), (name, spot)) in best.iter().zip(&mut self.round[1..]) {
                    if q.count > 0 {
                        call(self.area, q.name.into(), name);
                        *spot = q.middle;
                        self.rounds += 1;
                    }
                }
            }
            At::Artist => {
                world.text(self.song, Text::Artist, a);
                let n = self.run.1 - self.run.0;
                b.set(format_args!("{n} song{}", s(n)));
            }
            At::Song => {
                world.text(self.song, Text::Title, a);
                world.text(self.song, Text::Artist, b);
                world.text(self.song, Text::Album, c);
                if !c.is_empty() {
                    let _ = write!(b, ", {}", c.as_str());
                }
                c.len = 0;
                match self.area.checked_sub(CITIES) {
                    Some(_) => c.set(format_args!("{} of {}", self.i + 1, self.listed)),
                    None if self.playing.is_some_and(|(song, _)| song == self.song) => {
                        c.set(format_args!("Playing now"));
                    }
                    None => {}
                }
            }
            At::Room => {
                let n = rooms;
                c.set(format_args!("{} of {n}", self.i + 1));
            }
            At::Playing => {
                if let Some((song, _)) = self.playing {
                    world.text(song, Text::Title, a);
                    world.text(song, Text::Artist, b);
                }
            }
        }
        // The caller says what is in a room.
        if a.len == 0 && self.at != At::Room {
            a.set(format_args!("Unknown"));
        }
    }
}

/// What a neighborhood of a city is called.
fn call(area: usize, name: usize, to: &mut Line) {
    match area {
        GENRE => to.set(format_args!("{}", FAMILIES[name.min(17)])),
        ARTIST if name == 0 => to.set(format_args!("0 to 9")),
        ARTIST => to.set(format_args!("{}", char::from(64 + name as u8))),
        _ if name == 0 => to.set(format_args!("No date")),
        _ => {
            let month = MONTHS[(name % 16).clamp(1, 12) - 1];
            to.set(format_args!("{month} {}", 1980 + name / 16));
        }
    }
}

/// The least number of songs one stays in a neighborhood for.
const STAY: usize = 5;

/// The order of a shuffle by neighborhood: a few songs from all over one,
/// then on to another; the big ones come up more. Fills `out` with the songs
/// of the genres' city, as many as fit, using `scratch`. How many, or none if
/// the card failed.
pub fn shuffle(
    disk: &mut dyn Disk,
    plan: &Plan,
    head: &Head,
    seed: u32,
    scratch: &mut [u16],
    out: &mut [u16],
) -> Option<usize> {
    let songs = plan.songs as usize;
    let count = usize::from(head.quarters[GENRE]);
    // Each neighborhood's first place, songs, and the stays before it.
    let mut of = [(0, 0, 0); FAMILIES.len()];
    let mut stays = 0;
    for (i, of) in of.iter_mut().enumerate().take(count) {
        let q = Quarter::read(disk, plan, GENRE, i)?;
        let n = usize::from(q.count);
        *of = (usize::from(q.first), n, stays);
        stays += n.div_ceil(STAY);
    }
    let of = &of[..count.min(FAMILIES.len())];
    // The stays in an order as good as random, without holding it: a
    // mixer of the numbers below a power of two, gone round until it is one.
    let bits = usize::BITS - stays.max(4).leading_zeros();
    let mask = (1_u32 << bits) - 1;
    let mix = |v: usize| {
        let mut v = v as u32;
        loop {
            for k in 0..3 {
                v = v
                    .wrapping_mul(crate::hash(seed ^ k) | 1)
                    .wrapping_add(seed >> k)
                    & mask;
                v ^= v >> (bits / 2);
            }
            if (v as usize) < stays {
                return v as usize;
            }
        }
    };
    // As many places at a time as the memory lent has.
    let mut from = 0;
    while from < songs {
        let n = scratch.len().min(songs - from);
        let mut read = Reader::new();
        for (k, song) in scratch[..n].iter_mut().enumerate() {
            let i = from + k;
            let b = read.get(disk, plan.places_at(GENRE) + (i / PLACES) as u32)?;
            *song = place(b, i).song;
        }
        let mut at = 0;
        for stay in 0..stays {
            let stay = mix(stay);
            let &(first, count, before) = of.iter().rev().find(|q| q.2 <= stay)?;
            let step = count.div_ceil(STAY);
            for i in (stay - before..count).step_by(step.max(1)) {
                if let Some(k) = (first + i).checked_sub(from).filter(|&k| k < n)
                    && let Some(to) = out.get_mut(at)
                {
                    *to = scratch[k];
                }
                at += 1;
            }
        }
        from += n;
    }
    Some(songs.min(out.len()))
}

/// What a frame goes by.
#[derive(Clone, Copy, Debug, Default)]
pub struct Now<'a> {
    pub now: u32,
    /// The music's levels while it is heard.
    pub levels: Option<&'a [u8; BANDS]>,
}

impl Town {
    /// Goes on to `now`: moves the eye, the lights and the music's rows, and
    /// reads what is missing of what it sees, as much as `buffer` holds.
    #[inline(never)]
    pub fn frame(&mut self, on: &Now, disk: &mut dyn Disk, lots: &mut [Lot], buffer: &mut [u8]) {
        let now = on.now;
        let ms = now.wrapping_sub(self.last).min(120);
        self.last = now;
        self.plays = on.levels.is_some();
        self.levels = on.levels.copied().unwrap_or([0; BANDS]);
        self.jump(ms as i32);
        self.due += ms;
        while self.due >= ROW_MS {
            self.due -= ROW_MS;
            self.turns = self.turns.wrapping_add(1);
            // Each row thins out as it runs on.
            self.wave.copy_within(..ROWS - 1, 1);
            for row in &mut self.wave[1..] {
                for v in row {
                    *v = ((u32::from(*v) * 243) >> 8) as u8;
                }
            }
        }
        let (view, target) = self.view();
        self.stands = target;
        self.door = target.map(|t| t.0).filter(|_| self.at == At::Room);
        let circle = matches!(self.at, At::Artist | At::Song | At::Playing);
        // High up the buildings are drawn taller, or the map would be flat;
        // at first they rise.
        let tall = 256 + ((self.eye.y >> 10) - 36).clamp(0, 60) * 7;
        let grow = (now.wrapping_sub(self.since).min(1_500) * 256 / 1_500) as i32;
        self.rise = (tall * ((grow * (512 - grow)) >> 8).max(4)) >> 8;
        // Up over what stands before the target.
        let mut need = 0;
        if let Some((spot, tall)) = target {
            let city = self.maps.city(&self.plan, lots, self.rise);
            let (tx, tz) = middle(spot);
            if self.at == At::Song && self.here.is_none_or(|h| h.0 != spot.0 || h.1 != spot.1) {
                // It is drawn half as high again.
                self.stands = Some((spot, (city.roof(spot) / FLOOR).max(6) * 3 / 2));
            }
            let mark = tall * 60;
            for k in 2..=16 {
                let x = tx + (self.eye.x - tx) / 16 * k;
                let z = tz + (self.eye.z - tz) / 16 * k;
                let at = (x.div_euclid(LOT) as i16, z.div_euclid(LOT) as i16);
                if (at.0 - spot.0).abs() > 1 || (at.1 - spot.1).abs() > 1 {
                    let roof = city.roof(at) + 160;
                    if roof > mark {
                        need = need.max(mark + (roof - mark) * 16 / k - view.up);
                    }
                }
            }
        }
        self.lift += (need.clamp(0, 9 * LOT) - self.lift) * ms.min(100) as i32 / 500;
        let was = self.eye;
        // Quick at the keys; to the next song it takes its time.
        let ease = if self.at == At::Playing { 420 } else { 200 };
        (self.eye, self.far) = self.fly.go(view.over(self.lift), circle, ease, now);
        let went = (self.eye.x - was.x).abs() + (self.eye.z - was.z).abs();
        let went = went + (self.eye.y - was.y).abs();
        // By what a frame moves, not by speed: a player that draws slowly has
        // the coarse picture sooner, and with it frames in less time.
        let fast = went > (self.eye.y / 14 + 90) * 2 / 5;
        self.fast = if fast { 3 } else { self.fast.saturating_sub(1) };
        self.maps.aim(&self.plan, &self.eye, lots);
        if core::mem::take(&mut self.maps.fresh) {
            self.left = ALL;
        }
        self.maps.read(disk, &self.plan, lots, buffer);
        // All of it was drawn in the frame before this one.
        let whole = self.maps.whole();
        self.back &= self.maps.fresh || !whole;
        let there = self.at == At::Above && self.area < CITIES;
        self.ready = there && whole && self.far < 3 && self.fast == 0;
        self.lights(ms);
        let (from, long) = if self.at == At::Above && self.posts > 0 {
            (self.drawn, 600)
        } else {
            (self.hop, 1_800)
        };
        self.line = (now.wrapping_sub(from).min(long) * 256 / long) as i32;
    }

    /// How high the houses by the song are now: what a band does counts, more
    /// than how loud it is, so that they jump with each note and beat.
    #[inline(never)]
    fn jump(&mut self, ms: i32) {
        for ((high, rest), &v) in self.wave[0]
            .iter_mut()
            .zip(&mut self.rest)
            .zip(&self.levels)
        {
            let v = i32::from(v) << 8;
            *high = ((v / 3 + (v - *rest) * 2) >> 8).clamp(0, 255) as u8;
            *rest += (v - *rest) / 8 * ms / 60;
        }
    }

    /// Where the eye should be, and the building it should see whole.
    fn view(&self) -> (View, Option<(Spot, i32)>) {
        let one = |spot: Spot, tall: i32| {
            let view = if tall > 9 {
                View::tower(spot, tall)
            } else {
                View::song(spot)
            };
            (view, Some((spot, tall)))
        };
        let q = &self.quarter;
        match self.at {
            At::Map => (self.map(), None),
            At::Above => (View::quarter(q.middle, q.across.into()), None),
            At::Artist => (View::block(self.mid), None),
            At::Song => match self.village() {
                Some(list) => {
                    let ((x, z), (dx, dz)) = (self.plan.slot(list), stand(self.i));
                    one(((x + dx) as i16, (z + dz) as i16), 14)
                }
                None => one(self.home, 5),
            },
            At::Room => {
                let (x, z) = self.plan.slot(self.area - CITIES);
                let ((dx, dz), tall) = stand_in(self.mark(), self.i);
                let spot = ((x + dx) as i16, (z + dz) as i16);
                if self.area == CAPITAL {
                    (View::site(spot), Some((spot, 3)))
                } else {
                    one(spot, tall)
                }
            }
            At::Playing => match self.here {
                Some(spot) => one(spot, self.tall),
                None => (self.map(), None),
            },
        }
    }

    /// Neighborhoods brighten under the eye, and with the bass.
    #[inline(never)]
    fn lights(&mut self, ms: u32) {
        let bass = i32::from(self.levels[1]) / 7;
        let hue = usize::from(self.quarter.hue) % HUES;
        let isle = self.area >= CITIES;
        for (h, (light, glow)) in self.light.iter_mut().zip(&mut self.glow).enumerate() {
            let mine = h == hue && !isle;
            let to = match self.at {
                At::Playing if !self.plays => 20,
                At::Map => 165,
                At::Above if mine => 205,
                At::Above => 84,
                _ if mine => 140,
                _ => 112,
            } + bass;
            *light += (to - *light) * ms.min(100) as i32 / 260;
            *glow = (*light).clamp(0, 255) as u8;
        }
        let low = (9 * LOT - self.eye.y).clamp(0, 8 * LOT) / 64;
        let own = if isle { [70, 70, 90] } else { COLOURS[hue] };
        self.air = core::array::from_fn(|i| {
            (i32::from(AIR[i]) * (256 - low / 4) / 256 + i32::from(own[i]) * low / 1_024) as u8
        });
        // The one that comes next beats.
        self.beams[0].1 = (70 + (sin(self.turns as i32 * 2_400) >> 8).abs() * 2) as u8;
    }

    /// Works out what a frame shows over the lots: the beams, and on the map
    /// the places' names, that of the one it is at first.
    pub fn label(&mut self) {
        let stands = self.stands;
        let mut n = 0;
        let beams = &mut self.shown;
        let mut beam = |spot: Spot, strong: u8| {
            if let Some(b) = beams.get_mut(n) {
                *b = (spot, strong);
                n += 1;
            }
        };
        // The words stand on what one is at: how high, in floors, and how many
        // lots behind its middle.
        let deep = |a: usize| if a < CITIES { self.plan.city / 2 } else { 12 };
        let of = match (self.at, stands) {
            (At::Map, _) => Some((middle_of(&self.plan, self.area), 0, deep(self.area))),
            (At::Above, _) => Some((self.round[0].1, 12, 0)),
            (At::Artist, _) => Some((self.mid, 12, 0)),
            // The song that plays is drawn higher than it is, and jumps.
            (At::Playing | At::Song, Some((spot, _))) if self.here == Some(spot) => {
                Some((spot, self.tall * 3 / 2 + 12, 0))
            }
            // The capital's fill their site.
            (At::Room, Some((spot, _))) if self.area == CAPITAL => Some((spot, 16, 0)),
            (_, at) => at.map(|(spot, tall)| (spot, tall + 2, 0)),
        };
        let see = |(spot, tall, deep): (Spot, i32, i32)| {
            let (x, z) = middle(spot);
            self.eye.see((x, tall * FLOOR, z + deep * LOT))
        };
        // All of a name stays on the screen.
        let inside = |x: i32, letters: usize| {
            let half = (6 + letters as i32 * 9 / 2).min(WIDTH as i32 / 2);
            (x.clamp(half, WIDTH as i32 - half), half)
        };
        let longest = self.words.iter().map(|l| l.as_str().len()).max();
        let (mut tag, mut half) = (self.tag, 0);
        if let Some((x, y, _)) = of.and_then(see) {
            (tag.0, half) = {
                let (x, half) = inside(x, longest.unwrap_or(0));
                (x as i16, half)
            };
            // Clear of the clock.
            tag.1 = (y - 3).clamp(80, 236) as i16;
        }
        let mut signed = 0;
        // Some of a neighborhood shows though its middle is out of sight, to a
        // side or below.
        let (out, low) = if self.at == At::Above {
            (90, 1_900)
        } else {
            (0, 300)
        };
        // Puts a name on another place, where it hides neither the words nor
        // the one before it.
        let mut sign = |a: usize, name: &Line, spot: Spot, deep: i32| {
            if let Some((x, y, _)) = see((spot, 0, deep))
                && (-out..240 + out).contains(&x)
                && (44..low).contains(&y)
            {
                let y = y.min(300) - 20;
                let (x, own) = inside(x, name.as_str().len());
                let (u, v) = (i32::from(tag.0), i32::from(tag.1));
                let free = (u - x).abs() >= half + own || y >= v || y < v - 60;
                let apart = |&(_, u, v): &(u8, i16, i16)| {
                    (i32::from(u) - x).abs() >= 84 || (i32::from(v) - y).abs() >= 18
                };
                if free && self.signs[..signed].iter().all(apart) {
                    self.signs[signed] = (a as u8, x as i16, y as i16);
                    signed += 1;
                }
            }
        };
        match self.at {
            At::Map => {
                for a in (0..AREAS).filter(|&a| there(&self.head, a)) {
                    let (spot, here) = (middle_of(&self.plan, a), a == self.area);
                    beam(spot, if here { 230 } else { 70 });
                    if !here {
                        sign(a, &self.names[a], spot, deep(a));
                    }
                }
            }
            At::Above => {
                for (k, (name, spot)) in self.round[..self.rounds].iter().enumerate().skip(1) {
                    sign(k, name, *spot, 0);
                }
            }
            At::Artist | At::Song if self.area < CITIES => {
                for (i, &spot) in (self.run.0..self.run.1).zip(&self.homes) {
                    let on = self.at == At::Artist || i == self.i;
                    beam(spot, if on { 201 } else { 51 });
                }
            }
            At::Room => {
                if let Some(spot) = self.door {
                    beam(spot, 200);
                }
            }
            At::Song | At::Artist => {}
            At::Playing => {
                for &(spot, strong) in &self.beams[..self.beaming] {
                    beam(spot, strong);
                }
            }
        }
        (self.showing, self.signed, self.tag) = (n, signed, tag);
    }

    /// What there is to draw: the city, the eye over it, and its lights.
    #[inline(always)]
    pub fn scene<'a>(&'a self, lots: &'a [Lot]) -> (crate::plate::City<'a>, Eye, Shine<'a>) {
        let city = self.maps.city(&self.plan, lots, self.rise);
        // The capital's buildings stay as they are set.
        let own = self.area == CAPITAL && self.at == At::Room;
        let now = self.door.or(self.here).filter(|_| !own);
        let shine = Shine {
            hues: &COLOURS,
            light: &self.glow,
            coarse: self.fast > 0,
            half: 0,
            lamps: 256,
            // Brighter from high up, where it is the map.
            moon: (self.eye.y / 500).clamp(200, 240),
            air: self.air,
            now,
            pick: match self.at {
                At::Artist => None,
                At::Song => self.stands.map(|s| s.0),
                _ => now,
            },
            calm: matches!(self.at, At::Artist | At::Song),
            // A room's windows are all lit.
            levels: if self.door.is_some() {
                &[255; BANDS]
            } else {
                &self.levels
            },
            heard: &self.heard[..self.hearing],
            wave: &self.wave,
            beams: &self.shown[..self.showing],
            run: self.turns,
            time: self.last,
            // The capital's blades are whole.
            line: if self.door.is_some() { 256 } else { self.line },
        };
        (city, self.eye.scaled(city.scale), shine)
    }

    /// Whether the words of the room one is before are to be written, before
    /// this moment's frame: at once for another room, and now and then, as a
    /// clock goes on.
    #[inline(always)]
    pub fn asks(&mut self, now: u32) -> bool {
        let long = now.wrapping_sub(self.asked);
        let asks = self.at == At::Room && long > 0 && (self.words[0].is_empty() || long >= 512);
        if asks {
            self.asked = now;
        }
        asks
    }

    /// Draws the line through the songs heard, or the dots round the
    /// neighborhood one is at.
    #[inline(always)]
    pub fn trail(&self, city: &crate::plate::City, plate: &mut Plate) {
        if self.at == At::Above && self.posts > 0 {
            let dots = &self.dots[..self.posts];
            let long = self.words.iter().map(|l| l.as_str().len()).max();
            let half = long.unwrap_or(0) as i32 * 15 / 4 + 3;
            let words = [self.tag.0.into(), half, self.tag.1.into()];
            return plate.fence((city, &self.eye), words, self.quarter.middle, dots, PARTS);
        }
        let scale = self.maps.scale;
        plate.trail(scale, &self.eye.scaled(scale), &self.heard[..self.hearing]);
    }

    /// The names of the other places on the map, or of the neighborhoods near
    /// one's own, each with its middle's column and its row.
    pub fn signs(&self) -> impl Iterator<Item = (&str, i16, i16)> {
        self.signs[..self.signed].iter().map(|&(a, x, y)| {
            let a = usize::from(a);
            let name = if self.at == At::Map {
                &self.names[a]
            } else {
                &self.round[a.min(ROUND - 1)].0
            };
            (name.as_str(), x, y)
        })
    }

    /// Whether anything still has to be read.
    pub fn whole(&self) -> bool {
        self.maps.whole()
    }
}

/// Places one can go to on the map: a made list without songs is none.
fn there(head: &Head, area: usize) -> bool {
    area <= CITIES || area - CITIES >= LISTS || head.towers[area - CITIES] > 0
}

/// The middle of a city, or of what stands on a slot of the coast.
#[inline(always)]
fn middle_of(plan: &Plan, area: usize) -> Spot {
    let ((x, z), (dx, dz)) = if area < CITIES {
        (plan.corner(area), (plan.city / 2, plan.city / 2))
    } else {
        (plan.slot(area - CITIES), (SLOT / 2, SLOT / 2))
    };
    ((x + dx) as i16, (z + dz) as i16)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::COLS;
    use crate::HEIGHT;
    use crate::build::Source;
    use crate::build::tests::{Made, Mem, build};
    use crate::maps::LOTS;
    use crate::plate::Swell;
    use crate::plate::hand::{Sheet, TILES};
    use std::boxed::Box;
    use std::vec;
    use std::vec::Vec;

    struct Home(Made, Mem);

    impl Disk for Home {
        fn read(&mut self, sector: u32, out: &mut [u8]) -> bool {
            self.1.read(sector, out)
        }
        fn write(&mut self, sector: u32, data: &[u8; 512]) -> bool {
            self.1.write(sector, data)
        }
    }

    impl World for Home {
        fn list(&mut self, list: usize, out: &mut [u16]) -> usize {
            Source::list(&mut self.0, list, out)
        }
        fn name(&mut self, list: usize, out: &mut Line) {
            out.set(format_args!("List {list}"));
        }
        fn text(&mut self, song: u16, what: Text, out: &mut Line) {
            out.set(format_args!("{what:?} {song}"));
        }
    }

    fn town(songs: usize) -> (Town, Home) {
        let mut made = Made::new(songs);
        let (b, disk) = build(&mut made);
        let mut home = Home(made, disk);
        let mut t = Town::new(&b.plan, &b.head, 0);
        t.enter(&mut home);
        (t, home)
    }

    /// Where the song it is at stands.
    fn home(t: &Town, w: &mut Home) -> Spot {
        let row = t.row(t.i, &mut Reader::new(), w).unwrap();
        row.spot(&t.plan, GENRE)
    }

    /// A card that fails one read of `1`, and says so if it is asked for ever.
    struct Shaky(Home, u32, u32);

    impl Disk for Shaky {
        fn read(&mut self, sector: u32, out: &mut [u8]) -> bool {
            self.2 += 1;
            assert!(self.2 < 5_000_000, "it reads for ever");
            !crate::hash(self.2).is_multiple_of(self.1) && self.0.read(sector, out)
        }
        fn write(&mut self, sector: u32, data: &[u8; 512]) -> bool {
            self.0.write(sector, data)
        }
    }

    impl World for Shaky {
        fn list(&mut self, list: usize, out: &mut [u16]) -> usize {
            self.0.list(list, out)
        }
        fn name(&mut self, list: usize, out: &mut Line) {
            self.0.name(list, out);
        }
        fn text(&mut self, song: u16, what: Text, out: &mut Line) {
            self.0.text(song, what, out);
        }
    }

    #[test]
    fn a_card_that_fails_stops_nothing() {
        for songs in [1, 24, 3_000] {
            let (mut t, w) = town(songs);
            let mut w = Shaky(w, 6, 0);
            for i in 0..20_000 {
                let by = crate::hash(i ^ 0x51_0000);
                let key = match by % 9 {
                    0..=3 => Key::Turn((by >> 8) as i8 % 5),
                    4..=6 => Key::Ok,
                    7 => Key::Back,
                    _ => Key::Mode,
                };
                if let Act::Play(_) | Act::PlayList(..) | Act::Shuffle = t.key(key, i, &mut w) {
                    t.follow(by as u16 % songs as u16, None, i, &mut w);
                }
            }
        }
    }

    #[test]
    fn a_song_is_four_presses_from_the_map() {
        let (mut t, mut w) = town(3_000);
        assert_eq!(t.words[1].as_str(), "3000 songs, 1 of 7");
        assert_eq!(t.key(Key::Ok, 0, &mut w), Act::None);
        assert_eq!(t.at(), At::Above);
        t.key(Key::Turn(1), 0, &mut w);
        t.key(Key::Ok, 0, &mut w);
        t.key(Key::Turn(1), 0, &mut w);
        t.key(Key::Turn(-1), 0, &mut w);
        assert_eq!(t.run.0, usize::from(t.quarter.first));
        t.key(Key::Turn(-1), 0, &mut w);
        assert_eq!(t.run.1, t.bounds().1, "round to the last artist");
        t.key(Key::Ok, 0, &mut w);
        let song = t.song;
        assert_eq!(t.key(Key::Ok, 0, &mut w), Act::Play(song));
        t.follow(song, Some(9), 0, &mut w);
        assert_eq!(t.here, Some(home(&t, &mut w)));
        assert_eq!(t.key(Key::Ok, 0, &mut w), Act::Toggle);
        assert_eq!(t.key(Key::Turn(-1), 0, &mut w), Act::Skip(-1));
        assert_eq!(t.key(Key::Mode, 0, &mut w), Act::Player);
        for at in [At::Song, At::Artist, At::Above, At::Map] {
            assert_eq!(t.key(Key::Back, 0, &mut w), Act::None);
            assert_eq!(t.at(), at);
        }
        assert_eq!(t.key(Key::Back, 0, &mut w), Act::Home);
    }

    #[test]
    fn a_village_plays_as_a_list_and_empty_ones_are_passed() {
        let (mut t, mut w) = town(700);
        for _ in 0..CITIES + 1 {
            t.key(Key::Turn(1), 0, &mut w);
        }
        assert_eq!(t.words[0].as_str(), "List 1");
        t.key(Key::Ok, 0, &mut w);
        t.key(Key::Turn(1), 0, &mut w);
        assert_eq!(t.words[2].as_str(), "2 of 2");
        assert_eq!(t.key(Key::Ok, 0, &mut w), Act::PlayList(1, 1));
        t.follow(2, None, 0, &mut w);
        let (x, _) = t.plan.slot(1);
        assert!(
            t.here
                .is_some_and(|s| (x..x + 48).contains(&i32::from(s.0)))
        );
        t.key(Key::Back, 0, &mut w);
        t.key(Key::Back, 0, &mut w);
        t.key(Key::Turn(1), 0, &mut w);
        assert_eq!(t.key(Key::Ok, 0, &mut w), Act::None);
        assert_eq!(t.words[2].as_str(), "1 of 5");
        assert_eq!(t.key(Key::Ok, 0, &mut w), Act::Room(0, 0));
        t.key(Key::Turn(-1), 0, &mut w);
        assert_eq!(t.key(Key::Ok, 0, &mut w), Act::Room(0, 4));
        t.key(Key::Back, 0, &mut w);
        t.key(Key::Turn(1), 0, &mut w);
        t.key(Key::Ok, 0, &mut w);
        assert_eq!(t.key(Key::Ok, 0, &mut w), Act::Room(1, 0));
    }

    /// Back from the song playing goes to it, wherever one was before, and
    /// so it does after the memory was another's. Power goes to it too, and
    /// shuffles while it is paused.
    #[test]
    fn back_from_the_song_playing_goes_to_it() {
        let (mut t, mut w) = town(700);
        t.key(Key::Mode, 0, &mut w);
        t.follow(300, None, 0, &mut w);
        t.key(Key::Back, 0, &mut w);
        t.key(Key::Back, 0, &mut w);
        let at = t.q;
        for turns in 0..AREAS as i8 {
            let mut t = again(&t, &mut w);
            t.key(Key::Turn(turns), 0, &mut w);
            let mut paused = again(&t, &mut w);
            assert_eq!(paused.key(Key::Mode, 0, &mut w), Act::Shuffle);
            t.plays = true;
            assert_eq!(t.key(Key::Mode, 0, &mut w), Act::None);
            for _ in 0..2 {
                assert_eq!((t.at(), t.area(), t.q), (At::Playing, GENRE, at));
                assert_eq!(t.here, Some(home(&t, &mut w)));
                t = again(&t, &mut w);
            }
            t.key(Key::Back, 0, &mut w);
            assert_eq!((t.at(), t.q), (At::Above, at));
        }
    }

    /// The town made anew, as after a menu had its memory.
    fn again(t: &Town, w: &mut Home) -> Town {
        let mut new = Town::new(&t.plan, &t.head, 0);
        new.enter(w);
        new.resume(t.place(), t.playing.is_some(), w);
        if let Some((song, _)) = t.playing {
            new.follow(song, None, 0, w);
        }
        new.arrive();
        assert_eq!(new.place(), t.place());
        assert_eq!(
            new.words.map(|l| l.as_str().len()),
            t.words.map(|l| l.as_str().len())
        );
        new
    }

    #[test]
    fn every_place_is_come_back_to() {
        let (mut t, mut w) = town(700);
        for area in 0..AREAS {
            if t.area == area {
                for turns in [0, 1, 3, -2] {
                    if let Act::Play(_) | Act::PlayList(..) = t.key(Key::Ok, 0, &mut w) {
                        t.follow(t.song, None, 0, &mut w);
                    }
                    t.key(Key::Turn(turns), 0, &mut w);
                    again(&t, &mut w);
                }
                while t.at() != At::Map {
                    t.key(Key::Back, 0, &mut w);
                }
                t.key(Key::Turn(1), 0, &mut w);
            }
        }
    }

    /// A list goes on: Back is at its song that plays now.
    #[test]
    fn a_village_follows_its_list() {
        let (mut t, mut w) = town(700);
        t.key(Key::Turn(CITIES as i8 + 1), 0, &mut w);
        t.key(Key::Ok, 0, &mut w);
        assert_eq!(t.key(Key::Ok, 0, &mut w), Act::PlayList(1, 0));
        let mut songs = [0; ROOM];
        assert_eq!(w.list(1, &mut songs), 2);
        t.follow(songs[0], None, 0, &mut w);
        t.follow(songs[1], None, 0, &mut w);
        t = again(&t, &mut w);
        t.key(Key::Back, 0, &mut w);
        assert_eq!((t.at(), t.words[2].as_str()), (At::Song, "2 of 2"));
    }

    #[test]
    fn a_shuffle_has_every_song_once_and_stays_a_while() {
        for songs in [1, 9, 3_000] {
            let (t, mut w) = town(songs);
            let mut out = vec![u16::MAX; songs + 5];
            let mut scratch = [0; 1_000];
            let n = shuffle(&mut w, &t.plan, &t.head, 1234, &mut scratch, &mut out);
            assert_eq!(n, Some(songs));
            // One with less room is the start of it.
            let mut some = vec![0; songs / 2];
            let n = shuffle(&mut w, &t.plan, &t.head, 1234, &mut scratch, &mut some);
            assert_eq!((n, &some[..]), (Some(songs / 2), &out[..songs / 2]));
            let mut all: Vec<u16> = out[..songs].to_vec();
            all.sort_unstable();
            assert!(all.iter().enumerate().all(|(i, &s)| usize::from(s) == i));
            let family = |s: u16| {
                let i = rank(&mut Mem(w.1.0.clone(), 0), &t.plan, GENRE, s.into()).unwrap();
                t.quarter_of(i.into(), &mut Home(Made::new(9), Mem(w.1.0.clone(), 0)))
            };
            if songs == 3_000 {
                let some: Vec<usize> = out[..60].iter().map(|&s| family(s)).collect();
                let moves = some.windows(2).filter(|w| w[0] != w[1]).count();
                assert!((8..14).contains(&moves), "{some:?}");
            }
        }
    }

    /// The capital, setting by setting: every value can be told from the one
    /// before it on the screen, and coming back one finds it as it was, before
    /// what changed is built.
    #[test]
    fn the_capital_shows_its_settings() {
        use crate::capital::{POWER, ROOMS};
        // A player that has been on for 40 days.
        let start = 3_456_000_000;
        let (mut t, mut w) = town(600);
        (t.last, t.since, t.hop) = (start, start, start);
        let mut lots = vec![Lot::GROUND; LOTS];
        let mut buffer = vec![0; 512 * 12];
        let mut plate = Box::new(Plate::EMPTY);
        let mut step = |t: &mut Town, w: &mut Home, dials: &Dials, lots: &mut [Lot], ms: u32| {
            let now = t.last.wrapping_add(ms);
            t.frame(&Now { now, levels: None }, w, lots, &mut buffer);
            t.label();
            if t.rises() {
                t.raise(dials, lots, &mut plate);
            }
        };
        let picture = |t: &Town, lots: &[Lot]| {
            let mut plate = Box::new(Plate::EMPTY);
            let mut px = vec![0_u16; WIDTH * HEIGHT as usize];
            let (city, eye, shine) = t.scene(lots);
            plate.roll(&shine, &mut Swell::calm());
            plate.start(
                &city,
                &eye,
                &Shine {
                    beams: &[],
                    ..shine
                },
            );
            plate.picture(&city, &eye, &shine, &mut px);
            px
        };
        // How high the turbines are, all together.
        let farm = |lots: &[Lot]| -> i32 {
            let masts = lots
                .iter()
                .filter(|l| l.is_mast() && l.kind() == Lot::ROCK.into());
            masts.map(|l| l.up() - 32).sum()
        };
        t.key(Key::Turn(-1), 0, &mut w);
        assert_eq!(t.area, CAPITAL);
        t.key(Key::Ok, 0, &mut w);
        let mut dials = Dials::default();
        for (n, most) in [1, 3, 24, 1, 4, 3, 9, 2, 12, 6, 1, 1, 1, 2, 2, 0, 2]
            .into_iter()
            .enumerate()
        {
            assert_eq!((t.at, t.i), (At::Room, n));
            let mut was = None;
            for v in 0..=most {
                dials.of[n] = v;
                for _ in 0..if v == 0 { 90 } else { 34 } {
                    step(&mut t, &mut w, &dials, &mut lots, 40);
                }
                assert!(t.whole() && !t.rising && t.left == 0, "{n} {v}");
                let px = picture(&t, &lots);
                if let Some(was) = was.replace(px.clone()) {
                    let differ = px.iter().zip(&was).filter(|(a, b)| a != b).count();
                    assert!(
                        differ > 150,
                        "{n}: {v} is like the one before, but for {differ}"
                    );
                }
            }
            t.key(Key::Turn(1), 0, &mut w);
        }
        assert_eq!(t.i, ROOMS - 1);
        // Another screen has the memory, and there the power is turned up.
        dials.of[POWER] = 5;
        t.key(Key::Turn(POWER as i8 - ROOMS as i8 + 1), 0, &mut w);
        for _ in 0..90 {
            step(&mut t, &mut w, &dials, &mut lots, 40);
        }
        assert_eq!(farm(&lots), 5 * 11);
        t = again(&t, &mut w);
        dials.of[POWER] = 9;
        let mut seen = std::vec::Vec::new();
        for _ in 0..90 {
            step(&mut t, &mut w, &dials, &mut lots, 16);
            seen.push(farm(&lots));
        }
        // The five stand at once, and four more grow a floor in 40 ms, however
        // short the frames are.
        let first = seen.iter().position(|&n| n > 0).unwrap();
        assert!(first < 20 && seen[first] == 5 * 11, "{seen:?}");
        assert!(seen[first..].is_sorted(), "{seen:?}");
        let built = seen.iter().position(|&n| n == 9 * 11).unwrap();
        let more = seen.iter().position(|&n| n > 5 * 11).unwrap();
        assert!((25..40).contains(&(built - more)), "{seen:?}");
    }

    /// Flies about and draws every frame; with `CITY_SHOTS` set to a folder
    /// it leaves pictures there.
    #[test]
    fn every_place_can_be_drawn() {
        let songs = std::env::var("CITY_SONGS").map_or(9_000, |n| n.parse().unwrap());
        let (mut t, mut w) = town(songs);
        let mut lots = vec![Lot::GROUND; LOTS];
        let mut buffer = vec![0; 512 * 12];
        let mut plate = Box::new(Plate::EMPTY);
        let mut px = vec![0_u16; WIDTH * HEIGHT as usize];
        let shots = std::env::var("CITY_SHOTS").ok();
        if let Some(dir) = &shots {
            let mut out = std::format!("P6 {} {} 255\n", t.plan.side(), t.plan.side()).into_bytes();
            for z in 0..t.plan.side() {
                for x in 0..t.plan.side() {
                    let sector = t.plan.tile(0, x / 16, z / 16).unwrap();
                    let at = 512 * sector as usize + ((z % 16 * 16 + x % 16) * 2) as usize;
                    let l = Lot::from_bits(u16::from_le_bytes([w.1.0[at], w.1.0[at + 1]]));
                    let c = match (l.floors(), l.kind()) {
                        (0, 1) => [8, 24, 60],
                        (0, 0) => [30, 30, 36],
                        (0, 8..=15) => [255, 255, 255],
                        (0, k) => crate::plate::LAND[k]
                            .map(|v| (i32::from(v) * (200 + 4 * l.up()) / 256).min(255) as u8),
                        _ => COLOURS[l.hue()],
                    };
                    out.extend(c);
                }
            }
            std::fs::write(std::format!("{dir}/map.ppm"), out).unwrap();
        }
        let mut now = 0;
        // All the landmarks, room by room, or one of each kind of place.
        let marks: Vec<Option<Key>> = (0..crate::marks::LANDMARKS)
            .flat_map(|m| {
                let there = Key::Turn(if m == 0 {
                    1 - AREAS as i8 + CITIES as i8 + LISTS as i8 - 1
                } else {
                    1
                });
                let rooms = (1..COUNT[m]).map(|_| Key::Turn(1));
                [there, Key::Ok].into_iter().chain(rooms).chain([Key::Back])
            })
            .map(Some)
            .collect();
        let keys = [
            None,
            Some(Key::Ok),
            Some(Key::Turn(2)),
            Some(Key::Ok),
            Some(Key::Ok),
            Some(Key::Ok),
            Some(Key::Back),
            Some(Key::Back),
            Some(Key::Back),
            Some(Key::Back),
            Some(Key::Turn(3)),
            Some(Key::Ok),
            Some(Key::Ok),
        ];
        let mut dials = Dials {
            of: [1, 1, 16, 1, 2, 1, 9, 2, 10, 4, 1, 1, 1, 1, 2, 0, 1, 0],
            bands: [6, 4, 0, -3, -1, 3, 5],
        };
        let keys = match std::env::var("CITY_MARKS") {
            Ok(of) => {
                // Each setting's number, a digit each.
                for (to, c) in dials.of.iter_mut().zip(of.bytes()) {
                    *to = c - b'0';
                }
                marks
            }
            Err(_) => keys.to_vec(),
        };
        for (shot, key) in keys.into_iter().enumerate() {
            match key.map(|k| t.key(k, now, &mut w)) {
                Some(Act::Play(song)) => t.follow(song, Some(77), now, &mut w),
                Some(Act::PlayList(l, i)) => {
                    let song = w.0.lists[usize::from(l)][usize::from(i)];
                    t.follow(song, None, now, &mut w);
                }
                _ => {}
            }
            for f in 0..60_u32 {
                now += 40;
                let levels = core::array::from_fn(|b| {
                    let beat = (sin((now as i32 * 90 + b as i32 * 5_000) & 0xFFFF) >> 7) + 128;
                    (beat * (30 - b as i32) / 30).clamp(0, 255) as u8
                });
                let levels = t.playing.is_some().then_some(&levels);
                t.frame(&Now { now, levels }, &mut w, &mut lots, &mut buffer);
                t.label();
                // No name lies over another, or over the words.
                let signs: Vec<_> = t.signs().collect();
                for (i, a) in signs.iter().enumerate() {
                    let apart =
                        |b: &(&str, i16, i16)| (a.1 - b.1).abs() >= 84 || (a.2 - b.2).abs() >= 18;
                    assert!(signs[..i].iter().all(apart), "{signs:?}");
                }
                if t.unfenced() {
                    t.fence(&mut w, &lots, &mut crate::fence::Room::default());
                }
                let (city, _, _) = t.scene(&lots);
                t.trail(&city, &mut plate);
                if t.rises() {
                    t.raise(&dials, &mut lots, &mut plate);
                }
                if f % 6 != 5 {
                    continue;
                }
                let (city, eye, shine) = t.scene(&lots);
                plate.roll(&shine, &mut Swell::calm());
                plate.start(&city, &eye, &shine);
                plate.picture(&city, &eye, &shine, &mut px);
                // Core 1 draws the same from what it gets.
                let sheet = Sheet::new(&city, &eye, &shine);
                let tile = now / 40 % TILES;
                let mut out = [[0; COLS]; HEIGHT as usize];
                sheet.draw(&plate, city.grids.map(|g| g.lots), tile, &mut out);
                for (row, whole) in out.iter().zip(px.chunks_exact(WIDTH)) {
                    assert_eq!(row, &whole[tile as usize * COLS..][..COLS]);
                }
            }
            assert!(t.whole() && !t.rising && t.left == 0);
            assert!(t.at != At::Above || t.area >= CITIES || t.posts > 20);
            if let Some(dir) = &shots {
                let mut out = b"P6 240 320 255\n".to_vec();
                for p in &px {
                    let p = u32::from(*p);
                    out.extend([p >> 8 & 0xF8, p >> 3 & 0xFC, p << 3 & 0xF8].map(|v| v as u8));
                }
                std::fs::write(std::format!("{dir}/{shot:02}.ppm"), out).unwrap();
            }
        }
    }
}
