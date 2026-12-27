//! Vorbis comments, shared by FLAC and Ogg, and FLAC's metadata blocks.

use crate::cover::{Cover, Location, base64, picture_header};
use crate::text::{collect, utf8};
use crate::{Field, Source, Tags, le32, read_full};

/// A run of bytes read in order: a byte range of the file, or an Ogg
/// packet.
pub(crate) trait Bytes<S: Source> {
    fn read(&mut self, src: &mut S, buf: &mut [u8]) -> Result<usize, S::Error>;
    fn skip(&mut self, src: &mut S, n: u64) -> Result<u64, S::Error>;
    fn place(&self) -> Place;
}

/// Where a run's next byte is: a file offset, or in an Ogg packet the
/// place [`crate::Location::OggBase64`] describes.
#[derive(Clone, Copy)]
pub(crate) struct Place {
    pub page: u64,
    pub pass: u32,
    pub offset: u64,
}

pub(crate) struct Range {
    pub pos: u64,
    pub end: u64,
}

impl<S: Source> Bytes<S> for Range {
    fn read(&mut self, src: &mut S, buf: &mut [u8]) -> Result<usize, S::Error> {
        let n = (self.end - self.pos).min(buf.len() as u64) as usize;
        let got = read_full(src, self.pos, &mut buf[..n])?;
        self.pos += got as u64;
        Ok(got)
    }
    fn skip(&mut self, _: &mut S, n: u64) -> Result<u64, S::Error> {
        let n = n.min(self.end - self.pos);
        self.pos += n;
        Ok(n)
    }
    fn place(&self) -> Place {
        Place {
            page: 0,
            pass: 0,
            offset: self.pos,
        }
    }
}

/// Reads a comment block (vendor string, then `KEY=value` pairs). For a
/// METADATA_BLOCK_PICTURE, `locate` turns (value position, text length,
/// header bytes, picture length) into a location. `LYRICS` and
/// `UNSYNCEDLYRICS` are located when `in_file`: the positions are file
/// offsets.
pub(crate) fn comments<S: Source, B: Bytes<S>>(
    src: &mut S,
    bytes: &mut B,
    scratch: &mut [u8],
    tags: &mut Tags,
    in_file: bool,
    locate: impl Fn(Place, u64, u32, u64) -> Location,
) -> Result<(), S::Error> {
    let mut word = [0u8; 4];
    if bytes.read(src, &mut word)? < 4 {
        return Ok(());
    }
    let vendor = u64::from(le32(&word));
    if bytes.skip(src, vendor)? < vendor || bytes.read(src, &mut word)? < 4 {
        return Ok(());
    }
    for _ in 0..le32(&word).min(1 << 16) {
        if bytes.read(src, &mut word)? < 4 {
            return Ok(());
        }
        let len = u64::from(le32(&word));
        let start = bytes.place();
        let n = bytes.read(src, crate::prefix(scratch, len))?;
        if let Some(eq) = scratch[..n].iter().position(|&b| b == b'=') {
            let (key, value) = (&scratch[..eq], &scratch[eq + 1..n]);
            if key.eq_ignore_ascii_case(b"METADATA_BLOCK_PICTURE") {
                let mut header = [0u8; 384];
                let got = base64(&value[..value.len().min(512)], &mut header);
                if let Some((picture_type, mime, skip, data_len)) = picture_header(&header[..got]) {
                    let value = Place {
                        offset: start.offset + eq as u64 + 1,
                        ..start
                    };
                    let location = locate(value, len - eq as u64 - 1, skip as u32, data_len);
                    tags.offer_cover(Cover {
                        mime,
                        picture_type,
                        location,
                    });
                }
            } else if in_file
                && (key.eq_ignore_ascii_case(b"LYRICS")
                    || key.eq_ignore_ascii_case(b"UNSYNCEDLYRICS"))
            {
                tags.offer_lyrics(crate::Lyrics {
                    offset: start.offset + eq as u64 + 1,
                    len: len - eq as u64 - 1,
                    synced: false,
                    encoding: 3,
                });
            } else if let Some(field) = Field::from_key(key) {
                let mut out = [0u8; 512];
                tags.set(field, collect(utf8(value), &mut out));
            }
        }
        if bytes.skip(src, len - n as u64)? < len - n as u64 {
            return Ok(());
        }
    }
    Ok(())
}

/// FLAC metadata blocks from `at` (just past `fLaC`).
pub fn read_flac<S: Source>(
    src: &mut S,
    mut at: u64,
    scratch: &mut [u8],
    tags: &mut Tags,
) -> Result<(), S::Error> {
    for _ in 0..1024 {
        let mut h = [0u8; 4];
        if read_full(src, at, &mut h)? < 4 {
            return Ok(());
        }
        let len = u64::from(u32::from_be_bytes([0, h[1], h[2], h[3]]));
        let body = at + 4;
        match h[0] & 0x7F {
            4 => {
                let mut range = Range {
                    pos: body,
                    end: (body + len).min(src.size()),
                };
                comments(
                    src,
                    &mut range,
                    scratch,
                    tags,
                    true,
                    |at, text_len, skip, len| Location::Base64 {
                        offset: at.offset,
                        text_len,
                        skip,
                        len,
                    },
                )?;
            }
            6 => {
                let n = read_full(src, body, crate::prefix(scratch, len))?;
                if let Some((picture_type, mime, header, data_len)) = picture_header(&scratch[..n])
                {
                    let len = data_len.min(len.saturating_sub(header as u64));
                    let location = Location::Plain {
                        offset: body + header as u64,
                        len,
                    };
                    tags.offer_cover(Cover {
                        mime,
                        picture_type,
                        location,
                    });
                }
            }
            127 => return Ok(()),
            _ => {}
        }
        if h[0] & 0x80 != 0 {
            return Ok(());
        }
        at = body + len;
    }
    Ok(())
}
