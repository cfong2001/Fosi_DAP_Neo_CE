//! One way to the registers for every owner, and the millisecond clock.
//!
//! The link owns its port and its input files, and reaches the mailbox,
//! the SD card and the eMMC from inside `poll`, while the main loop drives
//! the panel and keys between polls. So instead of one `&mut Mmio` passed
//! down, each owner holds a [`Board`], a copyable handle on the single
//! `Mmio`. Nothing here runs concurrently: one core, one thread, no
//! interrupt handlers, and no `Mmio` method calls back into a `Board`, so
//! no two of its accesses ever overlap.

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};

use neo_hal::clock::MicroDelay;
use neo_hal::{Bus, Reg};
use neo_hal_regs::mmio::Mmio;
use neo_link::Micros;

struct Global {
    mmio: UnsafeCell<Option<Mmio>>,
    ms: UnsafeCell<u64>,
}

// SAFETY: one thread and no interrupt handlers touch it (see the module
// documentation), so no access races another.
unsafe impl Sync for Global {}

static GLOBAL: Global = Global {
    mmio: UnsafeCell::new(None),
    ms: UnsafeCell::new(0),
};

/// A handle on the registers.
#[derive(Clone, Copy, Debug)]
pub struct Board(());

impl Board {
    /// Takes the registers. Only the first call succeeds.
    pub fn take() -> Option<Self> {
        let mmio = Mmio::take()?;
        // SAFETY: nothing else holds a reference into GLOBAL yet.
        unsafe { *GLOBAL.mmio.get() = Some(mmio) };
        Some(Self(()))
    }

    fn mmio(&mut self) -> &mut Mmio {
        // SAFETY: a Board exists only after `take` stored the Mmio, and the
        // reference lives for one access, which never overlaps another.
        unsafe { (*GLOBAL.mmio.get()).as_mut().unwrap_unchecked() }
    }

    /// Counts one main-loop tick.
    pub fn tick(&mut self) {
        // SAFETY: as in `mmio`.
        unsafe { *GLOBAL.ms.get() += 1 };
    }
}

impl Bus for Board {
    fn read(&mut self, reg: Reg) -> u32 {
        self.mmio().read(reg)
    }

    fn write(&mut self, reg: Reg, value: u32) {
        self.mmio().write(reg, value)
    }

    fn delay_ms(&mut self, ms: u32) {
        self.mmio().delay_ms(ms)
    }
}

impl MicroDelay for Board {
    fn delay_us(&mut self, us: u32) {
        self.mmio().delay_us(us)
    }
}

/// Main-loop ticks as the time the link and the player run on.
#[derive(Clone, Copy, Debug)]
pub struct Clock;

impl neo_playback::Clock for Clock {
    fn now(&self) -> Micros {
        // SAFETY: as in `Board::mmio`.
        unsafe { *GLOBAL.ms.get() * 1000 }
    }
}

/// A static for one value made at run time, so a large value lives in
/// .bss instead of on the 16 KiB stack.
pub struct Slot<T> {
    taken: AtomicBool,
    value: UnsafeCell<core::mem::MaybeUninit<T>>,
}

// SAFETY: as for Global; `put_with` hands out the only reference, once.
unsafe impl<T> Sync for Slot<T> {}

impl<T> Slot<T> {
    pub const fn new() -> Self {
        Self {
            taken: AtomicBool::new(false),
            value: UnsafeCell::new(core::mem::MaybeUninit::uninit()),
        }
    }

    /// Stores what `make` returns, built in place where the compiler can,
    /// and returns it. A second call panics instead of aliasing the first
    /// reference.
    #[inline(always)]
    #[allow(clippy::mut_from_ref)]
    pub fn put_with(&'static self, make: impl FnOnce() -> T) -> &'static mut T {
        assert!(
            !self.taken.swap(true, Ordering::AcqRel),
            "a Slot is filled once"
        );
        // SAFETY: `taken` makes this the only reference to the contents.
        unsafe { (*self.value.get()).write(make()) }
    }
}
