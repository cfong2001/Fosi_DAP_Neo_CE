//! The SARADC: the two keys on its channel 1 ladder, Vol+ and Vol−, and
//! the battery on channel 0 ([`crate::battery`]).
//!
//! [`init`] is stock's SARADC init (module 0, 0x0305fdbc), [`start`] its
//! conversion start (0x0305fdf4) and [`take`] the register part of its
//! conversion interrupt (0x0305fe92); `tests/stock_oracle.rs` checks all
//! three against stock. Stock takes the result in that interrupt; here
//! [`Scan`] polls the done bit once a tick instead, so no handler is
//! needed, and gives every [`BATTERY_EVERY`]th conversion to the battery. The bands are stock's key mask constants
//! (`GetKeyMask` 0x030617a0; ref/analysis/ui_controls.md 1.2); [`Ladder`]
//! adds hysteresis to them.

use neo_hal_regs::{Bus, grf, masked_write, saradc};

use crate::clock::{self, Line};

/// The SARADC's clock gates, in stock's order.
pub const GATES: [Line; 2] = [Line(0x0A), Line(0x93)];
/// The key ladder's channel.
pub const LADDER_CHANNEL: u32 = 1;
/// The battery's channel (stock 0x03064c14).
pub const BATTERY_CHANNEL: u32 = 0;
/// One conversion in this many reads the battery: at one poll a
/// millisecond, 10 samples a second, and a key reading late by 1 ms.
pub const BATTERY_EVERY: u16 = 100;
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

/// How far inside a band a reading must sit to enter it, and how far
/// outside to leave it, in ADC counts.
pub const MARGIN: u32 = 8;
/// Readings a band needs, in a row, before it counts as pressed.
pub const ENTER_SAMPLES: u8 = 2;
/// The most two readings that enter a band may differ by: a press sits
/// still, a reading on its way to another band moves.
pub const STILL: u32 = 12;

/// Whether `reading` sits inside `key`'s band by `margin` (outside it by
/// at most `-margin` when negative). Vol+'s band has no lower edge.
fn inside(key: Key, reading: u32, margin: i32) -> bool {
    let (low, high) = match key {
        Key::Up => (i32::MIN / 2, UP_BELOW as i32),
        Key::Down => (DOWN.start as i32, DOWN.end as i32),
    };
    let r = reading as i32;
    r >= low + margin && r < high - margin
}

/// The ladder key held, from stock's bands with hysteresis.
///
/// A band counts as pressed once [`ENTER_SAMPLES`] readings in a row sit
/// [`MARGIN`] inside it and within [`STILL`] of each other, and as let go
/// at the first reading [`MARGIN`] outside it. So a reading that rests on
/// a band's edge does not chatter, and a press or release whose reading
/// passes through the other band on its way does not give that band's
/// key, as long as the reading moves more than [`STILL`] counts a
/// millisecond while it is there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ladder {
    held: Option<Key>,
    /// The band the last reading sat inside, and the reading.
    candidate: Option<(Key, u32)>,
    run: u8,
}

impl Ladder {
    pub fn held(&self) -> Option<Key> {
        self.held
    }

    /// Feeds one reading; returns the key held when that changes.
    pub fn update(&mut self, reading: u32) -> Option<Option<Key>> {
        let mut changed = None;
        if let Some(key) = self.held {
            if inside(key, reading, -(MARGIN as i32)) {
                return None;
            }
            self.held = None;
            changed = Some(None);
        }
        let band = [Key::Up, Key::Down]
            .into_iter()
            .find(|&k| inside(k, reading, MARGIN as i32));
        self.run = match (band, self.candidate) {
            (None, _) => 0,
            (Some(k), Some((c, last))) if k == c && last.abs_diff(reading) <= STILL => self.run + 1,
            (Some(_), _) => 1,
        };
        self.candidate = band.map(|k| (k, reading));
        if self.run >= ENTER_SAMPLES && changed.is_none() {
            self.held = band;
            (self.candidate, self.run) = (None, 0);
            return Some(band);
        }
        changed
    }
}

/// A completed conversion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sample {
    /// The ladder's raw reading, for [`Ladder`].
    Ladder(u32),
    /// The battery's raw reading ([`crate::battery::millivolts`]).
    Battery(u32),
}

/// Keeps one conversion in flight, the ladder's except for every
/// [`BATTERY_EVERY`]th, and returns each one that completes.
#[derive(Clone, Copy, Debug, Default)]
pub struct Scan {
    started: bool,
    battery: bool,
    count: u16,
}

