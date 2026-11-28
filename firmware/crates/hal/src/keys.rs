//! The power and OK keys and the scroll wheel.
//!
//! [`INIT`] is stock key init (module 1, 0x0307d1cc), [`scan`] the GPIO
//! part of stock `GetKeyMask` (0x030617a0) and [`Wheel`] stock's quadrature
//! decoder (0x03061936), all checked against stock under emulation. The
//! volume keys sit on an ADC ladder and come with the ADC driver later.
//!
//! NeoPod decodes the wheel with a 16-entry transition table, one step per
//! edge. Stock instead accepts a step only after three consecutive phases
//! run the same way, which drops bounces and gives two steps per four
//! edges. This follows stock: it is what the wheel's detents were tuned to.

use neo_hal_regs::Bus;

use crate::board::{JACK_SENSE, OK_KEY, POWER_KEY, Step, WHEEL_A, WHEEL_B};
use crate::gpio::{self, Direction::In, Function::Gpio, Level};

/// Stock key init: every key and wheel pin a plain input with its pull off.
#[rustfmt::skip]
pub const INIT: &[Step] = &[
    Step::Mux(POWER_KEY, Gpio), Step::Dir(POWER_KEY, In), Step::Pull(POWER_KEY, false),
    Step::Mux(OK_KEY, Gpio), Step::Dir(OK_KEY, In), Step::Pull(OK_KEY, false),
    Step::Mux(JACK_SENSE, Gpio), Step::Dir(JACK_SENSE, In), Step::Pull(JACK_SENSE, false),
    Step::Mux(WHEEL_B, Gpio), Step::Dir(WHEEL_B, In), Step::Pull(WHEEL_B, false),
    Step::Mux(WHEEL_A, Gpio), Step::Dir(WHEEL_A, In), Step::Pull(WHEEL_A, false),
];

/// Runs [`INIT`] and seeds the wheel decoder from the pins, as stock does.
pub fn init(bus: &mut impl Bus) -> Wheel {
    crate::board::run(bus, INIT);
    let a = gpio::read(bus, WHEEL_A) == Level::High;
    let b = gpio::read(bus, WHEEL_B) == Level::High;
    Wheel::new(a, b)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Keys {
    pub power: bool,
    pub ok: bool,
}

impl Keys {
    /// Stock's key mask: power wins over OK.
    pub fn stock_mask(self) -> u16 {
        if self.power {
            0x0001
        } else if self.ok {
            0x4000
        } else {
            0
        }
    }
}

/// Reads both keys, power first. Power is active high, OK active low.
pub fn scan(bus: &mut impl Bus) -> Keys {
    let power = gpio::read(bus, POWER_KEY) == Level::High;
    let ok = gpio::read(bus, OK_KEY) == Level::Low;
    Keys { power, ok }
}

/// A wheel step. Phases run 0 → 1 → 2 → 3 one way and back the other;
/// which way is clockwise has not been established.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Turn {
    Rising,
    Falling,
}

const EMPTY: u8 = 5;

/// Stock's wheel decoder, state for state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wheel {
    /// The last levels seen, as (B, A).
    last: (bool, bool),
    phases: [u8; 3],
    next: usize,
    /// Stock's counters: consecutive rising and falling steps, and all steps.
    pub rising: u8,
    pub falling: u8,
    pub total: u32,
}

impl Wheel {
    /// Stock seeds its "last levels" with A and B swapped (it stores A where
    /// it later compares B). Kept, so the first step after boot lands on the
    /// same edge as in stock.
    pub fn new(a: bool, b: bool) -> Self {
        Self {
            last: (a, b),
            phases: [0; 3],
            next: 0,
            rising: 0,
            falling: 0,
            total: 0,
        }
    }

