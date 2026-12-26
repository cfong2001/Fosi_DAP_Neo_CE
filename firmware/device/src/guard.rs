//! The guard: the watchdog against a hang, and the note a reset leaves.
//!
//! The main loop feeds the watchdog ([`feed`]) only when the engine ran
//! since the last feed and core 1 still answers, so a hang of the thread,
//! of the engine or of core 1 lets it time out. The first timeout's
//! interrupt, and any fault or panic, write a short [`Reason`] to a note in
//! TAIL_RAM, which nothing loads or clears at boot, put the panel to sleep
//! and reset the chip through the watchdog ([`restart`]). The next boot's
//! update overlay shows the note once and clears it ([`take`]).
//!
//! The watchdog starts only after the update path ran, so it never cuts
//! an install short, and it stops at power off.

use core::arch::naked_asm;
use core::cell::UnsafeCell;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use neo_hal::panel::Panel;
use neo_hal::{backlight, nvic, watchdog};
use neo_hal_regs::mmio;
use neo_rt::prio;

use crate::board::Board;

/// Why the player restarted.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The watchdog timed out while the engine ran: the context at `pc`
    /// held the main loop off.
    Stuck = 1,
    /// The watchdog timed out because the engine stopped running.
    Engine = 2,
    /// The watchdog timed out because core 1 stopped answering.
    Core1 = 3,
    /// A fault at `pc`.
    Fault = 4,
    /// A failed check (a panic, `udf #254`) at `pc`.
    Panic = 5,
}

/// What the note holds: the kind, the exception number of the context
/// that was running (0 the thread, 15 SysTick, 22 the DMAC, 25 the
/// engine) and its pc.
#[derive(Clone, Copy)]
pub struct Reason {
    pub kind: Kind,
    pub context: u8,
    pub pc: u32,
}

#[repr(C)]
struct Note {
    tag: u32,
    pc: u32,
    check: u32,
}

struct Kept<T>(UnsafeCell<T>);

// SAFETY: the note is written only on the way to a reset, with
// interrupts off, and read and cleared once by the thread at boot; the
// registers are set once by the thread before the watchdog's line is on.
unsafe impl<T> Sync for Kept<T> {}

/// In TAIL_RAM, so it survives the reset: NOLOAD, and the reset path
/// zeroes only `.bss`.
#[unsafe(link_section = ".tail_ram")]
static NOTE: Kept<Note> = Kept(UnsafeCell::new(Note {
    tag: 0,
    pc: 0,
    check: 0,
}));
const MAGIC: u32 = 0x4E47_0000;
const MAGIC_MASK: u32 = 0xFFFF_0000;

/// The registers and the panel, for the reset, once the watchdog runs.
static ARMED: Kept<Option<(Board, Panel)>> = Kept(UnsafeCell::new(None));
/// Engine runs, counted by the engine.
static RUNS: AtomicU32 = AtomicU32::new(0);
/// [`RUNS`] at the last feed.
static FED: AtomicU32 = AtomicU32::new(0);
/// Core 1 went silent: never fed again.
static CORE1_DOWN: AtomicBool = AtomicBool::new(false);

/// Where module 0's code, its RAM and the overlay window are: a pc
/// outside cannot be read for the panic check.
const READABLE: core::ops::Range<u32> = 0x0300_0000..0x030A_0000;
/// `udf #254`, what a panic compiles to.
const UDF_PANIC: u16 = 0xDEFE;

/// The note [`take`] found, for the self-check: the kind in bits 31:28,
/// the context in 27:20 and the pc's low 20 bits; 0 for none.
static LAST: AtomicU32 = AtomicU32::new(0);

pub fn last() -> u32 {
    LAST.load(Ordering::Relaxed)
}

/// The note the last reset left, if any; cleared, so it shows once.
pub fn take() -> Option<Reason> {
    let note = NOTE.0.get();
    // SAFETY: the thread alone reads the note, before the watchdog runs.
    let (tag, pc, check) = unsafe {
        let read = (
            read_volatile(&raw const (*note).tag),
            read_volatile(&raw const (*note).pc),
            read_volatile(&raw const (*note).check),
        );
        write_volatile(&raw mut (*note).tag, 0);
        read
    };
    if tag & MAGIC_MASK != MAGIC || check != !(tag ^ pc) {
        return None;
    }
    let kind = match tag >> 8 & 0xFF {
        1 => Kind::Stuck,
        2 => Kind::Engine,
        3 => Kind::Core1,
        4 => Kind::Fault,
        5 => Kind::Panic,
        _ => return None,
    };
    LAST.store(
        (kind as u32) << 28 | (tag & 0xFF) << 20 | pc & 0xF_FFFF,
        Ordering::Relaxed,
    );
    Some(Reason {
        kind,
        context: tag as u8,
        pc,
    })
}

