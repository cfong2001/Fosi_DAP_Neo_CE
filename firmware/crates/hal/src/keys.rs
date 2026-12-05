//! The power and OK keys and the scroll wheel.
//!
//! [`INIT`] is stock key init (module 1, 0x0307d1cc), [`scan`] the GPIO
//! part of stock `GetKeyMask` (0x030617a0) and [`Wheel`] stock's quadrature
//! decoder (0x03061936), all checked against stock under emulation. The
//! volume keys sit on the ADC ladder ([`crate::adc`]).
//!
//! The device reads the keys through [`Debounce`]: a level counts once it
//! holds for [`DEBOUNCE_SAMPLES`] samples a millisecond apart, where stock
//! wants the same key mask on two 10 ms ticks (ref/analysis/ui_controls.md
//! 1.3).
//!
//! NeoPod decodes the wheel with a 16-entry transition table, one step per
//! edge. Stock accepts a step only after three consecutive phases run the
//! same way, two steps per four edges, which is what the detents were
//! tuned to; but a bounce costs it a detent, and it then counts each later
//! detent half a detent late ([`Wheel`]'s tests). The device decodes with
//! [`Detents`] instead: the same two steps per four edges, counted from
//! the position the wheel has reached, so a bounce costs nothing.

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
pub fn init(bus: &mut impl Bus) -> Detents {
    crate::board::run(bus, INIT);
    let (a, b) = levels(bus);
    Detents::new(a, b)
}

/// The wheel's pins, A then B, as stock reads them.
pub fn levels(bus: &mut impl Bus) -> (bool, bool) {
    let a = gpio::read(bus, WHEEL_A) == Level::High;
    let b = gpio::read(bus, WHEEL_B) == Level::High;
    (a, b)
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

/// Samples a key level must hold, one a millisecond, before it counts.
pub const DEBOUNCE_SAMPLES: u8 = 3;

/// One key's level, changed only after [`DEBOUNCE_SAMPLES`] samples agree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Debounce {
    level: bool,
    /// Samples in a row that differ from `level`.
    run: u8,
}

impl Debounce {
    pub const fn new(level: bool) -> Self {
        Self { level, run: 0 }
    }

    pub fn level(self) -> bool {
        self.level
    }

    /// Feeds one sample; returns the new level when it changes.
    pub fn update(&mut self, sample: bool) -> Option<bool> {
        if sample == self.level {
            self.run = 0;
            return None;
        }
        self.run += 1;
        if self.run < DEBOUNCE_SAMPLES {
            return None;
        }
        (self.level, self.run) = (sample, 0);
        Some(sample)
    }
}

/// [`Keys`] through a [`Debounce`] each.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyFilter {
    power: Debounce,
    ok: Debounce,
}

impl KeyFilter {
    pub const fn new(keys: Keys) -> Self {
        Self {
            power: Debounce::new(keys.power),
            ok: Debounce::new(keys.ok),
        }
    }

    /// Feeds one [`scan`]; returns the keys as they now count.
    pub fn update(&mut self, raw: Keys) -> Keys {
        self.power.update(raw.power);
        self.ok.update(raw.ok);
        Keys {
            power: self.power.level(),
            ok: self.ok.level(),
        }
    }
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

/// Reads the wheel pins (A then B, as stock) and steps stock's decoder.
pub fn poll_wheel(bus: &mut impl Bus, wheel: &mut Wheel) -> Option<Turn> {
    let (a, b) = levels(bus);
    wheel.poll(a, b)
}

/// The phase of the pins: 0 → 1 → 2 → 3 is [`Turn::Rising`], as in stock.
fn phase(a: bool, b: bool) -> u8 {
    match (b, a) {
        (true, false) => 0,
        (true, true) => 1,
        (false, true) => 2,
        (false, false) => 3,
    }
}

/// The wheel's detents, two per quadrature cycle, as stock counts them.
///
/// It follows the wheel's position a phase at a time and gives a step
/// each time the position is two phases on from where the last step
/// left it (at boot, where the wheel rests). A bounce moves the position
/// back and forth by one and gives nothing; a step back is given only
/// once the wheel has come back two phases. So each detent turned gives
/// exactly one step, however the contacts bounce on the way. A sample
/// that skips a phase (both pins changed within a millisecond, which a
/// wheel turned at 1,000 detents a second would need) counts two phases
/// in the direction the wheel last moved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Detents {
    phase: u8,
    /// Phases moved since the last step, -1 to 1 between samples.
    offset: i8,
    /// The direction of the last phase change, 1 or -1 (0 before any).
    dir: i8,
}

impl Detents {
    pub fn new(a: bool, b: bool) -> Self {
        Self {
            phase: phase(a, b),
            offset: 0,
            dir: 0,
        }
    }

    pub fn poll(&mut self, a: bool, b: bool) -> Option<Turn> {
        let now = phase(a, b);
        let moved = match (now + 4 - self.phase) % 4 {
            0 => return None,
            1 => 1,
            3 => -1,
            _ => 2 * self.dir,
        };
        self.phase = now;
        if moved != 0 {
            self.dir = moved.signum();
        }
        self.offset += moved;
        if self.offset >= 2 {
            self.offset -= 2;
            Some(Turn::Rising)
        } else if self.offset <= -2 {
            self.offset += 2;
            Some(Turn::Falling)
        } else {
            None
        }
    }
}

