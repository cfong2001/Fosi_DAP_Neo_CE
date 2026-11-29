//! The library index over crates/fs's fixture volumes: the walk, library
//! order, reopening files by ordinal, scopes, shuffle, path lookup, M3U
//! import and the arena bound.

#[path = "../../fs/tests/common/mod.rs"]
mod common;

use std::cmp::Ordering;

use common::{Planned, Sparse, VOLUMES, expected, manifest, pattern};
use neo_fs::{DirEntry, Volume};
use neo_link::Codec;
use neo_playback::library::{self, Found, Index, Scope};
use neo_tags::Tags;

const AUDIO: [(&str, Codec); 4] = [
    ("flac", Codec::Flac),
    ("mp3", Codec::Mp3),
    ("wav", Codec::Wav),
    ("ogg", Codec::Vorbis),
];

/// Audio by extension, tags made up from the name: files in the album
/// folder carry the album and track numbers in reverse name order.
fn inspect(_: &mut Volume<Sparse>, entry: &DirEntry, tags: &mut Tags) -> Found {
    let name = entry.name().to_string();
    if name.ends_with(".m3u") || name == "MiXeD.Txt" {
        return Found::Playlist;
    }
    let ext = name.rsplit('.').next().unwrap_or("");
    let Some(&(_, codec)) = AUDIO.iter().find(|(e, _)| *e == ext) else {
        return Found::Other;
    };
    *tags = tags_for(&name);
    Found::Track(codec)
}

fn tags_for(name: &str) -> Tags {
    let mut text = Vec::new();
    text.extend_from_slice(b"fLaC");
    let block = |text: &mut Vec<u8>, comments: &[String], last: bool| {
        let mut body = Vec::new();
        body.extend_from_slice(&0u32.to_le_bytes());
        body.extend_from_slice(&(comments.len() as u32).to_le_bytes());
        for c in comments {
            body.extend_from_slice(&(c.len() as u32).to_le_bytes());
            body.extend_from_slice(c.as_bytes());
        }
        text.push(4 | if last { 0x80 } else { 0 });
        text.extend_from_slice(&(body.len() as u32).to_be_bytes()[1..]);
        text.extend_from_slice(&body);
    };
    let mut comments = vec![format!("TITLE={}", name.to_uppercase())];
    if name.starts_with("01 - ") || name.starts_with("02 - ") {
        let number = if name.starts_with("01") { 2 } else { 1 };
        comments.push("ALBUM=日本語".into());
        comments.push("ARTIST=Artist Ä".into());
        comments.push(format!("TRACKNUMBER={number}"));
        comments.push("REPLAYGAIN_TRACK_GAIN=-7.25 dB".into());
        comments.push("REPLAYGAIN_TRACK_PEAK=0.988".into());
    }
    block(&mut text, &comments, true);
    let mut tags = Tags::default();
    let mut scratch = [0u8; 512];
    neo_tags::read(&mut text.as_slice(), &mut scratch, &mut tags).unwrap();
    tags
}

fn natural(a: &str, b: &str) -> Ordering {
    let (a, b): (Vec<u16>, Vec<u16>) = (a.encode_utf16().collect(), b.encode_utf16().collect());
    neo_core::sort::compare(&a, &b)
}

/// Library order restated: folders component by component, a folder
/// before what it holds, then file names; all natural.
fn library_order(a: &str, b: &str) -> Ordering {
    let split = |p: &str| {
        let mut parts: Vec<String> = p
            .split('/')
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect();
        let name = parts.pop().unwrap();
        (parts, name)
    };
    let ((da, na), (db, nb)) = (split(a), split(b));
    for (x, y) in da.iter().zip(&db) {
        match natural(x, y) {
            Ordering::Equal => {}
            o => return o,
        }
    }
    da.len().cmp(&db.len()).then_with(|| natural(&na, &nb))
}

fn mount(image: &[u8]) -> Volume<Sparse> {
    Volume::mount(Sparse::new(image)).unwrap()
}

fn audio_files(text: &str) -> Vec<(String, u64, u64)> {
    let m = manifest(text);
    let mut files: Vec<(String, u64, u64)> = m
        .entries
        .iter()
        .filter_map(|(path, p)| match p {
            Planned::File {
                size,
                seed,
                hidden: false,
                ..
            } if AUDIO.iter().any(|(e, _)| path.ends_with(&format!(".{e}"))) => {
                Some((path.clone(), *size, *seed))
            }
            _ => None,
        })
        .collect();
    files.sort_by(|a, b| library_order(&a.0, &b.0));
    files
}

