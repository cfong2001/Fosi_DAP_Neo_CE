//! I2C0, the control bus of the CS43198 DAC.
//!
//! [`init`] is stock's bus select (module 0, 0x0306021c) for bus 0 at
//! 400 kHz, checked against stock in `tests/stock_oracle.rs`. Stock runs it
//! before every transfer and then moves the bytes from the I2C interrupt.
//! This driver sets the bus up once and polls the pending-event register
//! instead, as NeoPod does on the same board (`board/dac.c`), so it needs
//! no interrupt handler. The bus also carries the real-time clock
//! (`crate::rtc`), which stock runs at 200 kHz: [`set_speed`] changes the
//! divider around its transfers, and [`read_into`] reads its registers in
//! one transfer.

use neo_hal_regs::{Bus, grf, i2c0, masked_write};

use crate::clock::{self, MicroDelay};
use crate::gpio::{self, Function, Pin};

pub const SCL: Pin = Pin::new(2, 10);
pub const SDA: Pin = Pin::new(2, 11);
/// Stock's bus speed for the DAC (dac_write, 0x03060cf6).
pub const BUS_KHZ: u32 = 400;

const ENABLE: u32 = 1 << 0;
/// Mode 1: send the address in MRXADDR, then receive.
const RECEIVE: u32 = 1 << 1;
const START: u32 = 1 << 3;
const STOP: u32 = 1 << 4;
/// Answer the last received byte with NAK, as a single-byte read needs.
const NAK_LAST: u32 = 1 << 5;
const TX_DONE: u32 = 1 << 2;
const RX_DONE: u32 = 1 << 3;
const START_DONE: u32 = 1 << 4;
const STOP_DONE: u32 = 1 << 5;
const NAK: u32 = 1 << 6;
const ALL_PENDING: u32 = 0x7F;
const ADDRESS_VALID: u32 = 1 << 24;
/// Polls of the pending register before a stage counts as stuck: tens of
/// milliseconds on the device, against about 0.2 ms for a DAC write.
const POLLS: u32 = 100_000;
const TX_BYTES: usize = 4 * i2c0::TXDATA.len();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// A start, transmit, receive or stop never completed.
    Timeout,
    /// The device did not acknowledge.
    Nak,
}

/// The I2C0 group in the GRF, the pins, the clock, a reset pulse and the
/// divider for [`BUS_KHZ`], in stock's order.
pub fn init(bus: &mut impl MicroDelay, pclk_hz: u32) {
    bus.write(grf::IOMUX_CON, masked_write(0x3, 0));
    gpio::mux(bus, SCL, Function::Alt1);
    gpio::mux(bus, SDA, Function::Alt1);
    clock::gate(bus, clock::I2C0_GATE, true);
    clock::reset_settled(bus, clock::I2C0_RESET, true);
    bus.delay_ms(1);
    clock::reset_settled(bus, clock::I2C0_RESET, false);
    bus.write(i2c0::CON, 0);
    bus.write(i2c0::CLKDIV, divider(pclk_hz, BUS_KHZ));
    bus.write(i2c0::CON, ENABLE);
}

/// CLKDIV for `khz`: SCL = PCLK / (8 x (low + 1 + high + 1)), rounded to
/// the next slower setting and split as stock splits it (0x030603a4).
/// Keeps the bus at most [`BUS_KHZ`] with pclk at `pclk_hz`: around a
/// clock change, with the bus idle.
pub fn retime(bus: &mut impl Bus, pclk_hz: u32) {
    bus.write(i2c0::CLKDIV, divider(pclk_hz, BUS_KHZ));
}

#[inline(always)]
pub fn divider(pclk_hz: u32, khz: u32) -> u32 {
    let total = (pclk_hz / 1000).div_ceil(8 * khz).saturating_sub(2);
    (total / 2) | (total.div_ceil(2) << 16)
}

/// Sends `bytes` to the device at `address`, the 8-bit address byte.
pub fn write(bus: &mut impl Bus, address: u8, bytes: &[u8]) -> Result<(), Error> {
    let sent = start(bus, 0).and_then(|()| transmit(bus, address, bytes));
    let stopped = stop(bus);
    sent.and(stopped)
}

