//! Find and Add in lists, and the queue: the binary search over a windowed
//! list, the letter shown, what OK puts where, and the queue view.

use std::cell::Cell;

use neo_ui::Ui;
use neo_ui::input::{
    Button, FAR_PRESS_MS, Gestures, Input, LONG_PRESS_MS, OK_PRESS_MS, POWER_PRESS_MS, Raw,
};
use neo_ui::scene::{Paint, Scene};
use neo_ui::screens::{self, initial_label};
use neo_ui::state::{
    AppState, BtAutoOff, BtView, Command, Covers, Crossfeed, DacFilter, Entry, EntryKind, EqView,
    Folder, Grid, Ground, Initial, Initials, NowPlaying, PlayMode, Playlist, PlaylistStats,
    PowerProfile, QUEUE, Rows, Settings, Small,
};
use neo_ui::text::Fonts;
use neo_ui::ui::{FAVOURITES, LISTS, Mode, PLAY_NEXT, Screen, Toast, UP_NEXT};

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
            gain_high: false,
            balance: 0,
            crossfeed: Crossfeed::Off,
            clock_24h: true,
            motion: false,
            visualizer: true,
            taught: true,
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

/// Power tapped once for Find, twice for Add.
fn tap(ui: &mut Ui, times: u32, now: u32, s: &AppState) {
    for _ in 0..times {
        assert_eq!(press(ui, Button::Power, now, s), None);
    }
}

fn labels(v: &[Entry]) -> Vec<String> {
    v.iter().map(|e| e.label().to_string()).collect()
}

