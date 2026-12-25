//! Module 0 for the Fosi DAP Neo system core.
//!
//! A hardware-test candidate: it holds the power rail, brings up the panel
//! and backlight, finds the core-1 programs in the firmware package it
//! booted from, indexes the microSD card's folders and plays its tracks
//! through core 1, the EQ and ReplayGain and the DAC, in library order or
//! as `/NEOCE.CFG` asks (a folder, an album, a playlist, shuffle, repeat).
//! The wheel sets the volume, OK pauses and resumes, and holding Vol+ or
//! Vol- skips to the next or previous track (a tap steps the volume, as in
//! stock). Pulling the headphones out pauses. A long press of the power
//! key switches off.
//! The reset path honours the boot contract in DESIGN.md; the drivers are
//! neo-hal, the engine neo-playback.
//!
//! Five contexts share core 0 (`neo_rt`): the DMAC's block interrupt
//! refills the I2S ring (`output`), SysTick counts the milliseconds at
//! the same level, the engine runs the player on the core-1 mailbox's
//! line, PendSV reads the keys (`input`), and the thread
//! draws the interface, decodes covers, brings the library up a slice at a
//! time and writes the settings and the index file. The thread reaches the player only through [`with_player`],
//! and the handlers run on their own stack (`HANDLER_STACK`), so the
//! thread's stack peak is what it was.

#![no_std]
#![no_main]

mod assets;
mod board;
mod bt;
mod eq;
mod guard;
#[cfg(all(feature = "city", neo_hand))]
mod hand;
mod input;
mod library;
mod lyrics;
mod output;
mod overlay;
mod power;
mod programs;
mod update;
mod usb;
mod view;

use core::arch::naked_asm;
use core::cell::UnsafeCell;
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use neo_hal::backlight::{self, Backlight};
use neo_hal::clock;
use neo_hal::core1::Core1;
use neo_hal::jack::{self, Jack};
use neo_hal::keys;
use neo_hal::mmc;
use neo_hal::panel::{self, Panel, Timing};
use neo_hal::{adc, board as pins, nvic};
use neo_hal_regs::mmio::{self, Highram};
use neo_hal_regs::{Bus, nvic as nvic_regs, scb, syst};
use neo_link::{Format, Link};
use neo_playback::{Engine, Notice, Player, Queue, Transport};
use neo_rt::{Spsc, prio};

use assets::FontB;
use board::{Board, Clock, Slot};
use guard::fault;
use input::Keyboard;
use library::{Library, SdFile, Tracks};
use neo_playback::dsp::Design;
use neo_playback::settings::Path;
use neo_ui::input::Raw;
use output::{Output, Rising};
use programs::Store;
use view::View;

type Handler = unsafe extern "C" fn() -> !;
type Isr = extern "C" fn();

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

/// The ARMv7-M exception table at the start of the code segment, up to
/// the watchdog's line (IRQ 24).
#[repr(C)]
struct VectorTable {
    initial_sp: *const u32,
    reset: Handler,
    nmi: Isr,
    hard_fault: Isr,
    mem_manage: Isr,
    bus_fault: Isr,
    usage_fault: Isr,
    reserved: [usize; 4],
    sv_call: Isr,
    debug_monitor: Isr,
    reserved_13: usize,
    pend_sv: Isr,
    sys_tick: Isr,
    irq: [Isr; 25],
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
    nmi: fault,
    hard_fault: fault,
    mem_manage: fault,
    bus_fault: fault,
    usage_fault: fault,
    reserved: [0; 4],
    sv_call: fault,
    debug_monitor: fault,
    reserved_13: 0,
    pend_sv: keys,
    sys_tick,
    irq: [
        fault,
        fault,
        fault,
        fault,
        fault,
        fault,
        dmac,
        fault,
        fault,
        engine,
        fault,
        fault,
        fault,
        fault,
        fault,
        fault,
        fault,
        fault,
        fault,
        fault,
        fault,
        fault,
        fault,
        fault,
        guard::timeout,
    ],
};

