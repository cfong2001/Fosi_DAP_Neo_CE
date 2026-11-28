//! Milestone 1's test screen: colour bars, the wheel's step count in
//! seven-segment digits, and one square per key that lights while held.

use neo_hal_regs::Bus;

use crate::keys::Keys;
use crate::panel::{Panel, WIDTH};

const fn rgb(r: u16, g: u16, b: u16) -> u16 {
    (r >> 3) << 11 | (g >> 2) << 5 | b >> 3
}

pub const BLACK: u16 = 0;
const WHITE: u16 = 0xFFFF;
const DARK: u16 = rgb(48, 48, 48);
/// Top to bottom: white, yellow, cyan, green, magenta, red, blue, grey.
pub const BARS: [u16; 8] = [
    WHITE,
    rgb(255, 255, 0),
    rgb(0, 255, 255),
    rgb(0, 255, 0),
    rgb(255, 0, 255),
    rgb(255, 0, 0),
    rgb(0, 0, 255),
    rgb(128, 128, 128),
];
const BAR_HEIGHT: u16 = 25;

const CELLS: usize = 6;
const CELL_WIDTH: u16 = 30;
const CELL_HEIGHT: u16 = 54;
const CELL_GAP: u16 = 8;
const STROKE: u16 = 6;
const COUNT_X: u16 = (WIDTH - (CELLS as u16 * (CELL_WIDTH + CELL_GAP) - CELL_GAP)) / 2;
const COUNT_Y: u16 = 222;
const KEY_Y: u16 = 292;
const KEY_SIZE: u16 = 20;

/// Segments a to g as bits 0 to 6.
const DIGITS: [u8; 10] = [0x3F, 0x06, 0x5B, 0x4F, 0x66, 0x6D, 0x7D, 0x07, 0x7F, 0x6F];
const MINUS: u8 = 0x40;

/// Segment rectangles (x, y, width, height) inside a cell, a to g.
const SEGMENTS: [(u16, u16, u16, u16); 7] = {
    let (w, h, t) = (CELL_WIDTH, CELL_HEIGHT, STROKE);
    [
        (t, 0, w - 2 * t, t),
        (w - t, t, t, h / 2 - t),
        (w - t, h / 2, t, h / 2 - t),
        (t, h - t, w - 2 * t, t),
        (0, h / 2, t, h / 2 - t),
        (0, t, t, h / 2 - t),
        (t, h / 2 - t / 2, w - 2 * t, t),
    ]
};

/// The segment masks for `value`, right-aligned with a minus sign before
/// the first digit. Values beyond five digits are clamped.
pub fn cells(value: i32) -> [u8; CELLS] {
    let mut out = [0; CELLS];
    let mut magnitude = value.clamp(-99_999, 99_999).unsigned_abs();
    let mut cell = CELLS;
    loop {
        cell -= 1;
        out[cell] = DIGITS[(magnitude % 10) as usize];
        magnitude /= 10;
        if magnitude == 0 {
            break;
        }
    }
    if value < 0 {
        out[cell - 1] = MINUS;
    }
    out
}

/// Draws the whole screen.
pub fn draw(panel: &Panel, bus: &mut impl Bus, count: i32, keys: Keys) {
    for (index, &colour) in BARS.iter().enumerate() {
        panel.fill(bus, 0, index as u16 * BAR_HEIGHT, WIDTH, BAR_HEIGHT, colour);
    }
    let bottom = BARS.len() as u16 * BAR_HEIGHT;
    panel.fill(bus, 0, bottom, WIDTH, crate::panel::HEIGHT - bottom, BLACK);
    draw_count(panel, bus, count);
    draw_keys(panel, bus, keys);
}

/// Redraws the step count.
pub fn draw_count(panel: &Panel, bus: &mut impl Bus, count: i32) {
    for (index, mask) in cells(count).into_iter().enumerate() {
        let x = COUNT_X + index as u16 * (CELL_WIDTH + CELL_GAP);
        for (bit, &(dx, dy, w, h)) in SEGMENTS.iter().enumerate() {
            let colour = if mask & 1 << bit != 0 { WHITE } else { DARK };
            panel.fill(bus, x + dx, COUNT_Y + dy, w, h, colour);
        }
    }
}

/// Redraws the key squares: OK on the left, power on the right.
pub fn draw_keys(panel: &Panel, bus: &mut impl Bus, keys: Keys) {
    let ok = if keys.ok { BARS[3] } else { DARK };
    let power = if keys.power { BARS[5] } else { DARK };
    panel.fill(bus, COUNT_X, KEY_Y, KEY_SIZE, KEY_SIZE, ok);
    panel.fill(
        bus,
        WIDTH - COUNT_X - KEY_SIZE,
        KEY_Y,
        KEY_SIZE,
        KEY_SIZE,
        power,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells_right_align_with_a_sign() {
        let [zero, four, two, nine] = [0, 4, 2, 9].map(|d| DIGITS[d]);
        assert_eq!(cells(0), [0, 0, 0, 0, 0, zero]);
        assert_eq!(cells(-42), [0, 0, 0, MINUS, four, two]);
        assert_eq!(cells(1_000_000), [0, nine, nine, nine, nine, nine]);
        assert_eq!(cells(i32::MIN), [MINUS, nine, nine, nine, nine, nine]);
    }

    #[test]
    fn layout_fits_the_screen() {
        let right = COUNT_X + CELLS as u16 * (CELL_WIDTH + CELL_GAP) - CELL_GAP;
        assert!(
            right <= WIDTH
                && COUNT_Y + CELL_HEIGHT < KEY_Y
                && KEY_Y + KEY_SIZE <= crate::panel::HEIGHT
        );
    }
}
