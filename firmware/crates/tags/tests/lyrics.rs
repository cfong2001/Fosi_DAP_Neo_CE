//! Where lyrics are, in tags built here: ID3v2.2 to 2.4 USLT and SYLT,
//! a FLAC Vorbis comment and MP4 `©lyr`; each location parsed by
//! neo-lyrics as the device does.

use neo_lyrics::{Encoding, Format, Line, decode};
use neo_tags::{Lyrics, Tags, read};

fn syncsafe(n: usize) -> [u8; 4] {
    [
        (n >> 21) as u8 & 0x7F,
        (n >> 14) as u8 & 0x7F,
        (n >> 7) as u8 & 0x7F,
        n as u8 & 0x7F,
    ]
}

/// An ID3v2 tag of `major` with `frames` (id, body), then a fake MP3 frame.
fn id3(major: u8, flags: u8, frames: &[(&[u8], Vec<u8>)]) -> Vec<u8> {
    let mut body = Vec::new();
    for (id, data) in frames {
        body.extend_from_slice(id);
        match major {
            2 => body.extend_from_slice(&(data.len() as u32).to_be_bytes()[1..]),
            3 => body.extend_from_slice(&(data.len() as u32).to_be_bytes()),
            _ => body.extend_from_slice(&syncsafe(data.len())),
        }
        if major > 2 {
            body.extend_from_slice(&[0, 0]);
        }
        body.extend_from_slice(data);
    }
    body.extend_from_slice(&[0; 16]);
    let mut out = b"ID3".to_vec();
    out.extend_from_slice(&[major, 0, flags]);
    out.extend_from_slice(&syncsafe(body.len()));
    out.extend(body);
    out.extend_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
    out.extend_from_slice(&[0; 400]);
    out
}

fn uslt(enc: u8, text: &[u8]) -> Vec<u8> {
    let mut b = vec![enc, b'e', b'n', b'g'];
    if enc == 1 || enc == 2 {
        b.extend_from_slice(&[0xFF, 0xFE, b'd', 0, 0, 0]);
    } else {
        b.extend_from_slice(b"desc\0");
    }
    b.extend_from_slice(text);
    b
}

fn sylt(entries: &[(&str, u32)]) -> Vec<u8> {
    let mut b = vec![3, b'e', b'n', b'g', 2, 1];
    b.extend_from_slice(b"\0");
    for (text, ms) in entries {
        b.extend_from_slice(text.as_bytes());
        b.push(0);
        b.extend_from_slice(&ms.to_be_bytes());
    }
    b
}

fn tags_of(data: &[u8]) -> Tags {
    let mut tags = Tags::default();
    let mut scratch = [0u8; 1024];
    read(&mut &data[..], &mut scratch, &mut tags).unwrap();
    tags
}

/// The lines `lyrics` holds in `data`, as text, with their times.
fn lines(data: &[u8], lyrics: Lyrics) -> (bool, Vec<(u32, String)>) {
    let src = &data[lyrics.offset as usize..][..lyrics.len as usize];
    let format = if lyrics.synced {
        Format::Sylt
    } else {
        Format::Lrc
    };
    let mut table = vec![Line::default(); 32];
    let parsed = neo_lyrics::read(
        format,
        Some(Encoding::from_id3(lyrics.encoding)),
        src.len() as u32,
        &mut table,
        |at, buf| {
            let n = buf.len().min(src.len() - at as usize);
            buf[..n].copy_from_slice(&src[at as usize..][..n]);
            n
        },
    );
    let mut out = [0u8; 96];
    let shown = table[..parsed.len]
        .iter()
        .map(|l| {
            let raw = &src[l.at() as usize..][..l.len()];
            (l.time, decode(raw, parsed.encoding, &mut out).to_string())
        })
        .collect();
    (parsed.synced, shown)
}

#[test]
fn id3v23_uslt_with_lrc_text() {
    let data = id3(
        3,
        0,
        &[
            (b"TIT2", b"\0Song".to_vec()),
            (b"USLT", uslt(0, b"[00:01.00]Caf\xe9\n[00:02.00]two")),
        ],
    );
    let tags = tags_of(&data);
    assert_eq!(tags.title.as_str(), "Song");
    let l = tags.lyrics.unwrap();
    assert_eq!((l.synced, l.encoding), (false, 0));
    assert_eq!(
        lines(&data, l),
        (true, vec![(1_000, "Café".into()), (2_000, "two".into())])
    );
}

