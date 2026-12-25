//! The simulated player (`neo_ui_sim::Run`) as a WebAssembly module: the
//! page in `docs/` feeds it keys and time and shows its panel. One instance
//! of the module is one player.
//!
//! Bytes go in through [`buffer`]: the page asks for room, writes there and
//! calls the function that reads them.

use neo_ui::input::{Button, Raw};
use neo_ui::text::Fonts;
use neo_ui::ui::Screen;
use neo_ui_sim::Run;
use neo_ui_sim::demo::{Track, leak};
use std::cell::RefCell;

struct Page {
    run: Run<'static>,
    /// The panel as the page's canvas takes it, RGBA.
    rgba: Vec<u8>,
}

thread_local! {
    static BUFFER: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static PAGE: RefCell<Page> = RefCell::new(Page::new());
}

impl Page {
    fn new() -> Self {
        let assets = neo_ui_assets::Assets::parse(neo_ui_assets::BLOB).ok();
        let mut run = Run::new(Fonts {
            assets: assets.map(|a| &*Box::leak(Box::new(a))),
            fallback: None,
        });
        run.sim.clear_world("Folders");
        run.sim.shelf = true;
        run.sim.settings.motion = true;
        // As the firmware starts: an album ends after its last song.
        run.sim.settings.play_mode = neo_ui::state::PlayMode::Once;
        Self {
            run,
            rgba: vec![255; 4 * neo_ui_sim::PIXELS],
        }
    }
}

