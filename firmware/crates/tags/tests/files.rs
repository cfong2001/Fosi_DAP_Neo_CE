//! Every fixture file must read field by field as mutagen reads it
//! (tests/expected.txt), cover included: its type, MIME type, length and
//! CRC-32 through read_cover. `tools/gen_fixtures.py --check` keeps the
//! fixtures current.

use std::fs;
use std::path::Path;

use neo_tags::{Tags, read, read_cover};

const EXPECTED: &str = include_str!("expected.txt");

fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

fn text(hex: &str) -> String {
    let bytes: Vec<u8> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect();
    String::from_utf8(bytes).unwrap()
}

fn shown(tags: &Tags, field: &str) -> String {
    let t = |s: &str| {
        if s.is_empty() {
            "-".to_string()
        } else {
            s.bytes().map(|b| format!("{b:02x}")).collect()
        }
    };
    let n = |v: Option<u32>| v.map_or("-".to_string(), |v| v.to_string());
    let i = |v: Option<i32>| v.map_or("-".to_string(), |v| v.to_string());
    match field {
        "title" => t(tags.title.as_str()),
        "artist" => t(tags.artist.as_str()),
        "album" => t(tags.album.as_str()),
        "album_artist" => t(tags.album_artist.as_str()),
        "genre" => t(tags.genre.as_str()),
        "track" => n(tags.track),
        "track_total" => n(tags.track_total),
        "disc" => n(tags.disc),
        "disc_total" => n(tags.disc_total),
        "track_gain" => i(tags.track_gain),
        "track_peak" => n(tags.track_peak),
        "album_gain" => i(tags.album_gain),
        "album_peak" => n(tags.album_peak),
        other => panic!("field {other}"),
    }
}

#[test]
fn every_file_matches_mutagen() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/files");
    let (mut files, mut fields, mut covers) = (0, 0, 0);
    let mut lines = EXPECTED.lines().filter(|l| !l.starts_with('#')).peekable();
    while let Some(line) = lines.next() {
        let name = line.strip_prefix("file ").unwrap();
        let data = fs::read(dir.join(name)).unwrap();
        let mut tags = Tags::default();
        let mut scratch = [0u8; 2048];
        read(&mut data.as_slice(), &mut scratch, &mut tags).unwrap();
        while let Some(line) = lines.next_if(|l| !l.starts_with("file ")) {
            let (field, want) = line.split_once(' ').unwrap();
            if field == "cover" {
                if want == "-" {
                    assert!(tags.cover.is_none(), "{name}: unexpected cover");
                    continue;
                }
                let w: Vec<&str> = want.split(' ').collect();
                let cover = tags
                    .cover
                    .as_ref()
                    .unwrap_or_else(|| panic!("{name}: no cover"));
                assert_eq!(cover.picture_type.to_string(), w[0], "{name}: picture type");
                let mime = if w[1] == "-" {
                    String::new()
                } else {
                    text(w[1])
                };
                assert_eq!(cover.mime.as_str(), mime, "{name}: mime");
                let mut out = vec![0u8; cover.max_len() as usize + 16];
                let n = read_cover(&mut data.as_slice(), cover, &mut out).unwrap();
                assert_eq!(n.to_string(), w[2], "{name}: cover length");
                assert_eq!(
                    format!("{:08x}", crc32(&out[..n])),
                    w[3],
                    "{name}: cover bytes"
                );
                covers += 1;
                continue;
            }
            let got = shown(&tags, field);
            let pretty = |v: &str| {
                if matches!(
                    field,
                    "title" | "artist" | "album" | "album_artist" | "genre"
                ) && v != "-"
                {
                    text(v)
                } else {
                    v.to_string()
                }
            };
            assert_eq!(pretty(&got), pretty(want), "{name}: {field}");
            fields += 1;
        }
        files += 1;
    }
    println!("{files} files, {fields} fields, {covers} covers match mutagen");
    assert_eq!(files, 22);
}