impl Scan {
    /// `None` while no new conversion is in.
    pub fn poll(&mut self, bus: &mut impl Bus) -> Option<Sample> {
        let sample = if self.started && done(bus) {
            let value = take(bus);
            Some(if self.battery {
                Sample::Battery(value)
            } else {
                Sample::Ladder(value)
            })
        } else {
            None
        };
        if !self.started || sample.is_some() {
            self.count = (self.count + 1) % BATTERY_EVERY;
            self.battery = self.count == 0;
            start(
                bus,
                if self.battery {
                    BATTERY_CHANNEL
                } else {
                    LADDER_CHANNEL
                },
            );
            self.started = true;
        }
        sample
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    /// The changes a run of readings gives, as (reading index, key held).
    fn events(readings: impl IntoIterator<Item = u32>) -> Vec<(usize, Option<Key>)> {
        let mut ladder = Ladder::default();
        readings
            .into_iter()
            .enumerate()
            .filter_map(|(i, r)| ladder.update(r).map(|k| (i, k)))
            .collect()
    }

    /// 20 readings of `from`, a ramp to `to` moving `slope` a reading,
    /// then 20 readings of `to`.
    fn ramp(from: u32, to: u32, slope: u32) -> Vec<u32> {
        let mut out = std::vec![from; 20];
        let (mut r, to) = (i64::from(from), i64::from(to));
        let step = if to > r {
            i64::from(slope)
        } else {
            -i64::from(slope)
        };
        while (r - to) * step < 0 {
            out.push(r as u32);
            r += step;
        }
        out.extend([to as u32; 20]);
        out
    }

    const NO_KEY: u32 = 1023;
    const UP: u32 = 20;
    const DOWN_AT: u32 = 150;

    fn keys(readings: Vec<u32>) -> Vec<Option<Key>> {
        events(readings).into_iter().map(|e| e.1).collect()
    }

    #[test]
    fn a_ramp_through_the_bands_gives_only_the_key_it_rests_on() {
        for slope in STILL + 1..=1023 {
            // Vol+ pressed and let go: the reading crosses Vol-'s band
            // both ways.
            let mut r = ramp(NO_KEY, UP, slope);
            r.extend(ramp(UP, NO_KEY, slope));
            assert_eq!(keys(r), [Some(Key::Up), None], "slope {slope}");
            // Vol- pressed and let go.
            let mut r = ramp(NO_KEY, DOWN_AT, slope);
            r.extend(ramp(DOWN_AT, NO_KEY, slope));
            assert_eq!(keys(r), [Some(Key::Down), None], "slope {slope}");
            // From Vol+ to Vol- and back without a rest between.
            let mut r = ramp(UP, DOWN_AT, slope);
            r.extend(ramp(DOWN_AT, UP, slope));
            assert_eq!(
                keys(r),
                [Some(Key::Up), None, Some(Key::Down), None, Some(Key::Up)],
                "slope {slope}"
            );
            // A full sweep with no rest inside a band gives nothing.
            let sweep: Vec<u32> = (0..=1023 / slope).map(|i| 1023 - i * slope).collect();
            assert_eq!(
                keys(sweep.iter().copied().skip_while(|&r| r > 300).collect()),
                [],
                "slope {slope}"
            );
        }
    }

    #[test]
    fn a_press_counts_on_its_second_reading_and_a_release_on_its_first() {
        let readings = [NO_KEY, UP, UP, UP, NO_KEY, NO_KEY];
        assert_eq!(events(readings), [(2, Some(Key::Up)), (4, None)]);
        let readings = [NO_KEY, DOWN_AT, DOWN_AT + 3, NO_KEY];
        assert_eq!(events(readings), [(2, Some(Key::Down)), (3, None)]);
    }

    #[test]
    fn a_reading_on_a_band_edge_does_not_chatter() {
        // Readings within 7 counts of 50, Vol+'s upper edge, and of 100
        // and 200, Vol-'s: never entered, so never let go.
        for edge in [UP_BELOW, DOWN.start, DOWN.end] {
            let wobble = (0..200).map(|i| edge - 7 + (i * 5) % 15);
            assert_eq!(events(wobble), [], "edge {edge}");
        }
        // Held, a reading that wobbles across the edge stays held.
        let held = [UP, UP]
            .into_iter()
            .chain((0..200).map(|i| 43 + (i * 5) % 14));
        assert_eq!(events(held), [(1, Some(Key::Up))]);
    }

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
