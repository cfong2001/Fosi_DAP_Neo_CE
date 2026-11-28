//! The backlight: PWM0 channel 0 on GPIO2.4.
//!
//! Stock order and words (module 0): `on` is 0x03064972, which starts the
//! channel (0x03061078) and sets its level (0x03061144); `off` is 0x0306499e
//! (0x030610e0). The PWM runs at 1 kHz. Its duty register holds the low
//! time, so a smaller percentage is a brighter screen; stock's five
//! brightness settings map to [`LOW_PERCENT`].
//!
//! NeoPod drives the same pin at 10 kHz and switches to a plain GPIO high at
//! full brightness. This follows stock instead, because the oracle can check
//! it and stock's 1 kHz is what every Neo ships with.

use neo_hal_regs::{Bus, pwm0};

use crate::board::BACKLIGHT;
use crate::clock::{self, PWM0_GATE, PWM0_RESET};
use crate::gpio::{self, Direction, Function, Level};

/// Low-time percentage for stock's settings 20 % to 100 % (table 0x03005762).
pub const LOW_PERCENT: [u32; 5] = [90, 80, 70, 40, 1];

const PWM_HZ: u32 = 1000;

/// Starts the PWM and sets the level. `low_percent` must be 1 to 99, the
/// range stock accepts.
pub fn on(bus: &mut impl Bus, pclk_hz: u32, low_percent: u32) {
    assert!((1..=99).contains(&low_percent));
    clock::gate(bus, PWM0_GATE, true);
    clock::reset(bus, PWM0_RESET, true);
    bus.delay_ms(1);
    clock::reset(bus, PWM0_RESET, false);
    bus.modify(pwm0::CTRL, |ctrl| ctrl | pwm0::CTRL_ENABLE.mask());
    gpio::mux(bus, BACKLIGHT, Function::Alt1);
    gpio::direction(bus, BACKLIGHT, Direction::Out);

    let period = pclk_hz / PWM_HZ;
    bus.write(pwm0::DUTY, low_percent * period / 100);
    bus.write(pwm0::CNT, 0);
    bus.write(pwm0::PERIOD, period);
    let continuous = pwm0::CTRL_SCALE.bits(1) | pwm0::CTRL_MODE.bits(1) | pwm0::CTRL_ENABLE.mask();
    bus.write(pwm0::CTRL, continuous);
}

/// Stops the PWM, closes its clock and drives the pin low (dark).
pub fn off(bus: &mut impl Bus) {
    bus.modify(pwm0::CTRL, |ctrl| ctrl & !pwm0::CTRL_ENABLE.mask());
    clock::gate(bus, PWM0_GATE, false);
    gpio::mux(bus, BACKLIGHT, Function::Gpio);
    gpio::direction(bus, BACKLIGHT, Direction::Out);
    gpio::drive(bus, BACKLIGHT, Level::Low);
}
