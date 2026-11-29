//! Text: the antialiased Barlow faces, a fallback chain for other scripts,
//! measuring, ellipsis and drawing.
//!
//! A character is looked up in the face first, then in the fallback
//! [`GlyphSource`] (if the device has one), then drawn as a hollow box.
//! A source hands glyphs out by value, so one backed by flash reads (the
//! stock 1-bit Font B, or CJK data added later) fits the same slot as one
//! in RAM. [`StockFont`] reads stock's Font B table, which covers the BMP:
//! Cyrillic, Greek, CJK, kana and Hangul included.

use neo_ui_assets::{BODY, Font, LARGE, SMALL};

use crate::gfx::{Canvas, Framebuffer, Rect};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Face {
    /// Barlow SemiBold 12 px: secondary lines, labels, badges.
    Small,
    /// Barlow SemiBold 16 px: lists, titles.
    Body,
    /// Barlow SemiBold 34 px, digits and time punctuation only.
    Large,
}

impl Face {
    pub fn font(self) -> &'static Font {
        match self {
            Face::Small => &SMALL,
            Face::Body => &BODY,
            Face::Large => &LARGE,
        }
    }

    pub fn line_height(self) -> i16 {
        i16::from(self.font().line_height)
    }
}

/// Glyph pixels: 4-bit coverage rows, or a 1-bit 16 x 16 cell.
#[derive(Clone, Copy, Debug)]
pub enum Bitmap<'a> {
    Alpha4(&'a [u8]),
    Mono16([u16; 16]),
}

#[derive(Clone, Copy, Debug)]
pub struct GlyphImage<'a> {
    pub advance: u8,
    pub left: i8,
    /// Box top from the source's own line top.
    pub top: i8,
    pub width: u8,
    pub height: u8,
    pub bitmap: Bitmap<'a>,
}

/// Glyphs for the characters the Barlow faces lack.
pub trait GlyphSource {
    fn glyph(&self, ch: char) -> Option<GlyphImage<'_>>;
    /// Baseline row from the source's line top.
    fn baseline(&self) -> i8;
}

/// Stock's Font B: one 33-byte record per BMP code point, 16 rows of 16
/// bits (big-endian, bit 15 leftmost) then a tail byte that holds 0x80 +
/// the advance (`patches/antialias/generate_font.py`). The table starts at
/// 0x371726 in DP3_V137.img.
pub struct StockFont<'a> {
    pub table: &'a [u8],
}

impl StockFont<'_> {
    pub const RECORD: usize = 33;
    /// Font B's file offset in DP3_V137.img.
    pub const STOCK_OFFSET: usize = 0x37_1726;
    pub const LEN: usize = 0x1_0000 * Self::RECORD;
}

impl GlyphSource for StockFont<'_> {
    fn glyph(&self, ch: char) -> Option<GlyphImage<'_>> {
        let code = ch as usize;
        let record = self
            .table
            .get(code * Self::RECORD..(code + 1) * Self::RECORD)?;
        let mut rows = [0u16; 16];
        for (r, row) in rows.iter_mut().enumerate() {
            *row = u16::from_be_bytes([record[2 * r], record[2 * r + 1]]);
        }
        let tail = record[32];
        if rows.iter().all(|&r| r == 0) || tail <= 0x80 {
            return None;
        }
        Some(GlyphImage {
            advance: tail - 0x80,
            left: 0,
            top: 0,
            width: 16,
            height: 16,
            bitmap: Bitmap::Mono16(rows),
        })
    }

    fn baseline(&self) -> i8 {
        13
    }
}

/// The face plus the optional fallback, for one draw.
#[derive(Clone, Copy)]
pub struct Fonts<'a> {
    pub fallback: Option<&'a dyn GlyphSource>,
}

enum Found<'a> {
    Glyph(GlyphImage<'a>, i16),
    Missing,
}

