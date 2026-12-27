//! The library index over crates/fs's fixture volumes: the walk, library
//! order, reopening files by ordinal, scopes, shuffle, path lookup, M3U
//! import and the arena bound.

#[path = "../../fs/tests/common/mod.rs"]
mod common;

use std::cmp::Ordering;

use common::{Planned, Sparse, VOLUMES, expected, manifest, pattern};
use neo_fs::{DirEntry, Volume};
use neo_link::Codec;
use neo_playback::catalog::{ARTIST, By, Catalog, GENRE, Made, Making, NAMES, Shelf};
use neo_playback::library::{self, Builder, Card, Census, Found, Index, Item, Out, Scope, Step};
use neo_playback::marks::{self, Auto, Mark};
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
    let mut comments = vec![format!("TITLE={}", name.to_uppercase())];
    if name.starts_with("01 - ") || name.starts_with("02 - ") {
        let number = if name.starts_with("01") { 2 } else { 1 };
        comments.push("ALBUM=日本語".into());
        comments.push("ARTIST=Artist Ä".into());
        comments.push(format!("TRACKNUMBER={number}"));
        comments.push("REPLAYGAIN_TRACK_GAIN=-7.25 dB".into());
        comments.push("REPLAYGAIN_TRACK_PEAK=0.988".into());
    }
    tags_of(&comments)
}

/// What the tag reader makes of a FLAC with these comments.
fn tags_of(comments: &[String]) -> Tags {
    let mut text = b"fLaC".to_vec();
    let mut body = 0u32.to_le_bytes().to_vec();
    body.extend_from_slice(&(comments.len() as u32).to_le_bytes());
    for c in comments {
        body.extend_from_slice(&(c.len() as u32).to_le_bytes());
        body.extend_from_slice(c.as_bytes());
    }
    text.push(0x84);
    text.extend_from_slice(&(body.len() as u32).to_be_bytes()[1..]);
    text.extend_from_slice(&body);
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

/// The index file in memory.
#[derive(Default, Clone)]
struct Mem(Vec<u8>);

impl Card for Mem {
    fn read(&mut self, at: u64, buf: &mut [u8]) -> bool {
        let at = at as usize;
        let Some(src) = self.0.get(at..at + buf.len()) else {
            return false;
        };
        buf.copy_from_slice(src);
        true
    }
}

impl Out for Mem {
    fn put(&mut self, _: usize, at: u64, data: &[u8]) -> bool {
        let (at, end) = (at as usize, at as usize + data.len());
        if self.0.len() < end {
            self.0.resize(end, 0);
        }
        self.0[at..end].copy_from_slice(data);
        true
    }
}

fn census(volume: &mut Volume<Sparse>) -> Census {
    let mut census = Census::new(volume);
    while !census.step(volume, 7) {}
    census
}

/// Builds the index a `budget` at a time: the index, its file, what it
/// found.
fn build<'a>(
    volume: &mut Volume<Sparse>,
    arena: &'a mut [u16],
    budget: usize,
) -> (Index<'a>, Mem, library::Built) {
    build_with(volume, arena, budget, 0, 0)
}

/// [`build`], reserving `cache` and `marks` bytes after the heap.
fn build_with<'a>(
    volume: &mut Volume<Sparse>,
    arena: &'a mut [u16],
    budget: usize,
    cache: u64,
    marks: u64,
) -> (Index<'a>, Mem, library::Built) {
    let census = census(volume);
    let mut index = Index::new(arena);
    let mut builder = Builder::new(volume, &census.counts(), &mut index)
        .with_cache(cache as u32, |_, bytes| bytes.into())
        .with_marks(marks);
    let mut file = Mem::default();
    let mut tags = Tags::default();
    loop {
        match builder.step(&mut index, volume, &mut tags, &mut file, budget, inspect) {
            Step::Working => {}
            Step::Done(built) => return (index, file, built),
            Step::Failed => panic!("the build failed"),
        }
    }
}

fn text(index: &Index, card: &mut Mem, item: Item, which: usize) -> String {
    let mut buf = [0u8; 1024];
    String::from_utf8(index.text(card, item, which, &mut buf).to_vec()).unwrap()
}

fn path(index: &Index, card: &mut Mem, item: Item) -> String {
    let mut buf = [0u8; 1024];
    index.path(card, item, &mut buf).to_string()
}

