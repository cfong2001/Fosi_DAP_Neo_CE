//! Navigation, focus-mode and scroll timing, long presses, the lock,
//! theater colours and the retained model, through the public API.

use neo_ui::input::{
    Button, FAR_PRESS_MS, Gestures, Input, LONG_PRESS_MS, OK_PRESS_MS, POWER_OFF_MS,
    POWER_PRESS_MS, Raw,
};
use neo_ui::scene::{Paint, Retained, Scene, render};
use neo_ui::screens::{self, ART, ROW};
use neo_ui::state::{
    AppState, Battery, BtAutoOff, BtView, Command, Cover, Crossfeed, DacFilter, Entry, EntryKind,
    EqEdit, EqView, Folder, Ground, LYRIC_WINDOW, Lyrics, NowPlaying, PlayMode, PowerProfile,
    Settings, Tag, sort_entries,
};
use neo_ui::text::{Bitmap, Face, Fonts, GlyphImage, GlyphSource};
use neo_ui::ui::{
    COVER_MS, DWELL_MS, FAVOURITES, FOCUS_HIDE_MS, GLIDE_MS, GROW_MS, LISTS, MELT_MS, MODE_MS,
    Mode, On, PLAY_NEXT, SCROLL_PX_PER_S, SLIDE_MS, Screen, TEACH_MS, Toast, UP_NEXT, audible,
    scroll_offset,
};
use neo_ui::{Band, Ui};

const RED: [u16; 4] = [0xF800; 4];

fn entries() -> Vec<Entry<'static>> {
    let track = |n| Entry {
        kind: EntryKind::Track,
        file_name: n,
        title: None,
        sub: None,
    };
    let mut v: Vec<Entry> = (1..=12)
        .map(|i| track(Box::leak(format!("Track {i}.mp3").into_boxed_str())))
        .collect();
    v.push(Entry {
        kind: EntryKind::Folder,
        file_name: "Zebra",
        title: None,
        sub: None,
    });
    sort_entries(&mut v);
    v
}

const PRESETS: [&str; 3] = ["Warm", "Bright", "Mine"];

/// Off, two built-ins and one of the listener's own, "Warm" playing.
const EQ: EqView<'static> = EqView {
    presets: &PRESETS,
    customs: 1,
    committed: 1,
    curve: &[],
    preamp: -35,
    preamp_auto: true,
    name: "Warm",
    gains: [10; 31],
    custom: false,
};

fn state<'a>(entries: &'a [Entry<'a>], depth: u8, cover: Option<Cover<'a>>) -> AppState<'a> {
    AppState {
        clock: Some((9, 41)),
        date: None,
        battery: Some(Battery {
            percent: 50,
            charging: false,
        }),
        headphones: false,
        bluetooth: false,
        bt: BtView::OFF,
        library: Folder::whole("Music", depth, entries),
        queue: Folder::whole("Queue", 0, &entries[entries.len().saturating_sub(3)..]),
        queued: 3,
        shelf: false,
        playing: Some(NowPlaying {
            track: 1,
            file_name: "a.flac",
            title: Some("A"),
            artist: None,
            album: None,
            format: "FLAC",
            sample_rate: 44_100,
            bits: 16,
            bitrate_kbps: 900,
            size_bytes: 1,
            elapsed_ms: 60_000,
            duration_ms: 120_000,
            playing: true,
            cover,
            cover_pending: false,
            favourite: false,
            lyrics: None,
        }),
        settings: Settings {
            dac_filter: DacFilter::SlowLowLatency,
            power: PowerProfile::Saver.values(),
            menu: Ground::Dark,
            player: Ground::Theater,
            focus: true,
            play_mode: PlayMode::All,
            bt_auto_off: BtAutoOff::Min5,
            gain_high: false,
            balance: 0,
            crossfeed: Crossfeed::Off,
            clock_24h: true,
            motion: false,
            visualizer: true,
            taught: 2,
        },
        eq: EQ,
        playlists: &[],
        favourites: Some(0),
        made: [0; 8],
        opened: None,
        has: None,
        tags: Some([3, 4, 12, 2]),
        check: Default::default(),
        volume: 50,
        sleep_min: None,
        spectrum: [0; neo_ui::scene::BARS],
    }
}

fn press(ui: &mut Ui, b: Button, now: u32, s: &AppState) -> Option<Command> {
    assert_eq!(ui.raw(Raw::Down(b), now, s), None);
    ui.raw(Raw::Up(b), now, s)
}

/// Home's first row is Now Playing.
fn open_player(ui: &mut Ui, now: u32, s: &AppState) {
    press(ui, Button::Ok, now, s);
    assert_eq!(ui.screen(), Screen::NowPlaying);
}

#[test]
fn scroll_dwells_scrolls_dwells_and_restarts() {
    assert_eq!(scroll_offset(0, 5_000), 0);
    assert_eq!(scroll_offset(-10, 5_000), 0);
    let over = 60;
    let travel = over as u32 * 1000 / SCROLL_PX_PER_S;
    assert_eq!(scroll_offset(over, 0), 0);
    assert_eq!(scroll_offset(over, DWELL_MS - 1), 0);
    assert_eq!(scroll_offset(over, DWELL_MS + 1000), SCROLL_PX_PER_S as i16);
    assert_eq!(scroll_offset(over, DWELL_MS + travel), over);
    assert_eq!(scroll_offset(over, DWELL_MS + travel + DWELL_MS - 1), over);
    assert_eq!(scroll_offset(over, 2 * DWELL_MS + travel), 0);
}

#[test]
fn title_scroll_restarts_on_a_new_track() {
    let e = entries();
    let mut s = state(&e, 0, None);
    let mut ui = Ui::new(0);
    open_player(&mut ui, 0, &s);
    ui.tick(10, &s); // the first track seen restarts the clock
    ui.tick(3_000, &s);
    assert_eq!(ui.scroll_elapsed(3_000), 2_990);
    s.playing.as_mut().unwrap().track = 2;
    ui.tick(3_010, &s);
    assert_eq!(ui.scroll_elapsed(3_010), 0);
}

#[test]
fn focus_hides_after_five_idle_seconds_and_the_first_press_already_acts() {
    let e = entries();
    let s = state(&e, 0, None);
    let mut ui = Ui::new(0);
    open_player(&mut ui, 1_000, &s);
    ui.tick(1_000 + FOCUS_HIDE_MS - 10, &s);
    assert!(!ui.focus_hidden());
    ui.tick(1_000 + FOCUS_HIDE_MS, &s);
    assert!(ui.focus_hidden());
    assert_eq!(
        press(&mut ui, Button::Ok, 7_000, &s),
        Some(Command::TogglePause)
    );
    assert!(!ui.focus_hidden());
    assert_eq!(
        press(&mut ui, Button::Ok, 7_100, &s),
        Some(Command::TogglePause)
    );
    // The volume and a skip work without the controls, which stay hidden.
    ui.tick(7_100 + FOCUS_HIDE_MS, &s);
    assert!(ui.focus_hidden());
    assert_eq!(ui.raw(Raw::Wheel(3), 13_000, &s), Some(Command::Volume(3)));
    assert_eq!(ui.toast(13_000), Some(Toast::Volume));
    assert_eq!(
        press(&mut ui, Button::VolDown, 13_100, &s),
        Some(Command::Volume(-1))
    );
    ui.raw(Raw::Down(Button::VolUp), 14_000, &s);
    assert_eq!(
        ui.tick(14_000 + LONG_PRESS_MS, &s),
        Some(Command::Next),
        "a skip"
    );
    ui.raw(Raw::Up(Button::VolUp), 15_000, &s);
    assert!(ui.focus_hidden());
    // The idle clock starts again from the waking press.
    press(&mut ui, Button::Ok, 16_000, &s);
    ui.tick(16_000 + FOCUS_HIDE_MS - 1, &s);
    assert!(!ui.focus_hidden());
}

/// The motion between two settled frames: where each starts, that it only
/// closes in, and that it ends in time.
#[test]
fn pages_lists_and_colours_move_and_come_to_rest() {
    let e = entries();
    let mut s = state(&e, 0, None);
    s.settings.motion = true;
    let mut ui = Ui::new(0);
    ui.tick(0, &s);
    assert_eq!(ui.page(0), None);
    // A step down: the selection sets off from a row above its place, and
    // the first frame already shows it on its way.
    ui.raw(Raw::Wheel(1), 1_000, &s);
    // (a cubic, a 16 ms frame in; its integer steps round toward rest).
    let rest = (GLIDE_MS - 16) as f32 / GLIDE_MS as f32;
    let first = f32::from(ui.glide(1_000, 36).0);
    assert!((first + 36.0 * rest.powi(3)).abs() <= 2.0, "{first}");
    let at: Vec<i16> = (0..GLIDE_MS).map(|t| ui.glide(1_000 + t, 36).0).collect();
    assert!(at.windows(2).all(|w| w[0] <= w[1]), "{at:?}");
    assert_eq!(ui.glide(1_000 + GLIDE_MS, 36), (0, 0));
    // A page: in from the right, back to the left, over the whole panel.
    press(&mut ui, Button::Ok, 2_000, &s);
    let (window, shift) = ui.page(2_000).unwrap();
    assert!(
        !window.is_empty() && (150..236).contains(&shift.0),
        "{shift:?}"
    );
    let (window, shift) = ui.page(2_000 + SLIDE_MS / 2).unwrap();
    assert_eq!((window.right(), window.x), (240, shift.0));
    assert!((1..120).contains(&shift.0), "{shift:?}");
    assert_eq!(ui.page(2_000 + SLIDE_MS), None);
    assert!(ui.arriving(2_000 + SLIDE_MS) && !ui.arriving(2_000 + SLIDE_MS + 16));
    press(&mut ui, Button::Back, 3_000, &s);
    assert!(ui.page(3_000).unwrap().1.0 < -150);
    // The lock drops from the top.
    ui.input(Input::Long(Button::Power), 4_000, &s);
    assert!(ui.page(4_000).unwrap().1.1 < -200);
    // The setting stops all of it at once.
    s.settings.motion = false;
    ui.tick(4_001, &s);
    assert_eq!(ui.page(4_001), None);
}

