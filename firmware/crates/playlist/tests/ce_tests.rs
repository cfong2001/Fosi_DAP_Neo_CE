//! CE's test_m3u.c, case by case (patches/m3u/tests and the shipped copy in
//! patches/full/build/tests). Stats keep CE's meaning; the output cap is
//! now the sink's choice.

mod common;

use common::{Mock, Owned};
use neo_playlist::{PATH_CAP, ReadError, Stats, import};

fn library() -> Mock {
    let mut m = Mock {
        suffix_search: true,
        ..Mock::default()
    };
    m.add("/Music", (0, 0), true, None);
    m.add("/Music/Rock", (0, 0), true, None);
    m.add("/Music/Rock/Highway Star.mp3", (100, 3), false, None);
    m.add("/Music/Rock/Child in Time.mp3", (101, 4), false, None);
    m.add("/Music/Pop/Björk - Hyperballad.flac", (102, 1), false, None);
    m.add("/Music/Classical/Café del Mar.wav", (103, 2), false, None);
    m.add("/Music/Dup/Same Name.mp3", (110, 0), false, None);
    m.add("/Music/Other/Same Name.mp3", (111, 0), false, None);
    m.add("/Music/Deep/Nest/Leaf Song.ogg", (120, 7), false, None);
    m.add("/Playlists", (0, 0), true, None);
    m
}

fn run(m: &mut Mock, path: &str, cap: usize) -> (Result<Stats, ReadError>, Vec<Owned>) {
    let mut out = Vec::new();
    let result = import(m, path, |t| {
        if out.len() < cap {
            out.push(Owned::from(t));
            true
        } else {
            false
        }
    });
    (result, out)
}

#[test]
fn windows_style() {
    let mut m = library();
    m.add_playlist(
        "/Playlists/windows.m3u",
        b"#EXTM3U\r\n#EXTINF:342,Deep Purple - Highway Star\r\nD:\\Music\\Rock\\Highway Star.mp3\r\n\
          #EXTINF:-1,Deep Purple - Child in Time\r\n..\\Music\\Rock\\Child in Time.mp3\r\n\
          /Music/Deep/Nest/Leaf Song.ogg\r\n",
    );
    let (st, out) = run(&mut m, "/Playlists/windows.m3u", 8);
    let st = st.unwrap();
    assert_eq!((st.entries, st.resolved, st.missing), (3, 3, 0));
    assert_eq!(out[0].id, (100, 3));
    assert!(out[0].has_meta);
    assert_eq!(out[0].duration, Some(342));
    assert_eq!(
        (&*out[0].artist, &*out[0].title),
        ("Deep Purple", "Highway Star")
    );
    assert_eq!(out[1].id, (101, 4));
    assert_eq!(out[1].duration, Some(-1));
    assert_eq!(out[2].id, (120, 7));
    assert!(!out[2].has_meta);
}

#[test]
fn utf8_bom() {
    let mut m = library();
    m.add_playlist(
        "/utf8.m3u8",
        "\u{FEFF}#EXTM3U\nMusic/Pop/Björk - Hyperballad.flac\n".as_bytes(),
    );
    let (st, out) = run(&mut m, "/utf8.m3u8", 4);
    assert_eq!(st.unwrap().resolved, 1);
    assert_eq!(out[0].id, (102, 1));
}

#[test]
fn windows_1252() {
    // 0xE9 is e-acute in Windows-1252 and a broken UTF-8 lead here.
    let mut m = library();
    m.add_playlist("/Music/Classical/latin1.m3u", b"Caf\xE9 del Mar.wav\n");
    let (st, out) = run(&mut m, "/Music/Classical/latin1.m3u", 4);
    assert_eq!(st.unwrap().resolved, 1);
    assert_eq!(out[0].id, (103, 2));
}

#[test]
fn missing_url_directory_duplicates() {
    let mut m = library();
    m.add_playlist(
        "/Playlists/mixed.m3u",
        b"#EXTM3U\n/Music/Rock/Highway Star.mp3\n/Music/Rock/No Such Song.mp3\n\
          http://example.com/stream.mp3\n/Music/Rock/Highway Star.mp3\n/Music/Rock\n",
    );
    let (st, out) = run(&mut m, "/Playlists/mixed.m3u", 8);
    let st = st.unwrap();
    assert_eq!(st.entries, 5);
    assert_eq!((st.resolved, st.missing, st.urls), (2, 2, 1));
    assert_eq!(out[0].id, (100, 3));
    assert_eq!(out[1].id, (100, 3));
}

#[test]
fn suffix_rules() {
    let mut m = library();
    m.add_playlist("/Playlists/tie.m3u", b"Same Name.mp3\n");
    m.add_playlist("/Playlists/deep.m3u", b"Dup/Same Name.mp3\n");
    m.add_playlist("/Playlists/fold.m3u", b"Pop/Bjork - Hyperballad.flac\n");
    let (st, _) = run(&mut m, "/Playlists/tie.m3u", 4);
    let st = st.unwrap();
    assert_eq!((st.resolved, st.missing), (0, 1), "a tie resolves nothing");
    let (st, out) = run(&mut m, "/Playlists/deep.m3u", 4);
    assert_eq!(st.unwrap().resolved, 1);
    assert_eq!(out[0].id.0, 110, "the deeper suffix wins");
    let (st, out) = run(&mut m, "/Playlists/fold.m3u", 4);
    assert_eq!(st.unwrap().resolved, 1);
    assert_eq!(out[0].id.0, 102, "accents fold");
}