#[test]
fn every_volume_indexes_its_audio_in_library_order_and_reopens_it() {
    for (name, image, text_) in VOLUMES {
        let mut volume = mount(image);
        let mut arena = vec![0u16; 64 * 1024];
        let (index, mut card, built) = build(&mut volume, &mut arena, 16);
        let want = audio_files(text_);
        assert_eq!(built.tracks as usize, want.len(), "{name}");
        assert_eq!((built.dropped, built.skipped), (0, 0), "{name}");
        assert_eq!(built.fingerprint, census(&mut volume).fingerprint());
        for (n, (p, size, seed)) in want.iter().enumerate() {
            let track = Item::Track(n);
            assert_eq!(&path(&index, &mut card, track), p, "{name}: track {n}");
            assert_eq!(
                index.find(&mut card, &p.to_uppercase()),
                Some(track),
                "{name}: {p}"
            );
            let mut file = index.open(&mut card, &volume, track).unwrap();
            let mut data = vec![0u8; *size as usize];
            assert_eq!(volume.read(&mut file, &mut data).unwrap(), data.len());
            assert_eq!(data, expected(*size, *seed, None), "{name}: {p} reopened");
            let file_name = p.rsplit('/').next().unwrap();
            assert_eq!(text(&index, &mut card, track, 0), file_name);
            assert_eq!(text(&index, &mut card, track, 1), file_name.to_uppercase());
        }
        // The deep folder and the playlist are there too.
        assert!(matches!(
            index.find(&mut card, "/d1/d2/d3/d4/d5/d6/d7/d8/d9/d10"),
            Some(Item::Folder(_))
        ));
        assert_eq!(index.playlists().count(), 1, "{name}");
    }
}

#[test]
fn a_build_in_small_slices_gives_the_same_index() {
    let (_, image, _) = VOLUMES[2];
    let mut volume = mount(image);
    let (mut a, mut b) = (vec![0u16; 64 * 1024], vec![0u16; 64 * 1024]);
    let (one, file_one, built_one) = build(&mut volume, &mut a, 1);
    let (all, file_all, built_all) = build(&mut volume, &mut b, usize::MAX);
    assert_eq!(built_one, built_all);
    assert_eq!(file_one.0, file_all.0);
    assert_eq!(one.words_used(), all.words_used());
}

#[test]
fn folder_and_album_scopes_and_shuffle() {
    let (_, image, text_) = VOLUMES[2];
    let mut volume = mount(image);
    let mut arena = vec![0u16; 64 * 1024];
    let (mut index, mut card, _) = build(&mut volume, &mut arena, 16);
    let want = audio_files(text_);
    let at = |path: &str| want.iter().position(|w| w.0 == path).unwrap();
    let paths = |index: &Index| -> Vec<String> {
        (0..index.order_len())
            .map(|i| want[index.order(i).unwrap()].0.clone())
            .collect()
    };

    let many = at("/many/file 007 with a long name.mp3");
    let place = index.set_scope(&mut card, Scope::Folder, Some(many));
    let folder: Vec<String> = want
        .iter()
        .filter(|w| w.0.starts_with("/many/"))
        .map(|w| w.0.clone())
        .collect();
    assert_eq!(paths(&index), folder);
    assert_eq!(place, Some(7));

    // The album orders by track number, not by name.
    let one = at("/Music/Artist Ä/Album 日本語/01 - Track one.flac");
    index.set_scope(&mut card, Scope::Album, Some(one));
    assert_eq!(
        paths(&index),
        [
            "/Music/Artist Ä/Album 日本語/02 - Café del Mar.wav",
            "/Music/Artist Ä/Album 日本語/01 - Track one.flac"
        ]
    );
    assert!(index.album_of(one).is_some());
    assert_eq!(text(&index, &mut card, Item::Track(one), 2), "日本語");
    assert_eq!(text(&index, &mut card, Item::Track(one), 3), "Artist Ä");
    let rg = index.entry(&mut card, one).unwrap().rg;
    assert_eq!(
        (rg.track_gain, rg.track_peak, rg.album_gain),
        (Some(-7250), Some(988_000), None)
    );
    // The tracks without an album are one, for each artist.
    let place = index.set_scope(&mut card, Scope::Album, Some(many));
    assert_eq!(place.and_then(|p| index.order(p)), Some(many));
    assert_eq!(paths(&index).len(), index.tracks() - 2);
    assert_eq!(text(&index, &mut card, Item::Track(many), 3), "");

    index.set_scope(&mut card, Scope::All, None);
    assert_eq!(index.order_len(), want.len());
    let place = index.set_scope(&mut card, Scope::All, Some(many)).unwrap();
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
    index.set_scope(&mut card, Scope::All, Some(many));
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
    let text_ = "#EXTM3U\r\n#EXTINF:12,Someone - Lead\r\nmany\\file 003 with a long name.mp3\r\n\
                /Music/Artist Ä/Album 日本語/02 - Café del Mar.wav\r\nhttp://example.com/x.mp3\r\n\
                no such file.flac\r\nD:\\A B C.MP3\r\nmany/file 003 with a long name.mp3\r\n";
    let mut block = [b'\n'; 512];
    block[..text_.len()].copy_from_slice(text_.as_bytes());
    device.set(lba, block);
    // Its 513th byte too, so the file stays UTF-8.
    assert_eq!(
        device.block(lba + 1)[0],
        pattern(6, 1)[0],
        "the file is contiguous"
    );
    device.set(lba + 1, [b'\n'; 512]);
    let mut volume = Volume::mount(device).unwrap();
    let mut arena = vec![0u16; 64 * 1024];
    let (mut index, mut card, _) = build(&mut volume, &mut arena, 16);
    let playlist = Item::Playlist(index.playlists().next().unwrap());
    let path_ = path(&index, &mut card, playlist);
    assert_eq!(path_, "/MiXeD.Txt");
    let stats = index.import(&mut card, &mut volume, &path_, true).unwrap();
    let got: Vec<String> = (0..index.order_len())
        .map(|i| path(&index, &mut card, Item::Track(index.order(i).unwrap())))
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
    let count = index.import(&mut card, &mut volume, &path_, false).unwrap();
    assert_eq!(count, stats);
    assert_eq!(index.order_len(), 4, "counting leaves the order");
}

