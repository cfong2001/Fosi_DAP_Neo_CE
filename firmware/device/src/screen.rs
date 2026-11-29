//! The screen: a title row, the play order around the current track, with
//! it marked, then a track row and a status row, in the 8x16 font.

use core::fmt::Write;

use neo_hal::Bus;
use neo_hal::panel::{HEIGHT, Panel, WIDTH};
use neo_hal::text::{self, COLUMNS};

use neo_playback::Queue;

use crate::library::Library;

const fn rgb(r: u16, g: u16, b: u16) -> u16 {
    (r >> 3) << 11 | (g >> 2) << 5 | b >> 3
}

const INK: u16 = 0xFFFF;
const GROUND: u16 = 0;
const TITLE: (u16, u16) = (INK, rgb(0, 40, 120));
const CURRENT: (u16, u16) = (GROUND, rgb(255, 210, 0));
const ROW: u16 = 16;
/// Rows of the listing, between the title and the two status rows.
pub const LIST_ROWS: usize = (HEIGHT / ROW) as usize - 3;
const TRACK_ROW: u16 = HEIGHT - 2 * ROW;
const STATUS_ROW: u16 = HEIGHT - ROW;

/// One line of text, cut at the screen's width.
#[derive(Default)]
pub struct Line {
    bytes: [u8; COLUMNS],
    len: usize,
}

impl Line {
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("?")
    }
}

impl Write for Line {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for c in s.chars() {
            let mut utf8 = [0u8; 4];
            let encoded = c.encode_utf8(&mut utf8).as_bytes();
            if self.len + encoded.len() > COLUMNS {
                break;
            }
            self.bytes[self.len..self.len + encoded.len()].copy_from_slice(encoded);
            self.len += encoded.len();
        }
        Ok(())
    }
}

pub struct Screen {
    pub panel: Panel,
}

impl Screen {
    pub fn clear(&self, bus: &mut impl Bus) {
        self.panel.fill(bus, 0, 0, WIDTH, HEIGHT, GROUND);
    }

    pub fn title(&self, bus: &mut impl Bus, title: &str) {
        text::line(&self.panel, bus, 0, 0, COLUMNS, title, TITLE);
    }

    /// The page of the play order that holds `at`, `current` (a place)
    /// marked.
    pub fn list(&self, bus: &mut impl Bus, library: &Library, at: usize, current: Option<usize>) {
        let first = at / LIST_ROWS * LIST_ROWS;
        let mut name = [0u8; 256];
        for row in 0..LIST_ROWS {
            let place = first + row;
            let mut line = Line::default();
            if place < library.tracks() {
                let _ = write!(line, " {}", library.name_of(place, &mut name));
            }
            let colours = if current == Some(place) {
                CURRENT
            } else {
                (INK, GROUND)
            };
            let y = ROW * (row as u16 + 1);
            text::line(&self.panel, bus, 0, y, COLUMNS, line.as_str(), colours);
        }
    }

    pub fn track(&self, bus: &mut impl Bus, line: &str) {
        text::line(&self.panel, bus, 0, TRACK_ROW, COLUMNS, line, (INK, GROUND));
    }

    pub fn status(&self, bus: &mut impl Bus, line: &str) {
        text::line(&self.panel, bus, 0, STATUS_ROW, COLUMNS, line, TITLE);
    }
}
