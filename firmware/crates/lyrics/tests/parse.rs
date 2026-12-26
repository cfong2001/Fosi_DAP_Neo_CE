//! The parser and the decoder on hand-made sources, each fed whole and
//! a byte at a time.

use neo_lyrics::{
    BREAK_WEIGHT, CHUNK, Encoding, Format, LINE_BYTES, Line, Lyrics, Parser, decode, parse_time,
    read,
};

/// Parses `src` fed in `step`-byte pieces.
fn parse_in(
    src: &[u8],
    format: Format,
    declared: Option<Encoding>,
    step: usize,
) -> (Lyrics, Vec<Line>) {
    let mut lines = vec![Line::default(); 64];
    let mut p = Parser::new(format, declared);
    for chunk in src.chunks(step.max(1)) {
        p.feed(chunk, &mut lines);
    }
    let lyrics = p.finish(&mut lines);
    lines.truncate(lyrics.len);
    (lyrics, lines)
}

/// Parses `src` whole, and checks that every way of cutting it in two
/// and a byte at a time give the same table.
fn parse(src: &[u8], format: Format, declared: Option<Encoding>) -> (Lyrics, Vec<Line>) {
    let whole = parse_in(src, format, declared, src.len());
    assert_eq!(
        parse_in(src, format, declared, 1),
        whole,
        "a byte at a time"
    );
    for cut in 0..src.len() {
        let mut lines = vec![Line::default(); 64];
        let mut p = Parser::new(format, declared);
        p.feed(&src[..cut], &mut lines);
        p.feed(&src[cut..], &mut lines);
        let lyrics = p.finish(&mut lines);
        lines.truncate(lyrics.len);
        assert_eq!((lyrics, lines), whole, "cut at {cut}");
    }
    whole
}

fn texts(src: &[u8], lyrics: &Lyrics, lines: &[Line]) -> Vec<String> {
    lines
        .iter()
        .map(|l| {
            let raw = &src[l.at() as usize..][..l.len()];
            let mut out = [0u8; 160];
            decode(raw, lyrics.encoding, &mut out).to_string()
        })
        .collect()
}

fn times(lines: &[Line]) -> Vec<u32> {
    lines.iter().map(|l| l.time).collect()
}

#[test]
fn time_tags() {
    assert_eq!(parse_time(b"00:00"), Some(0));
    assert_eq!(parse_time(b"01:02"), Some(62_000));
    assert_eq!(parse_time(b"01:02.3"), Some(62_300));
    assert_eq!(parse_time(b"01:02.34"), Some(62_340));
    assert_eq!(parse_time(b"01:02.345"), Some(62_345));
    assert_eq!(parse_time(b"01:02.3456"), Some(62_345));
    assert_eq!(parse_time(b"01:02:34"), Some(62_340));
    assert_eq!(parse_time(b"123:59.99"), Some(123 * 60_000 + 59_990));
    assert_eq!(parse_time(b"1:2"), Some(62_000));
    // The fuzzer's find: 5-digit minutes past u32::MAX milliseconds.
    assert_eq!(parse_time(b"71582:47.295"), Some(u32::MAX));
    assert_eq!(parse_time(b"71582:47.296"), None);
    assert_eq!(parse_time(b"99999:00"), None);
    for bad in [
        &b""[..],
        b"ar:x",
        b"01:60",
        b"01:002",
        b":02",
        b"01:",
        b"01:02.",
        b"01:02.x",
        b"-1:00",
        b"123456:00",
    ] {
        assert_eq!(parse_time(bad), None, "{}", String::from_utf8_lossy(bad));
    }
}