#[test]
fn id3v24_uslt_utf16_and_sylt_preferred() {
    let mut text = vec![0xFF, 0xFE];
    for u in "Время\nплывёт".encode_utf16() {
        text.extend_from_slice(&u.to_le_bytes());
    }
    let data = id3(4, 0, &[(b"USLT", uslt(1, &text))]);
    let l = tags_of(&data).lyrics.unwrap();
    assert_eq!(
        lines(&data, l).1,
        [(0, "Время".into()), (5 + 8, "плывёт".into())]
    );
    // A SYLT frame wins over USLT, in either order.
    for order in [0, 1] {
        let mut frames: Vec<(&[u8], Vec<u8>)> = vec![
            (b"USLT", uslt(1, &text)),
            (b"SYLT", sylt(&[("one", 500), ("two", 1_500)])),
        ];
        if order == 1 {
            frames.reverse();
        }
        let data = id3(4, 0, &frames);
        let l = tags_of(&data).lyrics.unwrap();
        assert!(l.synced);
        assert_eq!(
            lines(&data, l),
            (true, vec![(500, "one".into()), (1_500, "two".into())])
        );
    }
}

#[test]
fn id3v22_ult_and_slt() {
    let data = id3(2, 0, &[(b"ULT", uslt(3, b"plain words"))]);
    let l = tags_of(&data).lyrics.unwrap();
    assert_eq!(lines(&data, l), (false, vec![(0, "plain words".into())]));
    let data = id3(2, 0, &[(b"SLT", sylt(&[("x", 10)]))]);
    let l = tags_of(&data).lyrics.unwrap();
    assert_eq!(lines(&data, l), (true, vec![(10, "x".into())]));
}

#[test]
fn unsynchronised_tags_are_not_located() {
    let data = id3(3, 0x80, &[(b"USLT", uslt(0, b"[00:01.00]x"))]);
    assert!(tags_of(&data).lyrics.is_none());
}

#[test]
fn flac_vorbis_comment() {
    let comment = "LYRICS=[00:00.50]Привет\r\n[00:01.00]мир";
    let mut body = Vec::new();
    body.extend_from_slice(&0u32.to_le_bytes());
    body.extend_from_slice(&2u32.to_le_bytes());
    for c in ["TITLE=t", comment] {
        body.extend_from_slice(&(c.len() as u32).to_le_bytes());
        body.extend_from_slice(c.as_bytes());
    }
    let mut data = b"fLaC".to_vec();
    data.push(0);
    data.extend_from_slice(&34u32.to_be_bytes()[1..]);
    data.extend_from_slice(&[0; 34]);
    data.push(0x84);
    data.extend_from_slice(&(body.len() as u32).to_be_bytes()[1..]);
    data.extend(body);
    data.extend_from_slice(&[0xFF, 0xF8, 0, 0]);
    let l = tags_of(&data).lyrics.unwrap();
    assert_eq!((l.synced, l.encoding), (false, 3));
    assert_eq!(
        lines(&data, l),
        (true, vec![(500, "Привет".into()), (1_000, "мир".into())])
    );
}

fn atom(kind: &[u8], body: &[u8]) -> Vec<u8> {
    let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    out
}

#[test]
fn mp4_lyr() {
    let mut data_body = vec![0, 0, 0, 1, 0, 0, 0, 0];
    data_body.extend_from_slice("[00:02.00]東京".as_bytes());
    let item = atom(b"\xA9lyr", &atom(b"data", &data_body));
    let ilst = atom(b"ilst", &item);
    let mut meta_body = vec![0, 0, 0, 0];
    meta_body.extend(atom(b"hdlr", &[0; 25]));
    meta_body.extend(ilst);
    let moov = atom(b"moov", &atom(b"udta", &atom(b"meta", &meta_body)));
    let mut data = atom(b"ftyp", b"M4A \0\0\0\0");
    data.extend(moov);
    let l = tags_of(&data).lyrics.unwrap();
    assert_eq!(l.encoding, 3);
    assert_eq!(lines(&data, l), (true, vec![(2_000, "東京".into())]));
}