impl<'a> Fonts<'a> {
    pub const NONE: Fonts<'static> = Fonts { fallback: None };

    fn find(&self, face: Face, ch: char) -> Found<'a> {
        let font = face.font();
        if let Some(g) = font.glyph(ch) {
            let offset = usize::from(g.offset);
            let len = Font::stride(g.width) * usize::from(g.height);
            return Found::Glyph(
                GlyphImage {
                    advance: g.advance,
                    left: g.left,
                    top: g.top,
                    width: g.width,
                    height: g.height,
                    bitmap: Bitmap::Alpha4(&font.data[offset..offset + len]),
                },
                0,
            );
        }
        if let Some(source) = self.fallback
            && let Some(g) = source.glyph(ch)
        {
            // Sit the fallback's baseline on the face's, but keep the cell
            // inside the line where the face is too small to hold it.
            let shift = (i16::from(font.ascent) - i16::from(source.baseline()))
                .min(face.line_height() - i16::from(g.height))
                .max(0);
            return Found::Glyph(g, shift);
        }
        Found::Missing
    }

    fn tofu(face: Face) -> i16 {
        face.line_height() / 2 + 2
    }

    fn advance(&self, face: Face, ch: char) -> i16 {
        match self.find(face, ch) {
            Found::Glyph(g, _) => i16::from(g.advance),
            Found::Missing => Self::tofu(face),
        }
    }

    pub fn measure(&self, face: Face, text: &str) -> i16 {
        text.chars().map(|c| self.advance(face, c)).sum()
    }

    /// The longest prefix of `text` that fits in `width` with an ellipsis
    /// after it, or all of it when it fits whole: (byte length, ellipsis).
    pub fn fit(&self, face: Face, text: &str, width: i16) -> (usize, bool) {
        if self.measure(face, text) <= width {
            return (text.len(), false);
        }
        let room = width - self.advance(face, '…');
        let mut used = 0;
        for (i, c) in text.char_indices() {
            used += self.advance(face, c);
            if used > room {
                return (i, true);
            }
        }
        (text.len(), true)
    }

    /// Draws `text` with its line top at `y`, pen starting at `x`; returns
    /// the pen after the last glyph.
    pub fn draw<F: Framebuffer + ?Sized>(
        &self,
        canvas: &mut Canvas<'_, F>,
        face: Face,
        mut x: i16,
        y: i16,
        text: &str,
        color: u16,
    ) -> i16 {
        let clip = canvas.clip();
        let line = face.line_height();
        if y >= clip.bottom() || y + line + 8 <= clip.y {
            return x + self.measure(face, text);
        }
        for ch in text.chars() {
            if x >= clip.right() {
                break;
            }
            match self.find(face, ch) {
                Found::Glyph(g, shift) => {
                    if x + i16::from(g.advance) + 16 > clip.x {
                        let gx = x + i16::from(g.left);
                        let gy = y + shift + i16::from(g.top);
                        match g.bitmap {
                            Bitmap::Alpha4(data) => {
                                canvas.mask(gx, gy, g.width, g.height, data, color)
                            }
                            Bitmap::Mono16(rows) => canvas.mono16(gx, gy, &rows, color),
                        }
                    }
                    x += i16::from(g.advance);
                }
                Found::Missing => {
                    let w = Self::tofu(face);
                    let font = face.font();
                    let h = i16::from(font.ascent) * 3 / 4;
                    let top = y + i16::from(font.ascent) - h;
                    let r = Rect::new(x + 1, top, w - 3, h);
                    canvas.fill(Rect::new(r.x, r.y, r.w, 1), color);
                    canvas.fill(Rect::new(r.x, r.bottom() - 1, r.w, 1), color);
                    canvas.fill(Rect::new(r.x, r.y, 1, r.h), color);
                    canvas.fill(Rect::new(r.right() - 1, r.y, 1, r.h), color);
                    x += w;
                }
            }
        }
        x
    }
}
