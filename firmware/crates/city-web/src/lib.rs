//! The city as a page: the firmware's own `neo_city`, on a card in memory.
//!
//! `cargo build --release --target wasm32-unknown-unknown -p neo-city-web --features page`,
//! then `page/index.html` with the module beside it as `world.wasm`, and
//! `songs.txt`: a line of genres, then a line a song with its artist, album,
//! title, seconds and genre's place in the first line, between tabs.
#![cfg(feature = "page")]

use neo_city::build::{self, Album, Build, Song, Source, Step};
use neo_city::plan::{self, CITIES, LISTS, Plan, ROOM, Seed};
use neo_city::plate::*;
use neo_city::town::{self, Act, At, Key, Line, Now, Text, Town, World};
use neo_city::{Disk, HEIGHT, WIDTH};
use neo_ui::rooms::{INSIDE, Room};
use neo_ui::scene::{Align, Buf, Label, Overflow, Paint, Scene, WAVE_PERIOD, render};
use neo_ui::text::Face;
use neo_ui::ui::{Goes, Screen, SettingsItem};
use neo_ui::{Band, Damage, Fonts, Rect};
use neo_ui_sim::{Run, demo};
use std::cell::RefCell;

const EXCERPT: u32 = 16_000;
/// A list by the player's own name for it.
fn list_name(list: usize) -> &'static str {
    let made = |n: usize| neo_ui::state::MADE[n].0;
    list.checked_sub(1).map_or("Favourites", made)
}

