//! The device's real register access and the few CPU instructions drivers
//! need. This is the only module in the HAL that uses `unsafe`.

use core::arch::asm;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicBool, Ordering};

use crate::{Bus, Reg, SharedMemory, in_highram, syst};

static TAKEN: AtomicBool = AtomicBool::new(false);
static HIGHRAM_TAKEN: AtomicBool = AtomicBool::new(false);

/// The memory-mapped registers. Only one exists, so no two drivers race on a
/// read-modify-write.
pub struct Mmio(());

impl Mmio {
    /// Hands out the registers once; later calls get `None`.
    pub fn take() -> Option<Self> {
        (!TAKEN.swap(true, Ordering::AcqRel)).then_some(Self(()))
    }
}

impl Bus for Mmio {
    fn read(&mut self, reg: Reg) -> u32 {
        // SAFETY: every `Reg` names a register from registers.txt, which is
        // valid to read as an aligned word.
        unsafe { read_volatile(reg.address() as *const u32) }
    }

    fn write(&mut self, reg: Reg, value: u32) {
        // SAFETY: as above, for writes.
        unsafe { write_volatile(reg.address() as *mut u32, value) }
    }

    /// Counts SysTick wraps, so it needs SysTick running with a 1 ms period
    /// (`neo_hal::clock::start_tick`). Reading CSR clears COUNTFLAG first.
    fn delay_ms(&mut self, ms: u32) {
        self.read(syst::CSR);
        for _ in 0..ms {
            while syst::CSR_COUNTFLAG.get(self.read(syst::CSR)) == 0 {}
        }
    }
}

/// HIGHRAM, which core 1 runs from and shares with core 0. Only one exists,
/// so one owner (the core-1 link) holds every core-0 store to it.
pub struct Highram(());

impl Highram {
    /// Hands out HIGHRAM once; later calls get `None`.
    pub fn take() -> Option<Self> {
        (!HIGHRAM_TAKEN.swap(true, Ordering::AcqRel)).then_some(Self(()))
    }
}

/// Plain loads and stores between `dmb`s: the ABI orders every exchange
/// with a barrier (core1/ABI.md, Memory ordering), so the compiler may use
/// word copies for byte runs.
impl SharedMemory for Highram {
    fn read32(&mut self, addr: u32) -> u32 {
        assert!(addr.is_multiple_of(4) && in_highram(addr, 4));
        // SAFETY: an aligned word inside HIGHRAM, which is plain SRAM.
        unsafe { read_volatile(addr as *const u32) }
    }

    fn write32(&mut self, addr: u32, value: u32) {
        assert!(addr.is_multiple_of(4) && in_highram(addr, 4));
        // SAFETY: as above, for writes.
        unsafe { write_volatile(addr as *mut u32, value) }
    }

    fn read_bytes(&mut self, addr: u32, out: &mut [u8]) {
        assert!(in_highram(addr, out.len()));
        // SAFETY: the range lies inside HIGHRAM and no Rust object lives there.
        unsafe { core::ptr::copy_nonoverlapping(addr as *const u8, out.as_mut_ptr(), out.len()) }
    }

    fn write_bytes(&mut self, addr: u32, data: &[u8]) {
        assert!(in_highram(addr, data.len()));
        // SAFETY: as above, for writes.
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), addr as *mut u8, data.len()) }
    }

    fn barrier(&mut self) {
        // SAFETY: dmb touches no memory itself.
        unsafe { asm!("dmb", options(nostack, preserves_flags)) };
    }
}

/// Masks interrupts (PRIMASK = 1).
pub fn disable_interrupts() {
    // SAFETY: cpsid only changes PRIMASK.
    unsafe { asm!("cpsid i", options(nomem, nostack, preserves_flags)) };
}

/// Clears PRIMASK: interrupts run from here.
pub fn enable_interrupts() {
    // SAFETY: cpsie only changes PRIMASK; the caller has its handlers ready.
    unsafe { asm!("cpsie i", options(nomem, nostack, preserves_flags)) };
}

/// Waits for an interrupt. With PRIMASK set a pending exception still wakes
/// the core without running its handler.
pub fn wait_for_interrupt() {
    // SAFETY: wfi only waits.
    unsafe { asm!("wfi", options(nomem, nostack, preserves_flags)) };
}

/// Completes outstanding memory accesses and refetches instructions, as
/// needed after moving VTOR.
pub fn barrier() {
    // SAFETY: barriers touch no memory.
    unsafe { asm!("dsb", "isb", options(nomem, nostack, preserves_flags)) };
}
