//! The backlight: PWM0 channel 0 on GPIO2.4.
//!
//! Stock order and words (module 0): `on` is 0x03064972, which starts the
//! channel (0x03061078) and sets its level (0x03061144); `off` is 0x0306499e
//! (0x030610e0). The PWM runs at 1 kHz. Its duty register holds the low
//! time, so a smaller percentage is a brighter screen; stock's five
//! brightness settings map to [`LOW_PERCENT`].
//!
//! [`Backlight::start`] runs stock's start once, at boot, with the screen
//! dark. From then on only the duty register changes: a new level, a wake,
//! the dim stage before the screen goes off and the dark screen itself are
//! each a fade of [`FADE_MS`] along a perceptual curve ([`lit`]), a step a
//! millisecond. Stock instead resets the PWM, waits 1 ms and starts it
//! again on every change and every wake, and switches it off when the
//! screen goes dark. The dark screen here is a low time of the whole
//! period: the pin stays low, as stock's off leaves it. [`off`] stays for
//! switch-off.
//!
//! The PWM stays at stock's 1 kHz. The Rockchip SDK's backlight service
//! uses 4 kHz and NeoPod 10 kHz, but neither on a traced Neo: the LED
//! driver behind GPIO2.4 is not identified, so its PWM input range is not
//! known, and 1 kHz is the only rate shown to work on every Neo shipped.
//! [`PWM_HZ`] is the one place to change after a check on the hardware.

use neo_hal_regs::{Bus, pwm0};

use crate::board::BACKLIGHT;
use crate::clock::{self, PWM0_GATE, PWM0_RESET};
use crate::gpio::{self, Direction, Function, Level};

/// Low-time percentage for stock's settings 20 % to 100 % (table 0x03005762).
pub const LOW_PERCENT: [u32; 5] = [90, 80, 70, 40, 1];

pub const PWM_HZ: u32 = 1000;

/// A fade's length: from dark to the set level, back, or between levels.
pub const FADE_MS: u32 = 150;
/// The dim stage's light, as a share of the set level's (percent).
pub const DIM_PERCENT: u32 = 30;

/// Positions on the perceptual curve: 0 is dark, [`FULL`] the whole period
/// lit. A position is the light's perceived level, the duty its 2.2 power.
pub const DARK: u32 = 0;
pub const FULL: u32 = 4096;
/// The curve's steps for [`level`].
pub const LEVELS: u32 = 16;
/// The lowest step: 1 % lit, the least stock's level function accepts.
const FLOOR: u32 = 505;

/// Light (of 65,536) at each sixteenth of [`FULL`]: round(65,536 x
/// (i / 16)^2.2). Between them the curve is linear.
const CURVE: [u32; 17] = [
    0, 147, 676, 1648, 3104, 5072, 7574, 10632, 14263, 18482, 23303, 28740, 34803, 41504, 48854,
    56861, 65536,
];
const ONE: u32 = 65536;

/// The light at `position`, of 65,536.
pub fn lit(position: u32) -> u32 {
    let position = position.min(FULL);
    let (i, f) = ((position / 256) as usize, position % 256);
    if i == CURVE.len() - 1 {
        return ONE;
    }
    CURVE[i] + (CURVE[i + 1] - CURVE[i]) * f / 256
}

/// The lowest position whose light is at least `light` (of 65,536).
pub fn position_of(light: u32) -> u32 {
    let (mut low, mut high) = (DARK, FULL);
    while low < high {
        let mid = (low + high) / 2;
        if lit(mid) >= light {
            high = mid;
        } else {
            low = mid + 1;
        }
    }
    low
}

/// The position of a brightness from 0 to 100: one of [`LEVELS`] steps
/// equally spaced in perceived light, from 1 % lit to all of it. The
/// settings slider can map to this in place of stock's five steps.
pub fn level(percent: u32) -> u32 {
    let step = (percent.min(100) * (LEVELS - 1) + 50) / 100;
    FLOOR + (FULL - FLOOR) * step / (LEVELS - 1)
}

/// The position of one of stock's low-time percentages (1 to 99).
pub fn position_for_low(low_percent: u32) -> u32 {
    position_of((100 - low_percent.min(100)) * ONE / 100)
}

/// The dim stage of `position`: [`DIM_PERCENT`] of its light.
pub fn dimmed(position: u32) -> u32 {
    position_of(lit(position) * DIM_PERCENT / 100)
}

/// The low time, in PWM clocks, that gives `position`.
pub fn low_time(period: u32, position: u32) -> u32 {
    period - (u64::from(period) * u64::from(lit(position)) / u64::from(ONE)) as u32
}

/// The backlight after [`Backlight::start`]: a fade from one position to
/// another, written a duty at a time.
pub struct Backlight {
    period: u32,
    from: u32,
    to: u32,
    since: u32,
    duty: u32,
}

impl Backlight {
    /// Stock's start, dark: every access of [`on`] but the duty's value.
    pub fn start(bus: &mut impl Bus, pclk_hz: u32) -> Self {
        let period = pclk_hz / PWM_HZ;
        enable(bus, period, period);
        Self {
            period,
            from: DARK,
            to: DARK,
            since: 0,
            duty: period,
        }
    }

    /// Fades to `to` from where the light is at `now`, over [`FADE_MS`].
    /// The same target again changes nothing.
    pub fn aim(&mut self, to: u32, now: u32) {
        if to != self.to {
            self.from = self.at(now);
            self.to = to;
            self.since = now;
        }
    }

