//! The Neo's pins and the board bring-up that holds the power rail.
//!
//! [`INIT`] is stock board init (module 0, 0x0305328c) step for step, as
//! recorded in `tests/stock/board_init.txt`. Its first three steps drive the
//! power hold high, so the player stays on once the power key is let go.
//! Pin roles come from ref/analysis/neopod_xref.md A1 and A10; steps on pins
//! with no known role are kept because stock makes them before anything
//! else runs, and leaving them out would change the board's state.

use neo_hal_regs::{Bus, grf, masked_write};

use crate::gpio::{self, Direction, Function, Level, Pin};

pub const POWER_HOLD: Pin = Pin::new(2, 6);
pub const POWER_KEY: Pin = Pin::new(2, 5);
/// Charge status input. The SDK's core-voltage switch uses this pin, so SDK
/// power code must not be copied here (DESIGN.md, Lessons).
pub const CHARGE_STATUS: Pin = Pin::new(2, 3);
pub const BACKLIGHT: Pin = Pin::new(2, 4);
pub const BLUETOOTH_POWER: Pin = Pin::new(2, 7);
pub const DAC_MUTE: Pin = Pin::new(2, 8);
pub const DAC_ENABLE_A: Pin = Pin::new(2, 0);
pub const DAC_ENABLE_B: Pin = Pin::new(2, 2);
/// High holds the DAC in reset (stock playback overlays, mod33 0x03089e5c).
pub const DAC_RESET: Pin = Pin::new(2, 1);
pub const AMP_ENABLE: Pin = Pin::new(1, 4);
pub const OK_KEY: Pin = Pin::new(2, 14);
pub const WHEEL_A: Pin = Pin::new(2, 12);
pub const WHEEL_B: Pin = Pin::new(2, 13);
pub const JACK_SENSE: Pin = Pin::new(0, 13);
/// Low while a microSD card is in the slot (stock 0x03057110).
pub const CARD_DETECT: Pin = Pin::new(0, 11);
pub const PANEL_RESET: Pin = Pin::new(2, 15);
pub const PANEL_READ: Pin = Pin::new(0, 12);
pub const PANEL_SELECT: Pin = Pin::new(0, 15);

/// One stock GPIO helper call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Mux(Pin, Function),
    Dir(Pin, Direction),
    Drive(Pin, Level),
    Pull(Pin, bool),
    /// GRF_INTER_CON0 bit 0; stock clears it (0x030529de).
    InterCon0(bool),
}

pub fn run(bus: &mut impl Bus, steps: &[Step]) {
    for step in steps {
        match *step {
            Step::Mux(pin, function) => gpio::mux(bus, pin, function),
            Step::Dir(pin, direction) => gpio::direction(bus, pin, direction),
            Step::Drive(pin, level) => gpio::drive(bus, pin, level),
            Step::Pull(pin, enabled) => gpio::pull(bus, pin, enabled),
            Step::InterCon0(set) => bus.write(grf::INTER_CON0, masked_write(1, set as u32)),
        }
    }
}

use Direction::{In, Out};
use Function::{Alt1, Gpio};
use Level::{High, Low};
use Step::{Dir, Drive, InterCon0, Mux, Pull};

const fn p(port: u8, index: u8) -> Pin {
    Pin::new(port, index)
}

/// Stock board init, in stock's order.
#[rustfmt::skip]
pub const INIT: &[Step] = &[
    Mux(POWER_HOLD, Gpio), Dir(POWER_HOLD, Out), Drive(POWER_HOLD, High),
    Mux(POWER_KEY, Gpio), Dir(POWER_KEY, In), Pull(POWER_KEY, false),
    Mux(BLUETOOTH_POWER, Alt1),
    Mux(CHARGE_STATUS, Gpio), Dir(CHARGE_STATUS, In),
    Mux(PANEL_READ, Gpio), Dir(PANEL_READ, Out), Drive(PANEL_READ, High),
    Mux(p(0, 0), Alt1), Mux(p(0, 1), Alt1), Mux(p(0, 2), Alt1), Mux(p(0, 3), Alt1),
    Mux(p(0, 4), Alt1), Mux(p(0, 5), Alt1), Mux(p(0, 6), Alt1), Mux(p(0, 7), Alt1),
    Mux(p(0, 8), Alt1), Mux(p(0, 9), Alt1), Mux(p(0, 10), Alt1),
    Mux(BACKLIGHT, Gpio), Dir(BACKLIGHT, Out), Drive(BACKLIGHT, Low),
    Mux(p(1, 11), Gpio), Dir(p(1, 11), In), Pull(p(1, 11), true),
    Mux(p(0, 14), Gpio), Dir(p(0, 14), Out), Drive(p(0, 14), High),
    Mux(p(1, 5), Alt1), Mux(p(1, 6), Alt1), Mux(p(1, 7), Alt1),
    Mux(p(1, 8), Alt1), Mux(p(1, 9), Alt1), Mux(p(1, 10), Alt1),
    Mux(CARD_DETECT, Gpio), Dir(CARD_DETECT, In), Pull(CARD_DETECT, false),
    InterCon0(false),
    Mux(WHEEL_A, Gpio), Dir(WHEEL_A, In), Pull(WHEEL_A, false),
    Mux(p(2, 16), Alt1), Mux(p(2, 17), Alt1),
    Mux(p(1, 0), Alt1), Mux(p(1, 1), Alt1), Mux(p(1, 2), Alt1), Mux(p(1, 3), Alt1),
    Mux(p(2, 9), Alt1),
    Mux(BLUETOOTH_POWER, Gpio), Dir(BLUETOOTH_POWER, Out), Drive(BLUETOOTH_POWER, Low),
    Mux(WHEEL_B, Gpio), Dir(WHEEL_B, In), Pull(WHEEL_B, false),
    Mux(WHEEL_B, Gpio), Dir(WHEEL_B, In), Pull(WHEEL_B, false),
    // Stock leaves the wheel's B pin on function 1 here; key init (keys::INIT)
    // returns it to GPIO.
    Mux(WHEEL_B, Alt1),
    Mux(DAC_ENABLE_B, Gpio), Dir(DAC_ENABLE_B, In), Pull(DAC_ENABLE_B, false),
    Mux(DAC_MUTE, Gpio), Dir(DAC_MUTE, Out), Drive(DAC_MUTE, High),
    Mux(DAC_ENABLE_A, Gpio), Dir(DAC_ENABLE_A, Out), Drive(DAC_ENABLE_A, High),
    Mux(p(0, 14), Gpio), Dir(p(0, 14), Out), Drive(p(0, 14), High),
    Mux(DAC_MUTE, Gpio), Dir(DAC_MUTE, Out), Drive(DAC_MUTE, High),
    Mux(AMP_ENABLE, Gpio), Dir(AMP_ENABLE, Out), Drive(AMP_ENABLE, Low),
];

/// Lets go of the power rail. The player turns off once the power key is up.
pub fn release_power(bus: &mut impl Bus) {
    gpio::drive(bus, POWER_HOLD, Level::Low);
}