    pub fn poll(&mut self, a: bool, b: bool) -> Option<Turn> {
        if self.last != (b, a) {
            self.phases[self.next] = match (b, a) {
                (true, false) => 0,
                (true, true) => 1,
                (false, true) => 2,
                (false, false) => 3,
            };
            self.next = (self.next + 1) % 3;
            self.last = (b, a);
        }
        if self.next != 0 {
            return None;
        }
        let [first, second, third] = self.phases;
        if third != (first + 2) % 4 {
            return None;
        }
        let turn = if second == (first + 1) % 4 {
            self.rising = self.rising.wrapping_add(1);
            self.falling = 0;
            Turn::Rising
        } else if second == (first + 3) % 4 {
            self.falling = self.falling.wrapping_add(1);
            self.rising = 0;
            Turn::Falling
        } else {
            return None;
        };
        self.total = self.total.wrapping_add(1);
        self.phases = [third, EMPTY, EMPTY];
        self.next = 1;
        Some(turn)
    }
}

/// Reads the wheel pins (A then B, as stock) and steps the decoder.
pub fn poll_wheel(bus: &mut impl Bus, wheel: &mut Wheel) -> Option<Turn> {
    let a = gpio::read(bus, WHEEL_A) == Level::High;
    let b = gpio::read(bus, WHEEL_B) == Level::High;
    wheel.poll(a, b)
}

/// Turns a held power key into a power-off request.
///
/// The key is usually still down from switching the player on when this
/// firmware starts, so a hold counts only after the key has been up once.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PowerKey {
    armed: bool,
    held_ms: u32,
}

/// How long the power key must be held to switch off.
pub const POWER_OFF_HOLD_MS: u32 = 2000;

impl PowerKey {
    /// Feeds one sample taken `elapsed_ms` after the last; true means
    /// switch off now.
    pub fn update(&mut self, pressed: bool, elapsed_ms: u32) -> bool {
        if !pressed {
            self.armed = true;
            self.held_ms = 0;
            return false;
        }
        if self.armed {
            self.held_ms = self.held_ms.saturating_add(elapsed_ms);
        }
        self.held_ms >= POWER_OFF_HOLD_MS
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    fn feed(wheel: &mut Wheel, levels: &[(bool, bool)]) -> [u32; 2] {
        let mut counts = [0; 2];
        for &(a, b) in levels {
            match wheel.poll(a, b) {
                Some(Turn::Rising) => counts[0] += 1,
                Some(Turn::Falling) => counts[1] += 1,
                None => {}
            }
        }
        counts
    }

    #[test]
    fn two_steps_per_quadrature_cycle_each_way() {
        // (A, B) in phase order 0, 1, 2, 3 is (0,1), (1,1), (1,0), (0,0).
        let rising = [(false, true), (true, true), (true, false), (false, false)];
        let mut wheel = Wheel::new(false, false);
        let cycles: Vec<_> = rising.iter().copied().cycle().take(16).collect();
        assert_eq!(feed(&mut wheel, &cycles), [7, 0]);
        let back: Vec<_> = cycles.iter().rev().copied().collect();
        let counts = feed(&mut wheel, &back);
        assert_eq!(counts[0], 0);
        assert!(counts[1] >= 6, "{counts:?}");
    }

    #[test]
    fn a_bounce_between_two_phases_is_not_a_step() {
        let mut wheel = Wheel::new(false, false);
        let bounce = [
            (false, true),
            (true, true),
            (false, true),
            (true, true),
            (false, true),
        ];
        assert_eq!(feed(&mut wheel, &bounce), [0, 0]);
    }

    #[test]
    fn power_off_needs_a_release_then_a_long_hold() {
        let mut key = PowerKey::default();
        assert!(
            (0..5000).all(|_| !key.update(true, 1)),
            "the boot press must not switch off"
        );
        assert!(!key.update(false, 1));
        assert!((1..POWER_OFF_HOLD_MS).all(|_| !key.update(true, 1)));
        assert!(key.update(true, 1));
        assert!(!key.update(false, 1));
    }
}
