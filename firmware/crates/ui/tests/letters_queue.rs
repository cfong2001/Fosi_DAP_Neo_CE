//! The jump by letter and the queue: OK held as a shift, the binary
//! search over a windowed list, the overlay, "Play next", "Add to queue"
//! and the queue view.

use std::cell::Cell;

use neo_ui::input::{
    Button, FAR_PRESS_MS, Gestures, Input, LONG_PRESS_MS, OK_PRESS_MS, POWER_PRESS_MS, Raw,
};
use neo_ui::jump;
use neo_ui::scene::{Paint, Scene};
use neo_ui::screens::{self, initial_label};
use neo_ui::state::{
    AppState, BtAutoOff, BtView, Command, Covers, Crossfeed, DacFilter, Entry, EntryKind, EqView,
    Folder, Grid, Ground, Initial, Initials, NowPlaying, PlayMode, Playlist, PlaylistStats,
    PowerProfile, QUEUE, Rows, Settings, Small,
};
use neo_ui::text::Fonts;
use neo_ui::ui::{Screen, Toast};
use neo_ui::{Ui, ui::Queued};

fn entry(kind: EntryKind, name: &str) -> Entry<'static> {
    Entry {
        kind,
        file_name: Box::leak(name.to_string().into_boxed_str()),
        title: None,
        sub: None,
    }
}

/// Two folders, then tracks in natural order with the initials A, B, D,
/// 7, 10, 20 and the empty name missing: as `sort_entries` orders them.
fn library() -> Vec<Entry<'static>> {
    let mut v = vec![
        entry(EntryKind::Folder, "Beta"),
        entry(EntryKind::Folder, "Alpha"),
    ];
    for name in [
        "apple",
        "Avocado",
        "Banana",
        "Daikon",
        "Damson",
        "7 Seas",
        "10 Days",
        "12 Monkeys",
        "20 Years",
        "Durian",
    ] {
        v.push(entry(EntryKind::Track, name));
    }
    neo_ui::state::sort_entries(&mut v);
    v
}

fn playing() -> NowPlaying<'static> {
    NowPlaying {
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
        elapsed_ms: 1,
        duration_ms: 2,
        playing: true,
        cover: None,
        cover_pending: false,
        favourite: false,
        lyrics: None,
    }
}