#[test]
fn lrc_lines_in_time_order() {
    let src = b"[ar:Someone]\n[ti:A song]\n\n[00:01.00]First\n[00:12.50][00:30.000]  Chorus  \n[00:05.5]Second\n[01:00]\nnot timed\n[00:40.00]Last";
    let (lyrics, lines) = parse(src, Format::Lrc, None);
    assert!(lyrics.synced);
    assert_eq!(lyrics.encoding, Encoding::Utf8);
    assert_eq!(
        times(&lines),
        [1_000, 5_500, 12_500, 30_000, 40_000, 60_000]
    );
    assert_eq!(
        texts(src, &lyrics, &lines),
        ["First", "Second", "Chorus", "Chorus", "Last", ""]
    );
    assert_eq!(lyrics.find(&lines, 0, 0), None);
    assert_eq!(lyrics.find(&lines, 999, 0), None);
    assert_eq!(lyrics.find(&lines, 1_000, 0), Some(0));
    assert_eq!(lyrics.find(&lines, 12_499, 0), Some(1));
    assert_eq!(lyrics.find(&lines, 30_000, 0), Some(3));
    assert_eq!(lyrics.find(&lines, 3_600_000, 0), Some(5));
}

#[test]
fn offset_moves_lines_earlier() {
    let src = b"[offset:+500]\r\n[00:00.20]a\r\n[00:01.00]b\r\n[offset:-250]\r\n";
    let (lyrics, lines) = parse(src, Format::Lrc, None);
    // The last offset tag counts: later, by 250 ms.
    assert_eq!(times(&lines), [450, 1_250]);
    assert_eq!(texts(src, &lyrics, &lines), ["a", "b"]);
    let (_, lines) = parse(
        b"[offset: 300]\n[00:00.20]a\n[00:01.00]b",
        Format::Lrc,
        None,
    );
    assert_eq!(times(&lines), [0, 700]);
}

#[test]
fn brackets_that_are_not_tags_are_text() {
    let src = b"[00:01.00][Chorus] la la\n[00:02.00]a [b] c\n[00:03.00][unclosed\n[00:04.00][x:1] kept\n[00:05.00]\xe2\x80\x8bend";
    let (lyrics, lines) = parse(src, Format::Lrc, None);
    assert_eq!(times(&lines), [1_000, 2_000, 3_000, 4_000, 5_000]);
    assert_eq!(
        texts(src, &lyrics, &lines),
        [
            "[Chorus] la la",
            "a [b] c",
            "[unclosed",
            "kept",
            "\u{200b}end"
        ]
    );
}

#[test]
fn plain_text_spreads_over_the_track() {
    let src = b"One\n\nThree three\n[Bridge]\nfive";
    let (lyrics, lines) = parse(src, Format::Lrc, None);
    assert!(!lyrics.synced);
    let b = BREAK_WEIGHT;
    assert_eq!(
        times(&lines),
        [0, 3 + b, 3 + 2 * b, 3 + 11 + 3 * b, 3 + 11 + 8 + 4 * b]
    );
    assert_eq!(lyrics.total, 3 + 11 + 8 + 4 + 5 * b);
    assert_eq!(
        texts(src, &lyrics, &lines),
        ["One", "", "Three three", "[Bridge]", "five"]
    );
    assert_eq!(lyrics.find(&lines, 0, 100_000), Some(0));
    assert_eq!(lyrics.find(&lines, 100_000, 100_000), Some(4));
    assert_eq!(lyrics.find(&lines, 500_000, 100_000), Some(4));
    let half = lyrics.find(&lines, 50_000, 100_000).unwrap();
    assert!(
        lines[half].time <= lyrics.total / 2
            && lines
                .get(half + 1)
                .is_none_or(|l| l.time > lyrics.total / 2)
    );
    // An unknown length shows the first line.
    assert_eq!(lyrics.find(&lines, 5_000, 0), Some(0));
}

