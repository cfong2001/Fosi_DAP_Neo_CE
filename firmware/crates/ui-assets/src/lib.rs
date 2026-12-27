//! Fonts and icon masks for `neo-ui`, written by `tools/gen_ui_assets.py`
//! from Barlow SemiBold and the CE image's resources. Coverage is 4 bits
//! per pixel (0 clear, 15 solid), high nibble first, each row padded to a
//! byte. Regenerate with `python3 tools/gen_ui_assets.py`; `--check` fails
//! if these files differ from a fresh render.
//!
//! The glyphs and masks live in one blob, `data/ui.blob`, not in code:
//! `tools/pack.py` stores it in a reclaimed stock module and the device
//! reads it into RAM at boot, so it costs module 0 no code space. Only the
//! face metrics and the icon boxes are constants here, so layout does not
//! depend on the blob. [`Assets::parse`] reads the blob:
//!
//! ```text
//! 0   magic "NEOUIA01", version (u32 2), length, CRC-32 (zlib, over the
//!     blob with this word zero), 4 bytes zero
//! 24  per face, SMALL, BODY, LARGE, TITLE: ascent u8, line height u8, glyphs u16,
//!     glyph table offset u32, coverage offset u32, coverage length u32
//! 88  icon masks: offset u32, length u32
//! 96  glyph tables (10 bytes a glyph, sorted by code point: code u16,
//!     advance u8, left i8, top i8, width u8, height u8, 0, coverage
//!     offset u16), coverage and icon masks, each 4-aligned
//! ```

#![no_std]

#[rustfmt::skip]
mod generated;

pub use generated::*;

/// The blob, for host tools and tests (the device reads its own copy from
/// the firmware package).
pub static BLOB: &[u8] = include_bytes!("../data/ui.blob");
/// The one the city has: its title face has the letters of most names.
pub static CITY_BLOB: &[u8] = include_bytes!("../data/city.blob");

pub const MAGIC: [u8; 8] = *b"NEOUIA01";
pub const VERSION: u32 = 2;
/// The CRC-32 word's offset.
pub const CRC_AT: usize = 16;
const HEADER: usize = 24;
const FACE: usize = 16;
const GLYPH: usize = 10;
const FACES: usize = 4;

/// A face's line metrics, known without the blob.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Metrics {
    /// Baseline distance from the line top.
    pub ascent: u8,
    pub line_height: u8,
}

/// One glyph's coverage box, placed relative to the pen and the line top.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Glyph {
    /// A BMP code point.
    pub code: u16,
    pub advance: u8,
    /// Box left edge from the pen position.
    pub left: i8,
    /// Box top edge from the line top.
    pub top: i8,
    pub width: u8,
    pub height: u8,
    /// Start of the box's rows in [`Font::data`].
    pub offset: u16,
}

/// An antialiased face at one pixel size, over the blob.
#[derive(Clone, Copy, Debug)]
pub struct Font<'a> {
    pub ascent: u8,
    pub line_height: u8,
    /// Glyph records, sorted by code point.
    table: &'a [u8],
    pub data: &'a [u8],
}

impl<'a> Font<'a> {
    fn record(&self, i: usize) -> Glyph {
        let r = &self.table[i * GLYPH..][..GLYPH];
        Glyph {
            code: u16::from_le_bytes([r[0], r[1]]),
            advance: r[2],
            left: r[3] as i8,
            top: r[4] as i8,
            width: r[5],
            height: r[6],
            offset: u16::from_le_bytes([r[8], r[9]]),
        }
    }

    pub fn glyphs(&self) -> usize {
        self.table.len() / GLYPH
    }

    pub fn glyph(&self, ch: char) -> Option<Glyph> {
        let code = u16::try_from(ch as u32).ok()?;
        let (mut lo, mut hi) = (0, self.glyphs());
        while lo < hi {
            let mid = (lo + hi) / 2;
            // The code only: the whole record once it is found.
            let at = mid * GLYPH;
            let code_at = u16::from_le_bytes([self.table[at], self.table[at + 1]]);
            match code_at.cmp(&code) {
                core::cmp::Ordering::Equal => return Some(self.record(mid)),
                core::cmp::Ordering::Less => lo = mid + 1,
                core::cmp::Ordering::Greater => hi = mid,
            }
        }
        None
    }

    /// A glyph's coverage rows.
    pub fn coverage(&self, g: &Glyph) -> &'a [u8] {
        let len = Font::stride(g.width) * usize::from(g.height);
        &self.data[usize::from(g.offset)..usize::from(g.offset) + len]
    }

    /// Bytes per row of a glyph box.
    pub fn stride(width: u8) -> usize {
        usize::from(width).div_ceil(2)
    }
}

/// An icon's coverage mask in the blob's icon data.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Icon {
    pub width: u8,
    pub height: u8,
    pub offset: u32,
}

impl Icon {
    pub fn len(&self) -> usize {
        Font::stride(self.width) * usize::from(self.height)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Why a blob was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bad {
    Magic,
    Version,
    Length,
    /// A table or a glyph points outside the blob.
    Layout,
}

/// The four faces and the icon masks, borrowed from a blob.
#[derive(Clone, Copy, Debug)]
pub struct Assets<'a> {
    /// SMALL, BODY, LARGE, TITLE.
    pub faces: [Font<'a>; FACES],
    icons: &'a [u8],
}

fn word(b: &[u8], at: usize) -> usize {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]) as usize
}

