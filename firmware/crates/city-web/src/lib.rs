//! The city as a page: the firmware's own `neo_city`, on a card in memory.
//!
//! `cargo build --release --target wasm32-unknown-unknown -p neo-city-web --features page`,
//! then `page/index.html` with the module beside it as `world.wasm`, and
//! `songs.txt`: a line of genres, then a line a song with its artist, album,
//! title, seconds, genre's place in the first line, any number and, if the
//! page has its sound, how long that is in milliseconds, between tabs. The
//! sounds are `a/N.mp3` for song N, and `credits.json` names who made them: a
//! list of `{id, title, artist, by, at}`, a licence's and a song's address,
//! or `[]`.
#![cfg(feature = "page")]

use neo_city::build::{self, Album, Build, Song, Source, Step};
use neo_city::plan::{self, CITIES, LISTS, Plan, ROOM, Seed};
use neo_city::plate::*;
use neo_city::town::{self, Act, At, Key, Line, Now, Text, Town, World};
use neo_city::{Disk, HEIGHT, WIDTH};
use neo_intro::{Room as Tables, Shot};
use neo_tags::Tags;
use neo_ui::input::{Button, Raw};
use neo_ui::rooms::{INSIDE, Room};
use neo_ui::scene::{Align, Buf, Label, Overflow, Paint, Scene, WAVE_PERIOD, render};
use neo_ui::state::Command;
use neo_ui::text::Face;
use neo_ui::ui::{Goes, SettingsItem};
use neo_ui::{Band, Damage, Fonts, Rect};
use neo_ui_sim::{Run, demo};
use std::cell::RefCell;

/// Milliseconds a song without a sound of its own gets.
const EXCERPT: u32 = 16_000;
/// How long the map takes to come out of the air, as on the player.
const MIST_MS: u32 = 960;

/// The player's keys, by their number for the page.
const KEYS: [Button; 4] = [Button::Ok, Button::Power, Button::VolUp, Button::VolDown];

struct Track {
    artist: usize,
    album: usize,
    title: String,
    secs: u32,
    genre: usize,
    /// Milliseconds of it the page has, or none.
    sound: u32,
}

#[derive(Default)]
struct Card {
    genres: Vec<String>,
    artists: Vec<String>,
    /// Title, artist, family.
    albums: Vec<(String, usize, u8)>,
    songs: Vec<Track>,
    plays: Vec<u16>,
    lists: [Vec<u16>; LISTS],
    sectors: Vec<u8>,
    stamp: u32,
}

impl Card {
    fn new(text: &str) -> Card {
        let mut c = Card::default();
        let mut lines = text.lines();
        c.genres = lines
            .next()
            .unwrap()
            .split('\t')
            .map(String::from)
            .collect();
        for l in lines {
            let v: Vec<&str> = l.split('\t').collect();
            if c.artists.last().is_none_or(|a| a != v[0]) {
                c.artists.push(v[0].into());
            }
            let artist = c.artists.len() - 1;
            let genre: usize = v[4].parse().unwrap();
            if c.albums.last().is_none_or(|a| a.0 != v[1] || a.1 != artist) {
                let word = if genre + 1 == c.genres.len() {
                    ""
                } else {
                    &c.genres[genre]
                };
                c.albums.push((v[1].into(), artist, plan::family(word)));
            }
            c.songs.push(Track {
                artist,
                album: c.albums.len() - 1,
                title: v[2].into(),
                secs: v[3].parse().unwrap(),
                genre,
                sound: v.get(6).map_or(0, |v| v.parse().unwrap()),
            });
        }
        c.plays = vec![0; c.songs.len()];
        c
    }
}

impl Disk for Card {
    fn read(&mut self, sector: u32, out: &mut [u8]) -> bool {
        let at = sector as usize * 512;
        out.copy_from_slice(&self.sectors[at..at + out.len()]);
        true
    }
    fn write(&mut self, sector: u32, data: &[u8; 512]) -> bool {
        self.sectors[sector as usize * 512..][..512].copy_from_slice(data);
        true
    }
}

