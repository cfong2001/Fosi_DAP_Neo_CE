//! UART1, the line to the Bluetooth module, and the module's power pin.
//!
//! [`open`] is stock's UART1 open (module 0, 0x03053242, which calls the
//! generic configure 0x0305654e for channel 3 and the hardware init
//! 0x0305134c): UART1 on pin group A (GPIO2.16 and 2.17), its reset, gates
//! and clock, 115,200 baud 8N1 with divisor 13 from the 24 MHz clock
//! (1,500,000 / 115,200, 0.16% fast), FIFOs on, then the receive interrupt
//! enabled in IER. `tests/stock_oracle.rs` checks it access for access
//! against `tests/stock/bt_uart.txt`. Stock also installs a receive handler
//! on vector 0x29 (IRQ 25) and enables that line; this image leaves the
//! line off in the NVIC and drains the FIFO from the keys' handler
//! instead, so IER's bit only raises a line nothing takes.
//!
//! [`POWER_ON`] and [`POWER_OFF`] are stock's pin steps: module 21's
//! power-on (0x0307d1b6) drives GPIO2.7 high; its timeout path, the
//! supervisor's auto-off (0x030661fa) and the settings menu drive GPIO2.7,
//! then 2.17 and 2.16, low as outputs (`tests/stock/bt_power.txt`).

use neo_hal_regs::{Bus, cru, grf, uart1};

use crate::board::{BLUETOOTH_POWER, Step};
use crate::clock::{self, Line, MicroDelay};
use crate::gpio::{self, Direction, Function, Level, Pin};

/// UART1 group A: transmit on GPIO2.16, receive on GPIO2.17.
pub const TX: Pin = Pin::new(2, 16);
pub const RX: Pin = Pin::new(2, 17);
pub const BAUD: u32 = 115_200;
/// Stock's divisor constant: the UART clock (24 MHz) over 16.
pub const CLOCK_OVER_16: u32 = 1_500_000;

const UART1_RESET: Line = Line(0x08);
const UART1_GATE: Line = Line(0x1D);
const UART1_BUS_GATE: Line = Line(0x89);
const GROUP_A: u32 = 0x0200_0000;
const LINE_8N1: u32 = 3;
const DIVISOR_LATCH: u32 = 0x80;
const RESET_ALL: u32 = 7;
const RESET_FIFOS: u32 = 6;
const RX_INTERRUPT: u32 = 1;
const TX_NOT_FULL: u32 = 1 << 1;
const RX_NOT_EMPTY: u32 = 1 << 3;
/// Polls of USR before a byte counts as stuck: the FIFO drains a byte in
/// 87 us, so this is far past any real wait.
const POLLS: u32 = 20_000;

/// Stock's divisor for `baud`.
pub const fn divisor(baud: u32) -> u32 {
    CLOCK_OVER_16 / baud
}

/// The module powered: GPIO2.7 high.
#[rustfmt::skip]
pub const POWER_ON: &[Step] = &[
    Step::Mux(BLUETOOTH_POWER, Function::Gpio),
    Step::Dir(BLUETOOTH_POWER, Direction::Out),
    Step::Drive(BLUETOOTH_POWER, Level::High),
];

/// The module off and its UART pins driven low.
#[rustfmt::skip]
pub const POWER_OFF: &[Step] = &[
    Step::Mux(BLUETOOTH_POWER, Function::Gpio),
    Step::Dir(BLUETOOTH_POWER, Direction::Out),
    Step::Drive(BLUETOOTH_POWER, Level::Low),
    Step::Mux(RX, Function::Gpio), Step::Dir(RX, Direction::Out), Step::Drive(RX, Level::Low),
    Step::Mux(TX, Function::Gpio), Step::Dir(TX, Direction::Out), Step::Drive(TX, Level::Low),
];

/// Stock's UART1 open, register for register.
pub fn open(bus: &mut impl MicroDelay) {
    bus.write(grf::IOMUX_CON, GROUP_A);
    gpio::mux(bus, TX, Function::Alt1);
    gpio::mux(bus, RX, Function::Alt1);
    clock::reset_settled(bus, UART1_RESET, true);
    bus.delay_ms(1);
    clock::reset_settled(bus, UART1_RESET, false);
    clock::gate(bus, UART1_GATE, true);
    clock::gate(bus, UART1_BUS_GATE, true);
    bus.write(cru::CLKSEL9, 0x00C0_0040);
    bus.write(cru::CLKSEL9, 0x003F_0000);
    bus.write(uart1::SRR, RESET_ALL);
    bus.write(uart1::IER, 0);
    bus.write(uart1::DMASA, 1);
    bus.write(uart1::MCR, 0);
    bus.write(uart1::SFE, 1);
    bus.write(uart1::SRT, 0);
    bus.write(uart1::STET, 0);
    bus.write(uart1::LCR, LINE_8N1);
    bus.write(uart1::LCR, LINE_8N1 | DIVISOR_LATCH);
    let d = divisor(BAUD);
    bus.write(uart1::RBR, d & 0xFF);
    bus.write(uart1::IER, d >> 8 & 0xFF);
    bus.write(uart1::LCR, LINE_8N1);
    bus.write(uart1::SRR, RESET_FIFOS);
    bus.write(uart1::IER, RX_INTERRUPT);
}

/// Sends `bytes`, each once the transmit FIFO has room. False if it
/// stayed full.
pub fn send(bus: &mut impl Bus, bytes: &[u8]) -> bool {
    for &b in bytes {
        let mut polls = 0;
        while bus.read(uart1::USR) & TX_NOT_FULL == 0 {
            polls += 1;
            if polls >= POLLS {
                return false;
            }
        }
        bus.write(uart1::RBR, u32::from(b));
    }
    true
}

/// The next received byte, if the FIFO holds one.
pub fn receive(bus: &mut impl Bus) -> Option<u8> {
    (bus.read(uart1::USR) & RX_NOT_EMPTY != 0).then(|| bus.read(uart1::RBR) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn divisor_is_stocks_thirteen() {
        assert_eq!(divisor(BAUD), 13);
        // 24 MHz / (16 x 13) is 115,385 baud, 0.16% fast.
        assert_eq!(24_000_000 / (16 * 13), 115_384);
    }
}
