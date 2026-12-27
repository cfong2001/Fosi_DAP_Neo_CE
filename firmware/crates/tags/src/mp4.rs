//! MP4 and M4A: `moov/udta/meta/ilst` items.

use crate::cover::{Cover, Location};
use crate::text::{collect, utf8, utf16};
use crate::{Field, Source, Tags, Text, be32, genres, read_full};

/// Atoms inside `start..end`: (type, body start, body end).
fn find<S: Source>(
    src: &mut S,
    start: u64,
    end: u64,
    want: &[u8; 4],
) -> Result<Option<(u64, u64)>, S::Error> {
    let mut found = None;
    each(src, start, end, |kind, body, end| {
        if found.is_none() && &kind == want {
            found = Some((body, end));
        }
    })?;
    Ok(found)
}

fn each<S: Source>(
    src: &mut S,
    mut at: u64,
    end: u64,
    mut f: impl FnMut([u8; 4], u64, u64),
) -> Result<(), S::Error> {
    for _ in 0..4096 {
        if at + 8 > end {
            break;
        }
        let mut h = [0u8; 16];
        if read_full(src, at, &mut h)? < 8 {
            break;
        }
        let (size, header) = match be32(&h) {
            0 => (end - at, 8),
            1 => (
                u64::from(be32(&h[8..12])) << 32 | u64::from(be32(&h[12..16])),
                16,
            ),
            n => (u64::from(n), 8),
        };
        if size < header || at + size > end {
            break;
        }
        f([h[4], h[5], h[6], h[7]], at + header, at + size);
        at += size;
    }
    Ok(())
}

pub fn read<S: Source>(src: &mut S, scratch: &mut [u8], tags: &mut Tags) -> Result<(), S::Error> {
    let len = src.size();
    let Some((moov, moov_end)) = find(src, 0, len, b"moov")? else {
        return Ok(());
    };
    let Some((udta, udta_end)) = find(src, moov, moov_end, b"udta")? else {
        return Ok(());
    };
    let Some((meta, meta_end)) = find(src, udta, udta_end, b"meta")? else {
        return Ok(());
    };
    // `meta` is a full box (4 bytes of version and flags) in iTunes files,
    // a plain one in some QuickTime files.
    let mut probe = [0u8; 8];
    read_full(src, meta, &mut probe)?;
    let body = if &probe[4..8] == b"hdlr" {
        meta
    } else {
        meta + 4
    };
    let Some((ilst, ilst_end)) = find(src, body, meta_end, b"ilst")? else {
        return Ok(());
    };
    let mut items = [([0u8; 4], 0u64, 0u64); 64];
    let mut count = 0;
    each(src, ilst, ilst_end, |kind, body, end| {
        if count < items.len() {
            items[count] = (kind, body, end);
            count += 1;
        }
    })?;
    for &(kind, body, end) in &items[..count] {
        item(src, kind, body, end, scratch, tags)?;
    }
    Ok(())
}

fn item<S: Source>(
    src: &mut S,
    kind: [u8; 4],
    body: u64,
    end: u64,
    scratch: &mut [u8],
    tags: &mut Tags,
) -> Result<(), S::Error> {
    let field = match &kind {
        b"\xA9nam" => Some(Field::Title),
        b"\xA9ART" => Some(Field::Artist),
        b"\xA9alb" => Some(Field::Album),
        b"aART" => Some(Field::AlbumArtist),
        b"\xA9gen" => Some(Field::Genre),
        _ => None,
    };
    if kind == *b"----" {
        let Some((name, name_end)) = find(src, body, end, b"name")? else {
            return Ok(());
        };
        let mut key = [0u8; 64];
        let n = read_full(
            src,
            name + 4,
            &mut key[..((name_end - name).saturating_sub(4) as usize).min(64)],
        )?;
        let Some(field) = Field::from_key(&key[..n]) else {
            return Ok(());
        };
        if let Some((data, data_end)) = find(src, body, end, b"data")? {
            text_value(src, field, data, data_end, scratch, tags)?;
        }
        return Ok(());
    }
    let Some((data, data_end)) = find(src, body, end, b"data")? else {
        return Ok(());
    };
    if let Some(field) = field {
        return text_value(src, field, data, data_end, scratch, tags);
    }
    let mut head = [0u8; 16];
    let n = read_full(src, data, &mut head)?;
    let payload = &head[8.min(n)..n];
    match &kind {
        b"trkn" | b"disk" if payload.len() >= 6 => {
            let number = u16::from_be_bytes([payload[2], payload[3]]);
            let total = u16::from_be_bytes([payload[4], payload[5]]);
            let (a, b) = if kind == *b"trkn" {
                (&mut tags.track, &mut tags.track_total)
            } else {
                (&mut tags.disc, &mut tags.disc_total)
            };
            if a.is_none() && number != 0 {
                *a = Some(u32::from(number));
                if b.is_none() && total != 0 {
                    *b = Some(u32::from(total));
                }
            }
        }
        b"gnre" if payload.len() >= 2 => {
            let index = usize::from(u16::from_be_bytes([payload[0], payload[1]]));
            if index > 0 && index <= genres::GENRES.len() {
                tags.set(Field::Genre, genres::name(index - 1));
            }
        }
        b"\xA9lyr" if n >= 8 => {
            // Type 2 is UTF-16 big-endian, ID3's encoding 2.
            let wide = be32(&head[..4]) & 0x00FF_FFFF == 2;
            tags.offer_lyrics(crate::Lyrics {
                offset: data + 8,
                len: data_end.saturating_sub(data + 8),
                synced: false,
                encoding: if wide { 2 } else { 3 },
            });
        }
        b"covr" if n >= 8 => {
            let mut mime = Text::default();
            mime.set(match be32(&head[..4]) & 0x00FF_FFFF {
                13 => "image/jpeg",
                14 => "image/png",
                27 => "image/bmp",
                _ => "",
            });
            let location = Location::Plain {
                offset: data + 8,
                len: data_end.saturating_sub(data + 8),
            };
            tags.offer_cover(Cover {
                mime,
                picture_type: 3,
                location,
            });
        }
        _ => {}
    }
    Ok(())
}

/// A `data` atom's text: type 1 UTF-8, type 2 UTF-16 big-endian.
fn text_value<S: Source>(
    src: &mut S,
    field: Field,
    data: u64,
    end: u64,
    scratch: &mut [u8],
    tags: &mut Tags,
) -> Result<(), S::Error> {
    let mut kind = [0u8; 4];
    if read_full(src, data, &mut kind)? < 4 {
        return Ok(());
    }
    let len = (end.saturating_sub(data + 8) as usize).min(scratch.len());
    let n = read_full(src, data + 8, &mut scratch[..len])?;
    let mut out = [0u8; 512];
    let value = if be32(&kind) & 0x00FF_FFFF == 2 {
        collect(utf16(&scratch[..n], true), &mut out)
    } else {
        collect(utf8(&scratch[..n]), &mut out)
    };
    tags.set(field, value);
    Ok(())
}