#[test]
fn the_ground_melts_once_the_next_cover_is_here() {
    let e = entries();
    let blue = [0x001Fu16; 4];
    let mut s = state(&e, 0, Some(Cover::new(2, 2, &RED, 0)));
    s.settings.player = Ground::Theater;
    s.settings.motion = true;
    let mut ui = Ui::new(0);
    ui.tick(0, &s);
    let red = screens::theater([255, 0, 0]);
    assert_eq!(ui.look(0, &s), red);
    // The next track's cover still decodes: the old colours stay.
    let playing = s.playing.as_mut().unwrap();
    (playing.cover, playing.cover_pending, playing.track) = (None, true, 9);
    ui.tick(1_000, &s);
    assert_eq!(ui.look(1_000, &s), red);
    let playing = s.playing.as_mut().unwrap();
    (playing.cover, playing.cover_pending) = (Some(Cover::new(2, 2, &blue, 1)), false);
    ui.tick(2_000, &s);
    assert_eq!(ui.look(2_000, &s), red);
    let end = screens::theater([0, 0, 255]);
    let half = ui.look(2_000 + MELT_MS / 2, &s);
    assert!(half != red && half != end);
    assert_eq!(ui.look(2_000 + MELT_MS, &s), end);
}

#[test]
fn the_sleep_timer_steps_on_from_what_is_left() {
    use neo_ui::state::next_sleep;
    let steps = [(None, 15), (Some(15), 30), (Some(12), 15), (Some(75), 90)];
    for (left, next) in steps {
        assert_eq!(next_sleep(left), next);
    }
    assert_eq!(next_sleep(Some(90)), 0);
}

#[test]
fn focus_needs_the_setting_and_the_player() {
    let e = entries();
    let mut s = state(&e, 0, None);
    let mut ui = Ui::new(0);
    ui.tick(60_000, &s);
    assert!(!ui.focus_hidden(), "only the player hides");
    s.settings.focus = false;
    open_player(&mut ui, 60_000, &s);
    ui.tick(120_000, &s);
    assert!(!ui.focus_hidden());
}

#[test]
fn focus_mode_drops_the_controls_and_leaves_the_cover_where_it_is() {
    let e = entries();
    let s = state(&e, 0, Some(Cover::new(2, 2, &RED, 0)));
    let mut ui = Ui::new(0);
    open_player(&mut ui, 0, &s);
    let count = |ui: &Ui| {
        let mut scene = Scene::default();
        screens::build(ui, &s, 0, &Fonts::NONE, &mut scene);
        let cover = scene
            .nodes()
            .find(|n| matches!(n.paint, Paint::Cover { .. }))
            .unwrap()
            .rect;
        let bars = scene
            .nodes()
            .filter(|n| matches!(n.paint, Paint::Wave { .. }))
            .count();
        (cover, bars)
    };
    assert_eq!(count(&ui), (neo_ui::scene::shadow_box(ART), 1));
    ui.tick(FOCUS_HIDE_MS, &s);
    assert_eq!(count(&ui), (neo_ui::scene::shadow_box(ART), 0));
}

#[test]
fn wheel_moves_the_cursor_within_the_list_and_keeps_it_visible() {
    let e = entries();
    let s = state(&e, 0, None);
    let mut ui = Ui::new(0);
    press(&mut ui, Button::Ok, 0, &s); // Now Playing
    press(&mut ui, Button::Back, 0, &s);
    assert_eq!(ui.screen(), Screen::Home);
    ui.raw(Raw::Wheel(1), 0, &s);
    press(&mut ui, Button::Ok, 0, &s);
    ui.raw(Raw::Wheel(4), 0, &s);
    assert_eq!(press(&mut ui, Button::Ok, 0, &s), Some(Command::BrowseRoot));
    assert_eq!(ui.screen(), Screen::Browse);
    ui.raw(Raw::Wheel(-3), 0, &s);
    assert_eq!(ui.level().cursor, 0);
    ui.raw(Raw::Wheel(10), 0, &s);
    assert_eq!((ui.level().cursor, ui.level().top), (10, 4));
    ui.raw(Raw::Wheel(50), 0, &s);
    assert_eq!((ui.level().cursor, ui.level().top), (12, 6));
    ui.raw(Raw::Wheel(-8), 0, &s);
    assert_eq!((ui.level().cursor, ui.level().top), (4, 4));
}

#[test]
fn folders_open_in_place_and_back_restores_the_cursor() {
    let e = entries();
    let root = state(&e, 0, None);
    let mut ui = Ui::new(0);
    ui.raw(Raw::Wheel(1), 0, &root);
    press(&mut ui, Button::Ok, 0, &root);
    ui.raw(Raw::Wheel(3), 0, &root);
    press(&mut ui, Button::Ok, 0, &root);
    // The folder sorts first; a track opens the player.
    assert_eq!(
        press(&mut ui, Button::Ok, 0, &root),
        Some(Command::OpenEntry(0))
    );
    assert_eq!((ui.screen(), ui.level().cursor), (Screen::Browse, 0));
    let inside = state(&e, 1, None);
    ui.raw(Raw::Wheel(2), 0, &inside);
    assert_eq!(
        press(&mut ui, Button::Back, 0, &inside),
        Some(Command::ParentFolder)
    );
    assert_eq!((ui.screen(), ui.level().cursor), (Screen::Browse, 0));
    ui.raw(Raw::Wheel(3), 0, &root);
    assert_eq!(
        press(&mut ui, Button::Ok, 0, &root),
        Some(Command::OpenEntry(3))
    );
    assert_eq!(ui.screen(), Screen::NowPlaying);
    // At the root, Back leaves the browser.
    press(&mut ui, Button::Back, 0, &root);
    press(&mut ui, Button::Back, 0, &root);
    assert_eq!(ui.screen(), Screen::Music);
    press(&mut ui, Button::Back, 0, &root);
    assert_eq!(ui.screen(), Screen::Home);
}

#[test]
fn music_opens_what_the_tags_name_and_remembers_the_way() {
    let e = entries();
    let s = state(&e, 0, None);
    let mut ui = Ui::new(0);
    ui.raw(Raw::Wheel(1), 0, &s);
    for (row, tag) in Tag::ALL.into_iter().enumerate() {
        assert_eq!(press(&mut ui, Button::Ok, 0, &s), None);
        assert_eq!(ui.screen(), Screen::Music);
        assert_eq!(ui.level().cursor as usize, row.saturating_sub(1));
        ui.raw(Raw::Wheel(i8::from(row > 0)), 0, &s);
        assert_eq!(
            press(&mut ui, Button::Ok, 0, &s),
            Some(Command::OpenTags(tag))
        );
        assert_eq!(ui.screen(), Screen::Browse);
        press(&mut ui, Button::Back, 0, &s);
        press(&mut ui, Button::Back, 0, &s);
        assert_eq!(ui.screen(), Screen::Home);
    }
}

#[test]
fn settings_screens_open_on_the_current_choice_and_set_it() {
    let e = entries();
    let s = state(&e, 0, None);
    let mut ui = Ui::new(0);
    ui.raw(Raw::Wheel(5), 0, &s);
    press(&mut ui, Button::Ok, 0, &s);
    assert_eq!(ui.screen(), Screen::Settings);
    press(&mut ui, Button::Ok, 0, &s);
    assert_eq!((ui.screen(), ui.level().cursor), (Screen::Eq, 1));
    ui.raw(Raw::Wheel(-1), 0, &s);
    // OK commits the row; the list stays, to compare with another.
    assert_eq!(press(&mut ui, Button::Ok, 0, &s), Some(Command::SetEq(0)));
    assert_eq!(ui.screen(), Screen::Eq);
    press(&mut ui, Button::Back, 0, &s);
    assert_eq!(ui.screen(), Screen::Settings);
    ui.raw(Raw::Wheel(3), 0, &s);
    press(&mut ui, Button::Ok, 0, &s);
    assert_eq!((ui.screen(), ui.level().cursor), (Screen::DacFilter, 2));
    ui.raw(Raw::Wheel(2), 0, &s);
    let nos = Command::SetDacFilter(DacFilter::NonOversampling);
    assert_eq!(press(&mut ui, Button::Ok, 0, &s), Some(nos));
    press(&mut ui, Button::Back, 0, &s);
    ui.raw(Raw::Wheel(1), 0, &s);
    press(&mut ui, Button::Ok, 0, &s);
    assert_eq!((ui.screen(), ui.level().cursor), (Screen::Power, 2));
    ui.raw(Raw::Wheel(-2), 0, &s);
    assert_eq!(
        press(&mut ui, Button::Ok, 0, &s),
        Some(Command::SetPower(PowerProfile::High))
    );
    press(&mut ui, Button::Back, 0, &s);
    ui.raw(Raw::Wheel(4), 0, &s); // Menu background
    assert_eq!(
        press(&mut ui, Button::Ok, 0, &s),
        Some(Command::SetMenu(Ground::Light))
    );
    ui.raw(Raw::Wheel(1), 0, &s); // Player background, theater to dark
    assert_eq!(
        press(&mut ui, Button::Ok, 0, &s),
        Some(Command::SetPlayer(Ground::Dark))
    );
    ui.raw(Raw::Wheel(6), 0, &s); // Crossfeed, a step on each press
    assert_eq!(
        press(&mut ui, Button::Ok, 0, &s),
        Some(Command::SetCrossfeed(Crossfeed::Light))
    );
    assert_eq!(Crossfeed::Strong.next(), Crossfeed::Off);
}

#[test]
fn power_profiles_match_only_all_three_values() {
    let mut v = PowerProfile::Balanced.values();
    assert_eq!(
        (v.brightness_percent, v.screen_off_s, v.power_off_min),
        (60, 30, 10)
    );
    assert_eq!(PowerProfile::matching(v), Some(PowerProfile::Balanced));
    v.brightness_percent = 61;
    assert_eq!(PowerProfile::matching(v), None);
}

#[test]
fn presses_are_short_until_held_long_enough() {
    let mut g = Gestures::default();
    assert_eq!(g.raw(Raw::Down(Button::Ok), 0), None);
    assert_eq!(
        g.raw(Raw::Up(Button::Ok), OK_PRESS_MS - 1),
        Some(Input::Press(Button::Ok))
    );
    g.raw(Raw::Down(Button::Ok), 1_000);
    assert_eq!(g.tick(1_000 + OK_PRESS_MS - 1), None);
    assert_eq!(g.tick(1_000 + OK_PRESS_MS), Some(Input::Long(Button::Ok)));
    assert_eq!(g.tick(1_000 + 2 * OK_PRESS_MS), None, "fires once");
    assert_eq!(g.raw(Raw::Up(Button::Ok), 3_000), None, "release is silent");
    assert_eq!(g.raw(Raw::Wheel(-2), 3_000), Some(Input::Wheel(-2)));
}

