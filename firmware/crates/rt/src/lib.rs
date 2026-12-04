//! Module 0's interrupt plumbing.
//!
//! Five contexts run on core 0, most urgent first ([`prio`]):
//!
//! 1. The DMAC's block interrupt refills the half of the I2S ring that just
//!    played from the staged PCM, applying the output's gain ramps. It
//!    owns the ring and reads the staging queue; nothing waits on it.
//! 2. SysTick, every millisecond, at the DMAC's level: counts the
//!    millisecond and pends the keys. Neither the engine lock nor a long
//!    run of a handler below can hold it off, so the clock loses no tick.
//! 3. The engine, on the core-1 mailbox's line (pended by software every
//!    millisecond): core 1's events and commands, its input file, and PCM
//!    through the EQ into the staging queue. It owns the player.
//! 4. PendSV, pended by SysTick: keys, wheel and headphone jack, and the
//!    audible part of a key (volume, pause, skip) through the engine lock.
//! 5. The thread: the interface (frames, covers), the card walk, settings
//!    writes. It touches the player only inside [`engine`], so whatever it
//!    does at length, it never holds the engine or the keys off for long.
//!
//! Storage has no context of its own: the engine reads the playing file,
//! the thread reads covers and walks the card, each under the engine lock
//! per call (or with the engine kept off the card during a walk).

#![no_std]

use core::cell::UnsafeCell;
use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicUsize, Ordering};

/// Priorities, in stock's grouping (AIRCR PRIGROUP 5): bits 7:6 decide
/// preemption: AUDIO and CLOCK share the top level, the others have one
/// each.
pub mod prio {
    /// The DMAC's block interrupt (stock gives its line 0x00 too).
    pub const AUDIO: u8 = 0x00;
    /// SysTick: the clock. AUDIO's preemption level, below it only when
    /// both are pending (bits 5:0).
    pub const CLOCK: u8 = 0x10;
    /// The engine, on the core-1 mailbox's line.
    pub const ENGINE: u8 = 0x40;
    /// PendSV: the keys.
    pub const INPUT: u8 = 0x80;
}

/// Runs `f` with the engine and the keys held off (BASEPRI at
/// [`prio::ENGINE`]); the DMAC's interrupt and the clock still run.
/// Nests: an inner call never lowers the mask.
#[inline(always)]
pub fn engine<R>(f: impl FnOnce() -> R) -> R {
    let old = mask::raise(prio::ENGINE);
    let r = f();
    mask::restore(old);
    r
}

/// Runs `f` with every interrupt held off (PRIMASK), for a few
/// instructions.
#[inline(always)]
pub fn critical<R>(f: impl FnOnce() -> R) -> R {
    let was = mask::disable();
    let r = f();
    if !was {
        mask::enable();
    }
    r
}

#[cfg(target_os = "none")]
mod mask {
    use core::arch::asm;

    /// Raises BASEPRI to `level` unless it is already higher; returns the old value.
    #[inline(always)]
    pub fn raise(level: u8) -> u32 {
        let old: u32;
        // SAFETY: BASEPRI_MAX only ever raises the mask.
        unsafe {
            asm!("mrs {0}, BASEPRI", "msr BASEPRI_MAX, {1}", out(reg) old, in(reg) u32::from(level),
                 options(nomem, nostack, preserves_flags));
        }
        old
    }

    #[inline(always)]
    pub fn restore(old: u32) {
        // SAFETY: puts back what `raise` read.
        unsafe { asm!("msr BASEPRI, {0}", in(reg) old, options(nomem, nostack, preserves_flags)) };
    }

    /// Sets PRIMASK; returns whether it was set already.
    #[inline(always)]
    pub fn disable() -> bool {
        let was: u32;
        // SAFETY: masking interrupts is always sound.
        unsafe {
            asm!("mrs {0}, PRIMASK", "cpsid i", out(reg) was, options(nomem, nostack, preserves_flags))
        };
        was & 1 != 0
    }

    #[inline(always)]
    pub fn enable() {
        // SAFETY: only after `disable` found PRIMASK clear.
        unsafe { asm!("cpsie i", options(nomem, nostack, preserves_flags)) };
    }
}

/// Host builds run one context, so the masks have nothing to hold off.
#[cfg(not(target_os = "none"))]
mod mask {
    pub fn raise(_: u8) -> u32 {
        0
    }
    pub fn restore(_: u32) {}
    pub fn disable() -> bool {
        false
    }
    pub fn enable() {}
}

/// A queue with one producer and one consumer, which may be in different
/// contexts: each index is written by one side only.
pub struct Spsc<T, const N: usize> {
    items: [UnsafeCell<MaybeUninit<T>>; N],
    /// Pushed so far; written by the producer.
    head: AtomicUsize,
    /// Popped so far; written by the consumer.
    tail: AtomicUsize,
}

// SAFETY: a slot is written only between the producer's check of `tail`
// and its release of `head`, and read only after the consumer's acquire of
// `head`, so no slot is touched by both sides at once.
unsafe impl<T: Send, const N: usize> Sync for Spsc<T, N> {}

impl<T: Copy, const N: usize> Spsc<T, N> {
    #[allow(clippy::declare_interior_mutable_const)]
    const EMPTY: UnsafeCell<MaybeUninit<T>> = UnsafeCell::new(MaybeUninit::uninit());

    pub const fn new() -> Self {
        Self {
            items: [Self::EMPTY; N],
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
        }
    }

    /// Producer side. Returns false, dropping `item`, when full.
    pub fn push(&self, item: T) -> bool {
        let head = self.head.load(Ordering::Relaxed);
        if head.wrapping_sub(self.tail.load(Ordering::Acquire)) >= N {
            return false;
        }
        // SAFETY: the slot is free (see the Sync impl).
        unsafe { (*self.items[head % N].get()).write(item) };
        self.head.store(head.wrapping_add(1), Ordering::Release);
        true
    }

    /// Consumer side.
    pub fn pop(&self) -> Option<T> {
        let tail = self.tail.load(Ordering::Relaxed);
        if tail == self.head.load(Ordering::Acquire) {
            return None;
        }
        // SAFETY: the producer released this slot.
        let item = unsafe { (*self.items[tail % N].get()).assume_init() };
        self.tail.store(tail.wrapping_add(1), Ordering::Release);
        Some(item)
    }

    /// Consumer side: the oldest item, left in place.
    pub fn peek(&self) -> Option<T> {
        let tail = self.tail.load(Ordering::Relaxed);
        // SAFETY: as in `pop`.
        (tail != self.head.load(Ordering::Acquire))
            .then(|| unsafe { (*self.items[tail % N].get()).assume_init() })
    }

    pub fn len(&self) -> usize {
        self.head
            .load(Ordering::Acquire)
            .wrapping_sub(self.tail.load(Ordering::Acquire))
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl<T: Copy, const N: usize> Default for Spsc<T, N> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spsc_keeps_order_and_bounds() {
        let q: Spsc<u32, 4> = Spsc::new();
        assert!(q.is_empty() && q.pop().is_none());
        for i in 0..4 {
            assert!(q.push(i));
        }
        assert!(!q.push(9), "full");
        assert_eq!(q.peek(), Some(0));
        assert_eq!((q.pop(), q.pop(), q.len()), (Some(0), Some(1), 2));
        assert!(q.push(4) && q.push(5));
        assert_eq!(
            [q.pop(), q.pop(), q.pop(), q.pop(), q.pop()],
            [Some(2), Some(3), Some(4), Some(5), None]
        );
    }

    #[test]
    fn locks_run_their_closure() {
        assert_eq!(engine(|| critical(|| 7)), 7);
    }
}
