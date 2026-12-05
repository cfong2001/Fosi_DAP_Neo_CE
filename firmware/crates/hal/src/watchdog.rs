//! The watchdog: the player's guard against a hang, and the chip reset
//! that ends a stock update.
//!
//! Stock starts the watchdog at boot (0x030612a4 from the boot thread at
//! 0x030621e8) with a timeout of 2^29 pclk cycles, restarts it from 114
//! places across its modules (0x030611e0), and its interrupt handler
//! (0x03061296) only logs and spins, so a second timeout resets the chip.
//! After its installer succeeds it sets the shortest timeout and spins
//! (module 21 0x0307d434). [`start`] is stock's start with any timeout,
//! [`reset_soon`] that start with the shortest.

use neo_hal_regs::{Bus, wdt};

use crate::clock::{self, Line};

pub const GATE: Line = Line(0x8F);
pub const RESET: Line = Line(0x1F);
/// The watchdog's interrupt line, IRQ 24, as a vector.
pub const VECTOR: u8 = 40;
/// Stock's control word: interrupt first, then reset on a second timeout
/// (bit 1), and the reset pulse length (bits 4:2). Bit 0 enables.
const CONTROL: u32 = 0x16;
const ENABLE: u32 = 1;
/// 2^16 pclk cycles, what module 21 writes before it spins: 1.3 ms at
/// 51.4 MHz.
pub const SHORTEST: u32 = 0;
/// Stock's 2^29 pclk cycles: 10.4 s at 51.4 MHz to the interrupt, as
/// long again to the reset. Long enough for the longest work the main
/// loop does in one pass (a large cover's decode).
pub const GUARD: u32 = 0xD;
const RESTART: u32 = 0x76;

/// Starts the watchdog as stock does, with a timeout of 2^(16 + `torr`)
/// pclk cycles to the interrupt and as many again to the reset.
pub fn start(bus: &mut impl Bus, torr: u32) {
    clock::gate(bus, GATE, true);
    clock::reset(bus, RESET, true);
    bus.delay_ms(1);
    clock::reset(bus, RESET, false);
    bus.write(wdt::CR, CONTROL);
    bus.write(wdt::TORR, torr);
    feed(bus);
    bus.write(wdt::CR, CONTROL | ENABLE);
}

/// Starts the count again (stock 0x030611e0), which also clears the
/// interrupt.
pub fn feed(bus: &mut impl Bus) {
    bus.write(wdt::CRR, RESTART);
}

/// Stops the count: the SDK's watchdog close gates its clock, as the
/// enable bit cannot be cleared.
pub fn stop(bus: &mut impl Bus) {
    clock::gate(bus, GATE, false);
}

/// Starts the watchdog with the shortest timeout; the caller then waits
/// for the reset. With interrupts off the first timeout's interrupt is
/// never taken and the second resets the chip, as stock's handler
/// (0x03061296) never clears it either.
pub fn reset_soon(bus: &mut impl Bus) {
    start(bus, SHORTEST);
}

#[cfg(test)]
mod tests {
    use super::*;
    use neo_hal_regs::cru;
    use neo_hal_regs::fake::{Event, Recorder};

    fn started(torr: u32) -> [Event; 8] {
        // 0x030612a4: gate 0x8F on, reset 0x1F held for 1 ms, CR 0x16,
        // TORR, restart, enable.
        [
            Event::Write(cru::CLKGATE[8], 0x8000_0000),
            Event::Write(cru::SOFTRST[1], 0x8000_8000),
            Event::Delay(1),
            Event::Write(cru::SOFTRST[1], 0x8000_0000),
            Event::Write(wdt::CR, 0x16),
            Event::Write(wdt::TORR, torr),
            Event::Write(wdt::CRR, 0x76),
            Event::Write(wdt::CR, 0x17),
        ]
    }

    #[test]
    fn reset_is_stocks_start_with_the_shortest_timeout() {
        let mut bus = Recorder::new();
        reset_soon(&mut bus);
        // Module 21's 0 instead of stock's 0xD.
        assert_eq!(bus.events, started(0));
    }

    #[test]
    fn the_guard_feeds_and_stops() {
        let mut bus = Recorder::new();
        start(&mut bus, GUARD);
        feed(&mut bus);
        stop(&mut bus);
        let mut want = started(0xD).to_vec();
        want.push(Event::Write(wdt::CRR, 0x76));
        want.push(Event::Write(cru::CLKGATE[8], 0x8000_8000));
        assert_eq!(bus.events, want);
    }
}