/// The handlers' own stack (MSP); the thread keeps the 16 KiB below the
/// data segment (PSP). Painted with [`PAINT`] at boot, so its peak shows:
/// 3,868 bytes in tests/test_latency.py, which requires 1 KiB left.
const HANDLER_STACK_BYTES: usize = 6 * 1024;
const PAINT: u32 = 0x5AA5_5AA5;

#[repr(C, align(8))]
struct HandlerStack(UnsafeCell<[u32; HANDLER_STACK_BYTES / 4]>);

// SAFETY: only the reset path's painting writes it as data, before any
// handler runs on it.
unsafe impl Sync for HandlerStack {}

static HANDLER_STACK: HandlerStack = HandlerStack(UnsafeCell::new([0; HANDLER_STACK_BYTES / 4]));

const AIRCR_VECTCLRACTIVE: u32 = 0x05FA_0002;
/// Main-loop passes wait for the next 1 ms tick.
const TICK_MS: u32 = 1;
/// A pass gives the library this long to come up, then draws and waits
/// for the tick: 8 ms of work to 1 idle.
const BUILD_PASS_MS: u32 = 8;
const BUILD_SLICES: u32 = 6;
/// The power key must stay up this long before the rail is let go.
const RELEASE_MS: u32 = 50;
/// A changed setting is written to the card this long after the last
/// change (not in the `read-only` build).
const SAVE_AFTER_MS: u32 = 3000;
/// The backlight dims this long before the screen goes off (at most half
/// the time to it).
const DIM_MS: u32 = 5000;
/// How long a key lights the screen while the player is closed.
const LOOK_MS: u32 = 5000;

static PLAYER: Slot<Play> = Slot::new();
static VIEW: Slot<View> = Slot::new();
static KEYBOARD: Slot<Keyboard> = Slot::new();
/// The keyboard and the player are built: until then SysTick only counts
/// the milliseconds boot times the DAC's power-up by, and pends no keys.
static READY: AtomicBool = AtomicBool::new(false);
/// What the player reported, for the thread.
static NOTICES: Spsc<Notice, 32> = Spsc::new();

/// What the player is doing, for the emulation (and a debugger) to read:
/// tagged `NEOPLAY1`, then transport (0 stopped, 1 playing, 2 paused), the
/// queue position, underruns, tracks that failed, 1 once the queue ended,
/// 1 while headphones are in, the tracks in the queue, the gain stage
/// and EQ bands in use, the core-1 programs found, 1 once the interface's
/// assets loaded, and the handlers' stack (address and bytes). Written
/// every pass of the thread.
#[repr(C)]
struct Report {
    magic: [u8; 8],
    words: [u32; WORDS],
}

const WORDS: usize = 13;

impl Report {
    /// Volatile, since nothing in the image reads the report back.
    fn set(&mut self, words: [u32; WORDS]) {
        let magic = *b"NEOPLAY1";
        // SAFETY: both pointers come from a live &mut self.
        unsafe {
            core::ptr::write_volatile(&raw mut self.magic, magic);
            core::ptr::write_volatile(&raw mut self.words, words);
        }
    }
}

static REPORT: Slot<Report> = Slot::new();

pub type Play = Player<Engine<Core1<Board, Highram>, SdFile, Store>, Output, Tracks, Clock>;

/// Runs `f` on the player inside the engine lock: the thread's and the
/// keys' only way to it.
pub fn with_player<R>(f: impl FnOnce(&mut Play) -> R) -> R {
    // SAFETY: the engine lock holds the engine, the player's owner, off.
    neo_rt::engine(|| f(unsafe { PLAYER.get() }))
}