/// The library alone, as the build has the card's sectors at the same time.
struct Books<'a>(&'a Card);
impl Source for Books<'_> {
    fn songs(&self) -> usize {
        self.0.songs.len()
    }
    fn albums(&self) -> usize {
        self.0.albums.len()
    }
    fn stamp(&self) -> u32 {
        self.0.stamp
    }
    fn song(&mut self, at: usize) -> Option<Song> {
        let t = self.0.songs.get(at)?;
        // An album is copied to the card in one go, over some years.
        let n = neo_city::plate::hash(t.album as u32);
        let day = ((38 + n % 8) << 9 | (1 + (n >> 8) % 12) << 5 | (1 + (n >> 16) % 28)) as u16;
        Some(Song {
            ident: at as u32,
            day,
            size: t.secs * 32_000,
        })
    }
    fn album_of(&self, at: usize) -> Option<u16> {
        Some(self.0.songs.get(at)?.album as u16)
    }
    fn album(&mut self, row: usize) -> Option<Album> {
        let a = self.0.albums.get(row)?;
        Some(Album {
            id: row as u16,
            artist: a.1 as u16,
            family: a.2,
            letter: plan::letter(&self.0.artists[a.1]),
        })
    }
    fn marks(&mut self, _: usize, each: &mut dyn FnMut(u32, u16)) -> bool {
        for (i, &n) in self.0.plays.iter().enumerate() {
            if n > 0 {
                each(i as u32, n)
            }
        }
        false
    }
    fn list(&mut self, list: usize, out: &mut [u16]) -> usize {
        let l = &self.0.lists[list];
        let n = l.len().min(out.len());
        out[..n].copy_from_slice(&l[..n]);
        n
    }
}

impl World for Card {
    fn list(&mut self, list: usize, out: &mut [u16]) -> usize {
        Books(self).list(list, out)
    }
    fn name(&mut self, list: usize, out: &mut Line) {
        let made = |n: usize| neo_ui::state::MADE[n].0;
        out.put(list.checked_sub(1).map_or("Favourites", made))
    }
    fn text(&mut self, song: u16, what: Text, out: &mut Line) {
        let t = &self.songs[usize::from(song)];
        out.put(match what {
            Text::Title => &t.title,
            Text::Artist => &self.artists[t.artist],
            Text::Album => &self.albums[t.album].0,
        });
    }
}

pub struct Page {
    card: Card,
    pub seed: Seed,
    pub town: Option<Town>,
    pub levels: [u8; BANDS],
    queue: Vec<u16>,
    at: usize,
    pub playing: bool,
    pub paused: bool,
    since: u32,
    last: u32,
    rng: u32,
    lots: Vec<Lot>,
    buffer: Vec<u8>,
    plate: Box<Plate>,
    swell: Box<Swell>,
    px: Vec<u16>,
    rgba: Vec<u8>,
    fonts: Fonts<'static>,
    /// The rest of the player: its menus, which the rooms and Home open.
    menus: Run<'static>,
    /// The song as the menus were last told.
    told: Option<usize>,
    /// The flight at the start: since when, and what it draws with.
    flight: Option<(u32, Box<(Tables, Shot)>)>,
    landed: u32,
}

