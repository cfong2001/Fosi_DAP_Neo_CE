//! What everyday jobs cost on a card of 3,000 songs, done on the real
//! interface by a hand that knows where it goes: the presses, the detents
//! and the seconds, each held under a budget so that no change makes one
//! dearer unseen. `cargo test -p neo-ui-sim --test jobs -- --nocapture`
//! prints the table.
//!
//! Modes cost what the held keys did not: Find is a press to start and one
//! to end (0.4 s of a long job), and Up next and the playing song's album
//! are by way of Home, 1.7 s and 2.4 s dearer than OK with the wheel was.
//!
//! The hand turns 16 detents a second when far and 8 when near, holds a
//! press for 80 ms, and looks for 0.4 s at each new page.

use neo_core::sort::Initial;
use neo_ui::Screen;
use neo_ui::input::{Button, Raw};
use neo_ui::text::Fonts;
use neo_ui::ui::Mode;
use neo_ui_sim::Run;
use neo_ui_sim::demo::Track;

const FAR_MS: u32 = 62;
const NEAR_MS: u32 = 126;
const LOOK_MS: u32 = 400;

/// 250 albums of 12 songs by 125 artists, their names spread over the
/// letters as a real library's are: many under S and few under Q.
fn library(run: &mut Run) {
    const FIRST: [&str; 25] = [
        "Amber", "Alder", "Blue", "Broken", "Black", "Cold", "City", "Distant", "Dream", "Echo",
        "Forest", "Golden", "Hollow", "Island", "Kind", "Little", "Midnight", "Northern", "Open",
        "Quiet", "Silver", "Second", "Slow", "Sun", "Winter",
    ];
    const LAST: [&str; 10] = [
        "Harbour", "Signals", "Rooms", "Letters", "Machines", "Weather", "Orchard", "Avenue",
        "Static", "Lanterns",
    ];
    let leak = |s: String| -> &'static str { s.leak() };
    let (sim, name) = (&mut run.sim, |i: usize| {
        format!("{} {}", FIRST[i % 25], LAST[i / 25 % 10])
    });
    sim.clear_world("Folders");
    for album in 0..250 {
        let title = leak(name(album));
        let artist = leak(format!("The {}", name(album * 7 % 125)));
        for n in 0..12 {
            let song = leak(name(album * 11 + n * 31));
            let track = Track {
                file: "",
                title: Some(song),
                artist: Some(artist),
                album: Some(title),
                format: "FLAC",
                rate: 44_100,
                bits: 16,
                kbps: 900,
                size: 27_000_000,
                duration_ms: 240_000,
                cover: None,
                lyrics: None,
            };
            sim.add_track(&format!("{album:03}/{n:02} {song}.flac"), track);
        }
    }
}

struct Hand<'f> {
    run: Run<'f>,
    presses: u32,
    detents: u32,
    since: u32,
}

