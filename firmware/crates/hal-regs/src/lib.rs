//! Register map of the Fosi DAP Neo system core.
//!
//! The constants come from `registers.txt`, one table of address, register,
//! field and bits that the Python emulation tests read too. Drivers reach the
//! registers through [`Bus`], so the same driver code runs against the real
//! MMIO on the device ([`mmio`]) and against a recording fake in host tests
//! (`fake`, behind the `fake` feature). [`SharedMemory`] is the same for
//! the SRAM the two cores share. Only `mmio` uses `unsafe`.

#![no_std]

#[cfg(feature = "fake")]
extern crate std;

#[cfg(feature = "fake")]
pub mod fake;
#[cfg(target_os = "none")]
pub mod mmio;

include!(concat!(env!("OUT_DIR"), "/registers.rs"));

/// The address of one 32-bit memory-mapped register.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Reg(u32);

impl Reg {
    pub const fn at(address: u32) -> Self {
        assert!(address.is_multiple_of(4), "registers are word aligned");
        Self(address)
    }

    pub const fn address(self) -> u32 {
        self.0
    }
}

/// A run of bits inside a register.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Field {
    lsb: u32,
    width: u32,
}

impl Field {
    pub const fn new(lsb: u32, width: u32) -> Self {
        assert!(width > 0 && lsb + width <= 32);
        Self { lsb, width }
    }

    pub const fn mask(self) -> u32 {
        (u32::MAX >> (32 - self.width)) << self.lsb
    }

    /// `value` placed in the field; bits that do not fit are dropped.
    pub const fn bits(self, value: u32) -> u32 {
        (value << self.lsb) & self.mask()
    }

    pub const fn get(self, word: u32) -> u32 {
        (word & self.mask()) >> self.lsb
    }
}

/// A Rockchip write-enable word: the high half selects which bits of the low
/// half the write changes, so no read-modify-write is needed.
pub const fn masked_write(mask: u32, value: u32) -> u32 {
    assert!(mask <= 0xFFFF);
    (mask << 16) | (value & mask)
}

/// Register access plus the board's millisecond wait.
pub trait Bus {
    fn read(&mut self, reg: Reg) -> u32;
    fn write(&mut self, reg: Reg, value: u32);
    /// Waits at least `ms` milliseconds.
    fn delay_ms(&mut self, ms: u32);

    /// Reads `reg`, applies `change` and writes the result back.
    fn modify(&mut self, reg: Reg, change: impl FnOnce(u32) -> u32) {
        let value = self.read(reg);
        self.write(reg, change(value));
    }
}

/// Where core 1 runs from and what the two cores share: HIGHRAM0 and
/// HIGHRAM1, `0x01000000` to `0x0105FFFF` in core 0's view (core1/ABI.md).
pub const HIGHRAM: core::ops::Range<u32> = 0x0100_0000..0x0106_0000;

/// Word and byte access to [`HIGHRAM`], with the barrier that orders data
/// against the counter that covers it.
pub trait SharedMemory {
    fn read32(&mut self, addr: u32) -> u32;
    fn write32(&mut self, addr: u32, value: u32);
    fn read_bytes(&mut self, addr: u32, out: &mut [u8]);
    fn write_bytes(&mut self, addr: u32, data: &[u8]);
    /// `dmb`: every access before it completes before any after it.
    fn barrier(&mut self);
}

/// True when `len` bytes from `addr` lie inside [`HIGHRAM`].
pub const fn in_highram(addr: u32, len: usize) -> bool {
    addr >= HIGHRAM.start && addr <= HIGHRAM.end && len as u64 <= (HIGHRAM.end - addr) as u64
}

impl<B: Bus + ?Sized> Bus for &mut B {
    fn read(&mut self, reg: Reg) -> u32 {
        (**self).read(reg)
    }
    fn write(&mut self, reg: Reg, value: u32) {
        (**self).write(reg, value)
    }
    fn delay_ms(&mut self, ms: u32) {
        (**self).delay_ms(ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_rows_become_constants() {
        assert_eq!(gpio2::DR.address(), 0x5003_0000);
        assert_eq!(grf::GPIO1_PULL[3].address(), 0x5001_003C);
        assert_eq!(cru::CLKGATE[9].address(), 0x4018_00A4);
        assert_eq!(nvic::ICER[7].address(), 0xE000_E19C);
        assert_eq!(syst::CSR_COUNTFLAG.mask(), 1 << 16);
        assert_eq!(cru::PLL_CON0_POSTDIV1.bits(5), 5 << 12);
        assert_eq!(cru::MODE_CRYSTAL_DIV.get(0x3F00), 0x3F);
    }

    #[test]
    fn highram_bounds() {
        assert!(in_highram(0x0100_0000, 0x6_0000));
        assert!(!in_highram(0x0100_0000, 0x6_0001));
        assert!(!in_highram(0x00FF_FFFC, 4));
        assert!(!in_highram(0x0106_0000, 4));
        assert!(!in_highram(0xFFFF_FFFC, 4));
    }

    #[test]
    fn masked_write_sets_the_enable_half() {
        assert_eq!(masked_write(0x3 << 12, 1 << 12), 0x3000_1000);
        assert_eq!(masked_write(1 << 5, 0), 0x0020_0000);
    }
}