#[test]
fn suffix_stage_is_off_by_default() {
    let mut m = library();
    m.suffix_search = false;
    m.add_playlist("/Playlists/deep.m3u", b"Dup/Same Name.mp3\n");
    let (st, _) = run(&mut m, "/Playlists/deep.m3u", 4);
    assert_eq!(st.unwrap().missing, 1);
}

#[test]
fn extinf_association() {
    let mut m = library();
    m.add_playlist(
        "/Playlists/meta.m3u",
        b"#EXTM3U\n#EXTINF:200,Just A Title\n# a comment line does not consume the metadata\n\n\
          /Music/Rock/Highway Star.mp3\n/Music/Rock/Child in Time.mp3\n",
    );
    let (st, out) = run(&mut m, "/Playlists/meta.m3u", 4);
    assert_eq!(st.unwrap().resolved, 2);
    assert!(out[0].has_meta);
    assert_eq!(out[0].duration, Some(200));
    assert_eq!((&*out[0].artist, &*out[0].title), ("", "Just A Title"));
    assert!(!out[1].has_meta);
    assert_eq!(out[1].duration, None);
}

#[test]
fn large_playlist_has_no_cap() {
    // CE's device stopped at 150 tracks from 32 folders; the parser core
    // test used 500. Use 5,000 across 100 folders.
    const N: u32 = 5000;
    let mut m = library();
    let mut text = String::new();
    for i in 0..N {
        let path = format!("/Music/Gen{:02}/Track {i:04}.mp3", i % 100);
        m.add(&path, (1000 + i, i), false, None);
        text += &path;
        text += "\n";
    }
    m.suffix_search = false;
    m.add_playlist("/big.m3u", text.as_bytes());
    let (st, out) = run(&mut m, "/big.m3u", usize::MAX);
    let st = st.unwrap();
    assert_eq!((st.entries, st.resolved), (N, N));
    assert!(
        out.iter()
            .enumerate()
            .all(|(i, t)| t.id == (1000 + i as u32, i as u32))
    );
}

#[test]
fn refused_tracks_and_unreadable_playlist() {
    let mut m = library();
    m.add_playlist(
        "/Playlists/over.m3u",
        b"/Music/Rock/Highway Star.mp3\n/Music/Rock/Child in Time.mp3\n/Music/Deep/Nest/Leaf Song.ogg\n",
    );
    let (st, _) = run(&mut m, "/Playlists/over.m3u", 2);
    let st = st.unwrap();
    assert_eq!((st.resolved, st.refused), (2, 1));
    let (st, _) = run(&mut m, "/Playlists/does-not-exist.m3u", 2);
    assert_eq!(st, Err(ReadError));
}

#[test]
fn read_failure_and_duration_overflow() {
    let mut m = library();
    m.add_playlist(
        "/Playlists/read-error.m3u",
        b"#EXTINF:99999999999999999999,Title\n/Music/Rock/Highway Star.mp3\n",
    );
    let before = m.closes;
    m.fail_after = Some(0);
    let (st, _) = run(&mut m, "/Playlists/read-error.m3u", 2);
    assert_eq!(st, Err(ReadError));
    assert_eq!(
        m.closes,
        before + 1,
        "a read error still closes the playlist"
    );
    m.fail_after = None;
    let (st, out) = run(&mut m, "/Playlists/read-error.m3u", 2);
    assert_eq!(st.unwrap().resolved, 1);
    assert_eq!(out[0].duration, None, "an overflowing duration is rejected");
}

#[test]
fn overlong_path_never_resolves() {
    // CE's version cut a 513-byte path inside a UTF-8 sequence. Here a path
    // past PATH_CAP is unresolvable even when its prefix names a file.
    let mut m = library();
    let name = "a".repeat(PATH_CAP - 1);
    m.add(&format!("/{name}"), (7, 7), false, None);
    let text = format!("/{name}€\n/{name}\n");
    m.add_playlist("/Playlists/truncated.m3u", text.as_bytes());
    let (st, out) = run(&mut m, "/Playlists/truncated.m3u", 4);
    let st = st.unwrap();
    assert_eq!((st.resolved, st.missing), (1, 1));
    assert_eq!(out[0].id, (7, 7));
}

#[test]
fn extinf_text_is_not_capped() {
    let mut m = library();
    let title = "t".repeat(600);
    let text = format!("#EXTINF:1,{title}\n/Music/Rock/Highway Star.mp3\n");
    m.add_playlist("/Playlists/long.m3u", text.as_bytes());
    let (_, out) = run(&mut m, "/Playlists/long.m3u", 4);
    assert_eq!(out[0].title, title);
}
