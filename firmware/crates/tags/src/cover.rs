//! Where the cover picture is, and reading it out.

use crate::ogg::Packets;
use crate::{Source, Text};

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
    /// The same, inside a packet of the Ogg stream with a page at `page`:
    /// the one after `pass` packets that end in that page, `offset` bytes
    /// on from there.
    OggBase64 {
        page: u64,
        pass: u32,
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
    let mut stream = Stream::new(cover.location);
    let mut written = 0;
    while written < out.len() {
        let got = stream.read(src, &mut out[written..])?;
        if got == 0 {
            break;
        }
        written += got;
    }
    Ok(written)
}

/// How a stream's bytes in the file become the picture's.
#[derive(Clone, Copy, Debug)]
enum Coding {
    Plain,
    Unsync { ff: bool },
    Base64 { bits: Base64, dense: bool },
}

/// The picture's bytes in order, a read at a time, without a buffer of its
/// own: [`Stream::read`] turns what it read into the picture's bytes where
/// they lie. A copy of a new one starts it again.
#[derive(Clone, Copy, Debug)]
pub struct Stream {
    raw: Packets,
    /// Bytes to pass over before the text, in an Ogg packet.
    lead: u64,
    /// File bytes left of it.
    todo: u64,
    coding: Coding,
    /// Decoded bytes to drop, then those left of the picture.
    drop: u64,
    len: u64,
}

impl Stream {
    pub fn new(location: Location) -> Self {
        let stream = |raw, lead, todo, coding, drop, len| Stream {
            raw,
            lead,
            todo,
            coding,
            drop,
            len,
        };
        let text = |text_len: u64, skip: u32, len: u64| Coding::Base64 {
            bits: Base64::default(),
            // No line breaks in it: four characters are three bytes.
            dense: text_len <= (u64::from(skip) + len).div_ceil(3) * 4,
        };
        match location {
            Location::Plain { offset, len } => {
                let raw = Packets::plain(offset, len);
                stream(raw, 0, len, Coding::Plain, 0, len)
            }
            Location::Unsync { offset, raw_len } => {
                let raw = Packets::plain(offset, raw_len);
                stream(raw, 0, raw_len, Coding::Unsync { ff: false }, 0, raw_len)
            }
            Location::Base64 {
                offset,
                text_len,
                skip,
                len,
            } => {
                let raw = Packets::plain(offset, text_len);
                let coding = text(text_len, skip, len);
                stream(raw, 0, text_len, coding, u64::from(skip), len)
            }
            Location::OggBase64 {
                page,
                pass,
                offset,
                text_len,
                skip,
                len,
            } => {
                let raw = Packets::at(page, pass);
                let coding = text(text_len, skip, len);
                stream(raw, offset, text_len, coding, u64::from(skip), len)
            }
        }
    }

    /// Reads up to `buf.len()` bytes of the picture; 0 at its end. A call
    /// reads one run of the file, and headers of the pages it comes to.
    pub fn read<S: Source>(&mut self, src: &mut S, buf: &mut [u8]) -> Result<usize, S::Error> {
        while self.len > 0 {
            let jump = self.jump();
            if self.raw.skip(src, jump)? < jump {
                break;
            }
            let want = self.todo.min(buf.len() as u64) as usize;
            let got = self.raw.read_some(src, &mut buf[..want])?;
            if got == 0 {
                break;
            }
            self.todo -= got as u64;
            let made = self.coding.decode(&mut buf[..got]);
            let drop = self.drop.min(made as u64) as usize;
            self.drop -= drop as u64;
            let kept = self.len.min((made - drop) as u64) as usize;
            if kept > 0 {
                if drop > 0 {
                    buf.copy_within(drop..drop + kept, 0);
                }
                self.len -= kept as u64;
                return Ok(kept);
            }
        }
        Ok(0)
    }

    /// Passes over `n` bytes of the picture, at the next read; false when
    /// it has not that many left.
    pub fn skip(&mut self, n: u64) -> bool {
        let n_in = n.min(self.len);
        self.len -= n_in;
        self.drop += n_in;
        n_in == n
    }

    /// The file bytes that only hold bytes to drop, taken off both.
    fn jump(&mut self) -> u64 {
        let lead = core::mem::take(&mut self.lead);
        let (raw, dropped) = match self.coding {
            Coding::Plain => (self.drop, self.drop),
            // Whole groups of four characters leave the place in a group as
            // it was, and one more dropped byte takes the bits held over.
            Coding::Base64 { dense: true, .. } if self.drop > 3 => {
                let groups = (self.drop - 1) / 3;
                (4 * groups, 3 * groups)
            }
            _ => (0, 0),
        };
        self.drop -= dropped;
        self.todo = self.todo.saturating_sub(raw);
        lead + raw
    }
}

impl Coding {
    /// Turns the file's bytes in `b` into the picture's, at its start; how
    /// many. Never more than there were, so none is written before it was
    /// read.
    fn decode(&mut self, b: &mut [u8]) -> usize {
        let mut made = 0;
        match self {
            Coding::Plain => made = b.len(),
            Coding::Unsync { ff } => {
                for i in 0..b.len() {
                    let v = b[i];
                    if !(*ff && v == 0) {
                        b[made] = v;
                        made += 1;
                    }
                    *ff = v == 0xFF;
                }
            }
            Coding::Base64 { bits, .. } => {
                for i in 0..b.len() {
                    if let Some(v) = bits.feed(b[i]) {
                        b[made] = v;
                        made += 1;
                    }
                }
            }
        }
        made
    }
}

/// Base64 a character at a time; what is no digit of it is passed over.
#[derive(Clone, Copy, Debug, Default)]
struct Base64 {
    acc: u32,
    bits: u32,
}

impl Base64 {
    #[inline(always)]
    fn feed(&mut self, c: u8) -> Option<u8> {
        self.acc = self.acc << 6 | u32::from(base64_value(c)?);
        self.bits += 6;
        if self.bits < 8 {
            return None;
        }
        self.bits -= 8;
        Some((self.acc >> self.bits) as u8)
    }
}

#[inline(always)]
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
    let mut bits = Base64::default();
    let bytes = text.iter().filter_map(|&c| bits.feed(c));
    out.iter_mut().zip(bytes).map(|(o, b)| *o = b).count()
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