/// The player as the interface shows it, taken inside the lock.
#[derive(Clone, Copy)]
pub struct Snap {
    pub place: usize,
    pub frame: u64,
    pub transport: Transport,
    pub audible: Option<(u32, Option<u32>)>,
    pub pending_frames: u64,
    pub format: Option<(Format, bool)>,
    pub underruns: u32,
    pub tracks: usize,
    pub gain: i32,
    pub active: usize,
    /// Core 1's filters, in EQ bands' worth of work.
    pub filters: usize,
}

impl Snap {
    pub fn take() -> Self {
        with_player(|p| {
            let (place, frame) = p.position();
            let (gain, active) = p.eq_in_use();
            Snap {
                place,
                frame,
                transport: p.transport(),
                audible: p.audible(),
                pending_frames: p.sink().pending_frames(),
                format: p.sink().format(),
                underruns: p.sink().underruns,
                tracks: p.queue().tracks(),
                gain,
                active,
                filters: p.filter_cost(),
            }
        })
    }
}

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
        // The thread runs on PSP, the same 16 KiB; the handlers on MSP.
        "ldr r0, ={stack_top}",
        "msr psp, r0",
        "movs r0, #2",
        "msr control, r0",
        "isb",
        "ldr r0, ={handlers} + {handler_bytes}",
        "msr msp, r0",
        "b {start}",
        ".ltorg",
        stack_top = sym __stack_top,
        bss_start = sym __bss_start,
        bss_end = sym __bss_end,
        handlers = sym HANDLER_STACK,
        handler_bytes = const HANDLER_STACK_BYTES,
        start = sym start,
    )
}

/// Leaves the loader's interrupt state behind, in stock's order
/// (module 0, 0x030556e4..0x0305571a), sets stock's priority grouping and
/// this image's priorities and lines (`neo_rt::prio`), then runs the
/// player. Interrupts stay masked until the tick starts; its handler only
/// counts until the player is built ([`READY`]).
extern "C" fn start() -> ! {
    let Some(mut bus) = Board::take() else { halt() };
    bus.write(scb::SHCSR, 0);
    bus.write(syst::CSR, 0);
    for (icer, icpr) in nvic_regs::ICER.into_iter().zip(nvic_regs::ICPR) {
        bus.write(icer, u32::MAX);
        bus.write(icpr, u32::MAX);
    }
    bus.write(scb::VTOR, &raw const VECTOR_TABLE as u32);
    bus.write(scb::AIRCR, AIRCR_VECTCLRACTIVE);
    mmio::barrier();
    // SAFETY: no handler has run on the stack yet.
    unsafe { (*HANDLER_STACK.0.get()).fill(PAINT) };
    nvic::group(&mut bus);
    nvic::set_priority(&mut bus, nvic::DMAC, u32::from(prio::AUDIO));
    nvic::set_priority(&mut bus, nvic::MAILBOX, u32::from(prio::ENGINE));
    nvic::set_priority(&mut bus, nvic::SYS_TICK, u32::from(prio::CLOCK));
    nvic::set_priority(&mut bus, nvic::PEND_SV, u32::from(prio::INPUT));
    for line in [nvic::DMAC, nvic::MAILBOX] {
        nvic::clear_pending(&mut bus, line);
        nvic::enable(&mut bus, line);
    }
    run(bus)
}

/// The DMAC's block interrupt.
extern "C" fn dmac() {
    output::refill();
}

/// The engine: core 1's events and input, its filtered PCM into the
/// output, and the output's start.
extern "C" fn engine() {
    // SAFETY: the engine owns the player; the others take the lock.
    let player = unsafe { PLAYER.get() };
    guard::ran();
    player.poll();
    player.sink_mut().service();
    while let Some(notice) = player.event() {
        NOTICES.push(notice);
    }
}

/// Every millisecond: the clock, then the keys below the engine, every
/// [`power::DOZE_KEYS_MS`] while the thread dozes.
extern "C" fn sys_tick() {
    let ms = board::tick();
    if READY.load(Ordering::Acquire)
        && (ms.is_multiple_of(power::DOZE_KEYS_MS) || !power::DOZING.load(Ordering::Relaxed))
    {
        // SAFETY: READY is set after `Board::take`.
        nvic::pend_sv(&mut unsafe { Board::shared() });
    }
}

