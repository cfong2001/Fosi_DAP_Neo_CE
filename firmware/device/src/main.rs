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

#![no_std]
#![no_main]

mod board;
mod library;
mod output;
mod programs;
mod screen;
mod update;

use core::arch::naked_asm;
use core::fmt::Write;
use core::panic::PanicInfo;

use neo_hal::adc::{self, Key, Ladder};
use neo_hal::clock::{self, ClockWords, Clocks};
use neo_hal::core1::Core1;
use neo_hal::jack::{self, Jack};
use neo_hal::keys::{self, PowerKey, Turn};
use neo_hal::mmc::Source;
use neo_hal::panel::Panel;
use neo_hal::{backlight, board as pins};
use neo_hal_regs::mmio::{self, Highram};
use neo_hal_regs::{Bus, nvic, scb, syst};
use neo_link::Link;
use neo_playback::{Engine, Notice, Player, Queue, Transport};

use board::{Board, Clock, Slot};
use library::{Library, SdFile, State};
use neo_playback::settings::Path;
use output::Output;
use programs::{Missing, Store};
use screen::{Line, Screen};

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
/// Holding Vol+ or Vol- this long skips a track (NeoPod's hold-to-skip);
/// a shorter press steps the volume (stock).
const SKIP_HOLD_MS: u32 = 500;
/// A changed setting is written to the card this long after the last
/// change (with the `sd-write` feature).
const SAVE_AFTER_MS: u32 = 3000;

static PLAYER: Slot<Play> = Slot::new();

/// What the player is doing, for the emulation (and a debugger) to read:
/// tagged `NEOPLAY1`, then transport (0 stopped, 1 playing, 2 paused), the
/// queue position, underruns, tracks that failed, 1 once the queue ended,
/// 1 while headphones are in, the tracks in the queue, and the gain
/// stage and EQ bands in use. Written every tick.
#[repr(C)]
struct Report {
    magic: [u8; 8],
    words: [u32; WORDS],
}

const WORDS: usize = 9;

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

type Play = Player<Engine<Core1<Board, Highram>, SdFile, Store>, Output, Library, Clock>;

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
/// (module 0, 0x030556e4..0x0305571a), then runs the player.
extern "C" fn start() -> ! {
    let Some(mut bus) = Board::take() else { halt() };
    bus.write(scb::SHCSR, 0);
    bus.write(syst::CSR, 0);
    for (icer, icpr) in nvic::ICER.into_iter().zip(nvic::ICPR) {
        bus.write(icer, u32::MAX);
        bus.write(icpr, u32::MAX);
    }
    bus.write(scb::VTOR, &raw const VECTOR_TABLE as u32);
    bus.write(scb::AIRCR, AIRCR_VECTCLRACTIVE);
    mmio::barrier();
    run(bus)
}