impl Hand<'_> {
    fn wait(&mut self, ms: u32) {
        self.run.advance(self.run.now + ms);
    }

    fn press(&mut self, button: Button) {
        self.presses += 1;
        self.run.feed(Raw::Down(button));
        self.wait(80);
        self.run.feed(Raw::Up(button));
        self.wait(LOOK_MS);
    }

    fn hold(&mut self, button: Button, ms: u32) {
        self.presses += 1;
        self.run.feed(Raw::Down(button));
        self.wait(ms);
        self.run.feed(Raw::Up(button));
        self.wait(LOOK_MS);
    }

    fn turn(&mut self, way: i8, ms: u32) {
        self.detents += 1;
        self.run.feed(Raw::Wheel(way));
        self.wait(ms);
    }

    fn cursor(&self) -> usize {
        self.run.ui.level().cursor.into()
    }

    fn label(&self, row: usize) -> String {
        let state = self.run.sim.state();
        state
            .library
            .entry(row)
            .map_or("", |e| e.label())
            .to_string()
    }

    fn find(&self, label: &str) -> usize {
        let len = self.run.sim.state().library.len;
        (0..len)
            .find(|&i| self.label(i) == label)
            .unwrap_or_else(|| panic!("no {label} here"))
    }

    /// Down a short list, a row a detent.
    fn step_to(&mut self, row: usize) {
        while self.cursor() != row {
            let way = if self.cursor() < row { 1 } else { -1 };
            self.turn(way, NEAR_MS);
        }
        self.wait(LOOK_MS / 2);
    }

    /// To `label` in the list on show: by its letter in Find, then by
    /// pages, then by rows.
    fn go_to(&mut self, label: &str) {
        let (row, want) = (self.find(label), Initial::of_utf8(label));
        let here = |hand: &Self| Initial::of_utf8(&hand.label(hand.cursor()));
        if here(self) != want {
            self.press(Button::Power);
            assert_eq!(self.run.ui.mode(), Mode::Find);
            for _ in 0..100 {
                if here(self) == want {
                    break;
                }
                let way = if self.cursor() < row { 1 } else { -1 };
                self.turn(way, FAR_MS);
            }
            assert!(here(self) == want, "Find did not reach {label}");
            self.wait(LOOK_MS / 2);
            self.press(Button::Ok);
        }
        for _ in 0..100 {
            let off = row as i32 - self.cursor() as i32;
            if off.abs() <= 7 {
                break;
            }
            self.turn(off.signum() as i8, FAR_MS);
        }
        self.wait(260);
        self.step_to(row);
    }

    fn home(&mut self) {
        while self.run.ui.screen() != Screen::Home {
            self.hold(Button::Ok, 500);
        }
        self.step_to(0);
    }

    fn start(&mut self) {
        self.home();
        (self.presses, self.detents, self.since) = (0, 0, self.run.now);
    }
}

const PICKS: [usize; 5] = [3, 60, 121, 187, 240];

/// Runs `job` for a song of each of [`PICKS`], and prints and holds the mean
/// of what they cost.
fn mean(hand: &mut Hand, name: &str, budget: u32, job: &mut dyn FnMut(&mut Hand, [&str; 3])) {
    let (mut presses, mut detents, mut ms) = (0, 0, 0);
    for album in PICKS {
        let (artist, title, song) = hand.run.sim.names_of(album * 12 + 5);
        hand.start();
        job(hand, [&artist, &title, &song]);
        presses += hand.presses;
        detents += hand.detents;
        ms += hand.run.now - hand.since;
    }
    let n = PICKS.len() as u32;
    let (presses, detents, tenths) = (presses / n, detents / n, ms / n / 100);
    println!(
        "{name:<44} {presses:>3} presses {detents:>4} detents {:>3}.{} s",
        tenths / 10,
        tenths % 10
    );
    assert!(
        tenths <= budget,
        "{name}: {tenths} tenths of a second, budget {budget}"
    );
}