/// The keys at the millisecond SysTick counted last, then the engine. A
/// late run, after a lock, reads them once (`Keyboard::poll`).
extern "C" fn keys() {
    // SAFETY: the keyboard is PendSV's alone.
    let keyboard = unsafe { KEYBOARD.get() };
    keyboard.poll(board::now_ms());
    bt::drain();
    keyboard.pend_engine();
}

fn run(mut bus: Board) -> ! {
    // Power hold is the first step: the player stays on from here.
    pins::run(&mut bus, pins::INIT);
    clock::stop_unused(&mut bus);
    // Before anything that times itself from a clock: stock's own clocks
    // for lossless playback, which it also runs at its cap.
    let clocks = clock::apply(&mut bus, clock::LOSSLESS);
    clock::start_tick(&mut bus, clocks.system_hz);
    // The tick counts from here, so the DAC's power-up waits on it while
    // the panel, the eMMC and the card come up.
    mmio::enable_interrupts();
    let wheel = keys::init(&mut bus);
    pins::run(&mut bus, jack::INIT);
    let jack = Jack::new(jack::read(&mut bus));
    adc::init(&mut bus);
    let mut dac = Rising::begin(&mut bus, clocks.pclk_hz);
    let reset = Panel::reset(&mut bus, Timing::for_clock(clocks.system_hz));
    let released = board::now_ms();
    // The DAC's waits run on through the panel's reset cancel.
    while board::now_ms().wrapping_sub(released) <= panel::RESET_CANCEL_MS {
        dac.poll(&mut bus);
        bus.delay_ms(1);
    }
    let panel = reset.init(&mut bus);
    let mut awake_at = board::now_ms();
    dac.poll(&mut bus);
    panel.fill(&mut bus, 0, 0, panel::WIDTH, panel::HEIGHT, 0);
    // Dark until the first frame is drawn, then faded in.
    let mut light = Backlight::start(&mut bus, clocks.pclk_hz);
    mmc::retime(&mut bus, clocks.pll_hz);
    let store = Store::open(bus);
    dac.poll(&mut bus);
    let package = store.package();
    overlay::open(package.as_ref());
    if let Some(booted) = &package {
        update::OVERLAY.call(|update| (update.run)(bus, &panel, booted));
    }
    guard::start(bus, &panel);
    let decoders = store.status().map_or(0, |n| n as u32);
    let Some(view) = BOOT.call(|t| (t.view)(&store)) else {
        halt()
    };
    view.start_lists();
    view.start_clock(clocks.pclk_hz);
    if BOOT.call(|t| (t.player)(bus, store, dac)).is_none() {
        halt()
    }
    KEYBOARD.put_with(|| Keyboard::new(bus, wheel, jack));
    // SAFETY: the engine has not run yet.
    let player = unsafe { PLAYER.get() };
    // The thread designs the EQ (`design_eq`): 31 bands are 20 million
    // instructions, too long for the engine.
    player.defer_designs();
    // The engine finishes the DAC's power-up (`Output::service`).
    READY.store(true, Ordering::Release);
    neo_rt::engine(library::mount);
    start_card(view);
    let report = REPORT.put_with(|| Report {
        magic: *b"NEOPLAY1",
        words: [0; WORDS],
    });
    let mut failed = 0;
    let mut ended = 0;
    let mut dark = false;
    // The panel sleeps while the screen is dark (`Panel::sleep`).
    let mut asleep = false;
    let mut power = power::Power(clock::PROFILES.len() - 1);
    let mut seen: u32 = 0;
    let mut last = board::now_ms();
    let mut input_at = last;
    // The library came up: the place and frame the play order starts at,
    // until it takes over.
    let mut arriving = None;
    let mut usb = usb::Watch::new();
    // The cores ran at the top profile with the screen lit last pass: a
    // USB session may start.
    let mut ready = false;

    loop {
        let ms = board::now_ms();
        let elapsed = ms.wrapping_sub(last);
        last = ms;
        let plugged = input::PLUGGED.load(Ordering::Relaxed);
        while let Some((raw, at)) = input::RAWS.pop() {
            seen = seen.wrapping_add(1);
            input_at = at;
            if dark {
                // A key lights the screen, closed as it is, and does what
                // it does closed; the wheel, which a pocket turns, neither.
                if matches!(raw, Raw::Wheel(_)) {
                    continue;
                }
                dark &= !matches!(raw, Raw::Down(_));
            }
            view.timers(at, plugged);
            view.input(raw, at, plugged);
        }
        view.publish(seen);
        if asleep && !dark {
            // Before the frame and the light: the panel kept its memory.
            panel.wake(&mut bus);
            (asleep, awake_at) = (false, board::now_ms());
        }
        if input::JACK_CHANGED.swap(false, Ordering::AcqRel) {
            view.urgent = true;
        }
        // A card that went in or came out, or a USB session that had it.
        if usb.waiting() {
            (dark, input_at) = (false, ms);
        }
        let changed = neo_rt::engine(|| library::get_mut().card_change(elapsed)).or_else(|| {
            let took = usb.poll(bus, ms, ready && !asleep, &panel, &mut light, view);
            if took.is_some() {
                (dark, input_at) = (false, board::now_ms());
                view.close(false);
            }
            took
        });
        if let Some(inserted) = changed {
            (failed, ended, arriving) = (0, 0, None);
            with_player(Play::stop);
            neo_rt::engine(|| library::follow_card(inserted));
            view.card_changed();
            if inserted {
                start_card(view);
            }
        }
        // The library comes up in slices, each inside the engine lock, for
        // up to BUILD_PASS_MS and BUILD_SLICES of a pass: the interface and
        // the sound go on around them, and the pass still ends in a wfi. The
        // count bounds a pass too, since a tick that falls inside a slice
        // waits for its end and a second one is lost.
        let mut slices = 0;
        while library::get().coming_up()
            && board::now_ms().wrapping_sub(ms) < BUILD_PASS_MS
            && slices < BUILD_SLICES
        {
            slices += 1;
            match neo_rt::engine(library::step) {
                library::Up::Ready => {
                    arriving = Some(neo_rt::engine(library::arrange));
                }
                library::Up::Dropped => (arriving, _) = (None, view.card_changed()),
                library::Up::Busy => {}
            }
        }
        if let Some((place, frame)) = arriving
            && arrive(view, place, frame)
        {
            arriving = None;
        }
        // The queue follows the player, and takes the changes asked for.
        // While the library comes up its slices may hold the engine lock
        // longer than the output's usual 20 ms (finding a free cluster
        // for the index file and writing the FAT took 25 ms on a timed
        // card), so the output stages all it holds meanwhile.
        with_player(|player| {
            player.stage_deep(library::get().coming_up());
            sync_queue(player);
        });
        while let Some(notice) = NOTICES.pop() {
            match notice {
                Notice::TrackFailed(..) => failed += 1,
                Notice::QueueEnded => ended = 1,
                Notice::TrackStarted(_) => {
                    ended = 0;
                    settings_changed();
                }
            }
            view.urgent = true;
        }
        design_eq();
        view.wireless(ms);
        view.follow(ms);
        view.look(ms);
        let snap = Snap::take();
        view.count_play(&snap);
        let transport = match snap.transport {
            Transport::Stopped => 0,
            Transport::Playing => 1,
            Transport::Paused => 2,
        };
        report.set([
            transport,
            snap.place as u32,
            snap.underruns,
            failed,
            ended,
            u32::from(plugged),
            snap.tracks as u32,
            snap.gain as u32,
            snap.active as u32,
            decoders,
            u32::from(view.has_assets()),
            HANDLER_STACK.0.get() as u32,
            HANDLER_STACK_BYTES as u32,
        ]);
        // An input can come after `ms` was read: no idle time then.
        let idle_ms = (board::now_ms().wrapping_sub(input_at) as i32).max(0) as u32;
        // Closed, the screen stays lit only for a look.
        let off_ms = View::screen_off_ms();
        let off_ms = if view.closed() {
            off_ms.min(LOOK_MS)
        } else {
            off_ms
        };
        if !dark && off_ms > 0 && idle_ms >= off_ms {
            dark = true;
            view.close(true);
        }
        output::DARK.store(dark, Ordering::Relaxed);
        // The clocks for what comes, before the frame: the top profile
        // while the screen is in use or shows the city, a cover decodes or
        // the library comes up, else the least the stream needs.
        let playing = snap.transport == Transport::Playing;
        let busy = library::get().coming_up() || view.decoding() || usb.waiting();
        let fast = !dark && (playing || view.moves() || idle_ms < power::FAST_MS) || busy;
        // The crystal alone while the player rests.
        let least = if fast {
            clock::PROFILES.len() - 1
        } else {
            usize::from(!asleep || playing || plugged)
        };
        let settled = power.step(&mut bus, &panel, &mut light, least, playing, snap.filters);
        ready = settled && fast;
        if !dark {
            view.tick(ms, plugged, &mut bus, &panel);
        }
        // The light fades to the set level, to a dim stage before the
        // screen goes off, or to dark; only its duty register changes.
        let target = if dark {
            backlight::DARK
        } else {
            let set = backlight::position_for_low(View::brightness());
            let dim = off_ms > 0 && idle_ms >= off_ms - DIM_MS.min(off_ms / 2);
            if dim { backlight::dimmed(set) } else { set }
        };
        light.aim(target, ms);
        light.tick(&mut bus, ms);
        if dark && !asleep && light.at(ms) == backlight::DARK {
            panel.sleep_after(&mut bus, board::now_ms().wrapping_sub(awake_at));
            asleep = true;
        }
        tick_settings(ms);
        let power_off_ms = View::power_off_ms();
        let idle_off =
            power_off_ms > 0 && idle_ms >= power_off_ms && snap.transport != Transport::Playing;
        let empty = input::BATTERY_EMPTY.load(Ordering::Acquire);
        let asleep_now = view::sleep_left(ms) == Some(0);
        if input::POWER_OFF.load(Ordering::Acquire) || idle_off || empty || asleep_now {
            with_player(|player| {
                note(player);
                library::get_mut().power_off();
                player.stop();
                player.sink_mut().shut_down();
                player.core1_mut().link.stop();
            });
            power_off(&mut bus, &panel, board::now_ms().wrapping_sub(awake_at));
        }
        guard::feed(&mut bus);
        mmio::wait_for_interrupt();
        // Only once the light is out and the panel asleep, so the fade to
        // dark runs a step a millisecond.
        if asleep && settled && !busy && !SAVING.load(Ordering::Relaxed) {
            doze();
        }
    }
}

