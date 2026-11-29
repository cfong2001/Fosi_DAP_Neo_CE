//! Where the cover picture is, and reading it out.

use crate::ogg::Packets;
use crate::{Source, Text, read_full};

/// The picture's bytes in the file, and how they are encoded there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Location {
    /// As they are.
    Plain { offset: u64, len: u64 },
    /// ID3v2 unsynchronised: `raw_len` file bytes with a 0x00 dropped
    /// after each 0xFF.
    Unsync { offset: u64, raw_len: u64 },
    /// METADATA_BLOCK_PICTURE base64 text, `text_len` bytes at `offset`;
    /// the picture is `len` decoded bytes after the first `skip`.
    Base64 {
        offset: u64,
        text_len: u64,
        skip: u32,
        len: u64,
    },
    /// The same, inside packet `packet` of the Ogg stream starting at
    /// `stream`, `offset` bytes into the packet.
    OggBase64 {
        stream: u64,
        packet: u32,
        offset: u64,
        text_len: u64,
        skip: u32,
        len: u64,
    },
}

#[derive(Clone, Debug)]
pub struct Cover {
    /// MIME type as tagged (`image/jpeg`, `image/png`), when known.
    pub mime: Text<32>,
    /// The ID3/FLAC picture type: 3 is the front cover.
    pub picture_type: u8,
    pub location: Location,
}

impl Cover {
    /// The picture's length, or for unsynchronised data an upper bound.
    pub fn max_len(&self) -> u64 {
        match self.location {
            Location::Plain { len, .. }
            | Location::Base64 { len, .. }
            | Location::OggBase64 { len, .. } => len,
            Location::Unsync { raw_len, .. } => raw_len,
        }
    }
}

/// Decodes the picture into `out`, returning the bytes written: the
/// whole picture, or as much as fits.
pub fn read_cover<S: Source>(
    src: &mut S,
    cover: &Cover,
    out: &mut [u8],
) -> Result<usize, S::Error> {
    match cover.location {
        Location::Plain { offset, len } => {
            let n = out.len().min(len as usize);
            read_full(src, offset, &mut out[..n])
        }
        Location::Unsync { offset, raw_len } => {
            let (mut written, mut prev_ff) = (0, false);
            let mut chunk = [0u8; 256];
            let mut at = 0;
            while at < raw_len && written < out.len() {
                let want = (raw_len - at).min(chunk.len() as u64) as usize;
                let got = read_full(src, offset + at, &mut chunk[..want])?;
                if got == 0 {
                    break;
                }
                for &b in &chunk[..got] {
                    if prev_ff && b == 0 {
                        prev_ff = false;
                        continue;
                    }
                    prev_ff = b == 0xFF;
                    if written < out.len() {
                        out[written] = b;
                        written += 1;
                    }
                }
                at += got as u64;
            }
            Ok(written)
        }
        Location::Base64 {
            offset,
            text_len,
            skip,
            len,
        } => {
            let mut at = offset;
            let end = offset + text_len;
            let mut decode = Base64Out::new(skip, len, out);
            let mut chunk = [0u8; 256];
            while at < end && !decode.full() {
                let want = (end - at).min(chunk.len() as u64) as usize;
                let got = read_full(src, at, &mut chunk[..want])?;
                if got == 0 {
                    break;
                }
                decode.feed(&chunk[..got]);
                at += got as u64;
            }
            Ok(decode.written)
        }
        Location::OggBase64 {
            stream,
            packet,
            offset,
            text_len,
            skip,
            len,
        } => {
            let Some(mut packets) = Packets::open(src, stream)? else {
                return Ok(0);
            };
            for _ in 0..packet {
                if !packets.next_packet(src)? {
                    return Ok(0);
                }
            }
            if packets.skip(src, offset)? < offset {
                return Ok(0);
            }
            let mut decode = Base64Out::new(skip, len, out);
            let mut left = text_len;
            let mut chunk = [0u8; 256];
            while left > 0 && !decode.full() {
                let want = left.min(chunk.len() as u64) as usize;
                let got = packets.read(src, &mut chunk[..want])?;
                if got == 0 {
                    break;
                }
                decode.feed(&chunk[..got]);
                left -= got as u64;
            }
            Ok(decode.written)
        }
    }
}

/// Streaming base64 decoding that drops the first `skip` bytes and keeps
/// at most `len`.
pub(crate) struct Base64Out<'a> {
    acc: u32,
    bits: u32,
    skip: u32,
    len: u64,
    out: &'a mut [u8],
    pub(crate) written: usize,
}

impl<'a> Base64Out<'a> {
    pub(crate) fn new(skip: u32, len: u64, out: &'a mut [u8]) -> Self {
        Self {
            acc: 0,
            bits: 0,
            skip,
            len,
            out,
            written: 0,
        }
    }

    pub(crate) fn full(&self) -> bool {
        self.written == self.out.len() || self.written as u64 == self.len
    }

    pub(crate) fn feed(&mut self, text: &[u8]) {
        for &c in text {
            let Some(v) = base64_value(c) else { continue };
            self.acc = (self.acc << 6) | u32::from(v);
            self.bits += 6;
            if self.bits >= 8 {
                self.bits -= 8;
                let byte = (self.acc >> self.bits) as u8;
                self.acc &= (1 << self.bits) - 1;
                if self.skip > 0 {
                    self.skip -= 1;
                } else if !self.full() {
                    self.out[self.written] = byte;
                    self.written += 1;
                }
            }
        }
    }
}

fn base64_value(c: u8) -> Option<u8> {
    match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// Decodes base64 `text` into `out`, returning the bytes written.
pub(crate) fn base64(text: &[u8], out: &mut [u8]) -> usize {
    let len = out.len() as u64;
    let mut d = Base64Out::new(0, len, out);
    d.feed(text);
    d.written
}

/// The picture header shared by FLAC PICTURE blocks and
/// METADATA_BLOCK_PICTURE: type, MIME, description, size fields, then the
/// data length. Returns (type, mime, header length, data length).
pub(crate) fn picture_header(b: &[u8]) -> Option<(u8, Text<32>, usize, u64)> {
    let be = |at: usize| b.get(at..at + 4).map(crate::be32);
    let kind = be(0)?;
    let mime_len = be(4)? as usize;
    let mime_bytes = b.get(8..8 + mime_len)?;
    let desc_at = 8 + mime_len;
    let desc_len = be(desc_at)? as usize;
    let data_len_at = desc_at.checked_add(4 + desc_len + 16)?;
    let data_len = u64::from(be(data_len_at)?);
    let mut mime = Text::default();
    mime.set(core::str::from_utf8(mime_bytes).unwrap_or(""));
    Some((kind.min(255) as u8, mime, data_len_at + 4, data_len))
}