fn run(mut bus: Board) -> ! {
    // Power hold is the first step: the player stays on from here.
    pins::run(&mut bus, pins::INIT);
    let clocks = Clocks::from_words(ClockWords::read(&mut bus));
    clock::start_tick(&mut bus, clocks.core_hz);
    let mut wheel = keys::init(&mut bus);
    pins::run(&mut bus, jack::INIT);
    let mut jack = Jack::new(jack::read(&mut bus));
    adc::init(&mut bus);
    let screen = Screen {
        panel: Panel::start(&mut bus),
    };
    screen.clear(&mut bus);
    backlight::on(&mut bus, clocks.pclk_hz, backlight::LOW_PERCENT[BRIGHTNESS]);
    let source = Source::for_system(clocks.core_hz);
    update::run(bus, source, &screen.panel);
    let store = Store::open(bus, source);
    let mut title = Line::default();
    let _ = match store.status() {
        Ok(count) => write!(title, " Neo CE   {count} decoders"),
        Err(Missing::Emmc) => write!(title, " Neo CE   no eMMC"),
        Err(Missing::Package) => write!(title, " Neo CE   no firmware slot"),
        Err(Missing::Read) => write!(title, " Neo CE   eMMC read failed"),
    };
    screen.title(&mut bus, title.as_str());
    let player = make_player(bus, store, clocks.pclk_hz, source);
    player.queue_mut().mount();
    start_card(player);
    let report = REPORT.put_with(|| Report {
        magic: *b"NEOPLAY1",
        words: [0; WORDS],
    });
    let mut unsaved_ms: Option<u32> = None;
    let mut failed = 0;
    let mut ended = 0;
    let mut ui = Ui::default();
    ui.draw(&screen, &mut bus, player, true, jack.plugged());

    let mut shown = keys::scan(&mut bus);
    let mut power = PowerKey::default();
    let mut ladder = Ladder::default();
    let mut ladder_key: Option<(Key, u32)> = None;
    loop {
        let now = keys::scan(&mut bus);
        let step = match keys::poll_wheel(&mut bus, &mut wheel) {
            Some(Turn::Rising) => Some(true),
            Some(Turn::Falling) => Some(false),
            None => None,
        };
        if let Some(up) = step {
            step_volume(player, up);
            unsaved_ms = Some(0);
        }
        if now.ok && !shown.ok {
            match player.transport() {
                Transport::Playing => player.pause(),
                Transport::Paused => player.play(),
                Transport::Stopped => {
                    // After the last track, OK starts the queue again.
                    if ended == 1 {
                        player.jump(0);
                        ended = 0;
                    }
                    player.play();
                }
            }
        }
        shown = now;
        if let Some(reading) = ladder.poll(&mut bus) {
            ladder_key = match (ladder_key, reading) {
                (Some((key, ms)), Some(now_key)) if key == now_key => {
                    if ms + 1 == SKIP_HOLD_MS {
                        match key {
                            Key::Up => player.next(),
                            Key::Down => player.previous(),
                        }
                    }
                    Some((key, ms + 1))
                }
                (Some((key, ms)), _) => {
                    if ms < SKIP_HOLD_MS {
                        step_volume(player, key == Key::Up);
                        unsaved_ms = Some(0);
                    }
                    reading.map(|k| (k, 0))
                }
                (None, _) => reading.map(|k| (k, 0)),
            };
        }
        if let Some(plugged) = jack.update(jack::read(&mut bus), TICK_MS) {
            if !plugged && player.queue().settings.jack_pause {
                player.pause();
            }
            ui.shown = None;
        }
        let changed = player.queue_mut().poll(TICK_MS);
        if let Some(inserted) = changed {
            (failed, ended) = (0, 0);
            player.stop();
            if inserted {
                start_card(player);
            }
        }
        player.sink_mut().service();
        player.poll();
        let mut redraw = changed.is_some();
        while let Some(notice) = player.event() {
            match notice {
                Notice::TrackFailed(..) => failed += 1,
                Notice::QueueEnded => ended = 1,
                Notice::TrackStarted(_) => unsaved_ms = Some(0),
            }
            ui.notice = Some(notice);
            redraw = true;
        }
        let transport = match player.transport() {
            Transport::Stopped => 0,
            Transport::Playing => 1,
            Transport::Paused => 2,
        };
        let track = player.position().0 as u32;
        report.set([
            transport,
            track,
            player.sink().underruns,
            failed,
            ended,
            u32::from(jack.plugged()),
            player.queue().tracks() as u32,
            player.dsp().gain() as u32,
            player.dsp().active() as u32,
        ]);
        ui.draw(&screen, &mut bus, player, redraw, jack.plugged());
        unsaved_ms = unsaved_ms.map(|ms| ms + TICK_MS);
        if unsaved_ms.is_some_and(|ms| ms >= SAVE_AFTER_MS) {
            unsaved_ms = None;
            save(player);
        }
        if power.update(now.power, TICK_MS) {
            save(player);
            player.stop();
            player.sink_mut().shut_down();
            player.core1_mut().link.stop();
            power_off(&mut bus, &screen.panel);
        }
        wait_tick(&mut bus);
    }
}

/// The player, built in its static: everything it owns is too large for
/// the 16 KiB stack twice over. Not inlined, so the temporaries go with it.
#[inline(never)]
fn make_player(bus: Board, store: Store, pclk_hz: u32, source: Source) -> &'static mut Play {
    let library = Library::start(bus, source);
    let Some(ram) = Highram::take() else { halt() };
    let engine = Engine {
        link: Link::new(Core1::new(bus, ram)),
        images: store,
    };
    let output = Output::new(bus, pclk_hz);
    PLAYER.put_with(|| Player::new(engine, output, library, Clock))
}

/// Applies a new card's settings and starts its play order where the
/// settings left off.
#[inline(never)]
fn start_card(player: &mut Play) {
    let settings = player.queue().settings;
    player.set_volume(settings.volume);
    player.set_eq(settings.eq);
    player.set_replay_gain(settings.rg);
    player.set_repeat(settings.repeat);
    let seed = (<Clock as neo_playback::Clock>::now(&Clock) / 1000) as u32 ^ 0x9E37_79B9;
    let (place, frame) = player.queue_mut().arrange(seed);
    if player.queue().tracks() == 0 {
        return;
    }
    player.jump(place);
    player.play();
    if frame > 0 {
        player.seek(u32::try_from(frame).unwrap_or(u32::MAX));
    }
}