/// The screen is off and the thread has nothing under way: it sleeps
/// through the ticks until an input, a notice or a power request comes,
/// or [`power::DOZE_PASS_MS`] pass, and meanwhile SysTick runs the keys
/// and the engine every [`power::DOZE_KEYS_MS`] (DESIGN.md, "Power").
fn doze() {
    let from = board::now_ms();
    power::DOZING.store(true, Ordering::Relaxed);
    while input::RAWS.is_empty()
        && NOTICES.is_empty()
        && !input::JACK_CHANGED.load(Ordering::Relaxed)
        && !input::POWER_OFF.load(Ordering::Relaxed)
        && !input::BATTERY_EMPTY.load(Ordering::Relaxed)
        && board::now_ms().wrapping_sub(from) < power::DOZE_PASS_MS
    {
        mmio::wait_for_interrupt();
    }
    power::DOZING.store(false, Ordering::Relaxed);
}

/// The last design, which the next one starts from: an edit redesigns
/// one band, not 31.
static DESIGNED: Slot<Design> = Slot::new();

/// Designs the EQ the player asks for, outside the engine lock, from the
/// last design (`Design::update`). An EQ whose overlay does not load
/// plays flat.
#[inline(never)]
fn design_eq() {
    if let Some((eq, rate)) = with_player(|p| p.wanted_design()) {
        // SAFETY: the thread's only reference, for this call.
        let design = unsafe { DESIGNED.get() };
        if eq::EQ.call(|t| (t.update)(design, &eq, rate)).is_none() {
            *design = Design::FLAT;
        }
        with_player(|p| p.install_design(eq, rate, design));
    }
}