#[test]
fn every_volume_indexes_its_audio_in_library_order_and_reopens_it() {
    for (name, image, text) in VOLUMES {
        let mut volume = mount(image);
        let mut words = vec![0u32; 64 * 1024];
        let mut index = Index::new(&mut words);
        let mut tags = Tags::default();
        let built = index.build(&mut volume, &mut tags, inspect);
        let want = audio_files(text);
        assert_eq!(built.tracks as usize, want.len(), "{name}");
        assert_eq!((built.dropped, built.skipped), (0, 0), "{name}");
        for (n, (path, size, seed)) in want.iter().enumerate() {
            let track = index.track(n).unwrap();
            let mut buf = [0u8; 1024];
            assert_eq!(index.path(track, &mut buf), path, "{name}: track {n}");
            assert_eq!(index.position_of(track), n);
            assert_eq!(
                index.find(&path.to_uppercase()),
                Some(track),
                "{name}: {path}"
            );
            let mut file = index.open(&mut volume, track).unwrap();
            let mut data = vec![0u8; *size as usize];
            assert_eq!(volume.read(&mut file, &mut data).unwrap(), data.len());
            assert_eq!(
                data,
                expected(*size, *seed, None),
                "{name}: {path} reopened"
            );
            let mut title = [0u8; 1024];
            let file_name = path.rsplit('/').next().unwrap();
            assert_eq!(
                index.title(track, &mut title),
                file_name.to_uppercase().as_bytes()
            );
        }
        // The deep folder and the playlist are there too.
        assert!(
            index
                .find("/d1/d2/d3/d4/d5/d6/d7/d8/d9/d10")
                .is_some_and(|r| index.is_folder(r))
        );
        assert_eq!(index.playlists().count(), 1, "{name}");
    }
}

#[test]
fn folder_and_album_scopes_and_shuffle() {
    let (_, image, text) = VOLUMES[2];
    let mut volume = mount(image);
    let mut words = vec![0u32; 64 * 1024];
    let mut index = Index::new(&mut words);
    let mut tags = Tags::default();
    index.build(&mut volume, &mut tags, inspect);
    let want = audio_files(text);
    let at = |path: &str| want.iter().position(|w| w.0 == path).unwrap();
    let paths = |index: &Index| -> Vec<String> {
        (0..index.order_len())
            .map(|i| want[index.order(i).unwrap()].0.clone())
            .collect()
    };

    let many = at("/many/file 007 with a long name.mp3");
    let place = index.set_scope(Scope::Folder, Some(many));
    let folder: Vec<String> = want
        .iter()
        .filter(|w| w.0.starts_with("/many/"))
        .map(|w| w.0.clone())
        .collect();
    assert_eq!(paths(&index), folder);
    assert_eq!(place, Some(7));

    // The album orders by track number, not by name.
    let one = at("/Music/Artist Ä/Album 日本語/01 - Track one.flac");
    index.set_scope(Scope::Album, Some(one));
    assert_eq!(
        paths(&index),
        [
            "/Music/Artist Ä/Album 日本語/02 - Café del Mar.wav",
            "/Music/Artist Ä/Album 日本語/01 - Track one.flac"
        ]
    );
    let track = index.track(one).unwrap();
    let album = index.album_of(track).unwrap();
    let mut buf = [0u8; 64];
    assert_eq!(index.album_name(album, &mut buf), "日本語".as_bytes());
    let rg = index.replay_gain(track);
    assert_eq!(
        (rg.track_gain, rg.track_peak, rg.album_gain),
        (Some(-7250), Some(988_000), None)
    );
    // A track without an album plays alone in album scope.
    index.set_scope(Scope::Album, Some(many));
    assert_eq!(paths(&index), ["/many/file 007 with a long name.mp3"]);

    index.set_scope(Scope::All, None);
    assert_eq!(index.order_len(), want.len());
    let place = index.set_scope(Scope::All, Some(many)).unwrap();
    index.shuffle(7, Some(place));
    let shuffled = paths(&index);
    assert_eq!(shuffled[0], want[many].0);
    let mut sorted = shuffled.clone();
    sorted.sort_by(|a, b| library_order(a, b));
    assert_eq!(sorted, want.iter().map(|w| w.0.clone()).collect::<Vec<_>>());
    assert_ne!(
        shuffled[1..],
        want.iter()
            .filter(|w| w.0 != want[many].0)
            .map(|w| w.0.clone())
            .collect::<Vec<_>>()[..]
    );
    index.set_scope(Scope::All, Some(many));
    index.shuffle(7, Some(place));
    assert_eq!(paths(&index), shuffled, "a seed shuffles the same way");
}

