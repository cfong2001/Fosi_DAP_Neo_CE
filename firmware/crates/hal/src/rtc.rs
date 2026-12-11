//! The real-time clock: a PCF8563-compatible chip at 8-bit address 0xA2 on
//! I2C0, the bus the DAC uses. Stock talks to it at 200 kHz and puts the
//! bus back for the DAC afterwards.
//!
//! [`read`] is stock's read (module 0, 0x0306153a): nine bytes from
//! register 2, seconds to years in BCD, with stock's masks (the VL bit,
//! the century bit and the weekday are ignored). [`set`] is stock's write
//! (0x030614d4 with 0): seven bytes to register 2. [`start`] is the same
//! routine with 1: control 1 cleared, which starts the oscillator. If the
//! chip holds an invalid time, stock's boot check (0x03062024) writes
//! [`DEFAULT`]. `tests/stock_oracle.rs` checks the frames against
//! `tests/stock/rtc.txt`.
//!
//! One departure: stock writes weekday 1 with its default, 2026-06-26,
//! which is a Friday. [`encode`] writes the real weekday. Nothing reads it.

use neo_hal_regs::Bus;

use crate::i2c::{self, Error};
pub use neo_core::calendar::{DateTime, weekday};

/// The chip's 8-bit address byte.
pub const ADDRESS: u8 = 0xA2;
/// Stock's bus speed for the clock.
pub const BUS_KHZ: u32 = 200;
const SECONDS: u8 = 2;
const CONTROL_1: u8 = 0;

/// Stock's time for a chip that lost power: 2026-06-26 12:00:00.
pub const DEFAULT: DateTime = DateTime {
    year: 2026,
    month: 6,
    day: 26,
    hour: 12,
    minute: 0,
    second: 0,
};

const fn bcd(value: u8) -> u8 {
    (value >> 4) * 10 + (value & 0x0F)
}

const fn to_bcd(value: u8) -> u8 {
    ((value / 10) << 4) | (value % 10)
}

/// Registers 2 to 8 to a time, with stock's masks.
pub fn decode(raw: &[u8]) -> DateTime {
    DateTime {
        second: bcd(raw[0] & 0x7F),
        minute: bcd(raw[1] & 0x7F),
        hour: bcd(raw[2] & 0x3F),
        day: bcd(raw[3] & 0x3F),
        month: bcd(raw[5] & 0x1F),
        year: 2000 + u16::from(bcd(raw[6])),
    }
}

/// A time to registers 2 to 8.
pub fn encode(t: &DateTime) -> [u8; 7] {
    [
        to_bcd(t.second),
        to_bcd(t.minute),
        to_bcd(t.hour),
        to_bcd(t.day),
        weekday(t.year, t.month, t.day),
        to_bcd(t.month),
        to_bcd((t.year % 100) as u8),
    ]
}

/// Runs `f` with the bus at the clock's speed, then puts the DAC's back.
fn at_clock_speed<B: Bus, T>(bus: &mut B, pclk_hz: u32, f: impl FnOnce(&mut B) -> T) -> T {
    i2c::set_speed(bus, pclk_hz, BUS_KHZ);
    let result = f(bus);
    i2c::set_speed(bus, pclk_hz, i2c::BUS_KHZ);
    result
}

/// The chip's time, as stock reads it.
pub fn read(bus: &mut impl Bus, pclk_hz: u32) -> Result<DateTime, Error> {
    let mut raw = [0; 9];
    at_clock_speed(bus, pclk_hz, |bus| {
        i2c::read_into(bus, ADDRESS, &[SECONDS], &mut raw)
    })?;
    Ok(decode(&raw))
}

/// Starts the oscillator: control 1 cleared.
pub fn start(bus: &mut impl Bus, pclk_hz: u32) -> Result<(), Error> {
    at_clock_speed(bus, pclk_hz, |bus| {
        i2c::write(bus, ADDRESS, &[CONTROL_1, 0])
    })
}

/// Writes `t` to the chip, once more if the first write fails, as stock
/// does.
pub fn set(bus: &mut impl Bus, pclk_hz: u32, t: &DateTime) -> Result<(), Error> {
    let mut frame = [SECONDS; 8];
    frame[1..].copy_from_slice(&encode(t));
    at_clock_speed(bus, pclk_hz, |bus| {
        i2c::write(bus, ADDRESS, &frame).or_else(|_| i2c::write(bus, ADDRESS, &frame))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_masks_as_stock_does() {
        // tests/stock/rtc.txt: both reads give 2026-12-04 15:42:07.
        let t = DateTime {
            year: 2026,
            month: 12,
            day: 4,
            hour: 15,
            minute: 42,
            second: 7,
        };
        assert_eq!(decode(&[0x07, 0x42, 0x15, 0x04, 0x05, 0x12, 0x26]), t);
        assert_eq!(decode(&[0x87, 0xC2, 0xD5, 0xC4, 0xFD, 0x92, 0x26]), t);
        assert!(!decode(&[0; 7]).valid());
    }

    #[test]
    fn encode_matches_stock_frames() {
        let t = DateTime {
            year: 2027,
            month: 1,
            day: 31,
            hour: 23,
            minute: 59,
            second: 58,
        };
        assert_eq!(encode(&t), [0x58, 0x59, 0x23, 0x31, 0x00, 0x01, 0x27]);
        // Stock writes weekday 1 for its default; 2026-06-26 is a Friday.
        assert_eq!(encode(&DEFAULT), [0x00, 0x00, 0x12, 0x26, 0x05, 0x06, 0x26]);
    }
}