/// Closed, the keys work without a look at the screen, and what a pocket
/// can turn or hold does nothing.
#[test]
fn power_closes_and_the_keys_still_play_skip_and_set_the_volume() {
    let e = entries();
    let s = state(&e, 0, None);
    let mut ui = Ui::new(0);
    ui.input(Input::Long(Button::Power), 0, &s);
    assert!(ui.locked());
    let does = [
        (Input::Press(Button::Ok), Some(Command::TogglePause)),
        (Input::Press(Button::VolUp), Some(Command::Volume(1))),
        (Input::Press(Button::VolDown), Some(Command::Volume(-1))),
        (Input::Long(Button::VolUp), Some(Command::Next)),
        (Input::Long(Button::VolDown), Some(Command::Prev)),
        (Input::Wheel(1), None),
        (Input::Long(Button::Ok), None),
        (Input::Far, None),
    ];
    for (input, does) in does {
        assert_eq!(ui.input(input, 100, &s), does, "{input:?}");
        assert_eq!(audible(input, On::Closed), does, "{input:?}");
        assert!(ui.locked() && ui.screen() == Screen::Home, "{input:?}");
    }
    press(&mut ui, Button::Power, 3_000, &s);
    assert!(!ui.locked(), "one press opens it");
}

/// Held and let go, Power locks. Held on, it switches the player off, and
/// nothing else on the way.
#[test]
fn power_held_locks_or_switches_off_never_both() {
    let e = entries();
    let s = state(&e, 0, None);
    let mut ui = Ui::new(0);
    ui.raw(Raw::Down(Button::Power), 1_000, &s);
    assert_eq!(ui.tick(1_000 + POWER_PRESS_MS, &s), None);
    let up = ui.raw(Raw::Up(Button::Power), 1_000 + POWER_PRESS_MS, &s);
    assert_eq!(up, None);
    assert!(ui.locked());

    let mut ui = Ui::new(0);
    ui.raw(Raw::Down(Button::Power), 0, &s);
    for now in 0..POWER_OFF_MS {
        assert_eq!(ui.tick(now, &s), None);
    }
    assert_eq!(ui.raw(Raw::Up(Button::Power), POWER_OFF_MS, &s), None);
    assert!(!ui.locked());
}

#[test]
fn entries_sort_naturally_folders_first_with_titles_over_file_names() {
    let mut v = [
        Entry {
            kind: EntryKind::Track,
            file_name: "b.mp3",
            title: Some("Track 10"),
            sub: None,
        },
        Entry {
            kind: EntryKind::Track,
            file_name: "a.mp3",
            title: Some("track 2"),
            sub: None,
        },
        Entry {
            kind: EntryKind::Track,
            file_name: "Track 3.mp3",
            title: Some("  "),
            sub: None,
        },
        Entry {
            kind: EntryKind::Folder,
            file_name: "Zz",
            title: None,
            sub: None,
        },
    ];
    sort_entries(&mut v);
    let labels: Vec<&str> = v.iter().map(|e| e.label()).collect();
    assert_eq!(labels, ["Zz", "track 2", "Track 3.mp3", "Track 10"]);
}

#[test]
fn theater_ground_comes_from_the_cover_and_the_bar_inverts_it() {
    let e = entries();
    let cover = Cover::new(2, 2, &RED, 0);
    let mut s = state(&e, 0, Some(cover));
    s.settings.player = Ground::Theater;
    // The frame of an all-red cover is red; red is light enough for dark ink.
    let p = screens::player_palette(&s);
    assert_eq!(p, screens::theater([255, 0, 0]));
    let ground = p.bg;
    assert_eq!((ground, p.fg), (0xF800, 0x0000));
    let mut ui = Ui::new(0);
    open_player(&mut ui, 0, &s);
    let mut scene = Scene::default();
    screens::build(&ui, &s, 0, &Fonts::NONE, &mut scene);
    let bar = scene
        .nodes()
        .find(|n| matches!(n.paint, Paint::Wave { .. }))
        .unwrap();
    let Paint::Wave {
        played,
        unplayed,
        fraction,
        ..
    } = bar.paint
    else {
        unreachable!()
    };
    // The played wave in the ink, the rest a line between ink and ground.
    assert_eq!((played, fraction), (p.fg, 500));
    assert!(unplayed != ground && unplayed != p.fg);
    // And on screen: the ground behind, the unplayed line after the split.
    let mut px = vec![0u16; 240 * 320];
    let mut retained = Retained::default();
    let damage = retained.update(&scene);
    render(
        &scene,
        &damage,
        &mut Band {
            top: 0,
            pixels: &mut px,
        },
        &Fonts::NONE,
    );
    let at = |x: usize, y: usize| px[y * 240 + x];
    // Dark ink: the ground lightens upward from the cover's colour.
    assert_eq!(at(5, 319), ground);
    assert!(at(5, 0) & 0x07E0 > ground & 0x07E0);
    let row = bar.rect.y as usize + (bar.rect.h as usize - 2) / 2;
    assert_eq!(at(bar.rect.right() as usize - 10, row), unplayed);
    // A dark or light player, or theater with no cover: Soft focus's own.
    s.settings.player = Ground::Light;
    assert_eq!(screens::player_palette(&s), screens::LIGHT);
    s.settings.player = Ground::Theater;
    s.playing.as_mut().unwrap().cover = None;
    assert_eq!(screens::player_palette(&s), screens::DARK);
    // The menus keep their own setting.
    s.settings.menu = Ground::Light;
    assert_eq!(screens::menu_palette(&s), screens::LIGHT);
}

#[test]
fn the_theater_colour_is_the_covers_outer_frame() {
    // 16 x 16: a 2 px blue frame around a red middle, which is ignored.
    let px: Vec<u16> = (0..256)
        .map(|i| {
            let (x, y) = (i % 16, i / 16);
            if x < 2 || y < 2 || x >= 14 || y >= 14 {
                0x001F
            } else {
                0xF800
            }
        })
        .collect();
    assert_eq!(Cover::new(16, 16, &px, 0).frame, Some([0, 0, 255]));
}

#[test]
fn a_cursor_move_repaints_two_rows_and_a_still_frame_nothing() {
    let e = entries();
    let s = state(&e, 0, None);
    let mut ui = Ui::new(0);
    let mut retained = Retained::default();
    let mut scene = Scene::default();
    screens::build(&ui, &s, 0, &Fonts::NONE, &mut scene);
    assert_eq!(retained.update(&scene).rects(), [neo_ui::Rect::SCREEN]);
    screens::build(&ui, &s, 0, &Fonts::NONE, &mut scene);
    assert!(retained.update(&scene).is_empty());
    // From what plays to the row under it, then to the next row.
    ui.raw(Raw::Wheel(1), 0, &s);
    screens::build(&ui, &s, 0, &Fonts::NONE, &mut scene);
    assert!(!retained.update(&scene).is_empty());
    ui.raw(Raw::Wheel(1), 0, &s);
    screens::build(&ui, &s, 0, &Fonts::NONE, &mut scene);
    let damage = retained.update(&scene);
    let area = damage
        .rects()
        .iter()
        .fold(neo_ui::Rect::default(), |a, r| a.union(r));
    assert!(
        area.y > screens::ART_HOME.bottom() && area.h <= 2 * ROW,
        "{area:?}"
    );
}

struct Cyrillic;

impl GlyphSource for Cyrillic {
    fn glyph(&self, ch: char) -> Option<GlyphImage<'_>> {
        ('\u{400}'..='\u{4FF}').contains(&ch).then_some(GlyphImage {
            advance: 11,
            left: 0,
            top: 0,
            width: 16,
            height: 16,
            bitmap: Bitmap::Mono16([0xFFFF; 16]),
        })
    }

    fn baseline(&self) -> i8 {
        13
    }
}

#[test]
fn text_falls_back_to_the_next_source_then_a_box() {
    let assets = neo_ui_assets::Assets::parse(neo_ui_assets::BLOB).unwrap();
    let faces = Fonts {
        assets: Some(&assets),
        fallback: None,
    };
    let with = Fonts {
        fallback: Some(&Cyrillic),
        ..faces
    };
    let a = faces.measure(Face::Body, "A");
    assert_eq!(with.measure(Face::Body, "AЖ"), a + 11);
    let tofu = faces.measure(Face::Body, "Ж");
    assert!(tofu > 0 && tofu != 11);
    assert_eq!(with.measure(Face::Body, "東"), tofu);
    let (end, cut) = with.fit(Face::Body, "ЖЖЖЖЖЖЖЖ", 40);
    assert!(cut && end > 0 && end < "ЖЖЖЖЖЖЖЖ".len());
}

#[test]
fn the_neo_keys_alone_reach_every_screen() {
    let e = entries();
    let s = state(&e, 0, None);
    let mut ui = Ui::new(0);
    let hold = |ui: &mut Ui, now: u32| {
        assert_eq!(ui.raw(Raw::Down(Button::Ok), now, &s), None);
        let cmd = ui.tick(now + OK_PRESS_MS, &s);
        assert_eq!(
            ui.raw(Raw::Up(Button::Ok), now + OK_PRESS_MS + 10, &s),
            None
        );
        cmd
    };
    // Home's Now Playing row, held: nothing of its own.
    assert_eq!(hold(&mut ui, 0), None);
    assert_eq!(ui.screen(), Screen::Home);
    // OK on Now Playing pauses; holding OK goes back.
    press(&mut ui, Button::Ok, 1_100, &s);
    assert_eq!(ui.screen(), Screen::NowPlaying);
    assert_eq!(
        press(&mut ui, Button::Ok, 1_200, &s),
        Some(Command::TogglePause)
    );
    assert_eq!(hold(&mut ui, 1_300), None);
    assert_eq!(ui.screen(), Screen::Home);
    // In a list, holding OK goes back too.
    ui.raw(Raw::Wheel(5), 3_000, &s);
    press(&mut ui, Button::Ok, 3_100, &s);
    assert_eq!(ui.screen(), Screen::Settings);
    hold(&mut ui, 3_200);
    assert_eq!(ui.screen(), Screen::Home);
    // Holding Vol+ or Vol- skips; a tap steps the volume.
    ui.raw(Raw::Down(Button::VolUp), 5_000, &s);
    assert_eq!(ui.tick(5_000 + LONG_PRESS_MS, &s), Some(Command::Next));
    ui.raw(Raw::Up(Button::VolUp), 5_800, &s);
    ui.raw(Raw::Down(Button::VolDown), 6_000, &s);
    assert_eq!(ui.tick(6_000 + LONG_PRESS_MS, &s), Some(Command::Prev));
    ui.raw(Raw::Up(Button::VolDown), 6_800, &s);
    assert_eq!(
        press(&mut ui, Button::VolDown, 7_000, &s),
        Some(Command::Volume(-1))
    );
}