struct Track {
    artist: usize,
    album: usize,
    title: String,
    secs: u32,
    genre: usize,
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
        out.put(list_name(list))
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
    said: Option<(u32, String)>,
    rng: u32,
    lots: Vec<Lot>,
    buffer: Vec<u8>,
    plate: Box<Plate>,
    px: Vec<u16>,
    rgba: Vec<u8>,
    fonts: Fonts<'static>,
    /// The rest of the player: its menus, which the rooms and Home open.
    menus: Run<'static>,
    /// The song as the menus were last told.
    told: Option<usize>,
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
            said: None,
            rng: 0x1234_5678,
            lots: vec![Lot::GROUND; neo_city::maps::LOTS],
            buffer: vec![0; 512 * 12],
            plate: Box::new(Plate::EMPTY),
            px: vec![0; WIDTH * HEIGHT as usize],
            rgba: vec![255; 4 * WIDTH * HEIGHT as usize],
            fonts,
            menus: Run::new(fonts),
            told: None,
        }
    }
    fn dice(&mut self, n: usize) -> usize {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 17;
        self.rng ^= self.rng << 5;
        self.rng as usize % n.max(1)
    }
    pub fn load(&mut self, text: &str) {
        self.card = Card::new(text);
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
        self.make(0);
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
                    duration_ms: t.secs * 1_000,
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
        !self.menus.ui.city()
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
    /// A step of the menus' script (`neo_ui_sim::Run::line`).
    fn step(&mut self, line: &str, now: u32) {
        self.tell();
        let _ = self.menus.line(line);
        self.hear(now);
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
            let step = if b.on_land() {
                b.earth(&mut disk, &mut words)
            } else {
                b.step(&mut Books(&self.card), &mut disk, &mut words)
            };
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
    /// Where one is: a menu, the map, the song playing, or elsewhere.
    pub fn at(&self) -> i32 {
        match &self.town {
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
        let s = self.queue[self.at];
        i32::from(s) * 16 + self.card.songs[usize::from(s)].genre as i32 % 16
    }
    fn say(&mut self, words: &str, now: u32) {
        self.said = Some((now, words.into()))
    }
    fn key(&mut self, key: Key, now: u32) {
        self.said = None;
        let act = self.town.as_mut().unwrap().key(key, now, &mut self.card);
        match act {
            Act::None => {}
            Act::Home => self.go(Goes::Out, now),
            Act::Player => self.go(Goes::Player, now),
            Act::Room(mark, n) => {
                if INSIDE[usize::from(mark)][usize::from(n)] == Room::Set(SettingsItem::World) {
                    let number = 1 + self.dice(999_999) as u32;
                    self.world(number, self.seed.warm, self.seed.rain, now);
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
                    self.play(out, 0, now)
                }
            }
        }
    }
    fn skip(&mut self, n: i32, now: u32) {
        if !self.playing {
            return;
        }
        let at = (self.at as i32 + n).rem_euclid(self.queue.len() as i32) as usize;
        self.play(self.queue.clone(), at, now);
    }
    pub fn wheel(&mut self, n: i32, now: u32) {
        if self.menu() {
            return self.step(&format!("wheel {n}"), now);
        }
        self.key(Key::Turn(n.clamp(-60, 60) as i8), now)
    }
    pub fn ok(&mut self, now: u32) {
        if self.menu() {
            return self.step("press ok", now);
        }
        self.key(Key::Ok, now)
    }
    pub fn back(&mut self, now: u32) {
        if self.menu() {
            return self.step("hold ok 800", now);
        }
        self.key(Key::Back, now)
    }
    /// Out of the menus, back to the city.
    fn home(&mut self, now: u32) {
        for _ in 0..12 {
            if !self.menu() {
                return;
            }
            if self.menus.ui.screen() == Screen::Home {
                self.step("press ok", now);
            } else {
                self.back(now);
            }
        }
    }
    /// Power tapped, which in the menus is the next mode.
    pub fn power(&mut self, now: u32) {
        if self.menu() {
            return self.step("press power", now);
        }
        self.shuffle(now);
    }
    pub fn shuffle(&mut self, now: u32) {
        self.home(now);
        if self.town.as_ref().unwrap().at() == At::Playing {
            self.key(Key::Back, now)
        }
        self.key(Key::Mode, now);
    }
    /// To the map, and from there back to the song playing.
    pub fn find(&mut self, now: u32) {
        let menu = self.menu();
        self.home(now);
        let t = self.town.as_mut().unwrap();
        if t.at() == At::Map && !menu {
            t.find(&mut self.card);
            return;
        }
        while self.town.as_ref().unwrap().at() != At::Map {
            self.key(Key::Back, now)
        }
    }
    /// Puts the song on show, or else the one playing, into a list, or takes
    /// it out: its village is drawn again.
    pub fn put(&mut self, list: usize, now: u32) {
        let picked = match &self.town {
            Some(t) if !self.menu() => t.picked(),
            _ => self.playing.then(|| self.queue[self.at]),
        };
        let Some(song) = picked else {
            self.say("Go to a song first", now);
            return;
        };
        let l = &mut self.card.lists[list];
        let words = if let Some(i) = l.iter().position(|&s| s == song) {
            l.remove(i);
            format!("Out of {}", list_name(list))
        } else if l.len() == ROOM {
            format!("{} is full", list_name(list))
        } else {
            l.push(song);
            format!("Now in {}", list_name(list))
        };
        self.home(now);
        self.tell_lists();
        let t = self.town.take().unwrap();
        let place = t.place();
        self.run(Build::villages(t.plan, t.head), Some(place), now);
        self.said = Some((now, words));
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
            if self.since > EXCERPT {
                self.skip(1, now)
            }
        }
        if self.menu() {
            self.tell();
            if self.playing {
                let song = &self.card.songs[usize::from(self.queue[self.at])];
                self.menus.sim.elapsed_ms =
                    (song.secs as f32 * 1_000.0 * self.since as f32 / EXCERPT as f32) as u32;
            }
            self.menus.sim.spectrum = self.levels;
            self.menus.advance(self.menus.now + ms);
            self.hear(now);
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
        let (city, eye, shine) = t.scene(&self.lots);
        self.plate.start(&city, &eye, &shine);
        self.plate.picture(&city, &eye, &shine, &mut self.px);
        let mut s = Scene::default();
        for &(area, x, y) in t.signs() {
            let me = usize::from(area) == t.area();
            let (face, color) = if me {
                (Face::Body, 0xFFFF)
            } else {
                (Face::Small, 0xE73C)
            };
            for (by, color) in [(1, 0), (0, color)] {
                s.push(
                    Rect::new(x - 60 + by, y + by, 120, 20),
                    Paint::Text {
                        text: Label::Str(t.names[usize::from(area)].as_str()),
                        face,
                        color,
                        align: Align::Center,
                        overflow: Overflow::Clip,
                    },
                )
            }
        }
        let [a, b, c] = t.words.each_ref().map(|l| Label::Str(l.as_str()));
        match t.at() {
            At::Map | At::Above | At::Artist => {
                line(&mut s, 264, a, Face::Body, 0xFFFF);
                line(&mut s, 288, b, Face::Small, 0xC618)
            }
            At::Song => {
                line(&mut s, 256, a, Face::Body, 0xFFFF);
                line(&mut s, 277, b, Face::Body, 0xC618);
                line(&mut s, 300, c, Face::Small, 0xAD55)
            }
            At::Room => {
                line(&mut s, 256, a, Face::Body, 0xFFFF);
                line(&mut s, 279, b, Face::Small, 0xC618);
                line(&mut s, 300, c, Face::Small, 0xAD55)
            }
            At::Playing => {
                line(&mut s, 248, a, Face::Body, 0xFFFF);
                line(&mut s, 268, b, Face::Body, 0xC618);
                if self.playing {
                    let secs = self.card.songs[usize::from(self.queue[self.at])].secs;
                    s.push(
                        Rect::new(14, 290, 212, 12),
                        Paint::Wave {
                            fraction: (self.since * 1_000 / EXCERPT).min(1_000) as u16,
                            phase: (self.since / 40 % WAVE_PERIOD as u32) as u8,
                            swell: if sound { 255 } else { 0 },
                            played: 0xFFFF,
                            unplayed: 0x630C,
                        },
                    );
                    for (n, align) in [
                        (
                            (u64::from(secs) * u64::from(self.since) / u64::from(EXCERPT)) as u32,
                            Align::Left,
                        ),
                        (secs, Align::Right),
                    ] {
                        s.push(
                            Rect::new(14, 302, 212, 18),
                            Paint::Text {
                                text: Label::Buf(Buf::format(format_args!(
                                    "{}:{:02}",
                                    n / 60,
                                    n % 60
                                ))),
                                face: Face::Small,
                                color: 0xC618,
                                align,
                                overflow: Overflow::Clip,
                            },
                        );
                    }
                }
            }
        }
        let said = self
            .said
            .as_ref()
            .filter(|(at, _)| now.wrapping_sub(*at) < 1_800)
            .map(|s| s.1.as_str());
        if let Some(words) = said.or(t.says(now).then_some(neo_city::town::EMPTY)) {
            s.push(Rect::new(14, 8, 212, 28), Paint::Fill(0x0841));
            line(&mut s, 12, Label::Str(words), Face::Body, 0xFFFF);
        }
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
give! {
    load() = |p| B.with_borrow(|b| p.load(std::str::from_utf8(b).unwrap()));
    levels() = |p| B.with_borrow(|b| p.levels.copy_from_slice(&b[..BANDS]));
    wheel(n: i32, now: u32) = |p| p.wheel(n, now);
    ok(now: u32) = |p| p.ok(now);
    back(now: u32) = |p| p.back(now);
    find(now: u32) = |p| p.find(now);
    shuffle(now: u32) = |p| p.shuffle(now);
    power(now: u32) = |p| p.power(now);
    put(list: usize, now: u32) = |p| p.put(list, now);
    world(number: u32, warm: i32, rain: i32, now: u32) = |p| p.world(number, warm, rain, now);
    number() -> u32 = |p| p.seed.number;
    playing() -> i32 = |p| p.song();
    at() -> i32 = |p| p.at();
    paused() -> i32 = |p| p.paused.into();
    frame(now: u32) -> *const u8 = |p| p.frame(now).as_ptr();
}
