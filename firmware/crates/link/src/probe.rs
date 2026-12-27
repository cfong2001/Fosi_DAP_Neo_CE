//! Picks the codec for a file from its first bytes, and so the program to
//! load: core 0 picks a program by `codec_mask` before it loads anything.
//!
//! An `.m4a` holds AAC or ALAC, and only its first sound track's sample
//! entry says which (ABI.md "Program image"): `mp4a` is AAC, `alac` is ALAC.

use crate::{Codec, Reader};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeError<E> {
    Io(E),
    /// No container this firmware plays.
    Unknown,
}

const ASF_HEADER: [u8; 16] = [
    0x30, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11, 0xA6, 0xD9, 0x00, 0xAA, 0x00, 0x62, 0xCE, 0x6C,
];

/// The codec that plays `file`, by content, not by name.
pub fn probe<R: Reader>(file: &mut R) -> Result<Codec, ProbeError<R::Error>> {
    let mut at = 0u64;
    let mut head = [0u8; 64];
    // ID3v2 tags in front of MP3, FLAC or anything else.
    for _ in 0..4 {
        let n = read(file, at, &mut head)?;
        if n < 10 || &head[..3] != b"ID3" {
            break;
        }
        let size = head[6..10]
            .iter()
            .fold(0u64, |acc, &b| acc << 7 | u64::from(b & 0x7F));
        at += 10 + size + if head[5] & 0x10 != 0 { 10 } else { 0 };
    }
    let n = read(file, at, &mut head)?;
    let h = &head[..n];
    let codec = if h.starts_with(b"fLaC") {
        Codec::Flac
    } else if h.starts_with(b"OggS") {
        return ogg(h);
    } else if h.len() >= 12 && &h[..4] == b"RIFF" && &h[8..12] == b"WAVE" {
        Codec::Wav
    } else if h.starts_with(b"MAC ") {
        Codec::Ape
    } else if h.starts_with(b"DSD ") || h.starts_with(b"FRM8") {
        Codec::Dsd
    } else if h.starts_with(&ASF_HEADER) {
        Codec::Wma
    } else if h.len() >= 8 && &h[4..8] == b"ftyp" {
        return mp4(file);
    } else if mpeg_audio(h) {
        Codec::Mp3
    } else {
        return Err(ProbeError::Unknown);
    };
    Ok(codec)
}

fn read<R: Reader>(file: &mut R, at: u64, buf: &mut [u8]) -> Result<usize, ProbeError<R::Error>> {
    let mut done = 0;
    while done < buf.len() {
        match file.read_at(at + done as u64, &mut buf[done..]) {
            Ok(0) => break,
            Ok(n) => done += n,
            Err(e) => return Err(ProbeError::Io(e)),
        }
    }
    Ok(done)
}

/// An MPEG-1/2/2.5 audio frame header, layer I to III.
fn mpeg_audio(h: &[u8]) -> bool {
    h.len() >= 4
        && h[0] == 0xFF
        && h[1] & 0xE0 == 0xE0
        && (h[1] >> 3) & 3 != 1
        && (h[1] >> 1) & 3 != 0
        && h[2] >> 4 != 15
        && (h[2] >> 2) & 3 != 3
}

/// The first packet of the first Ogg page says the codec.
fn ogg<E>(page: &[u8]) -> Result<Codec, ProbeError<E>> {
    let segments = *page.get(26).ok_or(ProbeError::Unknown)? as usize;
    let packet = page.get(27 + segments..).ok_or(ProbeError::Unknown)?;
    if packet.starts_with(b"\x01vorbis") {
        Ok(Codec::Vorbis)
    } else if packet.starts_with(b"OpusHead") {
        Ok(Codec::Opus)
    } else {
        Err(ProbeError::Unknown)
    }
}

/// Walks `moov/trak/mdia/minf/stbl/stsd` of the first sound track.
fn mp4<R: Reader>(file: &mut R) -> Result<Codec, ProbeError<R::Error>> {
    let size = file.size();
    let moov = find(file, 0, size, b"moov")?.ok_or(ProbeError::Unknown)?;
    let mut at = moov.0;
    for _ in 0..64 {
        let Some(trak) = find(file, at, moov.1, b"trak")? else {
            break;
        };
        at = trak.1;
        let Some(mdia) = find(file, trak.0, trak.1, b"mdia")? else {
            continue;
        };
        let mut handler = [0u8; 12];
        match find(file, mdia.0, mdia.1, b"hdlr")? {
            Some(hdlr) if read(file, hdlr.0, &mut handler)? == 12 && &handler[8..] == b"soun" => {}
            _ => continue,
        }
        let mut path = mdia;
        for name in [b"minf", b"stbl", b"stsd"] {
            path = find(file, path.0, path.1, name)?.ok_or(ProbeError::Unknown)?;
        }
        // The 8-byte stsd header, then the first entry's size and type.
        let mut entry = [0u8; 16];
        if read(file, path.0, &mut entry)? < 16 {
            return Err(ProbeError::Unknown);
        }
        return match &entry[12..16] {
            b"mp4a" => Ok(Codec::Aac),
            b"alac" => Ok(Codec::Alac),
            _ => Err(ProbeError::Unknown),
        };
    }
    Err(ProbeError::Unknown)
}

/// The first box of type `want` in `start..end`: its body's start and end.
fn find<R: Reader>(
    file: &mut R,
    mut at: u64,
    end: u64,
    want: &[u8; 4],
) -> Result<Option<(u64, u64)>, ProbeError<R::Error>> {
    for _ in 0..1024 {
        let mut h = [0u8; 16];
        if at + 8 > end || read(file, at, &mut h)? < 8 {
            break;
        }
        let word = |i: usize| u64::from(u32::from_be_bytes([h[i], h[i + 1], h[i + 2], h[i + 3]]));
        let (size, header) = match word(0) {
            0 => (end - at, 8),
            1 => (word(8) << 32 | word(12), 16),
            n => (n, 8),
        };
        if size < header || at + size > end {
            break;
        }
        if &h[4..8] == want {
            return Ok(Some((at + header, at + size)));
        }
        at += size;
    }
    Ok(None)
}