/// Every input `audible` acts on gives the same command through the
/// interface, on Home and on Now Playing; the rest it leaves alone.
#[test]
fn audible_inputs_agree_with_the_interface() {
    let entries = entries();
    let s = state(&entries, 0, None);
    let buttons = [
        Button::Ok,
        Button::Back,
        Button::Power,
        Button::VolUp,
        Button::VolDown,
    ];
    let mut inputs: Vec<Input> = vec![Input::Wheel(1), Input::Wheel(-2)];
    for b in buttons {
        inputs.extend([Input::Press(b), Input::Long(b)]);
    }
    for on in [On::List, On::Player] {
        let now_playing = on == On::Player;
        for &input in &inputs {
            let mut ui = Ui::new(0);
            if now_playing {
                open_player(&mut ui, 0, &s);
            }
            assert_eq!(ui.screen() == Screen::NowPlaying, now_playing);
            let given = ui.input(input, 10, &s);
            if let Some(cmd) = audible(input, on) {
                assert_eq!(given, Some(cmd), "{input:?}, now playing {now_playing}");
                assert_eq!(
                    ui.screen() == Screen::NowPlaying,
                    now_playing,
                    "{input:?} moved"
                );
            }
        }
    }
}

/// With the controls hidden the keys do at once what they do with them
/// shown: the key handler acts without asking which it is.
#[test]
fn hidden_controls_come_back_with_what_the_key_does() {
    let entries = entries();
    let s = state(&entries, 0, None);
    for input in [
        Input::Press(Button::Ok),
        Input::Wheel(1),
        Input::Long(Button::VolUp),
    ] {
        let mut shown = Ui::new(0);
        open_player(&mut shown, 0, &s);
        let mut hidden = shown.clone();
        hidden.tick(FOCUS_HIDE_MS, &s);
        assert!(hidden.focus_hidden());
        let at = FOCUS_HIDE_MS + 10;
        let given = hidden.input(input, at, &s);
        assert!(given.is_some());
        assert_eq!(given, shown.input(input, at, &s), "{input:?}");
        // The volume and a skip leave the picture alone.
        let quiet = matches!(input, Input::Wheel(_) | Input::Long(_));
        assert_eq!(hidden.focus_hidden(), quiet, "{input:?}");
    }
}

/// Opening the player from Home's card grows the cover from there to its
/// place, and going back brings it home; the page itself never slides.
#[test]
fn the_cover_grows_from_home_to_the_player_and_back() {
    let e = entries();
    let mut s = state(&e, 0, Some(Cover::new(2, 2, &RED, 0)));
    s.settings.motion = true;
    let cover = |ui: &Ui, now: u32| {
        let mut scene = Scene::default();
        screens::build(ui, &s, now, &Fonts::NONE, &mut scene);
        let found = scene
            .nodes()
            .find(|n| matches!(n.paint, Paint::Cover { .. }));
        found.unwrap().rect
    };
    let mut ui = Ui::new(0);
    ui.tick(0, &s);
    assert_eq!(cover(&ui, 0), screens::ART_HOME);
    open_player(&mut ui, 1_000, &s);
    let widths: Vec<i16> = (0..=GROW_MS)
        .step_by(16)
        .map(|t| cover(&ui, 1_000 + t).w)
        .collect();
    assert!(widths.is_sorted() && widths[0] < widths[3], "{widths:?}");
    assert_eq!(cover(&ui, 1_000 + GROW_MS), neo_ui::scene::shadow_box(ART));
    assert_eq!(ui.page(1_050), None);
    ui.input(Input::Press(Button::Back), 3_000, &s);
    assert_eq!(ui.screen(), Screen::Home);
    assert!(cover(&ui, 3_000).w > cover(&ui, 3_100).w);
    assert_eq!(cover(&ui, 3_000 + GROW_MS), screens::ART_HOME);
}

/// A new track's cover comes in from the side skipped to, and from the
/// right when the track before just ended.
#[test]
fn a_new_cover_comes_from_the_side_of_the_skip() {
    let e = entries();
    let mut s = state(&e, 0, Some(Cover::new(2, 2, &RED, 0)));
    s.settings.motion = true;
    let mut ui = Ui::new(0);
    ui.tick(0, &s);
    assert_eq!(ui.cover_shift(0), 0, "the first is just there");
    for (track, key, now) in [
        (101, Some(Button::VolDown), 10_000),
        (102, Some(Button::VolUp), 20_000),
        (103, None, 30_000),
    ] {
        if let Some(key) = key {
            ui.input(Input::Long(key), now - 100, &s);
        }
        s.playing.as_mut().unwrap().track = track;
        s.playing.as_mut().unwrap().cover_pending = true;
        ui.tick(now - 50, &s);
        assert_eq!(ui.cover_shift(now - 50), 0, "not before it is decoded");
        s.playing.as_mut().unwrap().cover_pending = false;
        ui.tick(now, &s);
        let shift = ui.cover_shift(now);
        assert_eq!(shift < 0, key == Some(Button::VolDown), "{shift}");
        assert!(shift != 0);
        assert_eq!(ui.cover_shift(now + COVER_MS), 0);
    }
}

/// A cover fitted to its box once (`fit_cover`, what the device keeps)
/// draws the same pixels as the cover resampled at every frame.
#[test]
fn a_fitted_cover_draws_as_the_cover_it_came_from() {
    use neo_ui::gfx::{Canvas, Rect, fit_cover, fit_cover_rows};
    let mut seed = 0x1234_5678u32;
    let mut noise = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as u16
    };
    let draw = |cover: &Cover, clip: Rect| {
        let mut px = vec![0x1234u16; 240 * 320];
        let mut band = Band {
            top: 0,
            pixels: &mut px,
        };
        Canvas::new(&mut band, clip).cover(ART, cover, 10, 0x0841, false);
        px
    };
    for (w, h) in [
        (190, 190),
        (190, 120),
        (150, 190),
        (144, 144),
        (100, 100),
        (62, 62),
        (125, 90),
    ] {
        let mut raw: Vec<u16> = (0..w * h).map(|_| noise()).collect();
        // Room to grow in, as COVER has.
        raw.resize(190 * 190, 0);
        let mut kept = raw.clone();
        let (fw, fh) = fit_cover(&mut kept, w as u16, h as u16, ART).unwrap();
        // In slices of rows, as the device fits a cover between frames.
        let mut sliced = raw.clone();
        for from in (0..fh).step_by(7) {
            let got = fit_cover_rows(&mut sliced, w as u16, h as u16, ART, from..from + 7);
            assert_eq!(got, Some((fw, fh)));
        }
        let n = usize::from(fw) * usize::from(fh);
        assert!(sliced[..n] == kept[..n], "{w} x {h} cover fitted in slices");
        let decoded = Cover::new(w as u16, h as u16, &raw[..w * h], 0);
        let fitted = Cover {
            width: fw,
            height: fh,
            pixels: &kept[..usize::from(fw) * usize::from(fh)],
            fitted: Some(ART),
            ..decoded
        };
        for clip in [
            Rect::SCREEN,
            Rect::new(0, 60, 240, 16),
            Rect::new(50, 170, 30, 20),
        ] {
            assert!(
                draw(&decoded, clip) == draw(&fitted, clip),
                "{w} x {h} cover, clip {clip:?}"
            );
        }
    }
    // Smaller than its box, with no room to grow: left as decoded.
    let mut small = vec![0u16; 100 * 100];
    assert_eq!(fit_cover(&mut small, 100, 100, ART), None);
}

/// Settings, then Equalizer: the preset list on the row that plays.
fn open_eq(ui: &mut Ui, s: &AppState) {
    ui.raw(Raw::Wheel(5), 0, s);
    press(ui, Button::Ok, 0, s);
    press(ui, Button::Ok, 0, s);
    assert_eq!((ui.screen(), ui.level().cursor), (Screen::Eq, 1));
}

#[test]
fn the_preset_list_auditions_the_row_at_rest_and_restores_on_back() {
    let e = entries();
    let s = state(&e, 0, None);
    let mut ui = Ui::new(0);
    open_eq(&mut ui, &s);
    use neo_ui::ui::{AUDITION_REST_MS, EqShown};
    assert_eq!(ui.eq_shown(), Some(EqShown::Row(1)));
    // The graph follows every detent; the sound waits for the wheel to rest.
    ui.raw(Raw::Wheel(1), 1000, &s);
    assert_eq!(ui.eq_shown(), Some(EqShown::Row(2)));
    ui.raw(Raw::Wheel(1), 1050, &s);
    assert_eq!(ui.tick(1050 + AUDITION_REST_MS - 1, &s), None);
    assert_eq!(
        ui.tick(1050 + AUDITION_REST_MS, &s),
        Some(Command::AuditionEq(3))
    );
    assert_eq!(ui.tick(1100 + AUDITION_REST_MS, &s), None);
    // Back leaves the list and what plays comes back.
    assert_eq!(
        press(&mut ui, Button::Back, 2000, &s),
        Some(Command::RestoreEq)
    );
    assert_eq!(ui.screen(), Screen::Settings);
    // A long OK does the same.
    press(&mut ui, Button::Ok, 3000, &s);
    ui.raw(Raw::Down(Button::Ok), 3100, &s);
    assert_eq!(ui.tick(3100 + OK_PRESS_MS, &s), Some(Command::RestoreEq));
    ui.raw(Raw::Up(Button::Ok), 4000, &s);
    assert_eq!(ui.screen(), Screen::Settings);
}