#[test]
fn the_arena_bounds_the_index_not_the_names() {
    let (_, image, text_) = VOLUMES[2];
    let all = audio_files(text_).len() as u32;
    let mut volume = mount(image);
    let mut used = 0;
    for words in [160usize, 400, 64 * 1024] {
        let mut arena = vec![0u16; words];
        let (index, mut card, built) = build(&mut volume, &mut arena, 16);
        assert_eq!(built.tracks as usize, index.tracks());
        if words == 64 * 1024 {
            assert_eq!(built.tracks, all);
            used = index.words_used();
        } else {
            assert!(
                built.dropped > 0 && built.tracks < all,
                "{words} words held {built:?}"
            );
            // What it holds still reopens.
            for n in 0..index.tracks() {
                assert!(index.open(&mut card, &volume, Item::Track(n)).is_some());
            }
        }
    }
    println!(
        "{all} tracks in {} bytes of RAM: {} bytes per track",
        used * 2,
        used * 2 / all as usize
    );
}

#[test]
fn an_index_file_restores_when_the_folders_are_unchanged() {
    let (_, image, text_) = VOLUMES[2];
    let mut volume = mount(image);
    let mut arena = vec![0u16; 64 * 1024];
    let (index, mut card, built) = build(&mut volume, &mut arena, 16);
    let fingerprint = census(&mut volume).fingerprint();
    assert_eq!(fingerprint, built.fingerprint);
    let mut other = vec![0u16; index.words_used() + 100];
    let mut restored = Index::new(&mut other);
    let size = card.0.len() as u64;
    assert_eq!(
        restored.restore(&mut card, Some(fingerprint), size),
        Some(built)
    );
    let want = audio_files(text_);
    for (n, (p, ..)) in want.iter().enumerate() {
        let t = Item::Track(n);
        assert_eq!(path(&index, &mut card, t), path(&restored, &mut card, t));
        assert_eq!(restored.find(&mut card, p), Some(t));
        assert_eq!(restored.entry(&mut card, n), index.entry(&mut card, n));
        assert!(restored.open(&mut card, &volume, t).is_some());
        assert!(
            restored.open_checked(&mut card, &mut volume, n).is_some(),
            "{p}"
        );
    }
    // Another card's fingerprint, or no room, loads nothing; with none
    // asked for, a sound file loads whatever card it was built from.
    assert!(
        restored
            .restore(&mut card, Some(fingerprint ^ 1), size)
            .is_none()
    );
    assert_eq!(restored.tracks(), 0);
    assert_eq!(restored.restore(&mut card, None, size), Some(built));
    let mut tiny = vec![0u16; 10];
    assert!(
        Index::new(&mut tiny)
            .restore(&mut card, Some(fingerprint), size)
            .is_none()
    );
    // A file cut short before its heap, or of another version, loads
    // nothing: an old index is rebuilt, never misread.
    assert!(restored.restore(&mut card, None, 600).is_none());
    for version in [3u32, 4] {
        let mut old = card.clone();
        old.0[4..8].copy_from_slice(&version.to_le_bytes());
        assert!(
            restored.restore(&mut old, None, size).is_none(),
            "version {version}"
        );
    }
    // A file changed in size changes the fingerprint.
    let (_, other_image, _) = VOLUMES[3];
    assert_ne!(census(&mut mount(other_image)).fingerprint(), fingerprint);
}