#[test]
fn everyday_jobs_keep_their_price() {
    let run = Run::new(Fonts {
        assets: None,
        fallback: None,
    });
    let mut hand = Hand {
        run,
        presses: 0,
        detents: 0,
        since: 0,
    };
    library(&mut hand.run);
    // Home's rows: Now Playing, Music, Playlists. Music's: Artists, Albums, Songs.
    let to_albums = |hand: &mut Hand| {
        for row in [1, 1] {
            hand.step_to(row);
            hand.press(Button::Ok);
        }
    };
    let to_artists = |hand: &mut Hand| {
        for row in [1, 0] {
            hand.step_to(row);
            hand.press(Button::Ok);
        }
    };
    for shelf in [false, true] {
        hand.run.sim.shelf = shelf;
        let how = if shelf { "shelf" } else { "grid" };
        mean(
            &mut hand,
            &format!("a known album ({how})"),
            51,
            &mut |hand, [_, album, _]| {
                to_albums(hand);
                hand.go_to(album);
                hand.press(Button::Ok);
                hand.press(Button::Ok);
            },
        );
        mean(
            &mut hand,
            &format!("a known song of a known album ({how})"),
            60,
            &mut |hand, [_, album, song]| {
                to_albums(hand);
                hand.go_to(album);
                hand.press(Button::Ok);
                let row = hand.find(song);
                hand.step_to(row);
                hand.press(Button::Ok);
            },
        );
        mean(
            &mut hand,
            &format!("a known artist's album ({how})"),
            52,
            &mut |hand, [artist, album, _]| {
                to_artists(hand);
                hand.go_to(artist);
                hand.press(Button::Ok);
                let row = hand.find(album);
                hand.step_to(row);
                hand.press(Button::Ok);
                hand.press(Button::Ok);
            },
        );
    }
    mean(&mut hand, "a known song by its title", 54, &mut |hand,
                                                           [
        _,
        _,
        song,
    ]| {
        for row in [1, 2] {
            hand.step_to(row);
            hand.press(Button::Ok);
        }
        hand.go_to(song);
        hand.press(Button::Ok);
    });
    // From the songs of an album, two songs on.
    let opened = |hand: &mut Hand, album: &str| {
        to_albums(hand);
        hand.go_to(album);
        hand.press(Button::Ok);
        (hand.presses, hand.detents, hand.since) = (0, 0, hand.run.now);
    };
    mean(
        &mut hand,
        "back to the player from an album",
        16,
        &mut |hand, [_, album, _]| {
            opened(hand, album);
            hand.hold(Button::Ok, 1050);
            assert_eq!(hand.run.ui.screen(), Screen::NowPlaying);
        },
    );
    mean(
        &mut hand,
        "another song of the album playing",
        20,
        &mut |hand, [_, album, _]| {
            opened(hand, album);
            hand.press(Button::Ok);
            (hand.presses, hand.detents, hand.since) = (0, 0, hand.run.now);
            hand.hold(Button::Ok, 500);
            hand.step_to(3);
            hand.press(Button::Ok);
            assert_eq!(hand.run.ui.screen(), Screen::NowPlaying);
        },
    );
    mean(
        &mut hand,
        "the next album along, from the player",
        27,
        &mut |hand, [_, album, _]| {
            opened(hand, album);
            hand.press(Button::Ok);
            hand.hold(Button::Ok, 1050);
            (hand.presses, hand.detents, hand.since) = (0, 0, hand.run.now);
            to_albums(hand);
            assert_eq!(hand.label(hand.cursor()), album, "the shelf kept its place");
            hand.turn(1, NEAR_MS);
            hand.press(Button::Ok);
            hand.press(Button::Ok);
            assert_eq!(hand.run.ui.screen(), Screen::NowPlaying);
        },
    );
    mean(
        &mut hand,
        "what plays three songs on, and play it",
        35,
        &mut |hand, [_, album, _]| {
            opened(hand, album);
            hand.press(Button::Ok);
            (hand.presses, hand.detents, hand.since) = (0, 0, hand.run.now);
            // Held on to Home, whose Up next row leads there.
            hand.hold(Button::Ok, 1050);
            assert_eq!(hand.run.ui.screen(), Screen::Home);
            hand.step_to(3);
            hand.press(Button::Ok);
            assert_eq!(hand.run.ui.screen(), Screen::Queue);
            hand.step_to(2);
            hand.press(Button::Ok);
            assert_eq!(hand.run.ui.screen(), Screen::NowPlaying);
        },
    );
    mean(
        &mut hand,
        "the album of the song playing, and another of its songs",
        44,
        &mut |hand, [_, album, _]| {
            opened(hand, album);
            hand.press(Button::Ok);
            (hand.presses, hand.detents, hand.since) = (0, 0, hand.run.now);
            // Home, its player held for Track info, the Album row.
            hand.hold(Button::Ok, 1050);
            hand.step_to(0);
            hand.hold(Button::Ok, 500);
            assert_eq!(hand.run.ui.screen(), Screen::TrackInfo);
            hand.press(Button::Ok);
            assert_eq!(hand.run.ui.screen(), Screen::Browse);
            hand.step_to(3);
            hand.press(Button::Ok);
            assert_eq!(hand.run.ui.screen(), Screen::NowPlaying);
        },
    );
}
