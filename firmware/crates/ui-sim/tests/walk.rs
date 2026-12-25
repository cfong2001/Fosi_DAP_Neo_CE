//! The demo player walked by its keys: Find names itself wherever it
//! is, and the README's two tables do what they say.

use neo_ui::scene::{Paint, Scene};
use neo_ui::text::Fonts;
use neo_ui::ui::{FAVOURITES, Mode, UP_NEXT};
use neo_ui::{Screen, screens};
use neo_ui_sim::Run;

fn run(script: &str) -> Run<'static> {
    let mut run = Run::new(Fonts::NONE);
    then(&mut run, script);
    run
}

/// The lines of `script`, apart by semicolons, each let come to rest.
fn then(run: &mut Run, script: &str) {
    for line in script.split(';').filter(|l| !l.trim().is_empty()) {
        run.line(line.trim()).expect(line);
        run.line("wait 500").expect("wait");
    }
}

/// Every string on the screen.
fn words(run: &mut Run) -> String {
    run.sim.look(&run.ui);
    let state = run.sim.state();
    let mut scene = Scene::default();
    screens::build(&run.ui, &state, run.now, &Fonts::NONE, &mut scene);
    let mut all = String::new();
    for node in scene.nodes() {
        if let Paint::Text { text, .. } | Paint::Lyric { text, .. } = node.paint {
            all.push_str(text.as_str());
            all.push('\n');
        }
    }
    all
}

const PLAYER: &str = "play 0; wheel 0; press ok";
const MUSIC: &str = "wheel 1; press ok";
const PLAYLISTS: &str = "wheel 2; press ok";

#[test]
fn find_names_itself_on_every_screen_that_has_it() {
    for shelf in ["shelf on", "shelf off"] {
        let songs = format!("{MUSIC}; wheel 2; press ok");
        // A favourite, so the list of them has a row.
        let favourite = format!("{PLAYER}; press power; press power");
        let screens = vec![
            ("artists", format!("{MUSIC}; press ok")),
            ("an artist", format!("{MUSIC}; press ok; press ok")),
            ("albums", format!("{MUSIC}; wheel 1; press ok")),
            ("an album", format!("{MUSIC}; wheel 1; press ok; press ok")),
            ("songs", songs),
            ("genres", format!("{MUSIC}; wheel 3; press ok")),
            ("a genre", format!("{MUSIC}; wheel 3; press ok; press ok")),
            ("folders", format!("{MUSIC}; wheel 4; press ok")),
            ("playlists", PLAYLISTS.to_string()),
            ("recently added", format!("{PLAYLISTS}; wheel 1; press ok")),
            ("most played", format!("{PLAYLISTS}; wheel 2; press ok")),
            ("now playing", PLAYER.to_string()),
            ("lyrics", format!("lrc 0 ember.lrc; {PLAYER}")),
        ];
        let mut favourites = run(&format!("{shelf}; {favourite}"));
        while favourites.ui.adding() != Some(FAVOURITES) {
            then(&mut favourites, "press volup");
        }
        then(
            &mut favourites,
            &format!("press ok; hold ok 800; hold ok 800; {PLAYLISTS}; press ok"),
        );
        let mut queued = run(&format!("{shelf}; {favourite}"));
        while queued.ui.adding() != Some(UP_NEXT) {
            then(&mut queued, "press volup");
        }
        then(
            &mut queued,
            "press ok; hold ok 800; hold ok 800; wheel 3; press ok",
        );
        assert_eq!(queued.ui.screen(), Screen::Queue);
        let screens = screens
            .into_iter()
            .map(|(name, script)| (name, run(&format!("{shelf}; {script}"))))
            .chain([("favourites", favourites), ("up next", queued)]);
        for (name, mut at) in screens {
            assert!(!words(&mut at).contains("Find"), "{shelf}, {name}");
            then(&mut at, "press power");
            assert_eq!(at.ui.mode(), Mode::Find, "{shelf}, {name}");
            let said = words(&mut at);
            assert!(said.contains("Find"), "{shelf}, {name}: {said}");
        }
    }
}