/// Reads the wheel pins (A then B, as stock) and steps [`Detents`].
pub fn poll_detents(bus: &mut impl Bus, detents: &mut Detents) -> Option<Turn> {
    let (a, b) = levels(bus);
    detents.poll(a, b)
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

    /// (A, B) for each phase.
    const LEVELS: [(bool, bool); 4] = [(false, true), (true, true), (true, false), (false, false)];

    /// A synthetic trace sampled a millisecond apart: `turns` detents
    /// (each two phase changes), every edge chattering back to the phase it
    /// left up to `bounces` times before it settles, with a few
    /// milliseconds between edges. Seeded, so a failure repeats.
    fn trace(turns: &[Turn], bounces: u32, mut seed: u32) -> (u8, Vec<(bool, bool)>) {
        let mut rand = move |n: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed % n
        };
        let start = 3;
        let (mut at, mut out) = (start, Vec::new());
        for &turn in turns {
            for _ in 0..2 {
                let next = if turn == Turn::Rising {
                    (at + 1) % 4
                } else {
                    (at + 3) % 4
                };
                for _ in 0..rand(bounces + 1) {
                    for _ in 0..=rand(2) {
                        out.push(LEVELS[next as usize]);
                    }
                    for _ in 0..=rand(2) {
                        out.push(LEVELS[at as usize]);
                    }
                }
                at = next;
                for _ in 0..1 + rand(8) {
                    out.push(LEVELS[at as usize]);
                }
            }
            for _ in 0..rand(30) {
                out.push(LEVELS[at as usize]);
            }
        }
        (start, out)
    }

    fn walk(seed: u32, n: usize) -> Vec<Turn> {
        let mut x = seed;
        let mut dir = Turn::Rising;
        (0..n)
            .map(|_| {
                x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                if (x >> 16).is_multiple_of(5) {
                    dir = if dir == Turn::Rising {
                        Turn::Falling
                    } else {
                        Turn::Rising
                    };
                }
                dir
            })
            .collect()
    }

    #[test]
    fn every_detent_counts_once_through_bounce() {
        for seed in 1..200 {
            let turns = walk(seed, 60);
            let (start, levels) = trace(&turns, 3, seed);
            let (a, b) = LEVELS[start as usize];
            let mut detents = Detents::new(a, b);
            let got: Vec<_> = levels
                .iter()
                .filter_map(|&(a, b)| detents.poll(a, b))
                .collect();
            assert_eq!(got, turns, "seed {seed}");
        }
    }

    #[test]
    fn a_detent_counts_on_its_second_edge_and_not_again_on_a_bounce_back() {
        let mut detents = Detents::new(false, false);
        assert_eq!(detents.poll(false, true), None);
        assert_eq!(detents.poll(true, true), Some(Turn::Rising));
        // Bouncing back across the edge just counted and on again.
        assert_eq!(detents.poll(false, true), None);
        assert_eq!(detents.poll(true, true), None);
        // A full detent back counts back.
        assert_eq!(detents.poll(false, true), None);
        assert_eq!(detents.poll(false, false), Some(Turn::Falling));
    }

    #[test]
    fn stock_drops_a_detent_that_bounces() {
        // The trace that `every_detent_counts_once_through_bounce` passes:
        // stock's decoder, fed the same samples, loses detents.
        let turns = walk(7, 60);
        let (start, levels) = trace(&turns, 3, 7);
        let (a, b) = LEVELS[start as usize];
        let mut wheel = Wheel::new(a, b);
        let got = levels.iter().filter_map(|&(a, b)| wheel.poll(a, b)).count();
        assert!(got < turns.len(), "stock counted {got} of {}", turns.len());
    }

    #[test]
    fn a_key_counts_after_three_samples_and_chatter_never_does() {
        let mut key = Debounce::new(false);
        assert_eq!(key.update(true), None);
        assert_eq!(key.update(true), None);
        assert_eq!(key.update(true), Some(true));
        assert_eq!(key.update(true), None);
        // Two samples of release then one of contact: still pressed.
        for _ in 0..50 {
            assert_eq!(key.update(false), None);
            assert_eq!(key.update(false), None);
            assert_eq!(key.update(true), None);
        }
        assert!(key.level());
        assert_eq!(key.update(false), None);
        assert_eq!(key.update(false), None);
        assert_eq!(key.update(false), Some(false));
    }

    #[test]
    fn the_filter_debounces_each_key_alone() {
        let mut f = KeyFilter::new(Keys::default());
        let both = Keys {
            power: true,
            ok: true,
        };
        let ok = Keys {
            power: false,
            ok: true,
        };
        // OK steady from the first sample, power with a gap at the second.
        let got = [both, ok, both, both, both].map(|raw| f.update(raw));
        assert_eq!(got, [Keys::default(), Keys::default(), ok, ok, both]);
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