#[test]
fn the_editor_grabs_a_band_steps_half_db_and_compares() {
    let e = entries();
    let s = state(&e, 0, None);
    let mut ui = Ui::new(0);
    open_eq(&mut ui, &s);
    // "Edit current…" is the last row.
    ui.raw(Raw::Wheel(10), 0, &s);
    assert_eq!(usize::from(ui.level().cursor), s.eq.edit_row());
    assert_eq!(press(&mut ui, Button::Ok, 0, &s), Some(Command::RestoreEq));
    assert_eq!(ui.screen(), Screen::EqEdit);
    use neo_ui::ui::{EqMode, EqShown};
    assert_eq!(ui.eq_shown(), Some(EqShown::Current));
    // Bands, on 1 kHz; OK grabs; a slow detent is 0.5 dB, a fast one 1 dB.
    ui.raw(Raw::Wheel(1), 0, &s);
    press(&mut ui, Button::Ok, 0, &s);
    assert_eq!(ui.eq().mode, EqMode::Bands);
    assert_eq!(ui.eq().band, 17);
    press(&mut ui, Button::Ok, 100, &s);
    assert!(ui.eq().grabbed);
    assert_eq!(
        ui.raw(Raw::Wheel(1), 1000, &s),
        Some(Command::EditEq(EqEdit::Band(17, 5)))
    );
    assert_eq!(
        ui.raw(Raw::Wheel(1), 1020, &s),
        Some(Command::EditEq(EqEdit::Band(17, 10)))
    );
    assert_eq!(
        ui.raw(Raw::Wheel(-1), 2000, &s),
        Some(Command::EditEq(EqEdit::Band(17, -5)))
    );
    // OK lets go; the wheel moves between bands again.
    press(&mut ui, Button::Ok, 2100, &s);
    assert_eq!(ui.raw(Raw::Wheel(2), 2200, &s), None);
    assert_eq!(ui.eq().band, 19);
    // The editor's row turns the EQ off to compare.
    press(&mut ui, Button::Back, 2300, &s);
    assert_eq!(ui.eq().mode, EqMode::Rows);
    ui.raw(Raw::Wheel(-10), 2400, &s);
    ui.raw(Raw::Wheel(4), 2500, &s);
    assert_eq!(
        press(&mut ui, Button::Ok, 3000, &s),
        Some(Command::CompareEq(true))
    );
    assert!(ui.eq().compare);
    // Back leaves the editor, ending the comparison.
    assert_eq!(
        press(&mut ui, Button::Back, 4100, &s),
        Some(Command::CompareEq(false))
    );
    assert_eq!(ui.screen(), Screen::Eq);
}

#[test]
fn the_tone_controls_and_the_preamp_edit_in_steps() {
    let e = entries();
    let s = state(&e, 0, None);
    let mut ui = Ui::new(0);
    open_eq(&mut ui, &s);
    ui.raw(Raw::Wheel(10), 0, &s);
    press(&mut ui, Button::Ok, 0, &s);
    // Tone: the wheel picks a control, OK grabs it.
    press(&mut ui, Button::Ok, 0, &s);
    ui.raw(Raw::Wheel(2), 0, &s);
    press(&mut ui, Button::Ok, 0, &s);
    assert_eq!(
        ui.raw(Raw::Wheel(1), 1000, &s),
        Some(Command::EditEq(EqEdit::Tone(2, 5)))
    );
    press(&mut ui, Button::Back, 1100, &s);
    press(&mut ui, Button::Back, 1200, &s);
    // Preamp: from Auto (-3.5 dB) down to a fixed -4.0 dB; up past 0 is Auto.
    ui.raw(Raw::Wheel(2), 2000, &s);
    press(&mut ui, Button::Ok, 2000, &s);
    assert_eq!(
        ui.raw(Raw::Wheel(-1), 3000, &s),
        Some(Command::EditEq(EqEdit::Preamp(Some(-40))))
    );
    // Reset to flat.
    press(&mut ui, Button::Ok, 3100, &s);
    ui.raw(Raw::Wheel(1), 3200, &s);
    assert_eq!(
        press(&mut ui, Button::Ok, 3300, &s),
        Some(Command::EditEq(EqEdit::Flat))
    );
}

#[test]
fn delete_asks_twice_and_only_for_the_listeners_presets() {
    let e = entries();
    let mut s = state(&e, 0, None);
    assert_eq!(neo_ui::ui::list_len(Screen::EqEdit, &s), 5);
    s.eq.custom = true;
    s.eq.committed = 3;
    let mut ui = Ui::new(0);
    ui.raw(Raw::Wheel(5), 0, &s);
    press(&mut ui, Button::Ok, 0, &s);
    press(&mut ui, Button::Ok, 0, &s);
    ui.raw(Raw::Wheel(10), 0, &s);
    press(&mut ui, Button::Ok, 0, &s);
    assert_eq!(neo_ui::ui::list_len(Screen::EqEdit, &s), 6);
    ui.raw(Raw::Wheel(5), 0, &s);
    assert_eq!(press(&mut ui, Button::Ok, 0, &s), None);
    assert!(ui.eq().armed);
    assert_eq!(
        press(&mut ui, Button::Ok, 0, &s),
        Some(Command::EditEq(EqEdit::Delete))
    );
    assert_eq!((ui.screen(), ui.level().cursor), (Screen::Eq, 0));
}

