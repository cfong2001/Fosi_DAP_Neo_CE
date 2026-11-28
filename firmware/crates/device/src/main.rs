//! Module 0 for the Fosi DAP Neo system core.
//!
//! Milestone 0 honours the boot contract and nothing else: it masks the
//! loader's interrupts, zeroes `.bss`, points exceptions at its own vector
//! table and waits for interrupts forever. It drives no hardware, so a real
//! player stays dark until reset. Do not flash it.

#![no_std]
#![no_main]

use core::arch::{asm, naked_asm};
use core::panic::PanicInfo;
use core::ptr::write_volatile;
use core::sync::atomic::{AtomicU32, Ordering};

type Handler = unsafe extern "C" fn() -> !;

unsafe extern "C" {
    static __stack_top: u32;
    static __bss_start: u32;
    static __bss_end: u32;
}

/// The two words module 1 starts module 0 from: the whole `.data` segment.
#[repr(C)]
struct EntryVector {
    initial_sp: *const u32,
    reset: Handler,
}

/// The ARMv7-M exception table at the start of the code segment.
#[repr(C)]
struct VectorTable {
    initial_sp: *const u32,
    reset: Handler,
    nmi: Handler,
    hard_fault: Handler,
    mem_manage: Handler,
    bus_fault: Handler,
    usage_fault: Handler,
    reserved: [usize; 4],
    sv_call: Handler,
    debug_monitor: Handler,
    reserved_13: usize,
    pend_sv: Handler,
    sys_tick: Handler,
}

// SAFETY: both tables are immutable and hold only addresses.
unsafe impl Sync for EntryVector {}
// SAFETY: as above.
unsafe impl Sync for VectorTable {}

#[used]
#[unsafe(link_section = ".entry_vector")]
static ENTRY_VECTOR: EntryVector = EntryVector {
    initial_sp: &raw const __stack_top,
    reset,
};

#[used]
#[unsafe(link_section = ".vector_table")]
static VECTOR_TABLE: VectorTable = VectorTable {
    initial_sp: &raw const __stack_top,
    reset,
    nmi: halt,
    hard_fault: halt,
    mem_manage: halt,
    bus_fault: halt,
    usage_fault: halt,
    reserved: [0; 4],
    sv_call: halt,
    debug_monitor: halt,
    reserved_13: 0,
    pend_sv: halt,
    sys_tick: halt,
};

/// Counts the idle loop's wake-ups. With every interrupt masked this should
/// stay near zero; a climbing count means something keeps waking the core.
static IDLE_WAKES: AtomicU32 = AtomicU32::new(0);

const SYST_CSR: *mut u32 = 0xE000_E010 as *mut u32;
const NVIC_ICER: *mut u32 = 0xE000_E180 as *mut u32;
const NVIC_ICPR: *mut u32 = 0xE000_E280 as *mut u32;
const VTOR: *mut u32 = 0xE000_ED08 as *mut u32;
const AIRCR: *mut u32 = 0xE000_ED0C as *mut u32;
const SHCSR: *mut u32 = 0xE000_ED24 as *mut u32;
const NVIC_WORDS: usize = 8;
const AIRCR_VECTCLRACTIVE: u32 = 0x05FA_0002;

/// Runs before anything may touch the stack or a static: it takes the stack
/// from the linker script rather than trusting the loader's SP, as stock's
/// own entry at 0x030556b0 does, then zeroes `.bss` word by word.
#[unsafe(naked)]
#[unsafe(no_mangle)]
unsafe extern "C" fn reset() -> ! {
    naked_asm!(
        "cpsid i",
        "ldr r0, ={stack_top}",
        "mov sp, r0",
        "ldr r0, ={bss_start}",
        "ldr r1, ={bss_end}",
        "movs r2, #0",
        "1:",
        "cmp r0, r1",
        "bhs 2f",
        "str r2, [r0], #4",
        "b 1b",
        "2:",
        "b {start}",
        ".ltorg",
        stack_top = sym __stack_top,
        bss_start = sym __bss_start,
        bss_end = sym __bss_end,
        start = sym start,
    )
}

/// Leaves the loader's interrupt state behind, in stock's order
/// (module 0, 0x030556e4..0x0305571a), then idles.
extern "C" fn start() -> ! {
    // SAFETY: these are the architectural System Control Space registers,
    // written with interrupts masked before anything else depends on them.
    unsafe {
        write_volatile(SHCSR, 0);
        write_volatile(SYST_CSR, 0);
        for word in 0..NVIC_WORDS {
            write_volatile(NVIC_ICER.add(word), u32::MAX);
            write_volatile(NVIC_ICPR.add(word), u32::MAX);
        }
        write_volatile(VTOR, &raw const VECTOR_TABLE as u32);
        write_volatile(AIRCR, AIRCR_VECTCLRACTIVE);
        asm!("dsb", "isb", options(nomem, nostack, preserves_flags));
    }
    idle()
}

fn idle() -> ! {
    loop {
        // SAFETY: wfi only waits; with PRIMASK set no handler runs.
        unsafe { asm!("wfi", options(nomem, nostack, preserves_flags)) };
        IDLE_WAKES.fetch_add(1, Ordering::Relaxed);
    }
}

/// Where faults and panics stop. Unlike `idle` it never waits for an
/// interrupt, so the boot emulation can tell the two apart.
extern "C" fn halt() -> ! {
    // SAFETY: masking interrupts touches no memory.
    unsafe { asm!("cpsid i", options(nomem, nostack, preserves_flags)) };
    loop {
        core::hint::spin_loop();
    }
}

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    halt()
}