fn run<T>(f: impl FnOnce(&mut Run<'static>) -> T) -> T {
    PAGE.with_borrow_mut(|p| f(&mut p.run))
}

fn text() -> String {
    BUFFER.with_borrow(|b| String::from_utf8_lossy(b).into_owned())
}

/// Room for `len` bytes, which the next call reads.
#[unsafe(no_mangle)]
pub extern "C" fn buffer(len: usize) -> *mut u8 {
    BUFFER.with_borrow_mut(|b| {
        b.clear();
        b.resize(len, 0);
        b.as_mut_ptr()
    })
}

/// The buffer's JPEG as a cover: its number, or -1.
#[unsafe(no_mangle)]
pub extern "C" fn cover() -> i32 {
    BUFFER.with_borrow(|b| run(|r| r.sim.add_cover(b).map_or(-1, |i| i as i32)))
}

/// The buffer's LRC file as lyrics: their number.
#[unsafe(no_mangle)]
pub extern "C" fn lyrics() -> i32 {
    BUFFER.with_borrow(|b| run(|r| r.sim.add_lyrics_text(b) as i32))
}

/// A track on the card. The buffer holds its path, title, artist and album,
/// a line each; `cover` and `lyrics` are numbers, or -1.
#[unsafe(no_mangle)]
pub extern "C" fn track(cover: i32, lyrics: i32, duration_ms: u32) {
    let text = text();
    let mut lines = text.split('\n');
    let path = lines.next().unwrap_or("");
    let mut tag = || lines.next().filter(|s| !s.is_empty()).map(leak);
    let track = Track {
        file: "",
        title: tag(),
        artist: tag(),
        album: tag(),
        format: "FLAC",
        rate: 44_100,
        bits: 16,
        kbps: 905,
        size: 30_000_000,
        duration_ms,
        cover: usize::try_from(cover).ok(),
        lyrics: usize::try_from(lyrics).ok(),
        genre: None,
    };
    run(|r| r.sim.add_track(path, track));
}

/// Runs the buffer's line of a script, as `crates/ui-sim/scenarios` has
/// them. Whether it was one.
#[unsafe(no_mangle)]
pub extern "C" fn line() -> bool {
    let text = text();
    run(|r| r.line(&text).is_ok())
}

/// Key `key` (OK, Vol+, Vol-, Power) goes down or comes up.
#[unsafe(no_mangle)]
pub extern "C" fn key(key: usize, down: bool) {
    let keys = [Button::Ok, Button::VolUp, Button::VolDown, Button::Power];
    let Some(&key) = keys.get(key) else {
        return;
    };
    let raw = if down { Raw::Down(key) } else { Raw::Up(key) };
    run(|r| r.feed(raw));
}

/// The wheel turns `detents`, right being more.
#[unsafe(no_mangle)]
pub extern "C" fn wheel(detents: i32) {
    run(|r| r.feed(Raw::Wheel(detents.clamp(-127, 127) as i8)));
}

/// Albums as a shelf, or as a grid.
#[unsafe(no_mangle)]
pub extern "C" fn shelf(on: bool) {
    run(|r| r.sim.shelf = on);
}

/// Made-up levels for the bars at `now`, since the page has no sound: a
/// beat in the bass and slower waves above it.
fn levels(now: u32) -> [u8; neo_ui::scene::BARS] {
    let t = now as f32 / 1000.0;
    let beat = (-(t * 2.0).fract() * 5.0).exp();
    core::array::from_fn(|i| {
        let x = i as f32;
        let wave =
            (t * 2.3 + x * 0.55).sin() + (t * 3.7 - x * 0.9).sin() + (t * 7.1 + x * 2.2).sin();
        let bass = beat * 90.0 / (1.0 + x * 0.5);
        (150.0 - 4.5 * x + 20.0 * wave + bass).clamp(4.0, 255.0) as u8
    })
}

/// `ms` pass, and the panel is painted: 240 by 320 pixels, RGBA.
#[unsafe(no_mangle)]
pub extern "C" fn frame(ms: u32) -> *const u8 {
    PAGE.with_borrow_mut(|p| {
        let was = p.run.now;
        p.run.advance(was + ms);
        p.run.sim.play(ms);
        p.run.sim.spectrum = if p.run.sim.paused {
            [0; neo_ui::scene::BARS]
        } else {
            levels(p.run.now)
        };
        for (to, &c) in p.rgba.chunks_exact_mut(4).zip(p.run.frame()) {
            let c = u32::from(c);
            to[0] = ((c >> 11) * 255 / 31) as u8;
            to[1] = ((c >> 5 & 63) * 255 / 63) as u8;
            to[2] = ((c & 31) * 255 / 31) as u8;
        }
        p.rgba.as_ptr()
    })
}

/// What is on the panel: 1 the albums on the shelf or the grid, 2 the
/// player, 3 the closed player, 0 anything else.
#[unsafe(no_mangle)]
pub extern "C" fn place() -> i32 {
    run(|r| match r.ui.screen() {
        _ if r.ui.locked() => 3,
        Screen::NowPlaying => 2,
        Screen::Browse if r.sim.albums() => 1,
        _ => 0,
    })
}

/// How many playlists were made on the player.
#[unsafe(no_mangle)]
pub extern "C" fn made() -> usize {
    run(|r| r.sim.made.iter().filter(|l| !l.is_empty()).count())
}

/// The selected row.
#[unsafe(no_mangle)]
pub extern "C" fn cursor() -> i32 {
    run(|r| r.ui.level().cursor.into())
}

/// The cover of row `row` of the list on the panel, or -1.
#[unsafe(no_mangle)]
pub extern "C" fn cover_of(row: usize) -> i32 {
    run(|r| r.sim.cover_of(row).map_or(-1, |i| i as i32))
}

/// The cover of the track that plays, or -1.
#[unsafe(no_mangle)]
pub extern "C" fn playing() -> i32 {
    run(|r| {
        let track = r.sim.playing.and_then(|t| r.sim.tracks.get(t));
        track.and_then(|t| t.cover).map_or(-1, |i| i as i32)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(text: &str) {
        buffer(text.len());
        BUFFER.with_borrow_mut(|b| b.copy_from_slice(text.as_bytes()));
    }

    fn at(x: usize, y: usize) -> [u8; 3] {
        PAGE.with_borrow(|p| p.rgba[4 * (240 * y + x)..][..3].try_into().unwrap())
    }

    /// The page's calls, in its order: a card, a shelf, a turn, a track.
    #[test]
    fn a_page_can_browse_and_play() {
        let jpeg = include_bytes!("../../ui-sim/covers/dawn.jpg");
        buffer(jpeg.len());
        BUFFER.with_borrow_mut(|b| b.copy_from_slice(jpeg));
        let art = cover();
        assert!(art >= 0);
        for album in ["Amber", "Blue"] {
            put(&format!("{album}/01 One.flac\nOne\nSomebody\n{album}"));
            track(if album == "Blue" { art } else { -1 }, -1, 60_000);
        }
        put("menu theater");
        assert!(line());
        for step in [
            "play 0", "wheel 1", "press ok", "wheel 1", "press ok", "wait 600",
        ] {
            put(step);
            assert!(line(), "{step}");
        }
        frame(16);
        assert_eq!(
            (place(), cursor(), cover_of(0), cover_of(1)),
            (1, 0, -1, art)
        );
        let ground = at(2, 2);
        wheel(1);
        frame(1000);
        assert_eq!(cursor(), 1);
        assert_ne!(at(2, 2), ground, "the page takes the cover's colour");
        for _ in 0..2 {
            key(0, true);
            frame(30);
            key(0, false);
            frame(600);
        }
        assert_eq!((place(), playing()), (2, art));
        put("no such step");
        assert!(!line());
    }
}
