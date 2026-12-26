//! APEv2 (and v1) at the end of a file, before any ID3v1.

use crate::cover::{Cover, Location};
use crate::text::{collect, utf8};
use crate::{Field, Source, Tags, Text, le32, read_full};

pub fn read<S: Source>(
    src: &mut S,
    before_end: u64,
    scratch: &mut [u8],
    tags: &mut Tags,
) -> Result<(), S::Error> {
    let len = src.size();
    let Some(footer_at) = len.checked_sub(before_end + 32) else {
        return Ok(());
    };
    let mut f = [0u8; 32];
    if read_full(src, footer_at, &mut f)? < 32 || &f[..8] != b"APETAGEX" {
        return Ok(());
    }
    let size = u64::from(le32(&f[12..16]));
    let count = le32(&f[16..20]);
    let Some(mut at) = (footer_at + 32).checked_sub(size).filter(|_| size >= 32) else {
        return Ok(());
    };
    for _ in 0..count.min(4096) {
        let mut head = [0u8; 8 + 256];
        let n = read_full(src, at, &mut head)?;
        if n < 10 || at >= footer_at {
            break;
        }
        let value_len = u64::from(le32(&head[..4]));
        let flags = le32(&head[4..8]);
        let Some(key_len) = head[8..n].iter().position(|&b| b == 0) else {
            break;
        };
        let key = &head[8..8 + key_len];
        let value_at = at + 8 + key_len as u64 + 1;
        let Some(next) = value_at
            .checked_add(value_len)
            .filter(|&end| end <= footer_at)
        else {
            break;
        };
        match (flags >> 1) & 3 {
            0 => {
                if let Some(field) = Field::from_key(key) {
                    let n = read_full(src, value_at, crate::prefix(scratch, value_len))?;
                    let mut out = [0u8; 512];
                    let value = collect(utf8(&scratch[..n]), &mut out);
                    tags.set(field, value);
                }
            }
            1 if key.len() > 10 && key[..10].eq_ignore_ascii_case(b"Cover Art ") => {
                // A file name, a NUL, then the picture.
                let n = read_full(src, value_at, crate::prefix(scratch, value_len))?;
                if let Some(nul) = scratch[..n].iter().position(|&b| b == 0) {
                    let data = &scratch[nul + 1..n];
                    let mut mime = Text::default();
                    mime.set(sniff_mime(data));
                    let picture_type = if key[10..].eq_ignore_ascii_case(b"(Front)") {
                        3
                    } else {
                        0
                    };
                    let offset = value_at + nul as u64 + 1;
                    tags.offer_cover(Cover {
                        mime,
                        picture_type,
                        location: Location::Plain {
                            offset,
                            len: next - offset,
                        },
                    });
                }
            }
            _ => {}
        }
        at = next;
    }
    Ok(())
}

pub(crate) fn sniff_mime(data: &[u8]) -> &'static str {
    match data {
        [0xFF, 0xD8, ..] => "image/jpeg",
        [0x89, b'P', b'N', b'G', ..] => "image/png",
        _ => "",
    }
}