#[test]
fn an_m3u_plays_its_resolved_entries_in_order() {
    let (_, image, _) = VOLUMES[2];
    let mut device = Sparse::new(image);
    // Put a playlist into /MiXeD.Txt's first block (seed 6, 513 bytes).
    let first = pattern(6, 0);
    let lba = (0..device.total)
        .find(|&l| device.block(l) == first)
        .unwrap();
    let text = "#EXTM3U\r\n#EXTINF:12,Someone - Lead\r\nmany\\file 003 with a long name.mp3\r\n\
                /Music/Artist Ä/Album 日本語/02 - Café del Mar.wav\r\nhttp://example.com/x.mp3\r\n\
                no such file.flac\r\nD:\\A B C.MP3\r\nmany/file 003 with a long name.mp3\r\n";
    let mut block = [b'\n'; 512];
    block[..text.len()].copy_from_slice(text.as_bytes());
    device.set(lba, block);
    // Its 513th byte too, so the file stays UTF-8.
    assert_eq!(
        device.block(lba + 1)[0],
        pattern(6, 1)[0],
        "the file is contiguous"
    );
    device.set(lba + 1, [b'\n'; 512]);
    let mut volume = Volume::mount(device).unwrap();
    let mut words = vec![0u32; 64 * 1024];
    let mut index = Index::new(&mut words);
    let mut tags = Tags::default();
    index.build(&mut volume, &mut tags, inspect);
    let playlist = index.playlists().next().unwrap();
    let mut path = [0u8; 256];
    let path = index.path(playlist, &mut path).to_string();
    assert_eq!(path, "/MiXeD.Txt");
    let stats = index.import(&mut volume, &path).unwrap();
    let mut buf = [0u8; 1024];
    let got: Vec<String> = (0..index.order_len())
        .map(|i| {
            index
                .path(index.track(index.order(i).unwrap()).unwrap(), &mut buf)
                .to_string()
        })
        .collect();
    assert_eq!(
        got,
        [
            "/many/file 003 with a long name.mp3",
            "/Music/Artist Ä/Album 日本語/02 - Café del Mar.wav",
            "/a b c.mp3",
            "/many/file 003 with a long name.mp3"
        ]
    );
    assert_eq!((stats.resolved, stats.urls), (4, 1));
    assert!(stats.missing >= 1);
}

#[test]
fn the_arena_bounds_the_index_not_a_track_count() {
    let (_, image, text) = VOLUMES[2];
    let all = audio_files(text).len() as u32;
    let mut volume = mount(image);
    let mut tags = Tags::default();
    let mut used = 0;
    for words in [600usize, 2000, 64 * 1024] {
        let mut arena = vec![0u32; words];
        let mut index = Index::new(&mut arena);
        let built = index.build(&mut volume, &mut tags, inspect);
        assert!(built.tracks + built.dropped >= all);
        assert_eq!(built.tracks as usize, index.tracks());
        if words == 64 * 1024 {
            assert_eq!(built.tracks, all);
            used = index.words_used();
        } else {
            assert!(
                built.dropped > 0 && built.tracks < all,
                "{words} words held {built:?}"
            );
            // What it holds still plays in order and reopens.
            for n in 0..index.tracks() {
                let track = index.track(n).unwrap();
                assert!(index.open(&mut volume, track).is_some());
            }
        }
    }
    println!(
        "{all} tracks in {} bytes: {} bytes per track",
        used * 4,
        used * 4 / all as usize
    );
}

