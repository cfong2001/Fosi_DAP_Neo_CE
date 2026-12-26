//! ID3v2.2, 2.3 and 2.4.
//!
//! v2.2 and v2.3 unsynchronise the whole tag and count frame sizes after
//! decoding; v2.4 counts raw bytes and unsynchronises frame by frame. The
//! reader drops the 0x00 after each 0xFF when either applies.

use crate::cover::{Cover, Location};
use crate::text::{collect, latin1, utf8, utf16, utf16_bom};
use crate::{Field, Source, Tags, Text, genres, read_full};

/// The bytes an ID3v2 tag at `at` takes, header and footer included; 0
/// when there is none.
pub fn span<S: Source>(src: &mut S, at: u64) -> Result<u64, S::Error> {
    let mut h = [0u8; 10];
    if read_full(src, at, &mut h)? < 10 {
        return Ok(0);
    }
    Ok(match header(&h) {
        Some((major, flags, size)) => {
            10 + size
                + if major == 4 && flags & 0x10 != 0 {
                    10
                } else {
                    0
                }
        }
        None => 0,
    })
}

fn header(h: &[u8; 10]) -> Option<(u8, u8, u64)> {
    if &h[..3] != b"ID3"
        || !(2..=4).contains(&h[3])
        || h[4] == 0xFF
        || h[6..10].iter().any(|&b| b & 0x80 != 0)
    {
        return None;
    }
    Some((h[3], h[5], syncsafe(&h[6..10])))
}

fn syncsafe(b: &[u8]) -> u64 {
    b.iter().fold(0, |v, &x| (v << 7) | u64::from(x & 0x7F))
}

/// Bytes of the tag in order, unsynchronisation undone when `decode` is on.
struct Reader<'a, S: Source> {
    src: &'a mut S,
    pos: u64,
    end: u64,
    decode: bool,
    prev_ff: bool,
    chunk: [u8; 128],
    chunk_start: u64,
    chunk_len: usize,
}

impl<S: Source> Reader<'_, S> {
    fn next(&mut self) -> Result<Option<u8>, S::Error> {
        loop {
            if self.pos >= self.end {
                return Ok(None);
            }
            if self.pos < self.chunk_start || self.pos >= self.chunk_start + self.chunk_len as u64 {
                let want = (self.end - self.pos).min(self.chunk.len() as u64) as usize;
                self.chunk_len = read_full(self.src, self.pos, &mut self.chunk[..want])?;
                self.chunk_start = self.pos;
                if self.chunk_len == 0 {
                    self.end = self.pos;
                    return Ok(None);
                }
            }
            let b = self.chunk[(self.pos - self.chunk_start) as usize];
            self.pos += 1;
            if self.decode && self.prev_ff && b == 0 {
                self.prev_ff = false;
                continue;
            }
            self.prev_ff = b == 0xFF;
            return Ok(Some(b));
        }
    }

    /// One byte of a frame with `left` bytes to go (v2.2 and v2.3 count
    /// decoded bytes; v2.4 frames end at `self.end`).
    fn take(&mut self, left: &mut Option<u64>) -> Result<Option<u8>, S::Error> {
        if let Some(l) = left {
            if *l == 0 {
                return Ok(None);
            }
            *l -= 1;
        }
        self.next()
    }

    fn fill(&mut self, left: &mut Option<u64>, out: &mut [u8]) -> Result<usize, S::Error> {
        let mut n = 0;
        while n < out.len() {
            match self.take(left)? {
                Some(b) => out[n] = b,
                None => break,
            }
            n += 1;
        }
        Ok(n)
    }

    fn skip(&mut self, left: &mut Option<u64>) -> Result<(), S::Error> {
        match left {
            Some(l) if !self.decode => {
                self.pos = (self.pos + *l).min(self.end);
                *l = 0;
            }
            Some(_) => while self.take(left)?.is_some() {},
            None => self.pos = self.end,
        }
        Ok(())
    }
}

