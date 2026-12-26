//! The port must import CE's random playlists exactly as CE's m3u.c does.
//! `tools/gen_fixture.py --check` keeps the fixture current.

mod common;

use common::{Mock, Owned};
use neo_playlist::import;

const FIXTURE: &str = include_str!("differential.txt");

fn unhex(hex: &str) -> Vec<u8> {
    if hex == "-" {
        return Vec::new();
    }
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

#[test]
fn matches_ce_m3u_c() {
    let mut mock = Mock {
        suffix_search: true,
        ..Mock::default()
    };
    let mut lines = FIXTURE.lines().filter(|l| !l.starts_with('#')).peekable();
    while let Some(line) = lines.next_if(|l| l.starts_with("F ")) {
        let f: Vec<&str> = line.split(' ').collect();
        let path = String::from_utf8(unhex(f[4])).unwrap();
        mock.add(
            &path,
            (f[1].parse().unwrap(), f[2].parse().unwrap()),
            f[3] == "1",
            None,
        );
    }
    let (mut playlists, mut tracks) = (0, 0);
    while let Some(line) = lines.next() {
        let f: Vec<&str> = line.split(' ').collect();
        assert_eq!(f[0], "P");
        let (name, content) = (f[1], unhex(f[2]));
        mock.files.retain(|file| file.content.is_none());
        mock.add_playlist(name, &content);
        let want: Vec<u32> = lines.next().unwrap()[2..]
            .split(' ')
            .map(|v| v.parse::<i64>().unwrap() as u32)
            .collect();
        let mut got = Vec::new();
        let stats = import(&mut mock, name, |t| {
            got.push(Owned::from(t));
            true
        })
        .expect("CE read every playlist");
        let context = format!("{name} {:?}", String::from_utf8_lossy(&content));
        assert_eq!(want[0], 0, "{context}");
        assert_eq!(
            [
                stats.entries,
                stats.resolved,
                stats.missing,
                stats.urls,
                stats.refused
            ],
            want[1..6],
            "{context}"
        );
        for track in &got {
            let t: Vec<&str> = lines.next().unwrap().split(' ').collect();
            let want_id = (t[1].parse().unwrap(), t[2].parse().unwrap());
            assert_eq!(track.id, want_id, "{context}");
            // CE writes -1 both for no duration and for a written -1.
            assert_eq!(
                track.duration.unwrap_or(-1),
                t[3].parse::<i32>().unwrap(),
                "{context}"
            );
            assert_eq!(track.has_meta, t[4] == "1", "{context}");
            assert_eq!(track.artist.as_bytes(), unhex(t[5]), "{context}");
            assert_eq!(track.title.as_bytes(), unhex(t[6]), "{context}");
            tracks += 1;
        }
        playlists += 1;
    }
    assert_eq!((playlists, tracks), (250, 802));
}