#[test]
fn a_second_ok_queues_no_copy() {
    let mut at = run(&format!("{PLAYER}; press power; press power"));
    while at.ui.adding() != Some(UP_NEXT) {
        then(&mut at, "press volup");
    }
    then(&mut at, "press ok; press ok; press ok");
    assert_eq!(at.sim.queue.len(), 1);
    assert!(words(&mut at).contains("Added\n"));
    // Another destination, or the wheel, and OK acts again.
    then(&mut at, "press voldown; press ok; press ok");
    assert_eq!(at.sim.queue.len(), 2);
    then(&mut at, "wheel 1; press ok");
    assert_eq!(at.sim.queue.len(), 3);
}

#[test]
fn an_album_becomes_favourites_whole() {
    let mut at = run(&format!("{MUSIC}; wheel 1; press ok"));
    assert!(at.sim.albums());
    then(&mut at, "press power; press power");
    while at.ui.adding() != Some(FAVOURITES) {
        then(&mut at, "press volup");
    }
    let count = |at: &Run| at.sim.favourites.as_ref().map_or(0, Vec::len);
    then(&mut at, "press ok");
    assert!(count(&at) > 1);
    assert!(words(&mut at).contains("OK takes out\n"));
    then(&mut at, "press ok");
    assert_eq!(count(&at), 0);
}

#[test]
fn two_quick_presses_take_one_song_out() {
    // Two favourites, taken out in the list of them.
    let mut at = run(&format!(
        "{MUSIC}; wheel 2; press ok; press power; press power"
    ));
    while at.ui.adding() != Some(FAVOURITES) {
        then(&mut at, "press volup");
    }
    then(&mut at, "press ok; wheel 1; press ok");
    then(
        &mut at,
        &format!("hold ok 500; hold ok 500; hold ok 500; wheel -9; {PLAYLISTS}; press ok"),
    );
    then(&mut at, "press power; press power");
    let marked = |at: &Run| at.sim.favourites.as_ref().map_or(0, Vec::len);
    assert_eq!(marked(&at), 2);
    at.line("press ok").unwrap();
    at.line("press ok").unwrap();
    assert_eq!(marked(&at), 1);
    assert!(words(&mut at).contains("Taken out of"));
    then(&mut at, "wait 1500; press ok");
    assert_eq!(marked(&at), 0);
}

#[test]
fn a_song_with_words_has_the_wheel_step_through_them() {
    let mut at = run(&format!(
        "lrc 0 ember.lrc; {PLAYER}; elapsed 40; taught off; wait 2000"
    ));
    assert!(words(&mut at).contains("Power: words, add, about"));
    // Taught, Now playing reads no words until Find asks.
    let taught = run(&format!("lrc 0 ember.lrc; {PLAYER}; wait 2000"));
    assert!(taught.sim.state().playing.unwrap().lyrics.is_none());
    let line = |at: &Run| {
        at.sim
            .state()
            .playing
            .and_then(|p| p.lyrics)
            .unwrap()
            .current
    };
    then(&mut at, "press power; press ok");
    then(&mut at, "press power");
    assert!(words(&mut at).contains("Find words"));
    for steps in [1, 1, 1, -1] {
        let before = line(&at).map_or(-1, |l| l as i32);
        at.line(&format!("wheel {steps}")).unwrap();
        assert_eq!(
            line(&at).map_or(-1, |l| l as i32),
            before + steps,
            "{before} {steps}"
        );
    }
}

/// The mode table, row by row.
#[test]
fn the_readme_mode_table_holds() {
    // Play: OK opens, or plays and pauses.
    let mut at = run(PLAYER);
    assert_eq!(at.ui.screen(), Screen::NowPlaying);
    then(&mut at, "press ok");
    assert!(at.sim.paused);
    // Play: the wheel sets the volume on Now Playing.
    let volume = at.sim.volume;
    then(&mut at, "wheel 1");
    assert_eq!(at.sim.volume, volume + 1);
    // Find: one tap; OK is done; the volume keys set the volume.
    then(&mut at, "press power; press volup");
    assert_eq!((at.ui.mode(), at.sim.volume), (Mode::Find, volume + 2));
    then(&mut at, "press ok");
    assert_eq!(at.ui.mode(), Mode::Play);
    // Add: two taps. About: a third, and OK opens its row.
    then(&mut at, "press power; press power");
    assert_eq!(at.ui.mode(), Mode::Add);
    then(&mut at, "press power");
    assert_eq!(at.ui.screen(), Screen::TrackInfo);
    then(&mut at, "press ok");
    assert_eq!(at.ui.screen(), Screen::Queue);
    // Hold OK leaves a mode; so does 25 seconds without a key.
    let mut at = run(&format!("{MUSIC}; wheel 2; press ok; press power"));
    then(&mut at, "hold ok 500");
    assert_eq!((at.ui.mode(), at.ui.screen()), (Mode::Play, Screen::Browse));
    then(&mut at, "press power; wait 25000");
    assert_eq!(at.ui.mode(), Mode::Play);
}