/// Sends `bytes` (a register address), then reads one byte back.
pub fn read(bus: &mut impl Bus, address: u8, bytes: &[u8]) -> Result<u8, Error> {
    let mut value = [0];
    read_into(bus, address, bytes, &mut value)?;
    Ok(value[0])
}

/// The bus at `khz`: the divider only, as the bus is already set up.
pub fn set_speed(bus: &mut impl Bus, pclk_hz: u32, khz: u32) {
    bus.write(i2c0::CLKDIV, divider(pclk_hz, khz));
}

/// Sends `bytes` (a register address), then reads `out.len()` bytes back
/// in one transfer, at most 32.
pub fn read_into(
    bus: &mut impl Bus,
    address: u8,
    bytes: &[u8],
    out: &mut [u8],
) -> Result<(), Error> {
    assert!(
        out.len() <= 4 * i2c0::RXDATA.len(),
        "an I2C read holds at most 32 bytes"
    );
    write(bus, address, bytes)?;
    bus.write(i2c0::IPD, ALL_PENDING);
    bus.write(i2c0::IEN, 0);
    bus.write(i2c0::MRXADDR, ADDRESS_VALID | address as u32 | 1);
    bus.write(i2c0::MRXRADDR, 0);
    let received = start(bus, RECEIVE).and_then(|()| {
        bus.write(i2c0::IPD, ALL_PENDING);
        bus.write(i2c0::CON, ENABLE | RECEIVE | NAK_LAST);
        bus.write(i2c0::MRXCNT, out.len() as u32);
        wait(bus, RX_DONE)?;
        for (i, chunk) in out.chunks_mut(4).enumerate() {
            let word = bus.read(i2c0::RXDATA[i]).to_le_bytes();
            chunk.copy_from_slice(&word[..chunk.len()]);
        }
        Ok(())
    });
    let stopped = stop(bus);
    received.and(stopped)
}

fn start(bus: &mut impl Bus, mode: u32) -> Result<(), Error> {
    bus.write(i2c0::IPD, ALL_PENDING);
    bus.write(i2c0::CON, ENABLE | mode | START);
    wait(bus, START_DONE)?;
    bus.write(i2c0::IPD, START_DONE);
    bus.write(i2c0::CON, ENABLE | mode);
    Ok(())
}

fn transmit(bus: &mut impl Bus, address: u8, bytes: &[u8]) -> Result<(), Error> {
    let count = bytes.len() + 1;
    assert!(
        count <= TX_BYTES,
        "an I2C write holds at most {TX_BYTES} bytes"
    );
    let mut frame = [0; TX_BYTES];
    frame[0] = address;
    frame[1..count].copy_from_slice(bytes);
    for (reg, word) in i2c0::TXDATA
        .iter()
        .zip(frame.chunks_exact(4))
        .take(count.div_ceil(4))
    {
        bus.write(
            *reg,
            u32::from_le_bytes([word[0], word[1], word[2], word[3]]),
        );
    }
    bus.write(i2c0::IPD, ALL_PENDING);
    bus.write(i2c0::MTXCNT, count as u32);
    if wait(bus, TX_DONE | NAK)? & NAK != 0 {
        return Err(Error::Nak);
    }
    Ok(())
}

fn stop(bus: &mut impl Bus) -> Result<(), Error> {
    bus.write(i2c0::IPD, ALL_PENDING);
    bus.write(i2c0::CON, ENABLE | STOP);
    let stopped = wait(bus, STOP_DONE).map(|_| ());
    bus.write(i2c0::IPD, ALL_PENDING);
    bus.write(i2c0::CON, 0);
    stopped
}

/// Polls until any of `events` is pending and returns the pending bits.
fn wait(bus: &mut impl Bus, events: u32) -> Result<u32, Error> {
    for _ in 0..POLLS {
        let pending = bus.read(i2c0::IPD);
        if pending & events != 0 {
            return Ok(pending);
        }
    }
    Err(Error::Timeout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn divider_matches_stock_and_neopod() {
        // Stock's 24 MHz pclk at 400 kHz (tests/stock/i2c_select.txt).
        assert_eq!(divider(24_000_000, 400), 0x0003_0003);
        // NeoPod's formula, odd totals put the extra count in the high half.
        assert_eq!(divider(48_000_000, 400), 0x0007_0006);
        assert_eq!(divider(1_000_000, 400), 0);
    }
}