/// The regions of the cover cache and the marks: reserved after the heap
/// on request, found again by a restore, dropped when the file is too
/// short for them, and never part of an index built without them.
#[test]
fn the_regions_follow_the_heap_and_are_checked() {
    const REGION: u64 = 973 * 512;
    let (_, image, _) = VOLUMES[2];
    let mut volume = mount(image);
    let mut arena = vec![0u16; 64 * 1024];
    let (index, card, built) = build_with(&mut volume, &mut arena, 16, REGION, marks::REGION);
    let (catalog, room) = index.catalog().expect("albums");
    // The header, five tables, the songs and their keys.
    let keys = (64 * index.tracks() as u64).next_multiple_of(512);
    assert_eq!((index.albums(), room), (2, 8 * 512 + keys));
    let heap_end = card.0.len() as u64;
    assert!(
        catalog >= heap_end && catalog - heap_end < 512,
        "{catalog} after a heap of {heap_end}"
    );
    let (at, len) = index.marks().expect("reserved");
    assert_eq!((at % 512, len), (0, marks::REGION));
    assert_eq!(at, catalog + room);
    let cache = Some((at + len, REGION));
    assert_eq!(index.cache(), cache);
    let head = card.0[..library::HEAD_BYTES].try_into().unwrap();
    assert_eq!(library::marks_in(&head), Some((at, len)));
    let file = at + len + REGION;
    assert_eq!(index.regions_end(), Some(file));
    let mut card = card;
    // Only the room is reserved: the build wrote none of the region.
    assert_eq!(card.0.len() as u64, heap_end);
    let mut other = vec![0u16; index.words_used() + 100];
    let mut restored = Index::new(&mut other);
    assert_eq!(restored.restore(&mut card, None, file), Some(built));
    assert_eq!(restored.cache(), cache);
    assert_eq!(restored.marks(), Some((at, len)));
    // A file too short for a region loads without it.
    assert_eq!(restored.restore(&mut card, None, file - 512), Some(built));
    assert_eq!(
        (restored.cache(), restored.marks()),
        (None, Some((at, len)))
    );
    assert_eq!(restored.restore(&mut card, None, at + 512), Some(built));
    assert_eq!(restored.regions_end(), Some(at));
    // The index can give the regions up, the last one first, as when the card had no room.
    assert_eq!(restored.restore(&mut card, None, file), Some(built));
    restored.drop_last();
    assert_eq!(restored.regions_end(), Some(at + len));
    restored.drop_last();
    assert_eq!(restored.regions_end(), Some(at));
    restored.drop_last();
    assert_eq!(restored.regions_end(), None);
    // A region that starts inside the index's own parts is not believed.
    let mut bad = card.clone();
    bad.0[56..60].copy_from_slice(&512u32.to_le_bytes());
    assert_eq!(restored.restore(&mut bad, None, file), Some(built));
    assert_eq!(restored.cache(), None);
    // Without a reservation there is none.
    let mut arena = vec![0u16; 64 * 1024];
    let (plain, mut card, _) = build(&mut volume, &mut arena, 16);
    assert_eq!(plain.cache(), None);
    assert!(restored.restore(&mut card, None, 1 << 20).is_some());
    assert_eq!(restored.cache(), None);
}

#[test]
fn a_changed_record_changes_the_fingerprint_and_stops_the_open() {
    let (_, image, text_) = VOLUMES[2];
    let mut volume = mount(image);
    let mut arena = vec![0u16; 64 * 1024];
    let (index, mut card, built) = build(&mut volume, &mut arena, 16);
    let (p, ..) = &audio_files(text_)[0];
    let short = *volume.stat(p).unwrap().short_name().unwrap();
    let (lba, at) = Sparse::new(image).find(&short).unwrap();
    let changed = |byte: usize| {
        let mut dev = Sparse::new(image);
        let mut block = dev.block(lba);
        block[at + byte] ^= 0x01;
        dev.set(lba, block);
        Volume::mount(dev).unwrap()
    };
    // Reading a file changes its last-access date: the index still fits.
    let mut read = changed(18);
    assert_eq!(census(&mut read).fingerprint(), built.fingerprint);
    assert!(index.open_checked(&mut card, &mut read, 0).is_some());
    // A new modification time does not, and the track no longer opens.
    let mut touched = changed(22);
    assert_ne!(census(&mut touched).fingerprint(), built.fingerprint);
    assert!(index.open_checked(&mut card, &mut touched, 0).is_none());
    assert!(index.open_checked(&mut card, &mut touched, 1).is_some());
}