/// The "To, do this" table, row by row.
#[test]
fn the_readme_how_to_table_holds() {
    let songs = format!("{MUSIC}; wheel 2; press ok");
    // Go back, and keep holding for Now Playing.
    let mut at = run(&format!("play 0; {songs}; hold ok 500"));
    assert_eq!(at.ui.screen(), Screen::Music);
    then(&mut at, "hold ok 1500");
    assert_eq!(at.ui.screen(), Screen::NowPlaying);
    // Go Home from there.
    let home = run(&format!("play 0; {songs}; hold ok 1500; hold ok 1500"));
    assert_eq!(home.ui.screen(), Screen::Home);
    // Skip a song.
    let playing = at.sim.playing;
    then(&mut at, "hold volup 500");
    assert_ne!(at.sim.playing, playing);
    // Play next or Up next, a favourite and a new playlist, from Add.
    let mut at = run(&format!("{songs}; press power; press power"));
    for dest in [UP_NEXT, FAVOURITES] {
        while at.ui.adding() != Some(dest) {
            then(&mut at, "press volup");
        }
        then(&mut at, "press ok");
    }
    assert_eq!(at.sim.queue.len(), 1);
    assert_eq!(at.sim.favourites.as_ref().map(Vec::len), Some(1));
    assert!(at.sim.made.iter().all(Vec::is_empty));
    for _ in 0..12 {
        then(&mut at, "press volup");
    }
    then(&mut at, "press ok");
    assert_eq!(at.sim.made[0].len(), 1);
    // Change it: two taps for Add, OK takes the song out. Its last one
    // gone, the list is too, so put a second in first.
    then(
        &mut at,
        "wheel 1; press ok; hold ok 500; hold ok 500; hold ok 500",
    );
    assert_eq!(at.sim.made[0].len(), 2);
    then(
        &mut at,
        &format!("wheel -9; {PLAYLISTS}; wheel 3; press ok"),
    );
    assert_eq!(at.ui.screen(), Screen::Browse);
    then(&mut at, "press power; press power");
    assert_eq!(at.ui.mode(), Mode::Add);
    then(&mut at, "press ok");
    assert_eq!(at.sim.made[0].len(), 1);
    // Delete it: the last row, and OK twice.
    then(&mut at, "hold ok 500; wheel 9");
    then(&mut at, "press ok");
    then(&mut at, "press ok");
    assert!(at.sim.made[0].is_empty());
    // Up next: from About (above), or from Home.
    let at = run("play 0; wheel 3; press ok");
    assert_eq!(at.ui.screen(), Screen::Queue);
    // The album of the song playing: About, then Album.
    let at = run(&format!(
        "{PLAYER}; press power; press power; press power; wheel 1; press ok"
    ));
    assert_eq!(at.ui.screen(), Screen::Browse);
    // The lyrics: Find on Now Playing.
    let mut at = run(&format!("lrc 0 ember.lrc; {PLAYER}"));
    then(&mut at, "press power");
    let mut scene = Scene::default();
    at.sim.look(&at.ui);
    let state = at.sim.state();
    screens::build(&at.ui, &state, at.now, &Fonts::NONE, &mut scene);
    assert!(
        scene
            .nodes()
            .any(|n| matches!(n.paint, Paint::Lyric { .. }))
    );
    // Lock and open; hold for 2 s to switch off.
    then(&mut at, "hold power 1000");
    assert!(at.ui.locked());
    then(&mut at, "press power");
    assert!(!at.ui.locked());
}

#[test]
fn a_list_keeps_its_name_as_its_last_song_leaves() {
    let mut at = run(&format!(
        "{MUSIC}; wheel 2; press ok; press power; press power"
    ));
    while at.ui.adding() != Some(FAVOURITES) {
        then(&mut at, "press volup");
    }
    then(&mut at, "press volup");
    let new = words(&mut at);
    assert!(new.contains("New playlist"), "{new}");
    then(&mut at, "press ok; wait 2000; press ok");
    let said = words(&mut at);
    assert!(said.contains("Taken out of"), "{said}");
    assert!(!said.contains("\nNew playlist"), "{said}");
}