/// WCAG contrast ratio of two RGB565 colours.
fn contrast(a: u16, b: u16) -> f64 {
    let lum = |c: u16| {
        let ch = |v: u16, max: u16| {
            let s = f64::from(v) / f64::from(max);
            if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * ch(c >> 11, 31) + 0.7152 * ch((c >> 5) & 63, 63) + 0.0722 * ch(c & 31, 31)
    };
    let (x, y) = (lum(a) + 0.05, lum(b) + 0.05);
    x.max(y) / x.min(y)
}

fn own_key(what: &'static str) -> &'static str {
    Box::leak(format!("{what} (own)").into_boxed_str())
}

/// Soft focus, dark and light, and theater on covers of every hue and
/// lightness, keeps text, lists and the EQ bands readable.
#[test]
fn every_palette_keeps_every_part_readable() {
    let mut palettes = vec![
        ("dark".to_string(), screens::DARK, false),
        ("light".into(), screens::LIGHT, false),
    ];
    for r in (0..=255).step_by(51) {
        for g in (0..=255).step_by(51) {
            for b in (0..=255).step_by(51) {
                let rgb = [r as u8, g as u8, b as u8];
                palettes.push((format!("theater {rgb:?}"), screens::theater(rgb), true));
            }
        }
    }
    let mut least = std::collections::BTreeMap::<&str, (f64, String)>::new();
    for (name, p, theater) in &palettes {
        let mut check = |what: &'static str, a: u16, b: u16, own: f64, th: f64| {
            let c = contrast(a, b);
            let min = if *theater { th } else { own };
            assert!(c >= min, "{name}: {what} contrast {c:.2} < {min}");
            let e = least
                .entry(if *theater { what } else { own_key(what) })
                .or_insert((f64::MAX, String::new()));
            if c < e.0 {
                *e = (c, name.clone());
            }
        };
        // Floors: Soft focus's own palettes, then theater's. Theater's
        // text is at the crossover where white and black contrast alike,
        // about 4.5 before RGB565 rounding.
        check("text", p.fg, p.bg, 15.0, 4.4);
        check("muted text", p.dim, p.bg, 5.5, 3.0);
        check("text on a card", p.fg, p.surf, 13.0, 3.5);
        check("selected row text", p.on_sel, p.sel, 7.5, 4.4);
        check("grabbed control text", p.on_accent, p.accent, 6.5, 4.4);
        check("EQ band tile", p.panel, p.bg, 1.35, 1.1);
        check("EQ band text", p.fg, p.panel, 10.0, 3.0);
        check("grabbed EQ band", p.accent, p.panel, 4.3, 3.0);
        check("EQ curve", p.accent, p.bg, 6.0, 4.4);
        check("EQ axis", p.line, p.bg, 1.2, 1.15);
        check(
            "EQ bars",
            neo_ui::scene::dim(p.bg, p.fg, 120),
            p.bg,
            3.1,
            1.5,
        );
    }
    if std::env::var("SHOW").is_ok() {
        for (what, (c, name)) in least {
            println!("{what:22} {c:5.2} {name}");
        }
    }
}

#[test]
fn self_check_code_packs_verdicts_battery_clock_bluetooth_dac_and_restart() {
    use neo_ui::state::{Check, SelfCheck, Verdict};
    let mut c = SelfCheck::default();
    assert!(!c.done());
    c.set(Check::Card, Verdict::Pass, 1);
    c.set(Check::ClockChip, Verdict::Fail, 3);
    c.set(Check::Dac, Verdict::Pass, 0x81);
    c.set(Check::Bluetooth, Verdict::Pass, 12);
    c.set(Check::Battery, Verdict::Pass, 3_912);
    c.set(Check::Usb, Verdict::Info, 1);
    c.set(Check::Headphones, Verdict::Info, 0);
    c.set(Check::Restart, Verdict::Fail, 0x4190_5A3C);
    assert!(c.done());
    // 01 10 01 01 01 11 10 10: USB present, headphones absent.
    let code = c.code();
    assert_eq!(code, [0x657A, 3_912, 0x3C81, 0x4190, 0x5A3C]);
    assert_eq!(SelfCheck::from_code(code), c);
}

#[test]
fn a_list_of_taller_rows_opens_with_its_row_on_screen() {
    let many: Vec<Entry> = (0..30).map(|_| entries()[0]).collect();
    let mut s = state(&many, 0, None);
    let mut ui = Ui::new(0);
    ui.raw(Raw::Wheel(1), 0, &s);
    press(&mut ui, Button::Ok, 0, &s); // Music
    let mut open = |wheel: i8, mixed: bool, down: i8, now: u32| {
        s.library.mixed = !mixed; // the list before, until the command ran
        ui.raw(Raw::Wheel(wheel), now, &s);
        press(&mut ui, Button::Ok, now, &s);
        s.library.mixed = mixed;
        ui.tick(now + 20, &s);
        let level = *ui.level();
        assert!(
            level.cursor < level.top + if mixed { 6 } else { 7 },
            "{level:?}"
        );
        for i in 0..down {
            ui.raw(Raw::Wheel(1), now + 1000 + 400 * i as u32, &s);
        }
        let row = ui.level().cursor;
        press(&mut ui, Button::Back, now + 9000, &s);
        (level.cursor, row)
    };
    assert_eq!(open(2, true, 6, 0), (0, 6)); // Songs
    assert_eq!(open(1, false, 0, 10_000), (0, 0)); // Genres
    assert_eq!(open(-1, true, 0, 20_000).0, 6); // Songs, where it was
}

/// In Find the wheel seeks: further at a fast turn.
#[test]
fn find_on_now_playing_seeks_further_on_a_fast_turn() {
    let e = entries();
    let s = state(&e, 0, None);
    let mut ui = Ui::new(0);
    open_player(&mut ui, 0, &s);
    press(&mut ui, Button::Power, 100, &s);
    assert_eq!(ui.mode(), Mode::Find);
    assert_eq!(ui.raw(Raw::Wheel(1), 1_000, &s), Some(Command::Seek(10)));
    assert_eq!(ui.raw(Raw::Wheel(1), 1_020, &s), Some(Command::Seek(30)));
    assert_eq!(ui.raw(Raw::Wheel(-1), 3_000, &s), Some(Command::Seek(-10)));
}

#[test]
fn a_low_battery_is_said_once_at_each_level() {
    let e = entries();
    let mut s = state(&e, 0, None);
    let mut ui = Ui::new(0);
    let mut said = |percent, charging, now| {
        s.battery = Some(Battery { percent, charging });
        ui.input(Input::Wheel(1), now, &s);
        ui.toast(now) == Some(Toast::Battery)
    };
    assert!(!said(16, false, 0));
    assert!(said(15, false, 10_000));
    assert!(!said(14, false, 20_000));
    assert!(said(5, false, 30_000));
    assert!(!said(5, true, 40_000));
    assert!(said(15, false, 50_000));
}

#[test]
fn going_back_from_the_playing_album_never_meets_the_list_it_replaced() {
    let e = entries();
    let mut s = state(&e, 0, None);
    if let Some(p) = &mut s.playing {
        p.album = Some("Zebra");
    }
    let mut ui = Ui::new(0);
    ui.input(Input::Wheel(1), 0, &s);
    ui.input(Input::Press(Button::Ok), 500, &s);
    ui.input(Input::Press(Button::Ok), 1_000, &s);
    assert_eq!(ui.screen(), Screen::Browse);
    ui.input(Input::Wheel(5), 1_500, &s);
    ui.input(Input::Press(Button::Ok), 2_000, &s);
    assert_eq!(ui.screen(), Screen::NowPlaying);
    for now in [2_500, 2_600, 2_700] {
        ui.input(Input::Press(Button::Power), now, &s);
    }
    assert_eq!(ui.screen(), Screen::TrackInfo);
    ui.input(Input::Wheel(1), 2_900, &s);
    let opened = ui.input(Input::Press(Button::Ok), 3_000, &s);
    assert_eq!(opened, Some(Command::OpenPlaying));
    ui.land(4, 3_000);
    assert_eq!(ui.screen(), Screen::Browse);
    ui.input(Input::Long(Button::Ok), 4_000, &s);
    assert_eq!(ui.screen(), Screen::NowPlaying);
    ui.input(Input::Press(Button::Back), 5_000, &s);
    assert_eq!(ui.screen(), Screen::Home);
}

#[test]
fn what_the_input_did_does_not_hide_a_low_battery() {
    let e = entries();
    let mut s = state(&e, 0, None);
    s.battery = Some(Battery {
        percent: 15,
        charging: false,
    });
    let mut ui = Ui::new(0);
    ui.input(Input::Press(Button::VolUp), 0, &s);
    assert_eq!(ui.toast(0), Some(Toast::Battery));
}

#[test]
fn shuffle_all_is_one_press_from_music() {
    let e = entries();
    let s = state(&e, 0, None);
    let mut ui = Ui::new(0);
    ui.input(Input::Wheel(1), 0, &s);
    ui.input(Input::Press(Button::Ok), 500, &s);
    ui.input(Input::Wheel(127), 1_000, &s);
    let cmd = ui.input(Input::Press(Button::Ok), 2_000, &s);
    assert_eq!(cmd, Some(Command::ShuffleAll));
    assert_eq!(ui.screen(), Screen::NowPlaying);
}

/// Where each screen is from a fresh start, opened with its keys.
fn at(screen: Screen, s: &AppState) -> Ui {
    let mut ui = Ui::new(0);
    let home = |ui: &mut Ui, row: i8| {
        ui.input(Input::Wheel(row), 0, s);
        ui.input(Input::Press(Button::Ok), 0, s);
    };
    match screen {
        Screen::Home => {}
        Screen::NowPlaying => home(&mut ui, 0),
        Screen::TrackInfo => {
            home(&mut ui, 0);
            for _ in 0..3 {
                ui.input(Input::Press(Button::Power), 0, s);
            }
        }
        Screen::Music => home(&mut ui, 1),
        Screen::Browse => {
            home(&mut ui, 1);
            ui.input(Input::Wheel(3), 0, s);
            ui.input(Input::Press(Button::Ok), 0, s);
        }
        Screen::Playlists => home(&mut ui, 2),
        Screen::Queue => home(&mut ui, 3),
        Screen::Eq => home(&mut ui, 4),
        Screen::Settings => home(&mut ui, 5),
        _ => unreachable!(),
    }
    assert_eq!(ui.screen(), screen);
    ui
}

fn tap_power(ui: &mut Ui, now: u32, s: &AppState) -> Mode {
    assert_eq!(press(ui, Button::Power, now, s), None);
    ui.mode()
}

#[test]
fn now_playing_has_find_and_add() {
    let e = entries();
    let s = state(&e, 0, None);
    let mut ui = at(Screen::NowPlaying, &s);
    assert_eq!(tap_power(&mut ui, 100, &s), Mode::Find);
    assert_eq!(ui.raw(Raw::Wheel(1), 200, &s), Some(Command::Seek(10)));
    assert_eq!(press(&mut ui, Button::Ok, 1_000, &s), None);
    assert_eq!(ui.mode(), Mode::Play);
    tap_power(&mut ui, 1_100, &s);
    assert_eq!(tap_power(&mut ui, 1_200, &s), Mode::Add);
    assert_eq!(ui.adding(), Some(PLAY_NEXT));
    let next = |next| Some(Command::Enqueue { entry: None, next });
    assert_eq!(press(&mut ui, Button::Ok, 1_300, &s), next(true));
    assert_eq!(press(&mut ui, Button::VolUp, 1_400, &s), None);
    assert_eq!(ui.adding(), Some(UP_NEXT));
    assert_eq!(press(&mut ui, Button::Ok, 1_500, &s), next(false));
    press(&mut ui, Button::VolUp, 1_600, &s);
    assert_eq!(ui.adding(), Some(FAVOURITES));
    assert_eq!(
        press(&mut ui, Button::Ok, 1_700, &s),
        Some(Command::Favourite(None))
    );
    press(&mut ui, Button::VolUp, 1_800, &s);
    assert_eq!(ui.adding(), Some(LISTS), "a new list");
    assert_eq!(
        press(&mut ui, Button::Ok, 1_900, &s),
        Some(Command::Keep {
            list: 0,
            entry: None
        })
    );
    press(&mut ui, Button::VolDown, 2_000, &s);
    assert_eq!(ui.adding(), Some(FAVOURITES));
    // OK held leaves the mode and goes no further.
    ui.raw(Raw::Down(Button::Ok), 3_000, &s);
    ui.tick(3_000 + OK_PRESS_MS, &s);
    ui.tick(3_000 + 3 * OK_PRESS_MS, &s);
    ui.raw(Raw::Up(Button::Ok), 6_000, &s);
    assert_eq!((ui.screen(), ui.mode()), (Screen::NowPlaying, Mode::Play));
    // The third tap is About, the fourth Play again.
    for now in [6_100, 6_200, 6_300] {
        tap_power(&mut ui, now, &s);
    }
    assert_eq!((ui.screen(), ui.mode()), (Screen::TrackInfo, Mode::Play));
    tap_power(&mut ui, 6_350, &s);
    assert_eq!((ui.screen(), ui.mode()), (Screen::NowPlaying, Mode::Play));
    assert_eq!(
        press(&mut ui, Button::VolUp, 6_400, &s),
        Some(Command::Volume(1))
    );
}

#[test]
fn every_list_of_songs_has_find_then_add() {
    let e = entries();
    let mut s = state(&e, 0, None);
    s.library.split = Some(1);
    let mut ui = at(Screen::Browse, &s);
    assert_eq!(tap_power(&mut ui, 100, &s), Mode::Find);
    let row = ui.level().cursor;
    assert_eq!(ui.raw(Raw::Wheel(1), 200, &s), None);
    assert!(ui.level().cursor > row, "to the next initial");
    press(&mut ui, Button::Ok, 1_000, &s);
    assert_eq!((ui.screen(), ui.mode()), (Screen::Browse, Mode::Play));
    tap_power(&mut ui, 1_100, &s);
    assert_eq!(tap_power(&mut ui, 1_200, &s), Mode::Add);
    let entry = Some(usize::from(ui.level().cursor));
    assert_eq!(
        press(&mut ui, Button::Ok, 1_300, &s),
        Some(Command::Enqueue { entry, next: true })
    );
    assert_eq!(ui.mode(), Mode::Add, "it stays for the next one");
    ui.raw(Raw::Wheel(-1), 1_400, &s);
    assert_eq!(ui.mode(), Mode::Add);
    press(&mut ui, Button::Back, 1_500, &s);
    assert_eq!((ui.screen(), ui.mode()), (Screen::Browse, Mode::Play));

    s.library.split = None;
    let mut ui = at(Screen::Browse, &s);
    ui.raw(Raw::Wheel(1), 50, &s); // past the folder, onto a track
    assert_eq!(tap_power(&mut ui, 100, &s), Mode::Find);
    assert_eq!(ui.letter(), None, "no letters in an order of its own");
    let row = ui.level().cursor;
    ui.raw(Raw::Wheel(1), 150, &s);
    assert!(ui.level().cursor > row, "a screenful on");
    ui.raw(Raw::Wheel(-1), 160, &s);
    assert_eq!(tap_power(&mut ui, 200, &s), Mode::Add);
    assert_eq!(tap_power(&mut ui, 300, &s), Mode::Play);
}

#[test]
fn playlists_has_find_only_and_up_next_find_then_add() {
    let e = entries();
    let mut s = state(&e, 0, None);
    let mut ui = at(Screen::Playlists, &s);
    assert_eq!(tap_power(&mut ui, 100, &s), Mode::Find);
    let row = ui.level().cursor;
    ui.raw(Raw::Wheel(1), 200, &s);
    assert_ne!(ui.level().cursor, row);
    assert_eq!(tap_power(&mut ui, 300, &s), Mode::Play);

    let mut ui = at(Screen::Queue, &s);
    assert_eq!(tap_power(&mut ui, 90, &s), Mode::Find);
    assert_eq!(tap_power(&mut ui, 100, &s), Mode::Add);
    assert_eq!(press(&mut ui, Button::VolUp, 150, &s), None);
    assert_eq!(ui.adding(), Some(UP_NEXT), "only out of the queue");
    assert_eq!(
        press(&mut ui, Button::Ok, 200, &s),
        Some(Command::Unqueue(0))
    );
    press(&mut ui, Button::Ok, 300, &s);
    s.queued = 0;
    ui.tick(400, &s);
    assert_eq!(ui.mode(), Mode::Play, "nothing left to take out");
    assert_eq!(tap_power(&mut ui, 500, &s), Mode::Find);
}

#[test]
fn other_screens_have_no_mode_and_say_what_locks() {
    let e = entries();
    let s = state(&e, 0, None);
    for screen in [Screen::Home, Screen::Music, Screen::Settings, Screen::Eq] {
        let mut ui = at(screen, &s);
        assert_eq!(tap_power(&mut ui, 100, &s), Mode::Play, "{screen:?}");
        assert_eq!(ui.toast(100), Some(Toast::Hold), "{screen:?}");
    }
}

#[test]
fn a_mode_never_outlives_its_screen() {
    let e = entries();
    let mut s = state(&e, 0, None);
    s.library.split = Some(1);
    let adding = |ui: &mut Ui, s: &AppState| {
        if ui.screen() == Screen::Browse {
            ui.input(Input::Wheel(1), 90, s); // past the folder
        }
        tap_power(ui, 100, s);
        tap_power(ui, 110, s);
        assert_eq!(ui.mode(), Mode::Add);
    };
    // Home, the lock, a skip of the screen's code, and the timeout.
    for screen in [Screen::NowPlaying, Screen::Browse] {
        let mut ui = at(screen, &s);
        adding(&mut ui, &s);
        // Out of the mode, then back to Home.
        for now in [200, 400, 600] {
            ui.input(Input::Press(Button::Back), now, &s);
        }
        assert_eq!((ui.screen(), ui.mode()), (Screen::Home, Mode::Play));
        let mut ui = at(screen, &s);
        adding(&mut ui, &s);
        ui.input(Input::Long(Button::Power), 200, &s);
        assert_eq!(ui.mode(), Mode::Play);
        ui.input(Input::Press(Button::Power), 300, &s);
        assert_eq!(ui.mode(), Mode::Play);
        let mut ui = at(screen, &s);
        adding(&mut ui, &s);
        ui.tick(110 + MODE_MS - 1, &s);
        assert_eq!(ui.mode(), Mode::Add, "{screen:?}");
        ui.tick(110 + MODE_MS, &s);
        assert_eq!(ui.mode(), Mode::Play, "{screen:?}");
    }
    // Nothing plays any more.
    let mut ui = at(Screen::NowPlaying, &s);
    adding(&mut ui, &s);
    s.playing = None;
    ui.tick(200, &s);
    assert_eq!(ui.mode(), Mode::Play);
}

/// Words that play are followed: Find stays on them.
#[test]
fn find_times_out_unless_words_are_playing() {
    let e = entries();
    let mut s = state(&e, 0, None);
    s.playing.as_mut().unwrap().lyrics = Some(Lyrics {
        len: 1,
        current: Some(0),
        first: 0,
        lines: [""; LYRIC_WINDOW],
    });
    let mut ui = at(Screen::NowPlaying, &s);
    tap_power(&mut ui, 100, &s);
    assert_eq!(ui.raw(Raw::Wheel(1), 200, &s), Some(Command::SeekLine(1)));
    ui.tick(200 + 3 * MODE_MS, &s);
    assert_eq!(ui.mode(), Mode::Find);
    s.playing.as_mut().unwrap().playing = false;
    ui.tick(200 + 4 * MODE_MS, &s);
    assert_eq!(ui.mode(), Mode::Play);
}

#[test]
fn ok_held_reaches_home_from_anywhere() {
    let e = entries();
    let mut s = state(&e, 0, None);
    s.library.split = Some(1);
    let screens = [
        Screen::Home,
        Screen::Music,
        Screen::Browse,
        Screen::Playlists,
        Screen::Queue,
        Screen::Eq,
        Screen::Settings,
        Screen::NowPlaying,
        Screen::TrackInfo,
    ];
    for screen in screens {
        for taps in 0..5 {
            let mut ui = at(screen, &s);
            for i in 0..taps {
                press(&mut ui, Button::Power, 100 + i, &s);
            }
            let mut now = 1_000;
            for _ in 0..4 {
                if ui.screen() == Screen::Home && ui.mode() == Mode::Play {
                    break;
                }
                ui.raw(Raw::Down(Button::Ok), now, &s);
                ui.tick(now + OK_PRESS_MS, &s);
                ui.raw(Raw::Up(Button::Ok), now + OK_PRESS_MS + 10, &s);
                now += 2_000;
            }
            assert_eq!(
                (ui.screen(), ui.mode()),
                (Screen::Home, Mode::Play),
                "{screen:?} after {taps} taps"
            );
        }
    }
}

/// A few thousand keys at random, with the card changing under them: every
/// frame draws, a mode stands only where the screen has it, a list's cursor
/// stays on a row, and OK held still finds Home.
#[test]
fn random_keys_keep_the_interface_sound() {
    let e = entries();
    let mut seed = 0x2545_F491u32;
    let mut random = move |n: u32| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed % n
    };
    let buttons = [Button::Ok, Button::Power, Button::VolUp, Button::VolDown];
    let mut ui = Ui::new(0);
    let mut s = state(&e, 0, None);
    s.library.split = Some(1);
    let mut scene = Scene::default();
    let mut now = 0;
    let mut modes = [0u32; 3];
    let mut lists = 0;
    for step in 0..6_000 {
        now += 1 + random(400);
        match random(40) {
            0 => now += MODE_MS,
            1 => s.queued = random(4) as usize,
            2 => s.library.split = (random(2) == 0).then_some(1),
            3 if random(4) == 0 => s.playing = None,
            3 => s.playing = state(&e, 0, None).playing,
            _ => {}
        }
        match random(8) {
            0..=2 => {
                let turn = random(7) as i8 - 3;
                ui.raw(Raw::Wheel(turn), now, &s);
            }
            k => {
                let b = buttons[random(4) as usize];
                ui.raw(Raw::Down(b), now, &s);
                // Now and then held.
                now += if k == 7 { 750 } else { 40 };
                ui.tick(now, &s);
                ui.raw(Raw::Up(b), now, &s);
            }
        }
        ui.tick(now, &s);
        screens::build(&ui, &s, now, &Fonts::NONE, &mut scene);
        // From any list with songs, a tap is Find and another is Add.
        let songs = match ui.screen() {
            Screen::Browse => usize::from(ui.level().cursor) < s.library.len,
            Screen::Queue => usize::from(ui.level().cursor) < s.queued.min(s.queue.len),
            _ => false,
        };
        let entry = s.library.entry(usize::from(ui.level().cursor));
        let song = ui.screen() == Screen::Queue
            || entry.is_some_and(|e| matches!(e.kind, EntryKind::Track | EntryKind::Album));
        if songs && song && ui.mode() == Mode::Play && !ui.locked() {
            let mut tapped = ui.clone();
            let first = tap_power(&mut tapped, now, &s);
            let second = tap_power(&mut tapped, now + 100, &s);
            assert_eq!((first, second), (Mode::Find, Mode::Add), "step {step}");
            lists += 1;
        }
        let mode = ui.mode();
        modes[mode as usize] += 1;
        assert!(
            ui.has_mode(mode, &s),
            "step {step}: {mode:?} on {:?}",
            ui.screen()
        );
        if ui.screen() == Screen::Browse {
            assert!(usize::from(ui.level().cursor) < s.library.len, "{step}");
        }
    }
    assert!(modes.iter().all(|&m| m > 50), "{modes:?}");
    assert!(lists > 100, "{lists}");
    if ui.locked() {
        ui.input(Input::Press(Button::Power), now, &s);
    }
    for _ in 0..12 {
        now += 2_000;
        if ui.screen() != Screen::Home || ui.mode() != Mode::Play {
            ui.input(Input::Long(Button::Ok), now, &s);
        }
    }
    assert_eq!((ui.screen(), ui.mode()), (Screen::Home, Mode::Play));
}