fn state<'a>(
    library: Folder<'a>,
    queue: &'a [Entry<'a>],
    lists: &'a [Playlist<'a>],
) -> AppState<'a> {
    AppState {
        clock: None,
        date: None,
        battery: None,
        headphones: false,
        bluetooth: false,
        bt: BtView::OFF,
        library,
        queue: Folder::whole("Up next", 0, queue),
        queued: queue.len(),
        shelf: false,
        playing: Some(playing()),
        settings: Settings {
            dac_filter: DacFilter::FastLowLatency,
            power: PowerProfile::Balanced.values(),
            menu: Ground::Dark,
            player: Ground::Dark,
            focus: false,
            play_mode: PlayMode::All,
            bt_auto_off: BtAutoOff::Never,
            lyrics: false,
            gain_high: false,
            balance: 0,
            crossfeed: Crossfeed::Off,
            clock_24h: true,
            motion: false,
            visualizer: true,
        },
        eq: EqView::EMPTY,
        playlists: lists,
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

/// Home, Music, its folders.
fn browse(ui: &mut Ui, s: &AppState) {
    ui.raw(Raw::Wheel(1), 0, s);
    assert_eq!(press(ui, Button::Ok, 0, s), None);
    ui.raw(Raw::Wheel(4), 0, s);
    assert_eq!(press(ui, Button::Ok, 0, s), Some(Command::BrowseRoot));
    assert_eq!(ui.screen(), Screen::Browse);
}

fn labels(v: &[Entry]) -> Vec<String> {
    v.iter().map(|e| e.label().to_string()).collect()
}

#[test]
fn ok_held_is_a_shift_for_the_wheel_and_the_volume_keys() {
    let mut g = Gestures::default();
    assert_eq!(g.raw(Raw::Down(Button::Ok), 0), None);
    assert_eq!(g.raw(Raw::Wheel(2), 10), Some(Input::Letter(2)));
    assert!(g.chord());
    assert_eq!(
        g.tick(10 + OK_PRESS_MS),
        None,
        "no long press after a shift"
    );
    assert_eq!(g.raw(Raw::Wheel(-1), 900), Some(Input::Letter(-1)));
    assert_eq!(
        g.raw(Raw::Down(Button::VolUp), 950),
        Some(Input::WithOk(Button::VolUp))
    );
    assert_eq!(g.raw(Raw::Up(Button::VolUp), 990), None);
    assert!(g.chord(), "OK is still down");
    assert_eq!(
        g.raw(Raw::Up(Button::Ok), 1000),
        None,
        "the release is silent"
    );
    assert!(!g.chord());
    // Each alone means what it did.
    assert_eq!(g.raw(Raw::Wheel(1), 1100), Some(Input::Wheel(1)));
    g.raw(Raw::Down(Button::Ok), 1200);
    assert_eq!(
        g.raw(Raw::Up(Button::Ok), 1300),
        Some(Input::Press(Button::Ok))
    );
    g.raw(Raw::Down(Button::VolDown), 1400);
    assert_eq!(
        g.raw(Raw::Up(Button::VolDown), 1450),
        Some(Input::Press(Button::VolDown))
    );
    // Once OK's long press has fired (Back), the wheel scrolls again.
    g.raw(Raw::Down(Button::Ok), 2000);
    assert_eq!(g.tick(2000 + OK_PRESS_MS), Some(Input::Long(Button::Ok)));
    assert_eq!(g.raw(Raw::Wheel(1), 2800), Some(Input::Wheel(1)));
    assert_eq!(g.raw(Raw::Down(Button::VolUp), 2850), None);
    assert_eq!(
        g.raw(Raw::Up(Button::VolUp), 2900),
        Some(Input::Press(Button::VolUp))
    );
}

#[test]
fn initials_show_as_a_letter_or_a_decade() {
    let label = |s: &str| initial_label(Initial::of_utf8(s)).as_str().to_string();
    assert_eq!(label("the beatles"), "B");
    assert_eq!(label("Élan"), "E");
    assert_eq!(label("7 Seas"), "7");
    assert_eq!(label("42 Street"), "40");
    assert_eq!(label("1999"), "1000");
    assert_eq!(label("123456"), "10000+");
    assert_eq!(label("Время"), "В");
    assert_eq!(label(""), "");
}

#[test]
fn the_sorted_jump_lands_on_each_initials_first_row() {
    let v = library();
    assert_eq!(
        labels(&v),
        [
            "Alpha",
            "Beta",
            "7 Seas",
            "10 Days",
            "12 Monkeys",
            "20 Years",
            "apple",
            "Avocado",
            "Banana",
            "Daikon",
            "Damson",
            "Durian"
        ]
    );
    let folder = Folder::whole("Music", 0, &v);
    assert_eq!(folder.split, Some(2));
    let jump = |from, steps| jump::sorted(v.len(), 2, from, steps, &mut |i| folder.initial(i)).0;
    // Forward: Alpha, Beta, then the files: 7, 10, 20, A, B, D, and stays.
    let mut row = 0;
    let mut seen = vec![row];
    for _ in 0..9 {
        row = jump(row, 1);
        seen.push(row);
    }
    assert_eq!(seen, [0, 1, 2, 3, 5, 6, 8, 9, 9, 9]);
    assert_eq!(jump(0, 4), 5);
    // Back: to the initial's first row, then the one before, across runs.
    assert_eq!(jump(11, -1), 9, "Durian to Daikon");
    assert_eq!(jump(9, -1), 8);
    assert_eq!(jump(7, -1), 6, "Avocado to apple");
    assert_eq!(jump(2, -1), 1, "the files' first row to the last folder");
    assert_eq!(jump(4, -2), 2);
    assert_eq!(jump(0, -1), 0);
}

/// 1,000 windowed rows: the initials come one read at a time, counted.
struct Big {
    names: Vec<String>,
    reads: Cell<usize>,
}

impl Initials for Big {
    fn initial(&self, row: usize) -> Initial {
        self.reads.set(self.reads.get() + 1);
        Initial::of_utf8(&self.names[row])
    }
}

#[test]
fn a_jump_in_a_long_list_reads_a_few_rows_and_tops_the_list() {
    let big = Big {
        names: (0..1000)
            .map(|i| format!("{} track {i:04}", char::from(b'A' + (i * 26 / 1000) as u8)))
            .collect(),
        reads: Cell::new(0),
    };
    let first_of = |c: u8| {
        (0..1000)
            .find(|&i| big.names[i].as_bytes()[0] == c)
            .unwrap()
    };
    let window = [entry(EntryKind::Track, &big.names[0])];
    let folder = Folder {
        title: "Big",
        depth: 1,
        len: 1000,
        first: 0,
        entries: &window,
        split: Some(0),
        initials: Some(Rows(&big)),
        grid: None,
        record: None,
        mixed: false,
    };
    let s = state(folder, &[], &[]);
    let mut ui = Ui::new(0);
    browse(&mut ui, &s);
    ui.raw(Raw::Down(Button::Ok), 100, &s);
    let before = big.reads.get();
    assert_eq!(ui.raw(Raw::Wheel(1), 110, &s), None);
    let reads = big.reads.get() - before;
    assert!(reads <= 13, "{reads} reads for one jump");
    assert_eq!(ui.level().cursor as usize, first_of(b'B'));
    assert_eq!(
        ui.level().top,
        ui.level().cursor,
        "the row lands at the top"
    );
    assert_eq!(ui.letter(), Some(Initial::of_utf8("B")));
    ui.raw(Raw::Wheel(24), 120, &s);
    assert_eq!(ui.level().cursor as usize, first_of(b'Z'));
    assert_eq!(
        ui.level().top,
        ui.level().cursor,
        "38 rows of Z fill the screen"
    );
    ui.raw(Raw::Wheel(1), 130, &s);
    assert_eq!(
        ui.level().cursor as usize,
        first_of(b'Z'),
        "the last initial stays"
    );
    // The overlay shows the letter while OK is held, and goes with it.
    let big_text = |ui: &Ui| {
        let mut scene = Scene::default();
        screens::build(ui, &s, 200, &Fonts::NONE, &mut scene);
        scene.nodes().find_map(|n| match n.paint {
            Paint::Big { text, .. } => Some(text.as_str().to_string()),
            _ => None,
        })
    };
    assert_eq!(big_text(&ui).as_deref(), Some("Z"));
    assert_eq!(ui.raw(Raw::Up(Button::Ok), 200, &s), None);
    assert_eq!(big_text(&ui), None);
    assert_eq!(ui.screen(), Screen::Browse, "the release did not go back");
}

#[test]
fn a_playlist_has_no_letter_order_and_the_playlists_screen_is_searched_whole() {
    let v = library();
    let mut folder = Folder::whole("Road trip", 0, &v);
    folder.split = None;
    let lists = [
        Playlist {
            name: "Zydeco",
            stats: PlaylistStats::default(),
        },
        Playlist {
            name: "Ambient",
            stats: PlaylistStats::default(),
        },
        Playlist {
            name: "Motown",
            stats: PlaylistStats::default(),
        },
    ];
    let s = state(folder, &[], &lists);
    let mut ui = Ui::new(0);
    browse(&mut ui, &s);
    ui.raw(Raw::Down(Button::Ok), 0, &s);
    ui.raw(Raw::Wheel(1), 0, &s);
    assert_eq!(ui.level().cursor, 0);
    assert_eq!(ui.letter(), None);
    ui.raw(Raw::Up(Button::Ok), 0, &s);
    // Playlists, unsorted, after Favourites, Recently added and Most played.
    for at in [1000, 2000] {
        ui.raw(Raw::Down(Button::Ok), at, &s);
        ui.tick(at + OK_PRESS_MS, &s);
        ui.raw(Raw::Up(Button::Ok), at + OK_PRESS_MS, &s);
    }
    ui.raw(Raw::Wheel(1), 0, &s);
    press(&mut ui, Button::Ok, 0, &s);
    assert_eq!(ui.screen(), Screen::Playlists);
    assert_eq!(
        jump::any(3, 0, -1, &mut |i| Initial::of_utf8(lists[i].name)).0,
        2
    );
    ui.raw(Raw::Down(Button::Ok), 0, &s);
    ui.raw(Raw::Wheel(-1), 0, &s);
    assert_eq!(ui.level().cursor, 5, "Favourites back to Ambient");
    ui.raw(Raw::Wheel(1), 0, &s);
    assert_eq!(ui.level().cursor, 0);
    ui.raw(Raw::Wheel(1), 0, &s);
    assert_eq!(ui.level().cursor, 2, "Most played, before Motown");
    ui.raw(Raw::Wheel(2), 0, &s);
    assert_eq!(ui.level().cursor, 1, "past New playlist to Recently added");
    ui.raw(Raw::Wheel(1), 0, &s);
    assert_eq!(ui.level().cursor, 4, "Zydeco");
}

/// OK held and Power over a list: OK puts tracks into a made list, the
/// volume keys choose which, and leaving the lists ends it.
#[test]
fn ok_and_power_add_tracks_to_a_made_list() {
    let v: Vec<Entry> = ["Ant", "Bee", "Cat", "Dog", "Elk"]
        .map(|n| entry(EntryKind::Track, n))
        .into();
    let s = state(Folder::whole("Music", 0, &v), &[], &[]);
    let mut ui = Ui::new(0);
    browse(&mut ui, &s);
    let chord = |ui: &mut Ui| {
        ui.raw(Raw::Down(Button::Ok), 0, &s);
        assert_eq!(ui.raw(Raw::Down(Button::Power), 0, &s), None);
        assert_eq!(ui.raw(Raw::Up(Button::Power), 0, &s), None);
        assert_eq!(ui.raw(Raw::Up(Button::Ok), 0, &s), None);
    };
    ui.raw(Raw::Wheel(4), 0, &s);
    assert_eq!(ui.level().top, 0);
    chord(&mut ui);
    assert_eq!(ui.adding(), Some(0));
    assert_eq!(
        (ui.level().cursor, ui.level().top),
        (4, 1),
        "over the panel"
    );
    assert_eq!(ui.on(), None, "the keys are the interface's");
    assert_eq!(press(&mut ui, Button::VolUp, 0, &s), None);
    assert_eq!(press(&mut ui, Button::VolUp, 0, &s), None);
    assert_eq!(press(&mut ui, Button::VolDown, 0, &s), None);
    let keep = Command::Keep { list: 1, entry: 4 };
    assert_eq!(press(&mut ui, Button::Ok, 0, &s), Some(keep));
    ui.kept(0, None);
    assert_eq!(ui.toast(0), Some(Toast::ListFull));
    // Again, and OK plays.
    chord(&mut ui);
    assert_eq!((ui.adding(), ui.level().top), (None, 0));
    assert_eq!(
        press(&mut ui, Button::VolUp, 0, &s),
        Some(Command::Volume(1))
    );
    chord(&mut ui);
    assert_eq!(ui.adding(), Some(1), "the list used last");
    ui.close(true);
    assert_eq!(
        press(&mut ui, Button::VolUp, 0, &s),
        Some(Command::Volume(1))
    );
    ui.close(false);
    for at in [1000, 2000] {
        ui.raw(Raw::Down(Button::Ok), at, &s);
        ui.tick(at + OK_PRESS_MS, &s);
        ui.raw(Raw::Up(Button::Ok), at + OK_PRESS_MS, &s);
    }
    assert_eq!((ui.screen(), ui.adding()), (Screen::Home, None));
}

#[test]
fn a_made_list_is_changed_and_deleted_from_its_name() {
    let mut s = state(Folder::whole("Music", 0, &[]), &[], &[]);
    s.made = [0, 0, 9, 0, 0, 0, 0, 0];
    let mut ui = Ui::new(0);
    ui.raw(Raw::Wheel(2), 0, &s);
    press(&mut ui, Button::Ok, 0, &s);
    assert_eq!(ui.screen(), Screen::Playlists);
    let with_ok = |ui: &mut Ui, b: Button, now: u32| {
        ui.raw(Raw::Down(Button::Ok), now, &s);
        let cmd = ui.raw(Raw::Down(b), now, &s);
        let cmd = cmd.or(ui.raw(Raw::Up(b), now, &s));
        ui.raw(Raw::Up(Button::Ok), now, &s);
        cmd
    };
    // Favourites is not one to delete.
    assert_eq!(with_ok(&mut ui, Button::VolDown, 0), None);
    ui.raw(Raw::Wheel(3), 0, &s);
    assert_eq!(with_ok(&mut ui, Button::VolDown, 0), None);
    assert_eq!(ui.toast(0), Some(Toast::Sure(2)));
    // Too late, the question comes again.
    assert_eq!(with_ok(&mut ui, Button::VolDown, 5000), None);
    let again = with_ok(&mut ui, Button::VolDown, 6000);
    assert_eq!(again, Some(Command::Clear(2)));
    assert_eq!(ui.toast(6000), Some(Toast::ListGone));
    with_ok(&mut ui, Button::Power, 9000);
    assert_eq!((ui.screen(), ui.adding()), (Screen::Music, Some(2)));
}

#[test]
fn play_next_and_add_to_queue_from_a_track_row_and_now_playing() {
    let v = library();
    let queued = [entry(EntryKind::Track, "Banana")];
    let s = state(Folder::whole("Music", 0, &v), &queued, &[]);
    let mut ui = Ui::new(0);
    browse(&mut ui, &s);
    let with_ok = |ui: &mut Ui, b: Button, now: u32| {
        ui.raw(Raw::Down(Button::Ok), now, &s);
        let cmd = ui.raw(Raw::Down(b), now, &s);
        assert_eq!(ui.raw(Raw::Up(b), now, &s), None);
        assert_eq!(ui.raw(Raw::Up(Button::Ok), now, &s), None);
        cmd
    };
    // A folder row queues nothing.
    assert_eq!(with_ok(&mut ui, Button::VolUp, 0), None);
    assert_eq!(ui.toast(0), None);
    ui.raw(Raw::Wheel(3), 0, &s);
    assert_eq!(
        with_ok(&mut ui, Button::VolUp, 10),
        Some(Command::Enqueue {
            entry: 3,
            next: true
        })
    );
    assert_eq!(ui.toast(10), Some(Toast::Queue(Queued::Next)));
    assert_eq!(
        with_ok(&mut ui, Button::VolDown, 20),
        Some(Command::Enqueue {
            entry: 3,
            next: false
        })
    );
    assert_eq!(ui.toast(20), Some(Toast::Queue(Queued::Added)));
    assert_eq!(ui.screen(), Screen::Browse);
    // An album goes in whole; an artist or a folder does not.
    for (kind, takes) in [(EntryKind::Album, true), (EntryKind::Folder, false)] {
        let v: Vec<Entry> = (0..5).map(|_| entry(kind, "x")).collect();
        let s = state(Folder::whole("Music", 0, &v), &[], &[]);
        ui.raw(Raw::Down(Button::Ok), 40, &s);
        let cmd = ui.raw(Raw::Down(Button::VolUp), 40, &s);
        ui.raw(Raw::Up(Button::VolUp), 40, &s);
        ui.raw(Raw::Up(Button::Ok), 40, &s);
        assert_eq!(cmd.is_some(), takes, "{kind:?}");
    }
    // A full queue says so and asks for nothing.
    let full: Vec<Entry> = (0..QUEUE).map(|_| entry(EntryKind::Track, "x")).collect();
    let s = state(Folder::whole("Music", 0, &v), &full, &[]);
    assert_eq!(with_ok_full(&mut ui, &s), None);
    assert_eq!(ui.toast(50), Some(Toast::Queue(Queued::Full)));
}

fn with_ok_full(ui: &mut Ui, s: &AppState) -> Option<Command> {
    ui.raw(Raw::Down(Button::Ok), 50, s);
    let cmd = ui.raw(Raw::Down(Button::VolUp), 50, s);
    ui.raw(Raw::Up(Button::VolUp), 50, s);
    ui.raw(Raw::Up(Button::Ok), 50, s);
    cmd
}

#[test]
fn the_queue_view_opens_from_now_playing_and_ok_plays_a_track() {
    let v = library();
    let queued = [
        entry(EntryKind::Track, "One"),
        entry(EntryKind::Track, "Two"),
    ];
    let s = state(Folder::whole("Music", 0, &v), &queued, &[]);
    let mut ui = Ui::new(0);
    press(&mut ui, Button::Ok, 0, &s);
    ui.raw(Raw::Down(Button::Ok), 10, &s);
    assert_eq!(ui.raw(Raw::Wheel(1), 20, &s), None);
    ui.raw(Raw::Up(Button::Ok), 30, &s);
    assert_eq!(ui.screen(), Screen::Queue);
    ui.raw(Raw::Wheel(1), 40, &s);
    // OK plays the row, on the Now Playing the list was opened from.
    let mut played = ui.clone();
    assert_eq!(
        press(&mut played, Button::Ok, 50, &s),
        Some(Command::PlayAhead(1))
    );
    assert_eq!(played.screen(), Screen::NowPlaying);
    let mut hold = |button, at, s: &AppState| {
        ui.raw(Raw::Down(Button::Ok), at, s);
        let cmd = ui.raw(Raw::Down(button), at + 1, s);
        ui.raw(Raw::Up(button), at + 2, s);
        ui.raw(Raw::Up(Button::Ok), at + 3, s);
        (cmd, ui.level().cursor)
    };
    // OK and Vol- take a queued one out, and leave one that was not.
    let out = Some(Command::Unqueue(1));
    assert_eq!(hold(Button::VolDown, 50, &s), (out, 0), "on a row still");
    assert_eq!(hold(Button::VolUp, 55, &s).0, None);
    let rest = AppState { queued: 0, ..s };
    assert_eq!(hold(Button::VolDown, 60, &rest).0, None);
    let s = state(Folder::whole("Music", 0, &v), &[], &[]);
    assert_eq!(hold(Button::VolDown, 65, &s).0, None);
    assert_eq!(press(&mut ui, Button::Ok, 70, &s), None);
    // The empty view says how to queue.
    let mut scene = Scene::default();
    screens::build(&ui, &s, 70, &Fonts::NONE, &mut scene);
    let texts: Vec<String> = scene
        .nodes()
        .filter_map(|n| match n.paint {
            Paint::Text { text, .. } => Some(text.as_str().to_string()),
            _ => None,
        })
        .collect();
    assert!(
        texts.contains(&"Nothing after this".to_string()),
        "{texts:?}"
    );
    // Holding OK goes back to Now Playing.
    ui.raw(Raw::Down(Button::Ok), 100, &s);
    ui.tick(100 + OK_PRESS_MS, &s);
    ui.raw(Raw::Up(Button::Ok), 900, &s);
    assert_eq!(ui.screen(), Screen::NowPlaying);
}

#[test]
fn ok_held_with_power_switches_lyrics_and_cover_on_now_playing() {
    let v = library();
    let s = state(Folder::whole("Music", 0, &v), &[], &[]);
    let mut ui = Ui::new(0);
    press(&mut ui, Button::Ok, 0, &s);
    assert_eq!(ui.screen(), Screen::NowPlaying);
    assert_eq!(ui.raw(Raw::Down(Button::Ok), 10, &s), None);
    assert_eq!(ui.raw(Raw::Down(Button::Power), 20, &s), None);
    assert_eq!(
        ui.raw(Raw::Up(Button::Power), 40, &s),
        Some(Command::SetLyrics(true))
    );
    assert_eq!(ui.toast(40), Some(Toast::Lyrics(true)));
    assert_eq!(ui.raw(Raw::Up(Button::Ok), 50, &s), None);
    assert!(!ui.locked(), "Power under OK does not lock");
    assert_eq!(ui.screen(), Screen::NowPlaying);
    // With lyrics on, the same chord turns them off.
    let mut on = state(Folder::whole("Music", 0, &v), &[], &[]);
    on.settings.lyrics = true;
    ui.raw(Raw::Down(Button::Ok), 100, &on);
    ui.raw(Raw::Down(Button::Power), 110, &on);
    assert_eq!(
        ui.raw(Raw::Up(Button::Power), 130, &on),
        Some(Command::SetLyrics(false))
    );
    assert_eq!(ui.toast(130), Some(Toast::Lyrics(false)));
    ui.raw(Raw::Up(Button::Ok), 140, &on);
    // Power alone still locks, and elsewhere the chord does nothing.
    assert_eq!(press(&mut ui, Button::Power, 200, &s), None);
    assert!(ui.locked());
    assert_eq!(press(&mut ui, Button::Power, 210, &s), None);
    let mut ui = Ui::new(0);
    ui.raw(Raw::Down(Button::Ok), 300, &s);
    assert_eq!(ui.raw(Raw::Down(Button::Power), 310, &s), None);
    ui.raw(Raw::Up(Button::Power), 320, &s);
    ui.raw(Raw::Up(Button::Ok), 330, &s);
    assert_eq!(ui.screen(), Screen::Home);
    assert!(!ui.locked());
}

#[test]
fn ok_and_power_held_mark_a_favourite_and_pressed_do_what_they_did() {
    let mut g = Gestures::default();
    let shift = |g: &mut Gestures, at| {
        assert_eq!(g.raw(Raw::Down(Button::Ok), at), None);
        assert_eq!(g.raw(Raw::Down(Button::Power), at + 50), None);
    };
    shift(&mut g, 0);
    assert_eq!(g.tick(49 + POWER_PRESS_MS), None);
    assert_eq!(g.tick(50 + POWER_PRESS_MS), Some(Input::HoldWithOk));
    assert_eq!(g.tick(900), None, "once");
    assert_eq!(g.raw(Raw::Up(Button::Power), 1000), None);
    assert_eq!(g.raw(Raw::Up(Button::Ok), 1010), None);
    // A press, whichever of the two is let go of first.
    for (first, second) in [(Button::Power, Button::Ok), (Button::Ok, Button::Power)] {
        shift(&mut g, 2000);
        let press = Some(Input::WithOk(Button::Power));
        assert_eq!(g.raw(Raw::Up(first), 2100), press);
        assert_eq!(g.raw(Raw::Up(second), 2110), None);
        assert_eq!(g.tick(4000), None);
    }
    // Neither key alone changed.
    g.raw(Raw::Down(Button::Power), 5000);
    let long = Some(Input::Long(Button::Power));
    assert_eq!(g.tick(5000 + POWER_PRESS_MS), None);
    assert_eq!(g.raw(Raw::Up(Button::Power), 5000 + POWER_PRESS_MS), long);

    let v = library();
    let s = state(Folder::whole("Music", 0, &v), &[], &[]);
    let hold = |ui: &mut Ui| {
        ui.raw(Raw::Down(Button::Ok), 0, &s);
        ui.raw(Raw::Down(Button::Power), 0, &s);
        let cmd = ui.tick(POWER_PRESS_MS, &s);
        ui.raw(Raw::Up(Button::Power), POWER_PRESS_MS, &s);
        ui.raw(Raw::Up(Button::Ok), POWER_PRESS_MS, &s);
        cmd
    };
    let mut ui = Ui::new(0);
    assert_eq!(hold(&mut ui), None, "Home has no track to mark");
    browse(&mut ui, &s);
    let track = v.iter().position(|e| e.kind == EntryKind::Track).unwrap();
    if track > 0 {
        assert_eq!(hold(&mut ui), None, "a folder is no track");
    }
    ui.raw(Raw::Wheel(track as i8), 3000, &s);
    assert_eq!(hold(&mut ui), Some(Command::Favourite(Some(track))));
    ui.marked(5000, Some(true));
    assert_eq!(ui.toast(5000), Some(Toast::Favourite(Some(true))));
}

/// OK and Power never land in the same millisecond: OK alone must not go
/// back while the other finger is on its way, whichever comes first.
#[test]
fn a_chord_with_power_is_told_from_a_hold_of_ok() {
    let mut g = Gestures::default();
    // OK first, Power as late as OK's own hold allows.
    g.raw(Raw::Down(Button::Ok), 0);
    assert_eq!(g.tick(OK_PRESS_MS - 1), None);
    let down = OK_PRESS_MS - 1;
    assert_eq!(g.raw(Raw::Down(Button::Power), down), None);
    for now in down..down + POWER_PRESS_MS {
        assert_eq!(g.tick(now), None, "at {now}");
    }
    assert_eq!(g.tick(down + POWER_PRESS_MS), Some(Input::HoldWithOk));
    // Power first: OK counts after Power's time, not its own.
    let mut g = Gestures::default();
    g.raw(Raw::Down(Button::Power), 0);
    g.raw(Raw::Down(Button::Ok), 5);
    assert_eq!(g.tick(5 + POWER_PRESS_MS - 1), None);
    assert_eq!(g.tick(5 + POWER_PRESS_MS), Some(Input::Long(Button::Ok)));
    // Vol+ under OK seeks when it goes down, and never skips after.
    let mut g = Gestures::default();
    g.raw(Raw::Down(Button::Ok), 0);
    let seek = Some(Input::WithOk(Button::VolUp));
    assert_eq!(g.raw(Raw::Down(Button::VolUp), OK_PRESS_MS - 1), seek);
    assert_eq!(g.tick(5_000), None);
}

/// The release of a key held long enough is a long press too, when no
/// `tick` came between: the keys' handler and the thread agree.
#[test]
fn a_late_tick_reads_a_hold_as_a_hold() {
    for (button, hold) in [
        (Button::VolUp, LONG_PRESS_MS),
        (Button::Power, POWER_PRESS_MS),
    ] {
        let mut g = Gestures::default();
        g.raw(Raw::Down(button), 0);
        assert_eq!(g.raw(Raw::Up(button), hold), Some(Input::Long(button)));
        g.raw(Raw::Down(button), 5_000);
        let up = Raw::Up(button);
        assert_eq!(g.raw(up, 4_999 + hold), Some(Input::Press(button)));
    }
    let mut g = Gestures::default();
    g.raw(Raw::Down(Button::Ok), 0);
    g.raw(Raw::Down(Button::Power), 10);
    let up = Raw::Up(Button::Power);
    assert_eq!(g.raw(up, 10 + POWER_PRESS_MS), Some(Input::HoldWithOk));
}

struct NoCovers;

impl Covers for NoCovers {
    fn small(&self, _: usize) -> Small<'_> {
        Small::None
    }
}

