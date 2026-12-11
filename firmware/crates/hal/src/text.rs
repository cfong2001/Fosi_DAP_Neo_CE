//! Lines of text on the panel in the 8x16 font of [`crate::font`].

use neo_hal_regs::Bus;

use crate::font::{FIRST, GLYPHS, HEIGHT, WIDTH};
use crate::panel::Panel;

/// Characters on one line of the 240-pixel-wide panel.
pub const COLUMNS: usize = (crate::panel::WIDTH / WIDTH) as usize;

/// The glyph rows for `c`; outside printable ASCII, a `?`.
fn glyph(c: char) -> &'static [u8; HEIGHT as usize] {
    let code = if (' '..='~').contains(&c) {
        c as u8
    } else {
        b'?'
    };
    &GLYPHS[usize::from(code - FIRST)]
}

/// Draws `text` in exactly `columns` cells from (`x`, `y`): cut to fit,
/// padded with spaces, so a shorter line clears what was there.
pub fn line(
    panel: &Panel,
    bus: &mut impl Bus,
    x: u16,
    y: u16,
    columns: usize,
    text: &str,
    colours: (u16, u16),
) {
    let mut cells = [b' ' as char; COLUMNS];
    let columns = columns.min(COLUMNS);
    for (cell, c) in cells[..columns].iter_mut().zip(text.chars()) {
        *cell = c;
    }
    let (ink, ground) = colours;
    let cells = &cells[..columns];
    let pixels = (0..HEIGHT as usize).flat_map(move |row| {
        cells.iter().flat_map(move |&c| {
            let bits = glyph(c)[row];
            (0..WIDTH).map(move |col| {
                if bits & (0x80 >> col) != 0 {
                    ink
                } else {
                    ground
                }
            })
        })
    });
    panel.draw(bus, x, y, columns as u16 * WIDTH, HEIGHT, pixels);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_characters_draw_as_a_question_mark() {
        assert_eq!(glyph('é'), glyph('?'));
        assert_ne!(glyph('A'), glyph(' '));
        assert!(glyph(' ').iter().all(|&row| row == 0));
        assert_eq!(COLUMNS, 30);
    }
}
