//! One way to the registers for every owner, and the millisecond clock.
//!
//! The link owns its port and its input files, and reaches the mailbox,
//! the SD card and the eMMC from inside `poll`, while the thread drives the
//! panel between polls and PendSV reads the keys. So instead of one
//! `&mut Mmio` passed down, each owner holds a [`Board`], a copyable handle
//! on the single `Mmio`. Interrupt handlers use it too (`neo_rt` lists
//! them): each access is one volatile load or store, so accesses from
//! different contexts never tear, and no two contexts read-modify-write
//! the same register (the DAC and power pins are the engine's, the panel's
//! the thread's, the keys are only read).

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use neo_hal::clock::MicroDelay;
use neo_hal::{Bus, Reg};
use neo_hal_regs::mmio::Mmio;
use neo_link::Micros;

struct Global {
    mmio: UnsafeCell<Option<Mmio>>,
}

// SAFETY: the Mmio holds no data, and each use of it is one volatile load
// or store (see the module documentation), so no access races another.
unsafe impl Sync for Global {}

static GLOBAL: Global = Global {
    mmio: UnsafeCell::new(None),
};

/// Milliseconds since boot, counted by SysTick's handler. It runs at the
/// top preemption level (`neo_rt::prio::CLOCK`), which only the DMAC's
/// short refill shares and nothing masks for more than a few
/// instructions, so it never waits a whole millisecond and no tick is
/// lost.
static MS: AtomicU32 = AtomicU32::new(0);

/// One more millisecond: SysTick's handler, or the power-off wait with
/// interrupts masked.
pub fn tick() -> u32 {
    MS.fetch_add(1, Ordering::Relaxed).wrapping_add(1)
}

pub fn now_ms() -> u32 {
    MS.load(Ordering::Relaxed)
}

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

    /// Another handle, for a handler that holds none.
    ///
    /// # Safety
    ///
    /// Only after [`Board::take`] succeeded.
    pub unsafe fn shared() -> Self {
        Self(())
    }

    fn mmio(&mut self) -> &mut Mmio {
        // SAFETY: a Board exists only after `take` stored the Mmio, and the
        // reference lives for one volatile access of a data-less handle.
        unsafe { (*GLOBAL.mmio.get()).as_mut().unwrap_unchecked() }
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
        u64::from(now_ms()) * 1000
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

    /// The contents, once filled.
    ///
    /// # Safety
    ///
    /// The caller is the context that owns the contents (see `neo_rt`), or
    /// holds them from it through the engine lock, and keeps no other
    /// reference alive across the call.
    #[allow(clippy::mut_from_ref)]
    pub unsafe fn get(&'static self) -> &'static mut T {
        debug_assert!(self.taken.load(Ordering::Relaxed));
        // SAFETY: filled (`taken`), and exclusive by the caller's contract.
        unsafe { (*self.value.get()).assume_init_mut() }
    }
}