/// The album grid: whole rows of three, three rows on screen.
#[test]
fn the_album_grid_scrolls_by_rows() {
    let names: Vec<String> = (0..26)
        .map(|i| format!("{}lbum", char::from(b'A' + i)))
        .collect();
    let albums: Vec<Entry> = names.iter().map(|n| entry(EntryKind::Album, n)).collect();
    let mut folder = Folder::whole("Albums", 0, &albums);
    folder.grid = Some(Grid(&NoCovers));
    let s = state(folder, &[], &[]);
    let mut ui = Ui::new(0);
    browse(&mut ui, &s);
    let mut now = 0;
    let mut at = |ui: &mut Ui, detents: i32| {
        // Slow turns, a cell each.
        for _ in 0..detents.abs() {
            now += 1000;
            ui.raw(Raw::Wheel(detents.signum() as i8), now, &s);
        }
        (ui.level().top, ui.level().cursor)
    };
    assert_eq!(at(&mut ui, 8), (0, 8), "the last cell on screen");
    assert_eq!(at(&mut ui, 1), (3, 9), "a row on");
    assert_eq!(at(&mut ui, -6), (3, 3), "the first cell on screen");
    assert_eq!(at(&mut ui, -1), (0, 2), "a row back");
    assert_eq!(at(&mut ui, 40), (18, 25), "two albums in the last row");
    // A jump puts its row at the top, or the last rows on screen.
    ui.raw(Raw::Down(Button::Ok), 100_000, &s);
    ui.raw(Raw::Wheel(-12), 100_010, &s);
    assert_eq!((ui.level().top, ui.level().cursor), (12, 13));
    assert!(ui.letter().is_some());
    ui.raw(Raw::Wheel(9), 100_020, &s);
    assert_eq!((ui.level().top, ui.level().cursor), (18, 22));
    ui.raw(Raw::Up(Button::Ok), 100_030, &s);

    // Nine cells and what is around them; none of the scene is dropped.
    let mut scene = Scene::default();
    screens::build(&ui, &s, 200_000, &Fonts::NONE, &mut scene);
    let cell = |n: &&neo_ui::scene::Node| n.rect.w == 72 && n.rect.h == 72;
    assert_eq!(scene.nodes().filter(cell).count(), 8);
}