/// The millisecond a setting last changed, at least 1; 0 once saved (so
/// the static starts at zero, in .bss).
static UNSAVED_SINCE: AtomicU32 = AtomicU32::new(0);

/// Something the settings file holds changed: write it soon. Any context.
pub fn settings_changed() {
    UNSAVED_SINCE.store(board::now_ms().max(1), Ordering::Relaxed);
}

/// A save under way: the main loop writes one changed block a pass, each
/// in its own engine lock, so a frame or a key waits for one card write at
/// most, not for the file.
static SAVING: AtomicBool = AtomicBool::new(false);

fn tick_settings(now: u32) {
    let since = UNSAVED_SINCE.load(Ordering::Relaxed);
    if since != 0 && now.wrapping_sub(since) > SAVE_AFTER_MS {
        UNSAVED_SINCE.store(0, Ordering::Relaxed);
        with_player(note);
        library::get_mut().render();
        SAVING.store(true, Ordering::Relaxed);
    }
    if SAVING.load(Ordering::Relaxed) {
        // Done or failed: a failure waits for the next change, as before.
        if neo_rt::engine(|| library::get_mut().save_step()) != Some(false) {
            SAVING.store(false, Ordering::Relaxed);
        }
    }
}

/// The "boot" overlay's entry points: the interface and the player, built
/// once at boot in their statics.
struct Boot {
    view: fn(&Store) -> &'static mut View,
    player: fn(Board, Store, Rising),
}