/// Reads the tag at `at` into `tags`, returning its span.
pub fn read<S: Source>(
    src: &mut S,
    at: u64,
    scratch: &mut [u8],
    tags: &mut Tags,
) -> Result<u64, S::Error> {
    let mut h = [0u8; 10];
    if read_full(src, at, &mut h)? < 10 {
        return Ok(0);
    }
    let Some((major, flags, size)) = header(&h) else {
        return Ok(0);
    };
    let span = span(src, at)?;
    let tag_unsync = flags & 0x80 != 0;
    let tag_end = at + 10 + size;
    let mut r = Reader {
        src,
        pos: at + 10,
        end: tag_end,
        decode: tag_unsync && major < 4,
        prev_ff: false,
        chunk: [0; 128],
        chunk_start: 0,
        chunk_len: 0,
    };
    if flags & 0x40 != 0 {
        if major == 2 {
            return Ok(span); // v2.2's flag means a compressed tag.
        }
        let mut b = [0u8; 4];
        let mut unbounded = None;
        if r.fill(&mut unbounded, &mut b)? < 4 {
            return Ok(span);
        }
        let ext = if major == 3 {
            u64::from(crate::be32(&b))
        } else {
            syncsafe(&b).saturating_sub(4)
        };
        let mut left = Some(ext);
        r.skip(&mut left)?;
    }
    let id_len = if major == 2 { 3 } else { 4 };
    loop {
        let mut head = [0u8; 10];
        let head_len = if major == 2 { 6 } else { 10 };
        let mut unbounded = None;
        if r.fill(&mut unbounded, &mut head[..head_len])? < head_len {
            break;
        }
        let id = &head[..id_len];
        if !id
            .iter()
            .all(|&c| c.is_ascii_uppercase() || c.is_ascii_digit())
        {
            break; // padding, or the tag is damaged
        }
        let size = match major {
            2 => u64::from(u32::from_be_bytes([0, head[3], head[4], head[5]])),
            3 => u64::from(crate::be32(&head[4..8])),
            _ => syncsafe(&head[4..8]),
        };
        let frame_flags = if major == 2 {
            0
        } else {
            u16::from_be_bytes([head[8], head[9]])
        };
        let mut left;
        if major == 4 {
            let frame_end = r.pos.saturating_add(size).min(tag_end);
            r.end = frame_end;
            r.decode = tag_unsync || frame_flags & 0x0002 != 0;
            r.prev_ff = false;
            left = None;
        } else {
            left = Some(size);
        }
        let (skip_frame, extra) = match major {
            3 => (
                frame_flags & 0x00C0 != 0,
                if frame_flags & 0x0020 != 0 { 1 } else { 0 },
            ),
            4 => (
                frame_flags & 0x000C != 0,
                (frame_flags & 0x0040 != 0) as usize + 4 * (frame_flags & 0x0001 != 0) as usize,
            ),
            _ => (false, 0),
        };
        if !skip_frame {
            let mut ignore = [0u8; 5];
            r.fill(&mut left, &mut ignore[..extra])?;
            frame(&mut r, major, id, &mut left, scratch, tags)?;
        }
        r.skip(&mut left)?;
        if major == 4 {
            r.end = tag_end;
            r.decode = false;
        }
    }
    Ok(span)
}

fn text_field(id: &[u8]) -> Option<Field> {
    Some(match id {
        b"TIT2" | b"TT2" => Field::Title,
        b"TPE1" | b"TP1" => Field::Artist,
        b"TALB" | b"TAL" => Field::Album,
        b"TPE2" | b"TP2" => Field::AlbumArtist,
        b"TCON" | b"TCO" => Field::Genre,
        b"TRCK" | b"TRK" => Field::Track,
        b"TPOS" | b"TPA" => Field::Disc,
        _ => return None,
    })
}

/// Text in ID3's encoding `enc`, up to its terminator.
fn decode(enc: u8, b: &[u8], out: &mut [u8]) -> usize {
    let s = match enc {
        0 => collect(latin1(b), out),
        1 => collect(utf16_bom(b), out),
        2 => collect(utf16(b, true), out),
        _ => collect(utf8(b), out),
    };
    s.len()
}

/// Where the text in encoding `enc` that starts `b` ends, and where the
/// next field starts.
fn terminator(enc: u8, b: &[u8]) -> (usize, usize) {
    if enc == 1 || enc == 2 {
        let at = b.chunks_exact(2).position(|p| p == [0, 0]).map(|i| i * 2);
        at.map_or((b.len(), b.len()), |at| (at, at + 2))
    } else {
        b.iter()
            .position(|&c| c == 0)
            .map_or((b.len(), b.len()), |at| (at, at + 1))
    }
}

fn frame<S: Source>(
    r: &mut Reader<'_, S>,
    major: u8,
    id: &[u8],
    left: &mut Option<u64>,
    scratch: &mut [u8],
    tags: &mut Tags,
) -> Result<(), S::Error> {
    if id == b"APIC" || id == b"PIC" {
        return picture(r, major, left, tags);
    }
    if matches!(id, b"USLT" | b"ULT" | b"SYLT" | b"SLT") {
        return lyrics(r, id[0] == b'S', left, tags);
    }
    let field = text_field(id);
    let user = id == b"TXXX" || id == b"TXX";
    if field.is_none() && !user {
        return Ok(());
    }
    let n = r.fill(left, scratch)?;
    let Some((&enc, body)) = scratch[..n].split_first() else {
        return Ok(());
    };
    let mut out = [0u8; 512];
    if user {
        let (desc_end, value_at) = terminator(enc, body);
        let len = decode(enc, &body[..desc_end], &mut out);
        let Some(field) = Field::from_key(&out[..len]).filter(|f| {
            matches!(
                f,
                Field::TrackGain | Field::TrackPeak | Field::AlbumGain | Field::AlbumPeak
            )
        }) else {
            return Ok(());
        };
        let len = decode(enc, &body[value_at..], &mut out);
        tags.set(field, core::str::from_utf8(&out[..len]).unwrap_or(""));
        return Ok(());
    }
    let len = decode(enc, body, &mut out);
    let value = core::str::from_utf8(&out[..len]).unwrap_or("");
    match field {
        Some(Field::Genre) => tags.set(Field::Genre, genre(value).as_str()),
        Some(field) => tags.set(field, value),
        None => {}
    }
    Ok(())
}