#[test]
fn an_index_image_restores_when_the_folders_are_unchanged() {
    let (_, image, text) = VOLUMES[2];
    let mut volume = mount(image);
    let mut words = vec![0u32; 64 * 1024];
    let mut index = Index::new(&mut words);
    let mut tags = Tags::default();
    let built = index.build(&mut volume, &mut tags, inspect);
    assert_eq!(library::fingerprint(&mut volume), built.fingerprint);
    let file: Vec<u32> = (0..index.image_len())
        .map(|i| index.image_word(i))
        .collect();
    // Into a smaller arena: the table is placed from its end.
    let mut other = vec![0u32; index.image_len() + 100];
    let mut restored = Index::new(&mut other);
    let read = |at: usize, out: &mut [u32]| {
        out.copy_from_slice(&file[at..at + out.len()]);
        true
    };
    let got = restored
        .restore(library::fingerprint(&mut volume), read)
        .unwrap();
    assert_eq!(got, built);
    let want = audio_files(text);
    for (n, (path, ..)) in want.iter().enumerate() {
        let (a, b) = (index.track(n).unwrap(), restored.track(n).unwrap());
        let (mut pa, mut pb) = ([0u8; 1024], [0u8; 1024]);
        assert_eq!(index.path(a, &mut pa), restored.path(b, &mut pb));
        assert_eq!(restored.find(path), Some(b));
        assert_eq!(restored.replay_gain(b), index.replay_gain(a));
        assert!(restored.open(&mut volume, b).is_some());
    }
    // Another card's fingerprint, or no room, loads nothing.
    assert!(restored.restore(built.fingerprint ^ 1, read).is_none());
    assert_eq!(restored.tracks(), 0);
    let mut tiny = vec![0u32; 100];
    assert!(
        Index::new(&mut tiny)
            .restore(built.fingerprint, read)
            .is_none()
    );
    // A file changed in size changes the fingerprint.
    let (_, other_image, _) = VOLUMES[3];
    assert_ne!(
        library::fingerprint(&mut mount(other_image)),
        built.fingerprint
    );
}

#[test]
fn browsing_lists_each_folder_as_the_manifest_has_it() {
    for (name, image, text) in VOLUMES {
        let mut volume = mount(image);
        let mut words = vec![0u32; 64 * 1024];
        let mut index = Index::new(&mut words);
        let mut tags = Tags::default();
        index.build(&mut volume, &mut tags, inspect);
        let m = manifest(text);
        let dirs: Vec<&String> = m
            .entries
            .iter()
            .filter(|(path, p)| matches!(p, Planned::Dir) && !path.contains("/."))
            .map(|(path, _)| path)
            .collect();
        let files = audio_files(text);
        // Every folder down from the root, by path, as the walk keeps them.
        let mut queue = vec![(index.root().unwrap(), String::new())];
        let mut seen = Vec::new();
        while let Some((folder, path)) = queue.pop() {
            seen.push(folder);
            let mut out = [0u32; 64];
            let subs = index.subfolders(folder, &mut out).to_vec();
            let mut want: Vec<String> = dirs
                .iter()
                .filter(|d| d.rsplit_once('/').map(|(p, _)| p) == Some(path.as_str()))
                .map(|d| d.rsplit('/').next().unwrap().to_string())
                .collect();
            want.sort_by(|a, b| natural(a, b));
            let got: Vec<String> = subs
                .iter()
                .map(|&f| String::from_utf8(index.text(f).0.to_vec()).unwrap())
                .collect();
            if path.matches('/').count() < library::DEPTH - 1 {
                assert_eq!(got, want, "{name}: subfolders of {path:?}");
            }
            let run = index.tracks_in(folder);
            let tracks: Vec<String> = run
                .clone()
                .map(|n| String::from_utf8(index.text(index.track(n).unwrap()).0.to_vec()).unwrap())
                .collect();
            let want: Vec<String> = files
                .iter()
                .filter(|(p, ..)| p.rsplit_once('/').map(|(d, _)| d) == Some(path.as_str()))
                .map(|(p, ..)| p.rsplit('/').next().unwrap().to_string())
                .collect();
            assert_eq!(tracks, want, "{name}: tracks of {path:?}");
            if let Some(first) = tracks.first() {
                assert_eq!(index.tracks_before(run.clone(), first.as_bytes()), 0);
                assert_eq!(
                    index.tracks_before(run.clone(), "\u{FFFF}".as_bytes()),
                    tracks.len()
                );
            }
            for (&f, n) in subs.iter().zip(&got) {
                queue.push((f, format!("{path}/{n}")));
            }
        }
        assert_eq!(seen.len() as u32, index.built().folders, "{name}");
        let mut out = [0u32; 8];
        let lists: usize = seen
            .iter()
            .map(|&f| index.playlists_in(f, &mut out).len())
            .sum();
        assert_eq!(lists, index.playlists().count(), "{name}");
    }
}