#[test]
fn about_opens_over_now_playing_with_up_next_selected() {
    let e = entries();
    let mut s = state(&e, 0, None);
    s.playing.as_mut().unwrap().album = Some("Zebra");
    let about = |s: &AppState| {
        let ui = at(Screen::TrackInfo, s);
        assert_eq!(ui.level().cursor, 0);
        ui
    };
    // A tap or OK held returns to the player.
    let mut ui = about(&s);
    tap_power(&mut ui, 100, &s);
    assert_eq!(ui.screen(), Screen::NowPlaying);
    let mut ui = about(&s);
    ui.input(Input::Long(Button::Ok), 100, &s);
    assert_eq!(ui.screen(), Screen::NowPlaying);
    let mut ui = about(&s);
    press(&mut ui, Button::Ok, 100, &s);
    assert_eq!(ui.screen(), Screen::Queue);
    let mut ui = about(&s);
    ui.raw(Raw::Wheel(1), 100, &s);
    assert_eq!(
        press(&mut ui, Button::Ok, 200, &s),
        Some(Command::OpenPlaying)
    );
    assert_eq!(ui.screen(), Screen::Browse);
}

/// With no made list, Playlists says how to make one, keeps the selected
/// row above that line, and the keys it names do it.
#[test]
fn playlists_says_how_to_make_the_first_list() {
    let lists = [neo_ui::state::Playlist {
        name: "Card",
        stats: Default::default(),
    }; 9];
    let e = entries();
    let mut s = state(&e, 0, None);
    s.playlists = &lists;
    let says = |ui: &Ui, s: &AppState| {
        let mut scene = Scene::default();
        screens::build(ui, s, 0, &Fonts::NONE, &mut scene);
        scene.nodes().any(|n| {
            matches!(n.paint, Paint::Text { text, .. } if text.as_str().starts_with("On a song"))
        })
    };
    let mut ui = at(Screen::Playlists, &s);
    ui.tick(10, &s);
    for i in 0..11 {
        ui.raw(Raw::Wheel(1), 1_000 * i, &s);
        let level = ui.level();
        assert!(level.cursor < level.top + 5, "{level:?}");
    }
    assert!(says(&ui, &s));
    s.made[0] = 1;
    ui.tick(20_000, &s);
    assert!(!says(&ui, &s));

    // A sorted list: two taps to Add, up to the new list, OK.
    let mut s = state(&e, 0, None);
    s.library.split = Some(1);
    let mut ui = at(Screen::Browse, &s);
    ui.raw(Raw::Wheel(1), 0, &s);
    tap_power(&mut ui, 100, &s);
    tap_power(&mut ui, 200, &s);
    for _ in 0..3 {
        press(&mut ui, Button::VolUp, 300, &s);
    }
    assert_eq!(
        press(&mut ui, Button::Ok, 400, &s),
        Some(Command::Keep {
            list: 0,
            entry: Some(1)
        })
    );
}

