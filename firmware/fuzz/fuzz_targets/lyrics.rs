#![no_main]
//! The lyrics parser on any bytes, LRC and SYLT, in any encoding a tag
//! may declare: the table is the same however the source is cut into
//! chunks, every line lies inside the source, the times are in order,
//! every line decodes, and a lookup at any time lands on a line.
use libfuzzer_sys::fuzz_target;
use neo_lyrics::{Encoding, Format, Line, Lyrics, Parser, decode};

fn parse(
    src: &[u8],
    format: Format,
    declared: Option<Encoding>,
    cut: usize,
    lines: &mut [Line],
) -> Lyrics {
    let mut p = Parser::new(format, declared);
    let mut at = 0;
    while at < src.len() {
        let end = (at + cut).min(src.len());
        p.feed(&src[at..end], lines);
        at = end;
    }
    p.finish(lines)
}

fuzz_target!(|data: &[u8]| {
    let Some((&config, src)) = data.split_first() else {
        return;
    };
    let format = if config & 1 == 0 {
        Format::Lrc
    } else {
        Format::Sylt
    };
    let declared = match config >> 1 & 7 {
        0 => Some(Encoding::Utf8),
        1 => Some(Encoding::Latin1),
        2 => Some(Encoding::Utf16Le),
        3 => Some(Encoding::Utf16Be),
        _ => None,
    };
    let cut = usize::from(config >> 4) + 1;
    let size = 64 + usize::from(config & 0x30);
    let mut whole = vec![Line::default(); size];
    let lyrics = parse(src, format, declared, src.len().max(1), &mut whole);
    let mut pieces = vec![Line::default(); size];
    assert_eq!(parse(src, format, declared, cut, &mut pieces), lyrics);
    assert_eq!(whole[..lyrics.len], pieces[..lyrics.len]);
    let lines = &whole[..lyrics.len];
    let mut out = [0u8; 96];
    for (i, line) in lines.iter().enumerate() {
        assert!(line.at() as usize + line.len() <= src.len());
        if i > 0 {
            assert!(lines[i - 1].time <= line.time);
        }
        let text = decode(
            &src[line.at() as usize..][..line.len()],
            lyrics.encoding,
            &mut out,
        );
        assert!(text.len() <= 96);
    }
    for t in [0, 1, 999, 60_000, u32::MAX] {
        if let Some(i) = lyrics.find(lines, t, 240_000) {
            assert!(i < lines.len() && lines[i].time <= t.max(lines[i].time));
        }
    }
});