/// The first genre the way mutagen's TCON.genres reads it: `17`, `(17)`,
/// `(17)Rock` and `Rock` (with `((` escaping a parenthesis).
fn genre(value: &str) -> Text<128> {
    let mut out = Text::default();
    let by_id = |id: &str| match id {
        "CR" => "Cover",
        "RX" => "Remix",
        _ if !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) => {
            id.parse::<usize>().map_or("Unknown", genres::name)
        }
        _ => "Unknown",
    };
    if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit())
        || value == "CR"
        || value == "RX"
    {
        out.set(by_id(value));
    } else if let Some(rest) = value.strip_prefix('(')
        && let Some(close) = rest.find(')')
        && (rest[..close].bytes().all(|b| b.is_ascii_digit()) && close > 0
            || matches!(&rest[..close], "CR" | "RX"))
    {
        out.set(by_id(&rest[..close]));
    } else {
        out.set(
            value
                .strip_prefix('(')
                .filter(|v| v.starts_with('('))
                .unwrap_or(value),
        );
    }
    out
}

/// USLT and SYLT (ULT and SLT in v2.2): where the frame's lyrics are.
/// USLT's text starts after its encoding, language and descriptor; a
/// SYLT body is located whole. Unsynchronised frames are left out.
fn lyrics<S: Source>(
    r: &mut Reader<'_, S>,
    synced: bool,
    left: &mut Option<u64>,
    tags: &mut Tags,
) -> Result<(), S::Error> {
    if r.decode {
        return Ok(());
    }
    let mut encoding = 0;
    if !synced {
        let mut head = [0u8; 4];
        if r.fill(left, &mut head)? < 4 {
            return Ok(());
        }
        encoding = head[0];
        skip_text(r, encoding, left)?;
    }
    let offset = r.pos;
    let len = match *left {
        Some(l) => l,
        None => r.end - r.pos,
    };
    tags.offer_lyrics(crate::Lyrics {
        offset,
        len,
        synced,
        encoding,
    });
    Ok(())
}

/// Skips text in encoding `enc` up to its terminator: a NUL, two aligned
/// NULs in UTF-16.
fn skip_text<S: Source>(
    r: &mut Reader<'_, S>,
    enc: u8,
    left: &mut Option<u64>,
) -> Result<(), S::Error> {
    let wide = enc == 1 || enc == 2;
    loop {
        let Some(a) = r.take(left)? else {
            return Ok(());
        };
        if !wide {
            if a == 0 {
                return Ok(());
            }
            continue;
        }
        let Some(b) = r.take(left)? else {
            return Ok(());
        };
        if a == 0 && b == 0 {
            return Ok(());
        }
    }
}

/// APIC (v2.3, v2.4) or PIC (v2.2): encoding, MIME type or 3-letter
/// format, picture type, description, then the picture.
fn picture<S: Source>(
    r: &mut Reader<'_, S>,
    major: u8,
    left: &mut Option<u64>,
    tags: &mut Tags,
) -> Result<(), S::Error> {
    let Some(enc) = r.take(left)? else {
        return Ok(());
    };
    let mut mime_buf = [0u8; 32];
    let mut mime_len = 0;
    if major == 2 {
        mime_len = r.fill(left, &mut mime_buf[..3])?;
    } else {
        while let Some(b) = r.take(left)? {
            if b == 0 {
                break;
            }
            if mime_len < mime_buf.len() {
                mime_buf[mime_len] = b;
                mime_len += 1;
            }
        }
    }
    let Some(picture_type) = r.take(left)? else {
        return Ok(());
    };
    skip_text(r, enc, left)?;
    let start = r.pos;
    let decoded = match *left {
        Some(l) => l,
        None => r.end - r.pos,
    };
    r.skip(left)?;
    let location = if r.decode {
        Location::Unsync {
            offset: start,
            raw_len: r.pos - start,
        }
    } else {
        Location::Plain {
            offset: start,
            len: decoded,
        }
    };
    let mut mime = Text::default();
    let format = &mime_buf[..mime_len];
    mime.set(match format {
        _ if major != 2 => core::str::from_utf8(format).unwrap_or(""),
        b"JPG" | b"jpg" => "image/jpeg",
        b"PNG" | b"png" => "image/png",
        _ => core::str::from_utf8(format).unwrap_or(""),
    });
    tags.offer_cover(Cover {
        mime,
        picture_type,
        location,
    });
    Ok(())
}