/// A made list's last song taken out in Add leaves the cursor on the song
/// before it, not on the row that deletes the list; the question that row
/// asks goes when the screen does.
#[test]
fn the_last_song_row_taken_out_leaves_the_cursor_on_a_song() {
    let e = entries();
    let mut s = state(&e, 0, None);
    s.opened = Some(0);
    s.made[0] = e.len() as u16;
    let mut ui = at(Screen::Browse, &s);
    ui.raw(Raw::Wheel(127), 50, &s);
    ui.raw(Raw::Wheel(-1), 60, &s);
    assert_eq!(usize::from(ui.level().cursor), e.len() - 1);
    tap_power(&mut ui, 100, &s);
    assert_eq!(tap_power(&mut ui, 200, &s), Mode::Add);
    s.has = Some(true);
    assert!(press(&mut ui, Button::Ok, 300, &s).is_some());
    assert_eq!(usize::from(ui.level().cursor), e.len() - 2);
    press(&mut ui, Button::Back, 400, &s);
    ui.raw(Raw::Wheel(127), 500, &s);
    assert_eq!(press(&mut ui, Button::Ok, 600, &s), None);
    assert_eq!(ui.toast(600), Some(Toast::Sure(0)));
    ui.input(Input::Long(Button::Ok), 700, &s);
    assert_eq!(ui.toast(700), None);
}

/// The line that says what Power does: after a rest, on a screen with
/// modes, until Power has been tapped into one.
#[test]
fn power_is_taught_once() {
    let e = entries();
    let mut s = state(&e, 0, None);
    s.settings.taught = 0;
    let mut ui = at(Screen::NowPlaying, &s);
    let says = |ui: &Ui, s: &AppState, now: u32| {
        let mut scene = Scene::default();
        screens::build(ui, s, now, &Fonts::NONE, &mut scene);
        scene.nodes().find_map(|n| match n.paint {
            Paint::Text { text, .. } if text.as_str().starts_with("Power:") => {
                Some(text.as_str().to_string())
            }
            _ => None,
        })
    };
    assert_eq!(says(&ui, &s, TEACH_MS - 100), None);
    assert_eq!(
        says(&ui, &s, TEACH_MS + 100).as_deref(),
        Some("Power: find, add, about")
    );
    assert_eq!(ui.raw(Raw::Down(Button::Power), 2_000, &s), None);
    assert_eq!(
        ui.raw(Raw::Up(Button::Power), 2_000, &s),
        Some(Command::Taught(1))
    );
    s.settings.taught = 2;
    press(&mut ui, Button::Ok, 2_100, &s);
    assert_eq!(says(&ui, &s, 10_000), None);
    // Home has no modes to tell of.
    s.settings.taught = 0;
    assert_eq!(says(&at(Screen::Home, &s), &s, 10_000), None);
    let list = at(Screen::Browse, &s);
    assert!(says(&list, &s, 10_000).is_some_and(|l| l.starts_with("Power: find")));
}

#[test]
fn add_leaves_a_destination_that_is_gone() {
    let e = entries();
    let mut s = state(&e, 0, None);
    s.made[1] = 1;
    let mut ui = at(Screen::NowPlaying, &s);
    tap_power(&mut ui, 100, &s);
    tap_power(&mut ui, 200, &s);
    for i in 0..3 {
        press(&mut ui, Button::VolUp, 300 + 100 * i, &s);
    }
    assert_eq!(ui.adding(), Some(LISTS + 1));
    // Its last track came out, so the next new list is the first.
    s.made[1] = 0;
    ui.tick(700, &s);
    assert_eq!(ui.adding(), Some(LISTS));
}

#[test]
fn what_could_not_be_queued_is_not_called_added() {
    let e = entries();
    let s = state(&e, 0, None);
    let mut ui = at(Screen::NowPlaying, &s);
    tap_power(&mut ui, 100, &s);
    tap_power(&mut ui, 200, &s);
    let put = Some(Command::Enqueue {
        entry: None,
        next: true,
    });
    assert_eq!(press(&mut ui, Button::Ok, 300, &s), put);
    assert_eq!(press(&mut ui, Button::Ok, 400, &s), None, "one copy");
    // The library was not up: the device says so, and the next try counts.
    ui.reading(500);
    assert_eq!((ui.screen(), ui.mode()), (Screen::Home, Mode::Play));
    press(&mut ui, Button::Ok, 550, &s);
    assert_eq!(ui.screen(), Screen::NowPlaying);
    tap_power(&mut ui, 600, &s);
    tap_power(&mut ui, 700, &s);
    assert_eq!(press(&mut ui, Button::Ok, 800, &s), put);
}

#[test]
fn a_hold_let_go_between_ticks_still_goes_back() {
    let e = entries();
    let s = state(&e, 0, None);
    let mut ui = at(Screen::NowPlaying, &s);
    ui.raw(Raw::Down(Button::Ok), 5_000, &s);
    ui.raw(Raw::Up(Button::Ok), 5_000 + OK_PRESS_MS + 10, &s);
    assert_ne!(ui.screen(), Screen::NowPlaying);
}

#[test]
fn a_turn_during_the_players_hold_keeps_the_player() {
    let e = entries();
    let s = state(&e, 0, None);
    let mut ui = at(Screen::NowPlaying, &s);
    ui.raw(Raw::Down(Button::Ok), 5_000, &s);
    ui.tick(5_000 + OK_PRESS_MS, &s);
    ui.raw(Raw::Wheel(1), 5_600, &s);
    ui.tick(5_000 + FAR_PRESS_MS, &s);
    ui.raw(Raw::Up(Button::Ok), 6_100, &s);
    assert_eq!(ui.screen(), Screen::NowPlaying);
}

/// Every row of Settings is one room of the city's landmarks, and OK in the
/// room does what OK on the row does.
#[cfg(feature = "city")]
#[test]
fn a_room_does_what_its_row_does() {
    use neo_ui::rooms::{INSIDE, Room};
    use neo_ui::ui::{Goes, SETTINGS};
    let v = entries();
    let s = state(&v, 0, None);
    let mut rooms = Vec::new();
    for (mark, inside) in INSIDE.iter().enumerate() {
        for (n, room) in inside.iter().enumerate() {
            let mut ui = Ui::new(0);
            ui.from_city(Goes::Room(mark as u8, n as u8));
            let did = ui.tick(10, &s);
            assert_eq!(ui.tick(20, &s), None, "once");
            match *room {
                Room::Set(item) => {
                    let row = SETTINGS.iter().position(|&i| i == item).unwrap();
                    let mut list = at(Screen::Settings, &s);
                    for _ in 0..row {
                        list.raw(Raw::Wheel(1), 3, &s);
                    }
                    let want = press(&mut list, Button::Ok, 10, &s);
                    assert_eq!(did, want, "{item:?}");
                    let settings = list.screen() == Screen::Settings;
                    let there = if settings {
                        Screen::Home
                    } else {
                        list.screen()
                    };
                    assert_eq!(ui.screen(), there, "{item:?}");
                    assert!(did.is_some() || !settings, "{item:?} does nothing");
                    rooms.push(item);
                }
                Room::Go(Screen::Browse) => {
                    assert_eq!(did, Some(Command::OpenTags(Tag::Song)));
                    assert_eq!(ui.screen(), Screen::Browse);
                }
                Room::Go(screen) => assert_eq!((did, ui.screen()), (None, screen)),
            }
        }
    }
    for item in SETTINGS {
        assert_eq!(rooms.iter().filter(|&&r| r == item).count(), 1, "{item:?}");
    }
}

/// Each setting moves its own building of the capital, and no other one.
#[cfg(feature = "city")]
#[test]
fn a_room_shows_its_setting() {
    use neo_city::capital::{self as at, Dials};
    use neo_ui::rooms::{INSIDE, Room, dials};
    use neo_ui::state::{BtLink, Verdict};
    use neo_ui::ui::SettingsItem;
    type Change = fn(&mut AppState);
    let v = entries();
    let one = |change: Change| -> (Dials, Dials) {
        let mut s = state(&v, 0, None);
        let was = dials(&s);
        change(&mut s);
        (was, dials(&s))
    };
    let changes: [(usize, SettingsItem, Change); 16] = [
        (at::EQ, SettingsItem::Eq, |s| {
            s.eq.committed = usize::from(s.eq.committed == 0) as _
        }),
        (at::CROSSFEED, SettingsItem::Crossfeed, |s| {
            s.settings.crossfeed = Crossfeed::Strong
        }),
        (at::BALANCE, SettingsItem::Balance, |s| {
            s.settings.balance -= 12
        }),
        (at::GAIN, SettingsItem::Gain, |s| {
            s.settings.gain_high ^= true
        }),
        (at::FILTER, SettingsItem::DacFilter, |s| {
            s.settings.dac_filter = DacFilter::NonOversampling
        }),
        (at::ORDER, SettingsItem::PlayMode, |s| {
            s.settings.play_mode = PlayMode::Shuffle
        }),
        (at::POWER, SettingsItem::Power, |s| {
            s.settings.power.brightness_percent = 10
        }),
        (at::BLUETOOTH, SettingsItem::Bluetooth, |s| {
            s.bt.link = BtLink::Connected
        }),
        (at::CLOCK, SettingsItem::Clock, |s| s.clock = Some((12, 0))),
        (at::SLEEP, SettingsItem::Sleep, |s| s.sleep_min = Some(90)),
        (at::FOCUS, SettingsItem::Focus, |s| s.settings.focus ^= true),
        (at::MOTION, SettingsItem::Motion, |s| {
            s.settings.motion ^= true
        }),
        (at::VISUALIZER, SettingsItem::Visualizer, |s| {
            s.settings.visualizer ^= true
        }),
        (at::MENU, SettingsItem::Menu, |s| {
            s.settings.menu = Ground::Light
        }),
        (at::PLAYER, SettingsItem::Player, |s| {
            s.settings.player = Ground::Light
        }),
        (at::CHECK, SettingsItem::SelfCheck, |s| {
            s.check.verdicts[0] = Verdict::Fail
        }),
    ];
    for (n, item, change) in changes {
        assert_eq!(INSIDE[1][n], Room::Set(item));
        let (was, is) = one(change);
        for k in 0..at::ROOMS {
            assert_eq!(was.of[k] != is.of[k], k == n, "{item:?} and room {k}");
        }
    }
    assert_eq!(INSIDE[1][at::SHORTCUTS], Room::Set(SettingsItem::Shortcuts));
    assert_eq!(INSIDE[1][at::WORLD], Room::Set(SettingsItem::World));
}
