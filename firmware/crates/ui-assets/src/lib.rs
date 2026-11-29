//! Fonts and icon masks for `neo-ui`, written by `tools/gen_ui_assets.py`
//! from Barlow SemiBold and the CE image's resources. Coverage is 4 bits
//! per pixel (0 clear, 15 solid), high nibble first, each row padded to a
//! byte. Regenerate with `python3 tools/gen_ui_assets.py`; `--check` fails
//! if these files differ from a fresh render.

#![no_std]

#[rustfmt::skip]
mod generated;

pub use generated::*;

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

/// An antialiased face at one pixel size. Glyphs are sorted by code point.
#[derive(Debug)]
pub struct Font {
    /// Baseline distance from the line top.
    pub ascent: u8,
    pub line_height: u8,
    pub data: &'static [u8],
    pub glyphs: &'static [Glyph],
}

impl Font {
    pub fn glyph(&self, ch: char) -> Option<&'static Glyph> {
        let code = u16::try_from(ch as u32).ok()?;
        let glyphs = self.glyphs;
        glyphs
            .binary_search_by_key(&code, |g| g.code)
            .ok()
            .map(|i| &glyphs[i])
    }

    /// Bytes per row of a glyph box.
    pub fn stride(width: u8) -> usize {
        usize::from(width).div_ceil(2)
    }
}

/// An icon's coverage mask in [`ICON_DATA`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Icon {
    pub width: u8,
    pub height: u8,
    pub offset: u32,
}

impl Icon {
    pub fn data(&self) -> &'static [u8] {
        let len = Font::stride(self.width) * usize::from(self.height);
        &ICON_DATA[self.offset as usize..self.offset as usize + len]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glyphs_sorted_and_inside_their_data() {
        for font in [&SMALL, &BODY, &LARGE] {
            assert!(font.glyphs.windows(2).all(|w| w[0].code < w[1].code));
            for g in font.glyphs {
                let end = usize::from(g.offset) + Font::stride(g.width) * usize::from(g.height);
                assert!(end <= font.data.len());
            }
            assert!(font.glyph('0').is_some() && font.glyph(':').is_some());
        }
        assert_eq!(LARGE.glyph(':').unwrap().code, u16::from(b':'));
        assert!(BODY.glyph('…').is_some() && BODY.glyph('Ł').is_some());
    }

    #[test]
    fn icons_inside_the_data() {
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
            MODE_SHUFFLE,
        ] {
            assert!(icon.data().iter().any(|&b| b != 0));
        }
    }
}