crate::overlay! {
    /// What boot builds once, after the overlays open: about 3 KB.
    static BOOT: Boot = "boot", Boot { view: make_view, player: make_player };
}

#[inline(never)]
fn make_view(store: &Store) -> &'static mut View {
    let package = store.package();
    let assets = assets::load(package.as_ref());
    let font_b = FontB::open(package.as_ref());
    VIEW.put_with(|| View::new(assets, font_b))
}

/// The player, built in its static: everything it owns is too large for
/// the 16 KiB stack twice over. Not inlined, so the temporaries go with it.
#[inline(never)]
fn make_player(bus: Board, store: Store, dac: Rising) {
    Library::start(bus);
    let Some(ram) = Highram::take() else { halt() };
    let mut link = Link::new(Core1::new(bus, ram));
    // 4 KiB of input per engine run: far above any stream's rate, and a
    // run's card reads stay well under a millisecond.
    link.set_input_per_poll(4 * 1024);
    let engine = Engine::new(link, store);
    let output = Output::new(bus, dac);
    PLAYER.put_with(|| Player::new(engine, output, Tracks, Clock));
}

/// Applies a new card's settings and starts its last track where it was
/// heard last, found by its path, while the library comes up.
#[inline(never)]
fn start_card(view: &mut View) {
    view.card_changed();
    with_player(|player| {
        let settings = library::get().settings;
        let output = player.sink_mut();
        output.set_volumes(settings.volume, settings.bt_volume);
        player.set_eq(settings.eq);
        player.set_replay_gain(settings.rg);
        player.set_crossfeed(settings.crossfeed);
        player.set_repeat(settings.repeat);
        player.sink_mut().set_look(&settings.look);
        if library::resume() {
            start_at(player, 0, settings.last_frame);
        }
    });
}