#[test]
fn utf8_with_and_without_bom_and_latin1() {
    let src = "\u{feff}[00:01.00]Привет\n[00:02.00]東京の夜\n".as_bytes();
    let (lyrics, lines) = parse(src, Format::Lrc, None);
    assert_eq!(lyrics.encoding, Encoding::Utf8);
    assert_eq!(texts(src, &lyrics, &lines), ["Привет", "東京の夜"]);
    assert_eq!(lines[0].at(), 13);
    let src = b"[00:01.00]Caf\xe9\n[00:02.00]na\xefve";
    let (lyrics, lines) = parse(src, Format::Lrc, None);
    assert_eq!(lyrics.encoding, Encoding::Latin1);
    assert_eq!(texts(src, &lyrics, &lines), ["Café", "naïve"]);
    // A tag that declares UTF-8 keeps it; a bad line still reads as Latin-1.
    let (lyrics, lines) = parse(src, Format::Lrc, Some(Encoding::Utf8));
    assert_eq!(lyrics.encoding, Encoding::Utf8);
    assert_eq!(texts(src, &lyrics, &lines), ["Café", "naïve"]);
}

fn utf16(text: &str, little: bool, bom: bool) -> Vec<u8> {
    let mut out = Vec::new();
    if bom {
        out.extend_from_slice(if little { &[0xFF, 0xFE] } else { &[0xFE, 0xFF] });
    }
    for u in text.encode_utf16() {
        out.extend_from_slice(&if little {
            u.to_le_bytes()
        } else {
            u.to_be_bytes()
        });
    }
    out
}

#[test]
fn utf16_by_byte_order_mark() {
    let text = "[ti:x]\r\n[00:03.00]𝄞 Ode\r\n[00:01.00]Время\r\n";
    for little in [true, false] {
        let src = utf16(text, little, true);
        let (lyrics, lines) = parse(&src, Format::Lrc, None);
        assert_eq!(
            lyrics.encoding,
            if little {
                Encoding::Utf16Le
            } else {
                Encoding::Utf16Be
            }
        );
        assert_eq!(times(&lines), [1_000, 3_000]);
        assert_eq!(texts(&src, &lyrics, &lines), ["Время", "𝄞 Ode"]);
    }
    // ID3's encoding 2 declares big-endian without a mark.
    let src = utf16(text, false, false);
    let (lyrics, lines) = parse(&src, Format::Lrc, Some(Encoding::Utf16Be));
    assert_eq!(texts(&src, &lyrics, &lines), ["Время", "𝄞 Ode"]);
}

#[test]
fn plain_utf16_weighs_characters() {
    let src = utf16("𝄞𝄞\nab", true, true);
    let (lyrics, lines) = parse(&src, Format::Lrc, None);
    assert_eq!(times(&lines), [0, 2 + BREAK_WEIGHT]);
    assert_eq!(lyrics.total, 4 + 2 * BREAK_WEIGHT);
}

#[test]
fn word_tags_and_controls_go() {
    let mut out = [0u8; 64];
    let line = b"<00:01.00>Hello <00:01.50>world\x01\t!<x> ";
    assert_eq!(decode(line, Encoding::Utf8, &mut out), "Hello world !<x>");
    let mut small = [0u8; 7];
    assert_eq!(
        decode("Привет".as_bytes(), Encoding::Utf8, &mut small),
        "При"
    );
    // Cut at LINE_BYTES inside the last character: the whole ones are kept.
    let long = "П".repeat(128);
    let mut wide = [0u8; 400];
    let cut = decode(&long.as_bytes()[..LINE_BYTES], Encoding::Utf8, &mut wide);
    assert_eq!(cut.chars().count(), 127);
    // A shorter line that ends inside a character is Latin-1 (C1 controls go).
    assert_eq!(
        decode(&"Привет".as_bytes()[..5], Encoding::Utf8, &mut out),
        "ÐÑÐ"
    );
    assert_eq!(
        decode(&[0xFE, 0xFF, 0, b'h', 0, b'i'], Encoding::Utf16Le, &mut out),
        "hi"
    );
    assert_eq!(
        decode(&[0, 0xD8, b'x', 0], Encoding::Utf16Le, &mut out),
        "\u{FFFD}x"
    );
}