impl<'a> Assets<'a> {
    /// Checks the header and that every table, glyph and icon lies inside
    /// `blob`. The CRC is the caller's (the device checks it with the one
    /// it already links).
    pub fn parse(blob: &'a [u8]) -> Result<Self, Bad> {
        let fixed = HEADER + FACE * FACES + 8;
        if blob.len() < fixed {
            return Err(Bad::Length);
        }
        if blob[..8] != MAGIC {
            return Err(Bad::Magic);
        }
        if word(blob, 8) != VERSION as usize {
            return Err(Bad::Version);
        }
        if word(blob, 12) != blob.len() {
            return Err(Bad::Length);
        }
        let span = |at: usize, len: usize| {
            at.checked_add(len)
                .and_then(|end| blob.get(at..end))
                .ok_or(Bad::Layout)
        };
        let mut faces = [Font {
            ascent: 0,
            line_height: 0,
            table: &[],
            data: &[],
        }; FACES];
        for (i, face) in faces.iter_mut().enumerate() {
            let h = HEADER + FACE * i;
            let count = usize::from(u16::from_le_bytes([blob[h + 2], blob[h + 3]]));
            *face = Font {
                ascent: blob[h],
                line_height: blob[h + 1],
                table: span(word(blob, h + 4), count * GLYPH)?,
                data: span(word(blob, h + 8), word(blob, h + 12))?,
            };
            for g in 0..count {
                let g = face.record(g);
                let end = usize::from(g.offset) + Font::stride(g.width) * usize::from(g.height);
                if end > face.data.len() {
                    return Err(Bad::Layout);
                }
            }
        }
        let at = HEADER + FACE * FACES;
        let icons = span(word(blob, at), word(blob, at + 4))?;
        Ok(Self { faces, icons })
    }

    /// The mask of `icon`, or `None` if this blob does not hold it.
    pub fn icon(&self, icon: Icon) -> Option<&'a [u8]> {
        self.icons
            .get(icon.offset as usize..icon.offset as usize + icon.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn crc32(data: &[u8]) -> u32 {
        let mut crc = !0u32;
        for &b in data {
            crc ^= u32::from(b);
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }

    fn copy(buf: &mut [u8; 48_000]) -> &mut [u8] {
        let out = &mut buf[..BLOB.len()];
        out.copy_from_slice(BLOB);
        out
    }

    #[test]
    fn blob_checks_out_and_matches_the_metrics() {
        let mut buf = [0u8; 48_000];
        let zeroed = copy(&mut buf);
        zeroed[CRC_AT..CRC_AT + 4].fill(0);
        assert_eq!(crc32(zeroed), word(BLOB, CRC_AT) as u32);
        let a = Assets::parse(BLOB).unwrap();
        for (font, m) in a.faces.iter().zip([SMALL, BODY, LARGE, TITLE]) {
            assert_eq!((font.ascent, font.line_height), (m.ascent, m.line_height));
            assert!(font.record(0).code < font.record(1).code);
        }
        // The title face holds letters only.
        for font in &a.faces[..3] {
            assert!(font.glyph('0').is_some() && font.glyph(':').is_some());
        }
        assert_eq!(a.faces[2].glyph(':').unwrap().code, u16::from(b':'));
        assert!(a.faces[1].glyph('…').is_some() && a.faces[1].glyph('Ł').is_some());
        assert!(a.faces[1].glyph('東').is_none());
        assert!(a.faces[3].glyph('Q').is_some() && a.faces[3].glyph('X').is_none());
        let city = Assets::parse(CITY_BLOB).unwrap();
        let title = &city.faces[3];
        assert_eq!((title.ascent, title.line_height), (22, 27));
        assert!(title.glyph('X').is_some() && title.glyph('7').is_some());
        assert_eq!(CITY_BLOB.len(), CITY_BLOB_LEN);
    }

    #[test]
    fn icons_inside_the_data() {
        let a = Assets::parse(BLOB).unwrap();
        for icon in [
            CHEV_LEFT,
            PREV,
            PLAY,
            PAUSE,
            NEXT,
            CHEV_RIGHT,
            HOLD,
            BLUETOOTH,
            CHEVRON,
            SHUFFLE,
            TILE_NOW,
            TILE_MUSIC,
            TILE_LISTS,
            TILE_QUEUE,
            TILE_EQ,
            TILE_SETTINGS,
            TILE_HEART,
            TILE_RECENT,
            TILE_MOST,
            BACK,
            SHADOW_CORNER,
            SHADOW_EDGE,
        ] {
            assert!(a.icon(icon).unwrap().iter().any(|&b| b != 0));
        }
    }

    #[test]
    fn damaged_blobs_are_refused() {
        let mut buf = [0u8; 48_000];
        let blob = copy(&mut buf);
        blob[0] ^= 1;
        assert_eq!(Assets::parse(blob).unwrap_err(), Bad::Magic);
        blob[0] ^= 1;
        assert_eq!(
            Assets::parse(&blob[..BLOB.len() - 4]).unwrap_err(),
            Bad::Length
        );
        // The first glyph table's offset points past the end.
        blob[28..32].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(Assets::parse(blob).unwrap_err(), Bad::Layout);
    }
}
