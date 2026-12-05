//! Core 1 as `neo-link`'s [`Port`]: its clock and reset, the mailbox, and
//! HIGHRAM, where its program and both control blocks live.
//!
//! Hold and release follow stock's reset-and-start routine (module 0,
//! 0x0306cb2c): open clock gate 2, hold reset line 0x32 with stock's 5 us
//! settling wait, load the program, wait 5 ms, then release the line, again
//! with the wait. `tests/stock_oracle.rs` checks this against stock recorded
//! under emulation. Stock also writes a 144-byte parameter page at
//! 0x01020000 and clears a ready word before the release; ABI v2 zeroes the
//! two control blocks there instead (core1/ABI.md, Load and start), and
//! [`Link::load`](neo_link::Link::load) does that between hold and release.
//!
//! Addresses are core 0's: the mailbox page goes to the [`Bus`](neo_hal_regs::Bus) as
//! registers, everything else to [`SharedMemory`].

use neo_hal_regs::{Reg, SharedMemory, mbox};
use neo_link::Port;

use crate::clock::{self, Line, MicroDelay};

/// Core 1's clock gate and reset line, numbered as stock numbers them.
pub const CLOCK: Line = Line(0x02);
pub const RESET: Line = Line(0x32);
/// Stock waits this long between loading the program and the release.
pub const LOAD_SETTLE_MS: u32 = 5;

const MAILBOX_PAGE: u32 = mbox::A2B_INTEN.address();

/// The device's (or a test's) bus and HIGHRAM, as core 1's port.
pub struct Core1<B, M> {
    pub bus: B,
    pub ram: M,
}

impl<B, M> Core1<B, M> {
    pub const fn new(bus: B, ram: M) -> Self {
        Self { bus, ram }
    }
}

fn mailbox(addr: u32) -> Option<Reg> {
    (addr & !0xFFF == MAILBOX_PAGE).then(|| Reg::at(addr))
}

impl<B: MicroDelay, M: SharedMemory> Port for Core1<B, M> {
    fn read32(&mut self, addr: u32) -> u32 {
        match mailbox(addr) {
            Some(reg) => self.bus.read(reg),
            None => self.ram.read32(addr),
        }
    }

    fn write32(&mut self, addr: u32, value: u32) {
        match mailbox(addr) {
            Some(reg) => self.bus.write(reg, value),
            None => self.ram.write32(addr, value),
        }
    }

    fn read_bytes(&mut self, addr: u32, out: &mut [u8]) {
        self.ram.read_bytes(addr, out);
    }

    fn write_bytes(&mut self, addr: u32, data: &[u8]) {
        self.ram.write_bytes(addr, data);
    }

    fn barrier(&mut self) {
        self.ram.barrier();
    }

    /// Stock 0x0306cb2c up to its load: clock on, then reset held.
    fn hold_core1(&mut self) {
        clock::gate(&mut self.bus, CLOCK, true);
        clock::reset_settled(&mut self.bus, RESET, true);
    }

    /// Stock 0x0306cb2c after its load: the 5 ms wait, then the release.
    fn release_core1(&mut self) {
        self.bus.delay_ms(LOAD_SETTLE_MS);
        clock::reset_settled(&mut self.bus, RESET, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use neo_hal_regs::fake::{Event, Memory, Recorder};
    use neo_hal_regs::{Bus, cru};

    struct Rig(Recorder);

    impl Bus for Rig {
        fn read(&mut self, reg: Reg) -> u32 {
            self.0.read(reg)
        }
        fn write(&mut self, reg: Reg, value: u32) {
            self.0.write(reg, value)
        }
        fn delay_ms(&mut self, ms: u32) {
            self.0.delay_ms(ms)
        }
    }

    impl MicroDelay for Rig {
        fn delay_us(&mut self, _: u32) {}
    }

    #[test]
    fn mailbox_goes_to_registers_and_the_rest_to_ram() {
        let mut port = Core1::new(Rig(Recorder::new()), Memory::default());
        port.write32(0x4011_0008, 1);
        port.write32(0x0102_0000, 7);
        assert_eq!(port.read32(0x0102_0000), 7);
        assert_eq!(port.bus.0.events, [Event::Write(mbox::A2B_CMD0, 1)]);
        port.hold_core1();
        assert_eq!(
            port.bus.0.take_events(),
            [
                Event::Write(mbox::A2B_CMD0, 1),
                Event::Write(cru::CLKGATE[0], 0x0004_0000),
                Event::Write(cru::SOFTRST[3], 0x0004_0004),
            ]
        );
    }
}
