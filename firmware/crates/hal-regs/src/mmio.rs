//! The device's real register access and the few CPU instructions drivers
//! need. This is the only module in the HAL that uses `unsafe`.

use core::arch::asm;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicBool, Ordering};

use crate::{Bus, Reg, syst};

static TAKEN: AtomicBool = AtomicBool::new(false);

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

/// Masks interrupts (PRIMASK = 1).
pub fn disable_interrupts() {
    // SAFETY: cpsid only changes PRIMASK.
    unsafe { asm!("cpsid i", options(nomem, nostack, preserves_flags)) };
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