/// Starts place `place` at `frame`: the start opens there, so nothing
/// before it sounds.
fn start_at(player: &mut Play, place: usize, frame: u64) {
    player.jump(place);
    player.play();
    if frame > 0 {
        player.seek(u32::try_from(frame).unwrap_or(u32::MAX));
    }
}

/// The library is up and the play order arranged: hands the queue to it,
/// renumbering the resumed track without a break, or starts it. False
/// while the player is in the middle of a change: try again next pass.
#[inline(never)]
fn arrive(view: &mut View, place: usize, frame: u64) -> bool {
    let done = with_player(|player| {
        let library = library::get_mut();
        if !library.resuming() {
            if player.queue().tracks() > 0 {
                start_at(player, place, frame);
            }
            return true;
        }
        if player.transport() == Transport::Stopped {
            // The resumed track ended while the library came up: on to
            // what follows it.
            library.adopt(|| true);
            if player.queue().tracks() > 0 {
                player.jump(place);
                player.next();
                player.play();
            }
            return true;
        }
        library.adopt(|| player.requeue(place))
    });
    if done {
        view.card_changed();
    }
    done
}

/// Follows the player with the listener's queue and makes the changes the
/// interface asked for, between stream changes; the player then opens
/// the new successor of its track without a break.
pub fn sync_queue(player: &mut Play) {
    let cursor = player.position().0;
    if library::get_mut().sync_queue(player.settled(), cursor) {
        player.requeue(cursor);
    } else if library::get().edits_waiting() {
        player.settle_paused();
    }
}

/// Records where playback stands, at the frame last heard, and the
/// volume.
pub(crate) fn note(player: &mut Play) {
    let (place, frame) = player.position();
    let heard = frame.saturating_sub(player.sink().pending_frames());
    let volumes = player.sink().volumes();
    let library = library::get_mut();
    let mut path = [0u8; 384];
    let last = library.path_of(place, &mut path);
    if !last.is_empty() {
        library.settings.last = Path::new(last);
        library.settings.last_frame = heard;
    }
    (library.settings.volume, library.settings.bt_volume) = volumes;
}

pub fn step_volume(player: &mut Play, up: bool) {
    let volume = player.sink().volume().step(up);
    player.set_volume(volume.level());
    settings_changed();
}

/// Darkens the screen, waits for the power key to come up (while it is down
/// it keeps the rail on by itself), then lets go of the power hold.
/// `awake_ms`: the time since `Panel::start` returned, which the panel's
/// sleep in must wait for (`Panel::sleep_after`).
fn power_off(bus: &mut Board, panel: &Panel, awake_ms: u32) -> ! {
    mmio::disable_interrupts();
    guard::stop(bus);
    backlight::off(bus);
    panel.sleep_after(bus, awake_ms);
    let mut released_ms = 0;
    while released_ms < RELEASE_MS {
        wait_tick(bus);
        released_ms = if keys::scan(bus).power {
            0
        } else {
            released_ms + TICK_MS
        };
    }
    pins::release_power(bus);
    // Still running means USB power: stay dark until it goes.
    loop {
        wait_tick(bus);
    }
}

/// Sleeps until the next SysTick, with interrupts masked (at power off):
/// the pending tick wakes the core and is cleared here, so no handler runs.
fn wait_tick(bus: &mut Board) {
    clock::clear_tick(bus);
    mmio::wait_for_interrupt();
    board::tick();
}

/// Where boot stops if it cannot take the registers. Unlike the main loop
/// it never waits for an interrupt, so the boot emulation can tell the two
/// apart.
extern "C" fn halt() -> ! {
    mmio::disable_interrupts();
    loop {
        core::hint::spin_loop();
    }
}

/// Panics compile to `udf #254` (`-Cpanic=immediate-abort`), which the
/// guard notes as a failed check; this keeps any other panic on that path.
#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    // SAFETY: an undefined instruction, taken as a fault.
    unsafe { core::arch::asm!("udf #254", options(noreturn)) }
}