impl Page {
    pub fn new() -> Page {
        let f = neo_ui_assets::Assets::parse(neo_ui_assets::BLOB)
            .ok()
            .map(|a| &*Box::leak(Box::new(a)));
        let fonts = Fonts {
            assets: f,
            fallback: None,
        };
        Page {
            card: Card::default(),
            seed: Seed {
                number: 2_026,
                warm: 0,
                rain: 0,
            },
            town: None,
            levels: [0; BANDS],
            queue: vec![],
            at: 0,
            playing: false,
            paused: false,
            since: 0,
            last: 0,
            rng: 0x1234_5678,
            lots: vec![Lot::GROUND; neo_city::maps::LOTS],
            buffer: vec![0; 512 * 12],
            plate: Box::new(Plate::EMPTY),
            swell: Box::new(Swell::calm()),
            px: vec![0; WIDTH * HEIGHT as usize],
            rgba: vec![255; 4 * WIDTH * HEIGHT as usize],
            fonts,
            menus: Run::new(fonts),
            told: None,
            flight: None,
            landed: 0,
        }
    }
    fn dice(&mut self, n: usize) -> usize {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 17;
        self.rng ^= self.rng << 5;
        self.rng as usize % n.max(1)
    }
    /// Another library, `text` as [the page's](self), of any size but none.
    pub fn load(&mut self, text: &str, now: u32) {
        *self = Page {
            card: Card::new(text),
            seed: self.seed,
            rng: self.rng,
            ..Page::new()
        };
        let n = self.card.songs.len();
        // A history to start with.
        for _ in 0..420 {
            let (s, more) = (self.dice(n), 1 + self.dice(9));
            self.card.plays[s] += more as u16;
        }
        for (list, count) in [(0, 38), (1, 7), (2, 19)] {
            for _ in 0..count {
                let s = self.dice(n) as u16;
                if !self.card.lists[list].contains(&s) {
                    self.card.lists[list].push(s)
                }
            }
        }
        // The songs one can hear, if any, are a playlist.
        let heard = (0..n).filter(|&s| self.card.songs[s].sound > 0);
        let heard: Vec<u16> = heard.take(ROOM).map(|s| s as u16).collect();
        if !heard.is_empty() {
            self.card.lists[1] = heard;
        }
        self.make(now);
        self.fill_menus();
    }
    /// The same card for the menus, which open on the city.
    fn fill_menus(&mut self) {
        let sim = &mut self.menus.sim;
        sim.clear_world("Folders");
        sim.settings.motion = true;
        let safe = |s: &str| s.replace(['/', '|'], "-");
        for t in &self.card.songs {
            let (artist, album) = (&self.card.artists[t.artist], &self.card.albums[t.album].0);
            let path = format!(
                "Music/{}/{}/{}.mp3",
                safe(artist),
                safe(album),
                safe(&t.title)
            );
            sim.add_track(
                &path,
                demo::Track {
                    file: "",
                    title: Some(demo::leak(&t.title)),
                    artist: Some(demo::leak(artist)),
                    album: Some(demo::leak(album)),
                    format: "MP3",
                    rate: 44_100,
                    bits: 16,
                    kbps: 256,
                    size: u64::from(t.secs) * 32_000,
                    duration_ms: if t.sound > 0 { t.sound } else { t.secs * 1_000 },
                    cover: None,
                    lyrics: None,
                    genre: Some(demo::leak(&self.card.genres[t.genre])),
                },
            );
        }
        self.tell_lists();
        for _ in 0..6 {
            let _ = self.menus.line("press ok");
            if self.menus.ui.city() {
                return;
            }
            let _ = self.menus.line("hold ok 800");
            let _ = self.menus.line("wheel 1");
        }
        panic!("the menus have no city");
    }
    fn tell_lists(&mut self) {
        let lists = self.card.lists.each_ref();
        let lists = lists.map(|l| l.iter().map(|&s| usize::from(s)).collect::<Vec<_>>());
        let [favourites, made @ ..] = lists;
        self.menus.sim.favourites = Some(favourites);
        self.menus.sim.made = made;
    }
    /// Whether a menu shows, and not the city.
    fn menu(&self) -> bool {
        !self.menus.ui.city() || self.menus.ui.locked()
    }
    /// The song for the menus.
    fn tell(&mut self) {
        if !self.playing {
            return;
        }
        let song = usize::from(self.queue[self.at]);
        let sim = &mut self.menus.sim;
        sim.playing = Some(song);
        self.told = Some(song);
        sim.paused = self.paused;
        sim.order = self.queue.iter().map(|&s| s.into()).collect();
        sim.base = self.at;
    }
    /// What the menus were asked of the song.
    fn hear(&mut self, now: u32) {
        let sim = &self.menus.sim;
        self.paused = self.playing && sim.paused;
        if sim.playing != self.told
            && let Some(song) = sim.playing
        {
            let queue: Vec<u16> = sim.order.iter().map(|&s| s as u16).collect();
            let at = sim.base.min(queue.len().saturating_sub(1));
            if queue.get(at) == Some(&(song as u16)) {
                self.play(queue, at, now);
            } else {
                self.play(vec![song as u16], 0, now);
            }
        }
    }
    fn go(&mut self, to: Goes, now: u32) {
        self.tell();
        self.menus.ui.from_city(to);
        self.menus.advance(self.menus.now + 10);
        self.hear(now);
    }
    /// Makes the world from the seed, as the player does on a new card.
    pub fn make(&mut self, now: u32) {
        let Seed { number, warm, rain } = self.seed;
        self.card.stamp = number
            .wrapping_add((warm * 512 + rain) as u32)
            .wrapping_mul(0x9E37_79B1);
        let plan = Plan::new(self.card.songs.len(), self.seed);
        let build = Build::new(plan, &Books(&self.card));
        self.card.sectors = vec![0; 512 * plan.sectors() as usize];
        self.run(build, None, now);
    }
    fn run(&mut self, mut b: Build, back: Option<town::Place>, now: u32) {
        let mut words = vec![0; 30_720];
        let mut disk = Card {
            sectors: std::mem::take(&mut self.card.sectors),
            ..Card::default()
        };
        loop {
            let step = b.go(&mut Books(&self.card), &mut disk, &mut words);
            match step {
                Step::Working => {}
                Step::Done => break,
                Step::Failed => panic!("the build failed"),
            }
        }
        self.card.sectors = disk.sectors;
        let head = build::Head::read(&mut self.card).unwrap();
        let mut t = Town::new(&b.plan, &head, now);
        t.enter(&mut self.card);
        if let Some(place) = back {
            t.resume(place, self.playing, &mut self.card);
        }
        self.town = Some(t);
        if self.playing {
            self.follow(now)
        }
        if let Some(t) = &mut self.town {
            t.arrive();
        }
    }
    fn follow(&mut self, now: u32) {
        let next = self.queue.get(self.at + 1).copied();
        let t = self.town.as_mut().unwrap();
        t.follow(self.queue[self.at], next, now, &mut self.card);
    }
    fn play(&mut self, queue: Vec<u16>, at: usize, now: u32) {
        (self.queue, self.at, self.playing, self.paused, self.since) = (queue, at, true, false, 0);
        let song = usize::from(self.queue[at]);
        self.card.plays[song] += 1;
        let t = self.town.as_mut().unwrap();
        for order in 0..CITIES {
            if let Some((spot, _)) = build::touch(&mut self.card, &t.plan, order, song, true) {
                t.changed_at(spot)
            }
        }
        self.follow(now);
    }
    /// Where one is: a menu, the map, the song playing, elsewhere, or on the
    /// flight at the start.
    pub fn at(&self) -> i32 {
        match &self.town {
            _ if self.flight.is_some() => 4,
            _ if self.menu() => 0,
            Some(t) if t.at() == At::Map => 1,
            Some(t) if t.at() == At::Playing => 2,
            _ => 3,
        }
    }
    pub fn song(&self) -> i32 {
        if !self.playing {
            return -1;
        }
        self.queue[self.at].into()
    }
    fn key(&mut self, key: Key, now: u32) {
        let act = self.town.as_mut().unwrap().key(key, now, &mut self.card);
        match act {
            Act::None => {}
            Act::Home => self.go(Goes::Out, now),
            Act::Player => self.go(Goes::Player, now),
            Act::Room(mark, n) => {
                if INSIDE[usize::from(mark)][usize::from(n)] == Room::Set(SettingsItem::World) {
                    self.another(now);
                } else {
                    self.go(Goes::Room(mark, n), now);
                }
            }
            Act::Toggle => self.paused = !self.paused,
            Act::Skip(n) => self.skip(n.into(), now),
            Act::Play(song) => {
                let album = self.card.songs[usize::from(song)].album;
                let q: Vec<u16> = (0..self.card.songs.len() as u16)
                    .filter(|&s| self.card.songs[usize::from(s)].album == album)
                    .collect();
                let at = q.iter().position(|&s| s == song).unwrap();
                self.play(q, at, now);
            }
            Act::PlayList(list, row) => {
                let q = self.card.lists[usize::from(list)].clone();
                self.play(q, row.into(), now)
            }
            Act::Shuffle => {
                let seed = self.dice(1 << 30) as u32;
                let t = self.town.as_ref().unwrap();
                let mut out = vec![0; self.card.songs.len()];
                let (plan, head) = (t.plan, t.head);
                if town::shuffle(
                    &mut self.card,
                    &plan,
                    &head,
                    seed,
                    &mut vec![0; 4_096],
                    &mut out,
                )
                .is_some()
                {
                    // Those with a sound first, their neighborhoods as they are.
                    out.sort_by_key(|&s| self.card.songs[usize::from(s)].sound == 0);
                    self.play(out, 0, now)
                }
            }
        }
    }
    /// Milliseconds the song playing goes on for here.
    fn length(&self) -> u32 {
        match self.card.songs[usize::from(self.queue[self.at])].sound {
            0 => EXCERPT,
            ms => ms,
        }
    }
    /// The song playing has a sound, which takes this long.
    pub fn lasts(&mut self, ms: u32) {
        if self.playing {
            let song = &mut self.card.songs[usize::from(self.queue[self.at])];
            song.sound = ms.max(1);
            song.secs = song.secs.max(ms / 1_000);
        }
    }
    fn skip(&mut self, n: i32, now: u32) {
        if !self.playing {
            return;
        }
        let at = (self.at as i32 + n).rem_euclid(self.queue.len() as i32) as usize;
        self.play(self.queue.clone(), at, now);
    }
    /// The flight at the start, to the map.
    pub fn fly(&mut self, now: u32) {
        let mut with = Box::new((Tables::NONE, Shot::NONE));
        with.0.make();
        self.flight = Some((now, with));
    }
    /// The wheel by `n` detents.
    pub fn wheel(&mut self, n: i32, now: u32) {
        self.raw(Raw::Wheel(n.clamp(-60, 60) as i8), now)
    }
    /// One of KEYS goes down or comes up.
    pub fn press(&mut self, key: usize, down: bool, now: u32) {
        let key = KEYS[key];
        self.raw(if down { Raw::Down(key) } else { Raw::Up(key) }, now)
    }
    /// To the player's interface, which has the city's keys too.
    fn raw(&mut self, raw: Raw, now: u32) {
        // Any key ends the flight.
        if self.flight.take().is_some() {
            self.landed = now;
            return;
        }
        self.tell();
        self.menus.feed(raw);
        self.asked(now);
    }
    /// Shuffles, from the map: as a tap of Power there.
    pub fn shuffle(&mut self, now: u32) {
        self.key(Key::Mode, now);
    }
    /// Does what the interface asked for.
    fn asked(&mut self, now: u32) {
        self.hear(now);
        for command in std::mem::take(&mut self.menus.sim.asked) {
            match command {
                Command::City(key) => self.key(key, now),
                Command::NewWorld => self.another(now),
                _ => {}
            }
        }
        if self.menu() {
            return;
        }
        // A list was changed in the menus: its village is made again.
        let sim = &self.menus.sim;
        let lists = sim.favourites.iter().chain(&sim.made);
        let mut changed = false;
        for (to, list) in self.card.lists.iter_mut().zip(lists) {
            let list = list.iter().take(ROOM).map(|&s| s as u16);
            if !to.iter().copied().eq(list.clone()) {
                (*to, changed) = (list.collect(), true);
            }
        }
        if changed && let Some(t) = self.town.take() {
            self.run(Build::villages(t.plan, t.head), Some(t.place()), now);
        }
    }
    fn another(&mut self, now: u32) {
        let number = 1 + self.dice(999_999) as u32;
        self.world(number, self.seed.warm, self.seed.rain, now);
    }
    pub fn world(&mut self, number: u32, warm: i32, rain: i32, now: u32) {
        self.seed = Seed { number, warm, rain };
        self.make(now);
    }
    pub fn frame(&mut self, now: u32) -> &[u8] {
        let ms = now.wrapping_sub(self.last).min(200);
        self.last = now;
        let sound = self.playing && !self.paused;
        if sound {
            self.since += ms;
            if self.since > self.length() {
                self.skip(1, now)
            }
        }
        self.tell();
        let length = if self.playing { self.length() } else { 1 };
        if self.playing {
            let song = &self.card.songs[usize::from(self.queue[self.at])];
            let ms = match song.sound {
                0 => u64::from(song.secs) * 1_000 * u64::from(self.since) / u64::from(length),
                _ => self.since.into(),
            };
            self.menus.sim.elapsed_ms = ms as u32;
        }
        self.menus.sim.spectrum = self.levels;
        self.menus.advance(self.menus.now + ms);
        self.asked(now);
        if let Some((since, with)) = &mut self.flight {
            let ms = now.wrapping_sub(*since) as i32;
            if ms < neo_intro::END {
                let (room, shot) = &mut **with;
                *shot = Shot::NONE;
                shot.set(ms, 0, room);
                shot.picture(room, &mut self.px);
                return self.show();
            }
            (self.flight, self.landed) = (None, now);
        }
        if self.menu() {
            self.px.copy_from_slice(self.menus.frame());
            return self.show();
        }
        let Some(t) = &mut self.town else {
            return &self.rgba;
        };
        if t.at() == At::Room {
            let state = self.menus.sim.state();
            let (name, value) = neo_ui::rooms::room(&state, (t.mark(), t.room()));
            t.words[0].put(name);
            t.words[1].put(value.as_str());
        }
        t.frame(
            &Now {
                now,
                levels: sound.then_some(&self.levels),
            },
            &mut self.card,
            &mut self.lots,
            &mut self.buffer,
        );
        t.label();
        if t.unfenced() {
            t.fence(
                &mut self.card,
                &self.lots,
                &mut neo_city::fence::Room::default(),
            );
        }
        let (city, _, _) = t.scene(&self.lots);
        t.trail(&city, &mut self.plate);
        if t.rises() {
            t.raise(
                &neo_ui::rooms::dials(&self.menus.sim.state()),
                &mut self.lots,
                &mut self.plate,
            );
        }
        let (city, eye, shine) = t.scene(&self.lots);
        // The map comes out of the air.
        let air = MIST_MS
            .saturating_sub(now.wrapping_sub(self.landed))
            .div_ceil(MIST_MS / 32);
        let eye = eye.back(air as i32);
        self.plate.roll(&shine, &mut self.swell);
        self.plate.start(&city, &eye, &shine);
        self.plate.picture(&city, &eye, &shine, &mut self.px);
        if air > 0 {
            let mut tile = [[0; neo_intro::COLS]; neo_intro::HEIGHT];
            for left in (0..WIDTH).step_by(neo_intro::COLS) {
                for (to, row) in tile.iter_mut().zip(self.px.chunks_exact(WIDTH)) {
                    to.copy_from_slice(&row[left..left + neo_intro::COLS]);
                }
                neo_intro::mist(&mut tile, air);
                for (from, row) in tile.iter().zip(self.px.chunks_exact_mut(WIDTH)) {
                    row[left..left + neo_intro::COLS].copy_from_slice(from);
                }
            }
        }
        let mut s = Scene::default();
        for (name, x, y) in t.signs() {
            let at = Rect::new(x - 60, y, 120, 20);
            edged(&mut s, at, Label::Str(name), Face::Small, Align::Center);
        }
        // From the last line up.
        let (x, mut y) = t.tag;
        for (i, line) in t.words.iter().enumerate().rev() {
            if !line.is_empty() {
                let (face, rows) = if i == 0 {
                    (Face::Body, 21)
                } else {
                    (Face::Small, 17)
                };
                y -= rows;
                let at = Rect::new(x - 114, y, 228, 22);
                edged(&mut s, at, Label::Str(line.as_str()), face, Align::Center);
            }
        }
        if t.at() == At::Playing && self.playing {
            let song = &self.card.songs[usize::from(self.queue[self.at])];
            let secs = if song.sound > 0 {
                length / 1_000
            } else {
                song.secs
            };
            for (by, played, unplayed) in [(1, 0, 0), (0, 0xFFFF, 0xBDF7)] {
                s.push(
                    Rect::new(14 + by, 288 + by, 212, 12),
                    Paint::Wave {
                        fraction: (u64::from(self.since) * 1_000 / u64::from(length)).min(1_000)
                            as u16,
                        phase: (self.since / 40 % WAVE_PERIOD as u32) as u8,
                        swell: if sound { 255 } else { 0 },
                        played,
                        unplayed,
                    },
                );
            }
            let part = u64::from(secs) * u64::from(self.since) / u64::from(length);
            for (n, align) in [(part as u32, Align::Left), (secs, Align::Right)] {
                let time = Buf::format(format_args!("{}:{:02}", n / 60, n % 60));
                let at = Rect::new(14, 301, 212, 18);
                edged(&mut s, at, Label::Buf(time), Face::Small, align);
            }
        }
        let state = self.menus.sim.state();
        if let Some(time) = neo_ui::screens::clock(&state) {
            let at = Rect::new(12, 6, 80, 18);
            edged(&mut s, at, Label::Buf(time), Face::Small, Align::Left);
        }
        if let Some(b) = state.battery {
            for (by, ink) in [(1, 0), (0, 0xFFFF)] {
                s.push(
                    Rect::new(201 + by, 8 + by, 27, 13),
                    Paint::Battery {
                        percent: b.percent,
                        charging: b.charging,
                        ink,
                    },
                );
            }
        }
        if t.at() == At::Playing && !sound {
            let at = Rect::new(x - 114, y - 17, 228, 22);
            edged(&mut s, at, Label::Str("Paused"), Face::Small, Align::Center);
        }
        if t.says(now) {
            s.push(Rect::new(14, 8, 212, 28), Paint::Fill(0x0841));
            line(
                &mut s,
                12,
                Label::Str(neo_city::town::EMPTY),
                Face::Body,
                0xFFFF,
            );
        }
        let (ui, state) = (&self.menus.ui, self.menus.sim.state());
        neo_ui::screens::over_city(&mut s, ui, &state, self.menus.now);
        render(
            &s,
            &Damage::full(),
            &mut Band {
                top: 0,
                pixels: &mut self.px,
            },
            &self.fonts,
        );
        self.show()
    }
    fn show(&mut self) -> &[u8] {
        for (o, p) in self.rgba.chunks_exact_mut(4).zip(&self.px) {
            let p = u32::from(*p);
            let (r, g, b) = (p >> 11, p >> 5 & 63, p & 31);
            o[..3].copy_from_slice(&[
                (r << 3 | r >> 2) as u8,
                (g << 2 | g >> 4) as u8,
                (b << 3 | b >> 2) as u8,
            ]);
        }
        &self.rgba
    }
}

