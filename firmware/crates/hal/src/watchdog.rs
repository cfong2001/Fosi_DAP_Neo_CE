//! The watchdog, used only for the chip reset that ends a stock update.
//!
//! Stock starts the watchdog at boot (0x030612a4 from the boot thread at
//! 0x030621e8) and, after its installer succeeds, sets the shortest
//! timeout and spins (module 21 0x0307d434), so the watchdog resets the
//! chip. This firmware never runs the watchdog otherwise, so [`reset_soon`]
//! does stock's start with that timeout already in place.

use neo_hal_regs::{Bus, wdt};

use crate::clock::{self, Line};

pub const GATE: Line = Line(0x8F);
pub const RESET: Line = Line(0x1F);
/// Stock's control word: interrupt first, then reset on a second timeout
/// (bit 1), and the reset pulse length (bits 4:2). Bit 0 enables.
const CONTROL: u32 = 0x16;
const ENABLE: u32 = 1;
/// 2^16 pclk cycles, what module 21 writes before it spins.
const SHORTEST: u32 = 0;
const RESTART: u32 = 0x76;

/// Starts the watchdog with the shortest timeout; the caller then waits
/// for the reset. With interrupts off the first timeout's interrupt is
/// never taken and the second resets the chip, as stock's handler
/// (0x03061296) never clears it either.
pub fn reset_soon(bus: &mut impl Bus) {
    clock::gate(bus, GATE, true);
    clock::reset(bus, RESET, true);
    bus.delay_ms(1);
    clock::reset(bus, RESET, false);
    bus.write(wdt::CR, CONTROL);
    bus.write(wdt::TORR, SHORTEST);
    bus.write(wdt::CRR, RESTART);
    bus.write(wdt::CR, CONTROL | ENABLE);
}

#[cfg(test)]
mod tests {
    use super::*;
    use neo_hal_regs::cru;
    use neo_hal_regs::fake::{Event, Recorder};

    #[test]
    fn reset_is_stocks_start_with_the_shortest_timeout() {
        let mut bus = Recorder::new();
        reset_soon(&mut bus);
        // 0x030612a4: gate 0x8F on, reset 0x1F held for 1 ms, CR 0x16,
        // TORR, restart, enable; TORR is module 21's 0 instead of 0xD.
        assert_eq!(
            bus.events,
            [
                Event::Write(cru::CLKGATE[8], 0x8000_0000),
                Event::Write(cru::SOFTRST[1], 0x8000_8000),
                Event::Delay(1),
                Event::Write(cru::SOFTRST[1], 0x8000_0000),
                Event::Write(wdt::CR, 0x16),
                Event::Write(wdt::TORR, 0),
                Event::Write(wdt::CRR, 0x76),
                Event::Write(wdt::CR, 0x17),
            ]
        );
    }
}
