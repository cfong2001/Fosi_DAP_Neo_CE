//! Module 0 for the Fosi DAP Neo system core.
//!
//! A hardware-test candidate: it holds the power rail, brings up the panel
//! and backlight, draws a test screen and counts wheel steps on it, plays a
//! test tone through the DAC on OK with the volume on the wheel, lists the
//! microSD card's root directory into RAM at boot and on insertion, and
//! switches off after a long press of the power key. The reset path
//! honours the boot contract in DESIGN.md; the drivers are neo-hal.

#![no_std]
#![no_main]

mod storage_test;
mod tone_test;

use core::arch::naked_asm;
use core::panic::PanicInfo;

use neo_hal::clock::{self, ClockWords, Clocks};
use neo_hal::jack::{self, Jack};
use neo_hal::keys::{self, PowerKey, Turn};
use neo_hal::mmc::Source;
use neo_hal::panel::Panel;
use neo_hal::{Bus, backlight, board, test_card};
use neo_hal_regs::mmio::{self, Mmio};
use neo_hal_regs::{nvic, scb, syst};
use storage_test::Storage;
use tone_test::{Event, Player};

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

const AIRCR_VECTCLRACTIVE: u32 = 0x05FA_0002;
/// Stock's brightness setting 3 of 5 ("60%").
const BRIGHTNESS: usize = 2;
/// Main-loop passes wait for the next 1 ms tick.
const TICK_MS: u32 = 1;
/// The power key must stay up this long before the rail is let go.
const RELEASE_MS: u32 = 50;
/// Shown instead of the mode when the DAC does not answer.
const NO_DAC: i32 = -1;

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
/// (module 0, 0x030556e4..0x0305571a), then runs the milestone.
extern "C" fn start() -> ! {
    let Some(mut bus) = Mmio::take() else { halt() };
    bus.write(scb::SHCSR, 0);
    bus.write(syst::CSR, 0);
    for (icer, icpr) in nvic::ICER.into_iter().zip(nvic::ICPR) {
        bus.write(icer, u32::MAX);
        bus.write(icpr, u32::MAX);
    }
    bus.write(scb::VTOR, &raw const VECTOR_TABLE as u32);
    bus.write(scb::AIRCR, AIRCR_VECTCLRACTIVE);
    mmio::barrier();
    run(&mut bus)
}

fn run(bus: &mut Mmio) -> ! {
    // Power hold is the first step: the player stays on from here.
    board::run(bus, board::INIT);
    let clocks = Clocks::from_words(ClockWords::read(bus));
    clock::start_tick(bus, clocks.core_hz);
    let mut wheel = keys::init(bus);
    board::run(bus, jack::INIT);
    let mut jack = Jack::new(jack::read(bus));
    let panel = Panel::start(bus);
    let mut shown = keys::scan(bus);
    let mut count: i32 = 0;
    test_card::draw(&panel, bus, count, shown, jack.plugged());
    backlight::on(bus, clocks.pclk_hz, backlight::LOW_PERCENT[BRIGHTNESS]);
    let mut storage = Storage::start(bus, Source::for_system(clocks.core_hz));

    let mut player = Player::new();
    let mut power = PowerKey::default();
    loop {
        let now = keys::scan(bus);
        let step = match keys::poll_wheel(bus, &mut wheel) {
            Some(Turn::Rising) => 1,
            Some(Turn::Falling) => -1,
            None => 0,
        };
        if step != 0 && player.playing() {
            let level = player.step_volume(bus, step > 0);
            test_card::draw_volume(&panel, bus, Some(level));
        } else if step != 0 {
            count = count.wrapping_add(step);
            test_card::draw_count(&panel, bus, count);
        }
        if now != shown {
            test_card::draw_keys(&panel, bus, now);
            if now.ok && !shown.ok {
                let (number, level) = match player.toggle(bus, clocks.pclk_hz) {
                    Event::Playing(mode) => {
                        (tone_test::mode_number(mode), Some(player.volume.level()))
                    }
                    Event::Stopped => (count, None),
                    Event::NoDac => (NO_DAC, None),
                };
                test_card::draw_count(&panel, bus, number);
                test_card::draw_volume(&panel, bus, level);
            }
            shown = now;
        }
        if let Some(plugged) = jack.update(jack::read(bus), TICK_MS) {
            test_card::draw_jack(&panel, bus, plugged);
        }
        storage.poll(bus, TICK_MS);
        if power.update(now.power, TICK_MS) {
            player.stop(bus);
            power_off(bus, &panel);
        }
        wait_tick(bus);
    }
}

/// Darkens the screen, waits for the power key to come up (while it is down
/// it keeps the rail on by itself), then lets go of the power hold.
fn power_off(bus: &mut Mmio, panel: &Panel) -> ! {
    backlight::off(bus);
    panel.sleep(bus);
    let mut released_ms = 0;
    while released_ms < RELEASE_MS {
        wait_tick(bus);
        released_ms = if keys::scan(bus).power {
            0
        } else {
            released_ms + TICK_MS
        };
    }
    board::release_power(bus);
    // Still running means USB power: stay dark until it goes.
    loop {
        wait_tick(bus);
    }
}

/// Sleeps until the next SysTick. Interrupts stay masked; the pending tick
/// wakes the core and is cleared here, so no handler runs.
fn wait_tick(bus: &mut Mmio) {
    clock::clear_tick(bus);
    mmio::wait_for_interrupt();
}

/// Where faults and panics stop. Unlike the main loop it never waits for an
/// interrupt, so the boot emulation can tell the two apart.
extern "C" fn halt() -> ! {
    mmio::disable_interrupts();
    loop {
        core::hint::spin_loop();
    }
}

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    halt()
}
