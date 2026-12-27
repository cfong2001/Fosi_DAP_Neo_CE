//! ID3v1 and v1.1: 128 bytes at the end, Latin-1.

use crate::text::{collect, latin1};
use crate::{Field, Source, Tags, genres, read_full};

pub fn present<S: Source>(src: &mut S) -> Result<bool, S::Error> {
    let mut tag = [0u8; 3];
    Ok(src.size() >= 128 && read_full(src, src.size() - 128, &mut tag)? == 3 && &tag == b"TAG")
}

pub fn read<S: Source>(src: &mut S, tags: &mut Tags) -> Result<(), S::Error> {
    let mut t = [0u8; 128];
    if read_full(src, src.size() - 128, &mut t)? < 128 {
        return Ok(());
    }
    let mut out = [0u8; 64];
    for (field, at) in [(Field::Title, 3), (Field::Artist, 33), (Field::Album, 63)] {
        let value = collect(latin1(&t[at..at + 30]), &mut out);
        tags.set(field, value);
    }
    if t[125] == 0 && t[126] != 0 {
        let mut digits = [0u8; 3];
        let n = write_number(t[126], &mut digits);
        tags.set(
            Field::Track,
            core::str::from_utf8(&digits[..n]).unwrap_or(""),
        );
    }
    if usize::from(t[127]) < genres::GENRES.len() {
        tags.set(Field::Genre, genres::name(usize::from(t[127])));
    }
    Ok(())
}

fn write_number(v: u8, out: &mut [u8; 3]) -> usize {
    let s = [v / 100, v / 10 % 10, v % 10];
    let first = s.iter().position(|&d| d != 0).unwrap_or(2);
    for (i, &d) in s[first..].iter().enumerate() {
        out[i] = b'0' + d;
    }
    3 - first
}