/// A line of words with a dark edge, as what is behind them may be bright.
fn edged<'a>(s: &mut Scene<'a>, at: Rect, text: Label<'a>, face: Face, align: Align) {
    for (x, y, color) in [(-1, -1, 0), (1, 0, 0), (0, 1, 0), (0, 0, 0xFFFF)] {
        s.push(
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

fn line<'a>(s: &mut Scene<'a>, y: i16, text: Label<'a>, face: Face, color: u16) {
    s.push(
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

thread_local! { static P: RefCell<Page> = RefCell::new(Page::new()); static B: RefCell<Vec<u8>> = const { RefCell::new(vec![]) }; }
macro_rules! give { ($($n:ident($($a:ident: $t:ty),*) $(-> $r:ty)? = |$p:ident| $e:expr;)*) => { $(#[unsafe(no_mangle)] pub extern "C" fn $n($($a: $t),*) $(-> $r)? { P.with_borrow_mut(|$p| $e) })* } }
#[unsafe(no_mangle)]
pub extern "C" fn buffer(n: usize) -> *mut u8 {
    B.with_borrow_mut(|b| {
        b.clear();
        b.resize(n, 0);
        b.as_mut_ptr()
    })
}
/// The tags of the file in the buffer, as the player reads them: its artist,
/// album, title and genre take the file's place there, between tabs.
#[unsafe(no_mangle)]
pub extern "C" fn tags() -> usize {
    B.with_borrow_mut(|b| {
        let mut tags = Tags::default();
        let _ = neo_tags::read(&mut b.as_slice(), &mut [0; 4_096], &mut tags);
        let all = [
            tags.artist.as_str(),
            tags.album.as_str(),
            tags.title.as_str(),
            tags.genre.as_str(),
        ];
        *b = all
            .map(|t| t.replace(['\t', '\n', '\r'], " "))
            .join("\t")
            .into();
        b.len()
    })
}
#[unsafe(no_mangle)]
pub extern "C" fn held() -> *const u8 {
    B.with_borrow(|b| b.as_ptr())
}
give! {
    load(now: u32) = |p| B.with_borrow(|b| p.load(std::str::from_utf8(b).unwrap(), now));
    lasts(ms: u32) = |p| p.lasts(ms);
    since() -> u32 = |p| p.since;
    levels() = |p| B.with_borrow(|b| p.levels.copy_from_slice(&b[..BANDS]));
    wheel(n: i32, now: u32) = |p| p.wheel(n, now);
    press(key: usize, down: i32, now: u32) = |p| p.press(key, down != 0, now);
    shuffle(now: u32) = |p| p.shuffle(now);
    fly(now: u32) = |p| p.fly(now);
    volume() -> i32 = |p| p.menus.sim.volume.into();
    world(number: u32, warm: i32, rain: i32, now: u32) = |p| p.world(number, warm, rain, now);
    number() -> u32 = |p| p.seed.number;
    playing() -> i32 = |p| p.song();
    at() -> i32 = |p| p.at();
    paused() -> i32 = |p| p.paused.into();
    frame(now: u32) -> *const u8 = |p| p.frame(now).as_ptr();
}