/// Records where playback stands and the volume, and writes the settings
/// file if they changed (only with the `sd-write` feature).
#[inline(never)]
fn save(player: &mut Play) {
    let (place, frame) = player.position();
    let volume = player.sink().volume().level();
    let library = player.queue_mut();
    let mut path = [0u8; 384];
    let last = library.path_of(place, &mut path);
    if !last.is_empty() {
        library.settings.last = Path::new(last);
        library.settings.last_frame = frame;
    }
    library.settings.volume = volume;
    library.save();
}

fn step_volume(player: &mut Play, up: bool) {
    let volume = player.sink().volume().step(up);
    player.set_volume(volume.level());
}

/// What the screen shows, so only what changed is redrawn.
#[derive(Default)]
struct Ui {
    notice: Option<Notice>,
    shown: Option<Shown>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Shown {
    transport: Transport,
    track: usize,
    volume: u8,
    underruns: u32,
    headphones: bool,
    /// Rate, bits, and whether I2S plays the rate.
    format: Option<(u32, u8, bool)>,
}

impl Ui {
    fn draw(
        &mut self,
        screen: &Screen,
        bus: &mut Board,
        player: &Play,
        list: bool,
        headphones: bool,
    ) {
        let library = player.queue();
        let (track, _) = player.position();
        let output = player.sink();
        let format = output.format().map(|(f, ok)| (f.rate, f.bits, ok));
        let state = Shown {
            transport: player.transport(),
            track,
            volume: output.volume().level(),
            underruns: output.underruns,
            headphones,
            format,
        };
        if !list && self.shown == Some(state) {
            return;
        }
        let track_moved = self
            .shown
            .is_none_or(|s| s.track != track || s.transport != state.transport);
        self.shown = Some(state);
        if list || track_moved {
            let current = (player.transport() != Transport::Stopped).then_some(track);
            screen.list(bus, library, track, current);
            let mut line = Line::default();
            let mut buf = [0u8; 256];
            let name = library.name_of(track, &mut buf);
            let _ = match (library.state(), player.transport()) {
                ((State::CardFailed, code), _) => write!(line, "card failed ({code})"),
                ((State::VolumeFailed, code), _) => write!(line, "no volume ({code:#x})"),
                ((State::Empty, _), _) => write!(line, "no card"),
                (_, _) if library.tracks() == 0 => write!(line, "no audio files"),
                (_, Transport::Playing) => {
                    write!(line, "> {}/{} {name}", track + 1, library.tracks())
                }
                (_, Transport::Paused) => {
                    write!(line, "|| {}/{} {name}", track + 1, library.tracks())
                }
                (_, Transport::Stopped) => match self.notice {
                    Some(Notice::QueueEnded) => write!(line, "end of queue"),
                    _ => write!(line, "stopped"),
                },
            };
            screen.track(bus, line.as_str());
        }
        let mut line = Line::default();
        let _ = write!(line, " vol {:3}", output.volume().level());
        let _ = match format {
            Some((rate, bits, true)) => write!(
                line,
                "  {}.{} kHz {bits} bit",
                rate / 1000,
                rate % 1000 / 100
            ),
            Some((rate, _, false)) => write!(line, "  {rate} Hz: no I2S rate"),
            None => Ok(()),
        };
        if output.underruns > 0 {
            let _ = write!(line, "  u{}", output.underruns);
        }
        if !headphones {
            let _ = write!(line, "  no hp");
        }
        screen.status(bus, line.as_str());
    }
}

/// Darkens the screen, waits for the power key to come up (while it is down
/// it keeps the rail on by itself), then lets go of the power hold.
fn power_off(bus: &mut Board, panel: &Panel) -> ! {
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
    pins::release_power(bus);
    // Still running means USB power: stay dark until it goes.
    loop {
        wait_tick(bus);
    }
}

/// Sleeps until the next SysTick. Interrupts stay masked; the pending tick
/// wakes the core and is cleared here, so no handler runs.
fn wait_tick(bus: &mut Board) {
    clock::clear_tick(bus);
    mmio::wait_for_interrupt();
    bus.tick();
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