#[test]
fn browsing_lists_each_folder_as_the_manifest_has_it() {
    for (name, image, text_) in VOLUMES {
        let mut volume = mount(image);
        let mut arena = vec![0u16; 64 * 1024];
        let (index, mut card, _) = build(&mut volume, &mut arena, 16);
        let m = manifest(text_);
        let dirs: Vec<&String> = m
            .entries
            .iter()
            .filter(|(path, p)| matches!(p, Planned::Dir) && !path.contains("/."))
            .map(|(path, _)| path)
            .collect();
        let files = audio_files(text_);
        let mut queue = vec![(index.root().unwrap(), String::new())];
        let mut seen = Vec::new();
        while let Some((folder, p)) = queue.pop() {
            seen.push(folder);
            let mut out = [0u32; 64];
            let subs = index.subfolders(folder, &mut out).to_vec();
            let mut want: Vec<String> = dirs
                .iter()
                .filter(|d| d.rsplit_once('/').map(|(p, _)| p) == Some(p.as_str()))
                .map(|d| d.rsplit('/').next().unwrap().to_string())
                .collect();
            want.sort_by(|a, b| natural(a, b));
            let got: Vec<String> = subs
                .iter()
                .map(|&f| text(&index, &mut card, Item::Folder(f), 0))
                .collect();
            if p.matches('/').count() < library::DEPTH - 1 {
                assert_eq!(got, want, "{name}: subfolders of {p:?}");
            }
            let tracks: Vec<String> = index
                .tracks_in(folder)
                .map(|n| text(&index, &mut card, Item::Track(n), 0))
                .collect();
            let want: Vec<String> = files
                .iter()
                .filter(|(f, ..)| f.rsplit_once('/').map(|(d, _)| d) == Some(p.as_str()))
                .map(|(f, ..)| f.rsplit('/').next().unwrap().to_string())
                .collect();
            assert_eq!(tracks, want, "{name}: tracks of {p:?}");
            let mut lists = [0u32; 8];
            for &l in index.playlists_in(folder, &mut lists) {
                // Its place among the folder's tracks, by name.
                let list = text(&index, &mut card, Item::Playlist(l), 0);
                let before = tracks.iter().filter(|t| natural(t, &list).is_lt()).count();
                assert_eq!(index.playlist_place(l), before, "{name}: {list}");
            }
            for (&f, n) in subs.iter().zip(&got) {
                queue.push((f, format!("{p}/{n}")));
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

/// Marks tracks in the index file's region, through a sector each.
fn mark(card: &mut Mem, at: u64, path: &str, mark: Mark) -> bool {
    let ident = marks::path_ident(path);
    let at = at as usize + 512 * marks::sector_of(ident);
    let mut sector: [u8; 512] = card.0[at..at + 512].try_into().unwrap();
    let kept = marks::set(&mut sector, ident, mark);
    card.0[at..at + 512].copy_from_slice(&sector);
    assert!(!kept || marks::find(&sector, ident) == mark);
    kept
}

fn listed(index: &mut Index, card: &mut Mem, list: Auto) -> Vec<usize> {
    let region = index.marks().map(|m| m.0);
    let (mut scratch, mut out) = ([0; marks::SCRATCH], [0; marks::LIST]);
    let n = marks::collect(index, card, region, list, &mut scratch, &mut out);
    out[..n].iter().map(|&p| usize::from(p)).collect()
}

#[test]
fn marks_find_their_tracks_by_path_and_outlive_a_rebuild() {
    for (name, image, text_) in VOLUMES {
        let mut volume = mount(image);
        let mut arena = vec![0u16; 64 * 1024];
        let (mut index, mut card, _) = build_with(&mut volume, &mut arena, 16, 0, marks::REGION);
        // The region is as the card had it: anything.
        card.0.resize(index.regions_end().unwrap() as usize, 0xA5);
        let want = audio_files(text_);
        for (n, (p, ..)) in want.iter().enumerate() {
            assert_eq!(index.ident(&mut card, n), Some(marks::path_ident(p)));
        }
        let (at, _) = index.marks().unwrap();
        assert!(listed(&mut index, &mut card, Auto::Favourites).is_empty());
        assert_eq!(marks::favourites(&mut card, at), 0);
        let last = want.len() - 1;
        let of = |favourite, plays| Mark { favourite, plays };
        for (n, m) in [(last, of(true, 2)), (0, of(true, 0)), (1, of(false, 9))] {
            assert!(mark(&mut card, at, &want[n].0, m), "{name}");
        }
        assert_eq!(listed(&mut index, &mut card, Auto::Favourites), [0, last]);
        assert_eq!(listed(&mut index, &mut card, Auto::Most), [1, last]);
        assert_eq!(marks::favourites(&mut card, at), 2);
        // Taken off again, it leaves the list and keeps nothing.
        assert!(mark(&mut card, at, &want[0].0, Mark::default()));
        assert_eq!(listed(&mut index, &mut card, Auto::Favourites), [last]);

        // A made list keeps its own order, takes a track once, and drops
        // what is taken out.
        let ident = |n: usize| marks::path_ident(&want[n].0);
        let change = |card: &mut Mem, tracks: &[usize], put| {
            let mut idents: Vec<u32> = tracks.iter().map(|&n| ident(n)).collect();
            let mut out = Mem(card.0.clone());
            let mut write = |at: u64, b: &[u8; 512]| {
                out.0[at as usize..][..512].copy_from_slice(b);
                true
            };
            let done = marks::change(card, &mut write, at, 7, &mut idents, put);
            *card = out;
            done
        };
        assert!(listed(&mut index, &mut card, Auto::Made(7)).is_empty());
        assert!(change(&mut card, &[last], true));
        assert!(change(&mut card, &[1, last, 0], true));
        assert_eq!(listed(&mut index, &mut card, Auto::Made(7)), [last, 1, 0]);
        assert_eq!(marks::made(&mut card, at, 7, &[ident(0), 5]), (3, 1));
        assert!(change(&mut card, &[1], false));
        assert_eq!(listed(&mut index, &mut card, Auto::Made(7)), [last, 0]);
        assert!(listed(&mut index, &mut card, Auto::Made(6)).is_empty());
        assert_eq!(listed(&mut index, &mut card, Auto::Favourites), [last]);

        // Every track is there, newest day first, and within a day in order.
        let recent = listed(&mut index, &mut card, Auto::Recent);
        assert_eq!(recent.len(), want.len().min(marks::TOP));
        let days: Vec<u16> = want
            .iter()
            .map(|(p, ..)| volume.stat(p).unwrap().created())
            .collect();
        let mut sorted: Vec<usize> = (0..want.len()).collect();
        sorted.sort_by_key(|&n| (std::cmp::Reverse(days[n]), n));
        sorted.truncate(marks::TOP);
        assert_eq!(recent, sorted, "{name}");
    }
}

impl Shelf for Mem {
    fn write(&mut self, at: u64, sector: &[u8; 512]) -> bool {
        self.put(0, at, sector)
    }
}

/// Tags that make many albums: `file NNN` is album N / 7 of artist N / 21,
/// its genre by the album, and the rest are as they were. Its title is one
/// of five, alike for longer than a sort key.
fn many_albums(_: &mut Volume<Sparse>, entry: &DirEntry, tags: &mut Tags) -> Found {
    let name = entry.name().to_string();
    let found = inspect(&mut mount(VOLUMES[2].1), entry, tags);
    if let Some(n) = name.strip_prefix("file ").and_then(|n| n[..3].parse().ok()) {
        let n: u32 = n;
        // Later albums sort earlier, "The" and case do not count.
        let the = ["The Band", "band"][(n / 7 % 2) as usize];
        let genre = ["Jazz", "", "Ambient"][(n / 7 % 3) as usize];
        *tags = tags_of(&[
            format!("ALBUM=The Collected Works, Volume {}", 99 - n / 7),
            format!(
                "TITLE=Symphony in Several Keys for Large Orchestra No. {}",
                9 - n % 5
            ),
            format!("ARTIST={the} {}", n / 21),
            format!("GENRE={genre}"),
            format!("TRACKNUMBER={}", 100 - n % 7),
        ]);
    }
    found
}

type Inspect = fn(&mut Volume<Sparse>, &DirEntry, &mut Tags) -> Found;

fn catalogued(arena: &mut [u16], budget: usize) -> (Index<'_>, Mem, Made) {
    catalogued_as(arena, budget, many_albums)
}

fn catalogued_as(arena: &mut [u16], budget: usize, inspect: Inspect) -> (Index<'_>, Mem, Made) {
    let mut volume = mount(VOLUMES[2].1);
    let census = census(&mut volume);
    let mut index = Index::new(arena);
    let mut builder = Builder::new(&volume, &census.counts(), &mut index);
    let (mut file, mut tags) = (Mem::default(), Tags::default());
    while !matches!(
        builder.step(&mut index, &mut volume, &mut tags, &mut file, 16, inspect),
        Step::Done(_)
    ) {}
    let mut making = Making::default();
    loop {
        match making.step(&mut index, &mut file, budget) {
            Made::Working => {}
            made => {
                // The device's file has its regions whole.
                let end = index.regions_end().unwrap_or(0) as usize;
                file.0.resize(end.max(file.0.len()), 0);
                return (index, file, made);
            }
        }
    }
}

#[test]
fn the_catalog_lists_albums_artists_and_genres_by_name() {
    let mut arena = vec![0u16; 64 * 1024];
    let (mut index, mut card, made) = catalogued(&mut arena, 5);
    assert_eq!(made, Made::Done);
    let c = Catalog::open(&index, &mut card).unwrap();
    // 300 files in 43 albums, the tagged pair, and what has no tags.
    assert_eq!(usize::from(c.albums), 45);
    assert_eq!(index.albums(), 45);
    let names = |card: &mut Mem, index: &Index, by, which: [usize; 2]| -> Vec<[String; 2]> {
        (0..45)
            .map(|i| {
                let a = c.album(card, by, i).unwrap();
                which.map(|w| text(index, card, Item::Album(a.text), w))
            })
            .collect()
    };
    let sorted = |v: &[[String; 2]]| {
        let key = |s: &String| (s.is_empty(), s.clone());
        v.windows(2).all(|w| {
            let one = |a: &String, b: &String| match (key(a).0, key(b).0) {
                (false, false) => natural(a, b),
                (x, y) => x.cmp(&y),
            };
            one(&w[0][0], &w[1][0])
                .then(one(&w[0][1], &w[1][1]))
                .is_le()
        })
    };
    let albums = names(&mut card, &index, By::Album, [NAMES, ARTIST]);
    assert!(sorted(&albums), "{albums:?}");
    assert_eq!(albums[0][0], "The Collected Works, Volume 57");
    assert_eq!(albums[44], ["", ""], "no name comes last");
    let artists = names(&mut card, &index, By::Artist, [ARTIST, NAMES]);
    assert!(sorted(&artists), "{artists:?}");
    assert!(sorted(&names(&mut card, &index, By::Genre, [GENRE, NAMES])));
    // An artist's albums are one run, whatever its case and "The".
    assert_eq!(c.groups(By::Artist), 15 + 2);
    let mut next = 0;
    for g in 0..c.groups(By::Artist) {
        let group = c.group(&mut card, By::Artist, g).unwrap();
        assert_eq!(usize::from(group.first), next, "group {g}");
        next += usize::from(group.count);
    }
    assert_eq!(next, 45);
    let genres: Vec<_> = (0..c.groups(By::Genre))
        .map(|g| c.group(&mut card, By::Genre, g).unwrap())
        .collect();
    let named = genres
        .iter()
        .map(|g| (text(&index, &mut card, Item::Album(g.text), GENRE), g.count))
        .collect::<Vec<_>>();
    assert_eq!(
        named,
        [
            ("Ambient".into(), 14),
            ("Jazz".into(), 15),
            (String::new(), 16)
        ]
    );
    // An album's tracks come by number, which ran against the names.
    let row = c.album(&mut card, By::Album, 0).unwrap();
    let mut out = [0u16; 20];
    let n = index.album_tracks(&mut card, row.id, &mut out);
    let tracks: Vec<_> = out[..n]
        .iter()
        .map(|&p| text(&index, &mut card, Item::Track(p.into()), 0))
        .collect();
    let want: Vec<_> = (294..300)
        .rev()
        .map(|n| format!("file {n:03} with a long name.mp3"))
        .collect();
    assert_eq!(tracks, want);
    assert_eq!(c.album(&mut card, By::Album, 45), None);
    assert_eq!(c.group(&mut card, By::Genre, 3), None);
    // Loaded again, the file still has it.
    let mut other = vec![0u16; 64 * 1024];
    let mut again = Index::new(&mut other);
    let size = card.0.len() as u64;
    again.restore(&mut card, None, size).unwrap();
    assert_eq!(Catalog::open(&again, &mut card), Some(c));
}

/// `file NNN` is a song by artist N of the album "Mix".
fn compilation(_: &mut Volume<Sparse>, entry: &DirEntry, tags: &mut Tags) -> Found {
    let name = entry.name().to_string();
    let found = inspect(&mut mount(VOLUMES[2].1), entry, tags);
    if let Some(n) = name.strip_prefix("file ") {
        *tags = tags_of(&["ALBUM=Mix".into(), format!("ARTIST=Singer {}", &n[..3])]);
    }
    found
}

#[test]
fn a_folder_s_album_by_many_artists_is_one_album() {
    let mut arena = vec![0u16; 64 * 1024];
    let (index, _, made) = catalogued_as(&mut arena, 5, compilation);
    assert_eq!(made, Made::Done);
    // The mix, the tagged pair, and what has no tags.
    assert_eq!(index.albums(), 3);
}

/// [`VOLUMES`]' third again: two singers' albums of one name in a folder,
/// each numbered from 1.
fn same_name(_: &mut Volume<Sparse>, entry: &DirEntry, tags: &mut Tags) -> Found {
    let name = entry.name().to_string();
    let found = inspect(&mut mount(VOLUMES[2].1), entry, tags);
    if let Some(n) = name.strip_prefix("file ") {
        let n: u32 = n[..3].parse().unwrap();
        *tags = tags_of(&[
            "ALBUM=Greatest Hits".into(),
            format!("ARTIST=Singer {}", n / 40),
            format!("TRACKNUMBER={}", n % 40 + 1),
        ]);
    }
    found
}

#[test]
fn two_albums_of_one_name_in_a_folder_stay_two() {
    let mut arena = vec![0u16; 64 * 1024];
    let (index, _, made) = catalogued_as(&mut arena, 5, same_name);
    assert_eq!(made, Made::Done);
    // Eight singers, the tagged pair, and what has no tags.
    assert_eq!(index.albums(), 10);
}

/// The names of the songs, in the catalog's order.
fn songs(index: &Index, card: &mut Mem) -> Vec<String> {
    let c = Catalog::open(index, card).unwrap();
    let mut out = vec![0u16; usize::from(c.songs)];
    assert_eq!(c.songs(card, &mut out), Some(out.len()));
    assert_eq!(c.song(card, out.len()), None);
    out.iter()
        .enumerate()
        .map(|(i, &p)| {
            assert_eq!(c.song(card, i), Some(p.into()));
            let title = text(index, card, Item::Track(p.into()), 1);
            if title.is_empty() {
                text(index, card, Item::Track(p.into()), 0)
            } else {
                title
            }
        })
        .collect()
}

#[test]
fn the_catalog_lists_every_song_by_title() {
    let mut arena = vec![0u16; 64 * 1024];
    let (index, mut card, made) = catalogued(&mut arena, 5);
    assert_eq!(made, Made::Done);
    let c = Catalog::open(&index, &mut card).unwrap();
    assert_eq!(usize::from(c.songs), index.tracks());
    let mut all = vec![0u16; index.tracks()];
    c.songs(&mut card, &mut all);
    all.sort_unstable();
    assert!(all.iter().copied().eq(0..index.tracks() as u16));
    let names = songs(&index, &mut card);
    assert!(names.windows(2).all(|w| natural(&w[0], &w[1]).is_le()));
}

/// A card whose read number `fails` does not come through.
struct Flaky(Mem, usize);

impl Card for Flaky {
    fn read(&mut self, at: u64, buf: &mut [u8]) -> bool {
        self.1 = self.1.wrapping_sub(1);
        self.1 != 0 && self.0.read(at, buf)
    }
}

impl Shelf for Flaky {
    fn write(&mut self, at: u64, sector: &[u8; 512]) -> bool {
        self.0.write(at, sector)
    }
}

#[test]
fn a_catalog_made_in_many_passes_is_the_one_made_in_one() {
    let mut arena = vec![0u16; 64 * 1024];
    let (index, card, made) = catalogued(&mut arena, 64);
    assert_eq!(made, Made::Done);
    let (at, len) = index.catalog().unwrap();
    let region = at as usize..(at + len) as usize;
    let (fixed, songs) = (index.words_used(), 2 * index.tracks());
    let mut blank = card.clone();
    blank.0[region.clone()].fill(0xa5);
    blank.0.resize(region.end + 512, 0x5a);
    // The same index with room for 24 songs a pass.
    let again = |fails: usize| {
        let mut small = arena[..fixed + 6 * 45 + 512 + 48 + 64 * 32 + 16 * 49].to_vec();
        let mut index = Index::new(&mut small);
        let size = card.0.len() as u64;
        index.restore(&mut blank.clone(), None, size).unwrap();
        let mut file = Flaky(blank.clone(), fails);
        let mut making = Making::default();
        for steps in 0..20_000 {
            match making.step(&mut index, &mut file, 7) {
                Made::Working => {}
                made => return (made, file.0, steps, file.1.wrapping_neg()),
            }
        }
        panic!("no end with read {fails} failed");
    };
    let (made, other, steps, reads) = again(0);
    assert_eq!(made, Made::Done);
    // Titles alike to the end are told by their hash, without the card.
    assert!(reads < 45_000, "{reads} reads");
    // The names once, then 12 passes over the songs' keys.
    assert!(steps > 12 * (1 + songs / 2 / 64), "{steps} steps");
    let keys = (32 * songs).next_multiple_of(512);
    let last = region.end - keys - songs.next_multiple_of(512) + songs;
    // Its rows are the same, and nothing before it changed.
    assert!(card.0[..last] == other.0[..last]);
    // A read that fails ends it all the same, inside its region.
    for fails in (1..20_000).step_by(171) {
        let (_, other, ..) = again(fails);
        assert!(other.0[region.end..] == [0x5a; 512], "read {fails}");
        assert!(other.0[..region.start] == card.0[..region.start]);
    }
}

#[test]
fn a_catalog_without_room_fails_and_leaves_the_index() {
    let mut arena = vec![0u16; 64 * 1024];
    let (index, ..) = catalogued(&mut arena, 64);
    let fixed = index.words_used();
    // Enough for the walk's own scratch, short of a key an album.
    let mut small = vec![0u16; fixed + 6 * 45 + 512 + 45 * 5];
    let (mut index, mut card, made) = catalogued(&mut small, 64);
    if index.albums() == 45 {
        assert_eq!(made, Made::Failed);
    }
    index.drop_catalog();
    assert_eq!(Catalog::open(&index, &mut card), None);
    assert!(index.tracks() > 0);
}
