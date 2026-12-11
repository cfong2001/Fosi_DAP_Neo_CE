//! The 3.5 mm headphone jack's detect input, GPIO0.13, high while a plug
//! is in.
//!
//! This follows NeoPod rather than stock. Stock key init leaves the pin's
//! pull off (`keys::INIT`), and with it off NeoPod saw the unplugged level
//! float, which paused and resumed playback over and over. NeoPod turns the
//! pull on at every boot and filters removal for 150 ms and insertion for
//! 1.2 s; the owner confirmed that on a Neo (NeoPod `CHANGELOG.md`, v1.7.4
//! to v1.8.0, and `board/jack.c`).

use neo_hal_regs::Bus;

use crate::board::{JACK_SENSE, Step};
use crate::gpio::{self, Direction::In, Function::Gpio, Level};

pub const INIT: &[Step] = &[
    Step::Mux(JACK_SENSE, Gpio),
    Step::Dir(JACK_SENSE, In),
    Step::Pull(JACK_SENSE, true),
];
pub const REMOVAL_MS: u32 = 150;
pub const INSERTION_MS: u32 = 1200;

pub fn read(bus: &mut impl Bus) -> bool {
    gpio::read(bus, JACK_SENSE) == Level::High
}

/// The jack state after the filter: a change counts once the pin has held
/// the new level for the whole of its window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Jack {
    plugged: bool,
    held_ms: u32,
}

impl Jack {
    /// Starts from the level at boot, with no filter.
    pub const fn new(plugged: bool) -> Self {
        Self {
            plugged,
            held_ms: 0,
        }
    }

    pub const fn plugged(self) -> bool {
        self.plugged
    }

    /// Feeds one reading taken `elapsed_ms` after the last; returns the new
    /// state when it changes.
    pub fn update(&mut self, level: bool, elapsed_ms: u32) -> Option<bool> {
        if level == self.plugged {
            self.held_ms = 0;
            return None;
        }
        self.held_ms += elapsed_ms;
        let window = if level { INSERTION_MS } else { REMOVAL_MS };
        if self.held_ms < window {
            return None;
        }
        *self = Self::new(level);
        Some(level)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_need_their_full_window() {
        let mut jack = Jack::new(true);
        assert_eq!(jack.update(false, 149), None);
        assert_eq!(jack.update(true, 1), None);
        assert_eq!(jack.update(false, 149), None);
        assert_eq!(jack.update(false, 1), Some(false));
        for _ in 0..1199 {
            assert_eq!(jack.update(true, 1), None);
        }
        assert_eq!(jack.update(true, 1), Some(true));
        assert!(jack.plugged());
    }
}