#[test]
fn ok_held_on_goes_to_the_player_and_from_the_player_home() {
    let v = library();
    let mut s = state(Folder::whole("Music", 0, &v), &[], &[]);
    s.playing = Some(playing());
    let mut ui = Ui::new(0);
    let hold = |ui: &mut Ui, from: u32| {
        ui.raw(Raw::Down(Button::Ok), from, &s);
        ui.tick(from + OK_PRESS_MS, &s);
        let back = ui.screen();
        ui.tick(from + FAR_PRESS_MS, &s);
        ui.raw(Raw::Up(Button::Ok), from + FAR_PRESS_MS + 10, &s);
        (back, ui.screen())
    };
    // Home, Settings, the DAC filters: back, then on to the player.
    for _ in 0..5 {
        ui.raw(Raw::Wheel(1), 300, &s);
    }
    press(&mut ui, Button::Ok, 400, &s);
    assert_eq!(ui.screen(), Screen::Settings);
    assert_eq!(hold(&mut ui, 1000), (Screen::Home, Screen::NowPlaying));
    // The player's own hold goes back, and home.
    assert_eq!(hold(&mut ui, 5000), (Screen::Home, Screen::Home));
    // A turn after it went back ends the hold.
    ui.raw(Raw::Down(Button::Ok), 8000, &s);
    ui.tick(8000 + OK_PRESS_MS, &s);
    ui.raw(Raw::Wheel(1), 8500, &s);
    ui.tick(8000 + FAR_PRESS_MS, &s);
    assert_ne!(ui.screen(), Screen::NowPlaying);
}

#[test]
fn the_cursor_stays_on_its_song_as_tracks_play() {
    let v = library();
    let mut s = state(Folder::whole("Music", 0, &v), &[], &[]);
    s.queue = Folder::whole("Up next", 0, &v);
    s.playing = Some(playing());
    let mut ui = Ui::new(0);
    press(&mut ui, Button::Ok, 0, &s);
    ui.raw(Raw::Down(Button::Ok), 10, &s);
    ui.raw(Raw::Wheel(1), 20, &s);
    ui.raw(Raw::Up(Button::Ok), 30, &s);
    ui.raw(Raw::Wheel(1), 400, &s);
    ui.raw(Raw::Wheel(1), 800, &s);
    ui.tick(900, &s);
    assert_eq!((ui.screen(), ui.level().cursor), (Screen::Queue, 2));
    s.playing = Some(NowPlaying {
        track: 99,
        ..playing()
    });
    ui.tick(1000, &s);
    assert_eq!(ui.level().cursor, 1);
}
