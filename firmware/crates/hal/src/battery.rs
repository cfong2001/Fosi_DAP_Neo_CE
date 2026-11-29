//! The battery gauge: SARADC readings of the cell to a filtered voltage, a
//! percentage, and the low-battery shutdown.
//!
//! Stock reads the cell on SARADC channel 0 through a 2:1 divider against
//! a 2.5 V reference (module 0, 0x03064c0e: `reading * 2 * 2500 >> 10`
//! millivolts) and treats USB power as charging (0x030535bc). The rest is
//! this firmware's own: a slow exponential filter instead of stock's
//! two-sample average, a lithium-ion discharge curve instead of stock's
//! five levels, a percentage that does not climb back while discharging,
//! and a shutdown that needs the cell low for [`LOW_SAMPLES`] samples in a
//! row, so one sag under a load peak does not switch the player off.

use neo_hal_regs::{Bus, grf};

/// USB power is present: stock's test for charging (0x030535bc).
pub fn usb_power(bus: &mut impl Bus) -> bool {
    bus.read(grf::STATUS) & grf::STATUS_USB_POWER.mask() != 0
}

/// Stock's conversion of a channel 0 reading to millivolts at the cell.
pub fn millivolts(reading: u32) -> u32 {
    ((reading & 0x3FF) * 2 * 2500) >> 10
}

/// Readings under this are not a cell: a missing battery, a wrong channel
/// or a fault. They neither move the gauge nor count toward a shutdown, so
/// a mistake in the channel shows no battery instead of switching off.
pub const PLAUSIBLE_MV: u32 = 2_800;
/// Under this the cell is low: a shutdown after [`LOW_SAMPLES`] samples.
pub const SHUTDOWN_MV: u32 = 3_350;
/// Consecutive low samples before a shutdown (10 s at 10 samples a second).
pub const LOW_SAMPLES: u16 = 100;
/// The filter's weight on a new sample, as a shift: 1/16, a time constant
/// of about 1.6 s at 10 samples a second.
const SHIFT: u32 = 4;
/// On USB the charger lifts the cell's voltage; this much comes off before
/// the curve, so the percentage does not jump at plug-in.
const CHARGE_LIFT_MV: u32 = 100;

/// Open-circuit voltage of a lithium-ion cell against charge, in mV and
/// percent. Linear between points.
const CURVE: [(u32, u8); 11] = [
    (3_350, 0),
    (3_550, 5),
    (3_680, 12),
    (3_740, 25),
    (3_780, 37),
    (3_820, 50),
    (3_870, 62),
    (3_930, 74),
    (4_000, 85),
    (4_090, 94),
    (4_180, 100),
];

/// The percentage a cell voltage means.
pub fn percent(mv: u32) -> u8 {
    let (first, last) = (CURVE[0], CURVE[CURVE.len() - 1]);
    if mv <= first.0 {
        return first.1;
    }
    if mv >= last.0 {
        return last.1;
    }
    let i = CURVE
        .iter()
        .position(|&(v, _)| v > mv)
        .unwrap_or(CURVE.len() - 1);
    let ((v0, p0), (v1, p1)) = (CURVE[i - 1], CURVE[i]);
    let span = u32::from(p1 - p0);
    (u32::from(p0) + (mv - v0) * span / (v1 - v0)) as u8
}

/// What the gauge shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reading {
    pub millivolts: u32,
    pub percent: u8,
    pub charging: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Gauge {
    /// The filtered voltage, in mV << SHIFT; 0 until a plausible sample.
    filtered: u32,
    shown: u8,
    charging: bool,
    low: u16,
}

impl Gauge {
    /// One sample: a channel 0 reading and whether USB power is present.
    pub fn sample(&mut self, reading: u32, usb: bool) {
        let mv = millivolts(reading);
        if mv < PLAUSIBLE_MV {
            return;
        }
        self.filtered = if self.filtered == 0 {
            mv << SHIFT
        } else {
            self.filtered - (self.filtered >> SHIFT) + mv
        };
        let mv = self.filtered >> SHIFT;
        let level = percent(if usb {
            mv.saturating_sub(CHARGE_LIFT_MV)
        } else {
            mv
        });
        // Discharging, the shown figure only falls: load changes move the
        // voltage both ways, the charge only one.
        self.shown = if usb || self.charging != usb || self.shown == 0 {
            level
        } else {
            level.min(self.shown)
        };
        self.charging = usb;
        self.low = if !usb && mv < SHUTDOWN_MV {
            self.low.saturating_add(1)
        } else {
            0
        };
    }

    /// `None` until a plausible sample has come in.
    pub fn reading(&self) -> Option<Reading> {
        (self.filtered != 0).then_some(Reading {
            millivolts: self.filtered >> SHIFT,
            percent: self.shown,
            charging: self.charging,
        })
    }

    /// The cell has stayed under [`SHUTDOWN_MV`] off USB long enough.
    pub fn must_shut_down(&self) -> bool {
        self.low >= LOW_SAMPLES
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The reading that gives `mv` through stock's conversion.
    fn reading(mv: u32) -> u32 {
        (mv << 10).div_ceil(5000)
    }

    #[test]
    fn conversion_is_stocks() {
        assert_eq!(millivolts(0), 0);
        assert_eq!(millivolts(1023), 4995);
        assert_eq!(millivolts(820), 4003);
    }

    #[test]
    fn curve_ends_and_interpolates() {
        assert_eq!(percent(3000), 0);
        assert_eq!(percent(4300), 100);
        assert_eq!(percent(3820), 50);
        assert_eq!(percent(3800), 43);
    }

    #[test]
    fn implausible_readings_show_nothing_and_never_shut_down() {
        let mut g = Gauge::default();
        for _ in 0..1000 {
            g.sample(0, false);
            g.sample(reading(2000), false);
        }
        assert_eq!(g.reading(), None);
        assert!(!g.must_shut_down());
    }

    #[test]
    fn discharging_figure_does_not_climb() {
        let mut g = Gauge::default();
        for _ in 0..200 {
            g.sample(reading(3900), false);
        }
        let before = g.reading().unwrap().percent;
        for _ in 0..200 {
            g.sample(reading(3950), false);
        }
        assert_eq!(g.reading().unwrap().percent, before);
        for _ in 0..200 {
            g.sample(reading(3950), true);
        }
        let charging = g.reading().unwrap();
        assert!(charging.charging);
        assert!(charging.percent < percent(3950));
    }

    #[test]
    fn shutdown_needs_a_sustained_low_off_usb() {
        let mut g = Gauge::default();
        for _ in 0..200 {
            g.sample(reading(3700), false);
        }
        // A short sag is not enough.
        for _ in 0..30 {
            g.sample(reading(3000), false);
        }
        assert!(!g.must_shut_down());
        for _ in 0..30 {
            g.sample(reading(3700), false);
        }
        assert!(!g.must_shut_down());
        // On USB it never shuts down.
        for _ in 0..500 {
            g.sample(reading(3100), true);
        }
        assert!(!g.must_shut_down());
        for _ in 0..500 {
            g.sample(reading(3100), false);
        }
        assert!(g.must_shut_down());
    }
}