/// Starts the watchdog with stock's timeout, its interrupt as urgent as
/// the audio's. After this a reset puts `panel` to sleep first.
pub fn start(mut bus: Board, panel: &Panel) {
    // SAFETY: set once, by the thread, before anything reads it.
    unsafe { *ARMED.0.get() = Some((bus, *panel)) };
    nvic::set_priority(&mut bus, watchdog::VECTOR, u32::from(prio::AUDIO));
    nvic::clear_pending(&mut bus, watchdog::VECTOR);
    nvic::enable(&mut bus, watchdog::VECTOR);
    watchdog::start(&mut bus, watchdog::GUARD);
}

/// The engine ran: the engine only.
pub fn ran() {
    RUNS.store(
        RUNS.load(Ordering::Relaxed).wrapping_add(1),
        Ordering::Relaxed,
    );
}

/// Feeds the watchdog if the engine ran since the last feed and core 1
/// has not gone silent: the main loop only.
pub fn feed(bus: &mut Board) {
    if crate::with_player(|p| p.core1_mut().link.silent()) {
        CORE1_DOWN.store(true, Ordering::Relaxed);
    }
    let runs = RUNS.load(Ordering::Relaxed);
    if CORE1_DOWN.load(Ordering::Relaxed) || runs == FED.load(Ordering::Relaxed) {
        return;
    }
    FED.store(runs, Ordering::Relaxed);
    watchdog::feed(bus);
}

/// Stops the watchdog, at power off.
pub fn stop(bus: &mut Board) {
    watchdog::stop(bus);
}

/// Faults, and exceptions nothing else takes: the stacked frame to
/// [`trapped`].
#[unsafe(naked)]
pub extern "C" fn fault() {
    naked_asm!(
        "tst lr, #4",
        "ite eq",
        "mrseq r0, msp",
        "mrsne r0, psp",
        "movs r1, #0",
        "b {trapped}",
        trapped = sym trapped,
    )
}

/// The watchdog's first timeout.
#[unsafe(naked)]
pub extern "C" fn timeout() {
    naked_asm!(
        "tst lr, #4",
        "ite eq",
        "mrseq r0, msp",
        "mrsne r0, psp",
        "movs r1, #1",
        "b {trapped}",
        trapped = sym trapped,
    )
}

/// Notes why, from the frame the exception stacked, then resets.
extern "C" fn trapped(frame: *const u32, timeout: u32) -> ! {
    mmio::disable_interrupts();
    // SAFETY: the exception entry stacked eight words at `frame`.
    let (pc, xpsr) = unsafe { (read_volatile(frame.add(6)), read_volatile(frame.add(7))) };
    let context = xpsr & 0x1FF;
    let kind = if timeout == 0 {
        // SAFETY: a halfword inside module 0's memory map.
        if READABLE.contains(&pc) && unsafe { read_volatile((pc & !1) as *const u16) } == UDF_PANIC
        {
            Kind::Panic
        } else {
            Kind::Fault
        }
    } else if CORE1_DOWN.load(Ordering::Relaxed) {
        Kind::Core1
    } else if context == 0 && RUNS.load(Ordering::Relaxed) == FED.load(Ordering::Relaxed) {
        Kind::Engine
    } else {
        Kind::Stuck
    };
    let tag = MAGIC | (kind as u32) << 8 | context & 0xFF;
    let note = NOTE.0.get();
    // SAFETY: interrupts are off and nothing returns from here.
    unsafe {
        write_volatile(&raw mut (*note).pc, pc);
        write_volatile(&raw mut (*note).check, !(tag ^ pc));
        write_volatile(&raw mut (*note).tag, tag);
    }
    restart()
}

/// Darkens the screen, puts the panel to sleep, so the next boot resets
/// it in sleep-in mode, and lets the watchdog reset the chip at its
/// shortest timeout. Before [`start`] there are no registers to use: it
/// stops there, as before.
fn restart() -> ! {
    // SAFETY: set once before the watchdog's line was enabled; read with
    // interrupts off.
    if let Some((mut bus, panel)) = unsafe { *ARMED.0.get() } {
        backlight::off(&mut bus);
        panel.sleep(&mut bus);
        watchdog::reset_soon(&mut bus);
    }
    #[allow(clippy::empty_loop)]
    loop {}
}