/// No key changes what another means: under OK the wheel is the wheel and
/// the volume keys are the volume keys.
#[test]
fn no_key_is_a_shift_for_another() {
    let mut g = Gestures::default();
    assert_eq!(g.raw(Raw::Down(Button::Ok), 0), None);
    assert_eq!(g.raw(Raw::Wheel(2), 10), Some(Input::Wheel(2)));
    assert_eq!(g.raw(Raw::Down(Button::VolUp), 20), None);
    assert_eq!(
        g.raw(Raw::Up(Button::VolUp), 30),
        Some(Input::Press(Button::VolUp))
    );
    assert_eq!(g.raw(Raw::Down(Button::Power), 40), None);
    assert_eq!(
        g.raw(Raw::Up(Button::Power), 60),
        Some(Input::Press(Button::Power))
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
    let jump =
        |from, steps| neo_ui::jump::sorted(v.len(), 2, from, steps, &mut |i| folder.initial(i)).0;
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
    tap(&mut ui, 1, 100, &s);
    assert_eq!(ui.mode(), Mode::Find);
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
    // The letter shows while Find does, and OK ends it.
    let big_text = |ui: &Ui| {
        let mut scene = Scene::default();
        screens::build(ui, &s, 200, &Fonts::NONE, &mut scene);
        scene.nodes().find_map(|n| match n.paint {
            Paint::Big { text, .. } => Some(text.as_str().to_string()),
            _ => None,
        })
    };
    assert_eq!(big_text(&ui).as_deref(), Some("Z"));
    assert_eq!(press(&mut ui, Button::Ok, 200, &s), None);
    assert_eq!(big_text(&ui), None);
    assert_eq!(ui.screen(), Screen::Browse);
}

#[test]
fn a_list_in_its_own_order_is_found_by_the_screenful() {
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
    tap(&mut ui, 1, 0, &s);
    assert_eq!((ui.mode(), ui.letter()), (Mode::Find, None));
    ui.raw(Raw::Wheel(1), 0, &s);
    let page = usize::from(ui.level().cursor);
    assert!(page > 1, "a screenful: {page}");
    ui.raw(Raw::Wheel(-1), 0, &s);
    assert_eq!(ui.level().cursor, 0);
    // Playlists, after Favourites, Recently added and Most played: the same.
    press(&mut ui, Button::Back, 0, &s); // out of Find
    for at in [1000, 2000] {
        ui.raw(Raw::Down(Button::Ok), at, &s);
        ui.tick(at + OK_PRESS_MS, &s);
        ui.raw(Raw::Up(Button::Ok), at + OK_PRESS_MS, &s);
    }
    ui.raw(Raw::Wheel(1), 0, &s);
    press(&mut ui, Button::Ok, 0, &s);
    assert_eq!(ui.screen(), Screen::Playlists);
    tap(&mut ui, 1, 0, &s);
    ui.raw(Raw::Wheel(1), 0, &s);
    assert!(ui.level().cursor > 1, "a screenful");
    assert_eq!(ui.letter(), None);
}

/// Add over a list: the panel takes rows, the volume keys choose where,
/// OK puts in, and a close ends it.
#[test]
fn add_puts_tracks_where_the_volume_keys_say() {
    let v: Vec<Entry> = ["Ant", "Bee", "Cat", "Dog", "Elk"]
        .map(|n| entry(EntryKind::Track, n))
        .into();
    let s = state(Folder::whole("Music", 0, &v), &[], &[]);
    let mut ui = Ui::new(0);
    browse(&mut ui, &s);
    ui.raw(Raw::Wheel(4), 0, &s);
    assert_eq!(ui.level().top, 0);
    tap(&mut ui, 2, 0, &s);
    assert_eq!(ui.adding(), Some(PLAY_NEXT));
    assert_eq!(
        (ui.level().cursor, ui.level().top),
        (4, 1),
        "over the panel"
    );
    assert_eq!(ui.on(), None, "the keys are the interface's");
    for _ in 0..3 {
        assert_eq!(press(&mut ui, Button::VolUp, 0, &s), None);
    }
    assert_eq!(ui.adding(), Some(LISTS));
    let keep = Command::Keep {
        list: 0,
        entry: Some(4),
    };
    assert_eq!(press(&mut ui, Button::Ok, 0, &s), Some(keep));
    ui.kept(0, None);
    assert_eq!(ui.toast(0), Some(Toast::ListFull));
    // A third tap is Play again.
    tap(&mut ui, 1, 0, &s);
    assert_eq!((ui.adding(), ui.level().top), (None, 0));
    assert_eq!(
        press(&mut ui, Button::VolUp, 0, &s),
        Some(Command::Volume(1))
    );
    tap(&mut ui, 2, 0, &s);
    assert_eq!(ui.adding(), Some(LISTS), "the list used last");
    ui.close(true);
    assert_eq!(
        press(&mut ui, Button::VolUp, 0, &s),
        Some(Command::Volume(1))
    );
}

#[test]
fn a_made_list_is_deleted_from_its_last_row_pressed_twice() {
    let v = [entry(EntryKind::Track, "Ant")];
    let mut s = state(Folder::whole("Red", 1, &v), &[], &[]);
    s.made = [0, 0, 1, 0, 0, 0, 0, 0];
    s.opened = Some(2);
    let mut ui = Ui::new(0);
    browse(&mut ui, &s);
    ui.raw(Raw::Wheel(20), 0, &s);
    assert_eq!(ui.level().cursor, 1, "the row under the tracks");
    assert_eq!(press(&mut ui, Button::Ok, 0, &s), None);
    assert_eq!(ui.toast(0), Some(Toast::Sure(2)));
    // Too late, the question comes again.
    assert_eq!(press(&mut ui, Button::Ok, 5_000, &s), None);
    assert_eq!(
        press(&mut ui, Button::Ok, 5_500, &s),
        Some(Command::Clear(2))
    );
    assert_eq!(ui.toast(5_500), Some(Toast::ListGone));
}

#[test]
fn play_next_and_up_next_take_a_track_or_an_album() {
    let v = library();
    let queued = [entry(EntryKind::Track, "Banana")];
    let s = state(Folder::whole("Music", 0, &v), &queued, &[]);
    let mut ui = Ui::new(0);
    browse(&mut ui, &s);
    // Add stands on a folder among songs, with nothing to add there.
    tap(&mut ui, 2, 0, &s);
    assert_eq!(ui.mode(), Mode::Add);
    assert_eq!(press(&mut ui, Button::Ok, 5, &s), None);
    ui.raw(Raw::Wheel(3), 5, &s);
    let queue = |next| {
        Some(Command::Enqueue {
            entry: Some(3),
            next,
        })
    };
    assert_eq!(press(&mut ui, Button::Ok, 10, &s), queue(true));
    press(&mut ui, Button::VolUp, 20, &s);
    assert_eq!(ui.adding(), Some(UP_NEXT));
    assert_eq!(press(&mut ui, Button::Ok, 20, &s), queue(false));
    press(&mut ui, Button::VolUp, 30, &s);
    assert_eq!(ui.adding(), Some(FAVOURITES));
    assert_eq!(
        press(&mut ui, Button::Ok, 30, &s),
        Some(Command::Favourite(Some(3)))
    );
    // An album goes in whole; an artist or a folder does not.
    for (kind, takes) in [(EntryKind::Album, true), (EntryKind::Folder, false)] {
        let v: Vec<Entry> = (0..5).map(|_| entry(kind, "x")).collect();
        let s = state(Folder::whole("Music", 0, &v), &[], &[]);
        let mut ui = Ui::new(0);
        browse(&mut ui, &s);
        tap(&mut ui, 2, 40, &s);
        assert_eq!(ui.mode() == Mode::Add, takes, "{kind:?}");
    }
    // A full queue says so and asks for nothing.
    let full: Vec<Entry> = (0..QUEUE).map(|_| entry(EntryKind::Track, "x")).collect();
    let s = state(Folder::whole("Music", 0, &v), &full, &[]);
    press(&mut ui, Button::VolDown, 40, &s);
    press(&mut ui, Button::VolDown, 40, &s);
    assert_eq!(ui.adding(), Some(PLAY_NEXT));
    assert_eq!(press(&mut ui, Button::Ok, 50, &s), None);
    assert_eq!(ui.toast(50), Some(Toast::QueueFull));
}

#[test]
fn the_queue_view_opens_from_about_and_ok_plays_a_track() {
    let v = library();
    let queued = [
        entry(EntryKind::Track, "One"),
        entry(EntryKind::Track, "Two"),
    ];
    let s = state(Folder::whole("Music", 0, &v), &queued, &[]);
    let mut ui = Ui::new(0);
    // Now Playing, three taps: About, whose first row is Up next.
    press(&mut ui, Button::Ok, 0, &s);
    tap(&mut ui, 3, 10, &s);
    assert_eq!(ui.screen(), Screen::TrackInfo);
    press(&mut ui, Button::Ok, 30, &s);
    assert_eq!(ui.screen(), Screen::Queue);
    ui.raw(Raw::Wheel(1), 40, &s);
    // OK plays the row, on Now Playing.
    let mut played = ui.clone();
    assert_eq!(
        press(&mut played, Button::Ok, 50, &s),
        Some(Command::PlayAhead(1))
    );
    assert_eq!(played.screen(), Screen::NowPlaying);
    // Find, then Add, which takes a queued one out and nothing else.
    tap(&mut ui, 2, 55, &s);
    assert_eq!(ui.mode(), Mode::Add);
    assert_eq!(
        press(&mut ui, Button::Ok, 60, &s),
        Some(Command::Unqueue(1))
    );
    let rest = AppState { queued: 0, ..s };
    assert_eq!(press(&mut ui, Button::Ok, 65, &rest), None);
    ui.tick(70, &rest);
    assert_eq!(ui.mode(), Mode::Play);
    // The empty view says how to queue.
    let empty = state(Folder::whole("Music", 0, &v), &[], &[]);
    let mut scene = Scene::default();
    screens::build(&ui, &empty, 70, &Fonts::NONE, &mut scene);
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
    tap(&mut ui, 1, 100_000, &s);
    ui.raw(Raw::Wheel(-12), 100_010, &s);
    assert_eq!((ui.level().top, ui.level().cursor), (12, 13));
    assert!(ui.letter().is_some());
    ui.raw(Raw::Wheel(9), 100_020, &s);
    assert_eq!((ui.level().top, ui.level().cursor), (18, 22));
    press(&mut ui, Button::Ok, 100_030, &s);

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
    // The player's own hold shows no other screen on its way home.
    assert_eq!(hold(&mut ui, 5000), (Screen::NowPlaying, Screen::Home));
    // Let go sooner, it goes back one screen.
    assert_eq!(hold(&mut ui, 6000), (Screen::Home, Screen::NowPlaying));
    ui.raw(Raw::Down(Button::Ok), 7000, &s);
    ui.tick(7000 + OK_PRESS_MS, &s);
    assert_eq!(ui.screen(), Screen::NowPlaying);
    ui.raw(Raw::Up(Button::Ok), 7000 + OK_PRESS_MS + 10, &s);
    assert_eq!(ui.screen(), Screen::Home);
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
    ui.raw(Raw::Wheel(3), 0, &s);
    press(&mut ui, Button::Ok, 30, &s);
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