    /// The position at `now`.
    pub fn at(&self, now: u32) -> u32 {
        let elapsed = now.wrapping_sub(self.since);
        if elapsed >= FADE_MS {
            return self.to;
        }
        let (from, to) = (self.from as i64, self.to as i64);
        (from + (to - from) * i64::from(elapsed) / i64::from(FADE_MS)) as u32
    }

    /// Writes the duty for `now` if it changed: the one register a change
    /// of light touches.
    #[inline(always)]
    pub fn tick(&mut self, bus: &mut impl Bus, now: u32) {
        let duty = low_time(self.period, self.at(now));
        if duty != self.duty {
            bus.write(pwm0::DUTY, duty);
            self.duty = duty;
        }
    }

    /// Keeps [`PWM_HZ`] and the light after pclk changed to `pclk_hz`.
    pub fn retime(&mut self, bus: &mut impl Bus, pclk_hz: u32, now: u32) {
        self.period = pclk_hz / PWM_HZ;
        bus.write(pwm0::PERIOD, self.period);
        self.duty = !0;
        self.tick(bus, now);
    }

    /// The position faded to.
    pub fn target(&self) -> u32 {
        self.to
    }
}

/// Lights the screen at once at a stock low-time percentage, from a PWM
/// [`Backlight::start`] or [`on`] started: the duty alone. For the update
/// path, which runs before the main loop fades anything in.
pub fn show(bus: &mut impl Bus, low_percent: u32) {
    let period = bus.read(pwm0::PERIOD);
    bus.write(pwm0::DUTY, low_time(period, position_for_low(low_percent)));
}

/// Stock's start and level. `low_percent` must be 1 to 99, the range
/// stock accepts.
pub fn on(bus: &mut impl Bus, pclk_hz: u32, low_percent: u32) {
    assert!((1..=99).contains(&low_percent));
    let period = pclk_hz / PWM_HZ;
    enable(bus, period, low_percent * period / 100);
}

/// Stock's start (0x03064972) with `duty` as the low time.
fn enable(bus: &mut impl Bus, period: u32, duty: u32) {
    clock::gate(bus, PWM0_GATE, true);
    clock::reset(bus, PWM0_RESET, true);
    bus.delay_ms(1);
    clock::reset(bus, PWM0_RESET, false);
    bus.modify(pwm0::CTRL, |ctrl| ctrl | pwm0::CTRL_ENABLE.mask());
    gpio::mux(bus, BACKLIGHT, Function::Alt1);
    gpio::direction(bus, BACKLIGHT, Direction::Out);

    bus.write(pwm0::DUTY, duty);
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

#[cfg(test)]
mod tests {
    use super::*;
    use neo_hal_regs::fake::Recorder;
    use std::vec::Vec;

    #[test]
    fn the_curve_is_gamma_2_2() {
        for (i, &light) in CURVE.iter().enumerate() {
            let want = 65536.0 * (i as f64 / 16.0).powf(2.2);
            assert!((f64::from(light) - want).abs() <= 0.5, "step {i}");
        }
        for position in 0..FULL {
            assert!(lit(position) <= lit(position + 1));
        }
        assert_eq!((lit(DARK), lit(FULL)), (0, ONE));
    }

    #[test]
    fn levels_span_one_percent_to_full_evenly() {
        assert_eq!(level(100), FULL);
        // 1 % lit, to the curve's rounding.
        assert!((655..=665).contains(&lit(level(0))), "{}", lit(level(0)));
        let steps: Vec<u32> = (0..=100).map(level).collect();
        let mut distinct = steps.clone();
        distinct.dedup();
        assert_eq!(distinct.len(), LEVELS as usize);
        for pair in distinct.windows(2) {
            let gap = pair[1] - pair[0];
            assert!((239..=240).contains(&gap), "{gap}");
        }
    }

    #[test]
    fn stocks_levels_keep_their_light() {
        let period = 51_428;
        for low in LOW_PERCENT {
            let ours = low_time(period, position_for_low(low));
            let stock = low * period / 100;
            assert!(
                ours <= stock && stock - ours <= period / 400,
                "{low}: {ours} {stock}"
            );
        }
        assert_eq!(low_time(period, DARK), period);
        assert_eq!(low_time(period, FULL), 0);
    }

    #[test]
    fn the_dim_stage_is_thirty_percent_of_the_light() {
        for low in LOW_PERCENT {
            let set = position_for_low(low);
            let dim = lit(dimmed(set));
            let want = lit(set) * DIM_PERCENT / 100;
            assert!(dim >= want && dim - want <= 300, "{low}");
        }
    }

    #[test]
    fn a_fade_takes_its_time_and_writes_only_the_duty() {
        let mut bus = Recorder::new();
        let mut light = Backlight::start(&mut bus, 51_428_571);
        bus.events.clear();
        let to = position_for_low(LOW_PERCENT[2]);
        light.aim(to, 1000);
        let mut last = u32::MAX;
        for now in 1000..=1000 + FADE_MS + 5 {
            light.tick(&mut bus, now);
            let duty = low_time(51_428, light.at(now));
            assert!(duty <= last);
            last = duty;
        }
        assert_eq!(light.at(1000 + FADE_MS / 2), to / 2);
        assert_eq!(light.at(1000 + FADE_MS), to);
        let text = bus.text();
        assert!(
            text.lines().all(|l| l.starts_with("w 0x400f0008")),
            "{text}"
        );
        assert!(text.lines().count() >= FADE_MS as usize - 1);
        // Aiming again at the same target restarts nothing.
        light.aim(to, 2000);
        assert_eq!(light.at(2000), to);
    }
}