#[test]
fn long_lines_keep_their_first_bytes() {
    let long = "x".repeat(400);
    let src = format!("[00:01.00]{long}\n[00:02.00]y");
    let (_, lines) = parse(src.as_bytes(), Format::Lrc, None);
    assert_eq!(lines[0].len(), LINE_BYTES);
    assert_eq!(lines[1].at(), 10 + 400 + 1 + 10);
}

#[test]
fn a_full_table_drops_the_rest() {
    let mut src = String::new();
    for i in 0..100 {
        src += &format!("[{:02}:{:02}.00]line {i}\n", i / 60, i % 60);
    }
    let mut lines = vec![Line::default(); 40];
    let mut p = Parser::new(Format::Lrc, None);
    p.feed(src.as_bytes(), &mut lines);
    let lyrics = p.finish(&mut lines);
    assert_eq!((lyrics.len, lyrics.dropped), (40, 60));
    assert_eq!(lines[39].time, 39_000);
}

#[test]
fn read_in_chunks() {
    let mut src = String::new();
    for i in 0..200 {
        src += &format!(
            "[{:02}:{:02}.{:02}]line number {i}\r\n",
            i / 60,
            i % 60,
            i % 100
        );
    }
    let bytes = src.as_bytes();
    assert!(bytes.len() > 4 * CHUNK);
    let mut lines = vec![Line::default(); 256];
    let mut calls = 0;
    let lyrics = read(
        Format::Lrc,
        None,
        bytes.len() as u32,
        &mut lines,
        |at, buf| {
            calls += 1;
            assert!(buf.len() <= CHUNK);
            let n = buf.len().min(bytes.len() - at as usize);
            buf[..n].copy_from_slice(&bytes[at as usize..][..n]);
            n
        },
    );
    assert_eq!(calls, bytes.len().div_ceil(CHUNK));
    assert_eq!(lyrics.len, 200);
    assert_eq!(texts(bytes, &lyrics, &lines[..200])[199], "line number 199");
    assert_eq!(lyrics.find(&lines, 61_700, 0), Some(61));
}

fn sylt(enc: u8, format: u8, entries: &[(&str, u32)]) -> Vec<u8> {
    let mut out = vec![enc, b'e', b'n', b'g', format, 1];
    let text = |s: &str, out: &mut Vec<u8>| match enc {
        1 => {
            out.extend(utf16(s, true, true));
            out.extend([0, 0]);
        }
        2 => {
            out.extend(utf16(s, false, false));
            out.extend([0, 0]);
        }
        _ => {
            out.extend(s.bytes());
            out.push(0);
        }
    };
    text("desc", &mut out);
    for &(s, ms) in entries {
        text(s, &mut out);
        out.extend(ms.to_be_bytes());
    }
    out
}

#[test]
fn sylt_in_each_encoding() {
    let entries = [
        ("\nFirst", 1_000),
        ("Второй", 2_500),
        ("", 4_000),
        ("zero", 0),
    ];
    for enc in [0u8, 1, 2, 3] {
        let entries = if enc == 0 {
            [
                ("\nFirst", 1_000),
                ("Second", 2_500),
                ("", 4_000),
                ("zero", 0),
            ]
        } else {
            entries
        };
        let src = sylt(enc, 2, &entries);
        let (lyrics, lines) = parse(&src, Format::Sylt, None);
        assert!(lyrics.synced);
        assert_eq!(times(&lines), [0, 1_000, 2_500, 4_000], "encoding {enc}");
        let want = if enc == 0 { "Second" } else { "Второй" };
        assert_eq!(
            texts(&src, &lyrics, &lines),
            ["zero", "First", want, ""],
            "encoding {enc}"
        );
    }
    // MPEG frames are not converted.
    let (lyrics, _) = parse(&sylt(0, 1, &entries[..1]), Format::Sylt, None);
    assert_eq!(lyrics.len, 0);
}
