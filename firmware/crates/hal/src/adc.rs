//! The SARADC and the two keys on its channel 1 ladder, Vol+ and Vol−.
//!
//! [`init`] is stock's SARADC init (module 0, 0x0305fdbc), [`start`] its
//! conversion start (0x0305fdf4) and [`take`] the register part of its
//! conversion interrupt (0x0305fe92); `tests/stock_oracle.rs` checks all
//! three against stock. Stock takes the result in that interrupt; here
//! [`Ladder`] polls the done bit once per main-loop tick instead, so no
//! handler is needed. The bands are stock's key mask constants
//! (`GetKeyMask` 0x030617a0; analysis/ui_controls.md 1.2).

use neo_hal_regs::{Bus, grf, masked_write, saradc};

use crate::clock::{self, Line};

/// The SARADC's clock gates, in stock's order.
pub const GATES: [Line; 2] = [Line(0x0A), Line(0x93)];
/// The key ladder's channel.
pub const LADDER_CHANNEL: u32 = 1;
/// Below this a reading is Vol+, stock's first band.
const UP_BELOW: u32 = 50;
/// Vol− reads from 100 up to 200; between the bands no key is down.
const DOWN: core::ops::Range<u32> = 100..200;

/// Stock's SARADC init: the GRF bit, both clock gates, then power.
pub fn init(bus: &mut impl Bus) {
    bus.write(grf::SARADC_CON, masked_write(1, 1));
    for line in GATES {
        clock::gate(bus, line, true);
    }
    bus.modify(saradc::CTRL, |ctrl| ctrl | saradc::CTRL_POWER.mask());
}

/// Starts a conversion on `channel`, as stock does: start bit off, then the
/// channel and the start bit in one write.
pub fn start(bus: &mut impl Bus, channel: u32) {
    bus.modify(saradc::CTRL, |ctrl| ctrl & !saradc::CTRL_START.mask());
    bus.modify(saradc::CTRL, |ctrl| {
        ctrl & !saradc::CTRL_CHANNEL.mask()
            | saradc::CTRL_CHANNEL.bits(channel)
            | saradc::CTRL_START.mask()
    });
}

pub fn done(bus: &mut impl Bus) -> bool {
    bus.read(saradc::CTRL) & saradc::CTRL_DONE.mask() != 0
}

/// Reads the result and clears the done bit, as stock's interrupt does.
pub fn take(bus: &mut impl Bus) -> u32 {
    let value = bus.read(saradc::DATA);
    bus.modify(saradc::CTRL, |ctrl| ctrl & !saradc::CTRL_DONE.mask());
    value
}

/// A ladder key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
}

/// The key a ladder reading means, by stock's bands.
pub fn key(reading: u32) -> Option<Key> {
    if reading < UP_BELOW {
        Some(Key::Up)
    } else if DOWN.contains(&reading) {
        Some(Key::Down)
    } else {
        None
    }
}

/// Keeps one conversion of the ladder in flight and returns the key of
/// each one that completes.
#[derive(Clone, Copy, Debug, Default)]
pub struct Ladder {
    started: bool,
}

impl Ladder {
    /// `None` while no new reading is in; then `Some` of the key it means.
    pub fn poll(&mut self, bus: &mut impl Bus) -> Option<Option<Key>> {
        let reading = if self.started && done(bus) {
            Some(take(bus))
        } else {
            None
        };
        if !self.started || reading.is_some() {
            start(bus, LADDER_CHANNEL);
            self.started = true;
        }
        reading.map(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bands_are_stocks() {
        assert_eq!(
            [0, 49, 50, 99, 100, 199, 200, 1023].map(key),
            [
                Some(Key::Up),
                Some(Key::Up),
                None,
                None,
                Some(Key::Down),
                Some(Key::Down),
                None,
                None
            ]
        );
    }
}
