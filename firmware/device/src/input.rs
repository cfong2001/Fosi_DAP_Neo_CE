//! The keys, the wheel and the headphone jack, read by PendSV's handler,
//! which SysTick pends every millisecond.
//!
//! OK and power count after 3 equal samples (`keys::KeyFilter`), Vol+
//! and Vol- after 2 still readings inside their band (`adc::Ladder`), and
//! the wheel by position, a step every two phases (`keys::Detents`).
//!
//! PendSV runs below the engine, so a long engine run or engine lock
//! makes it late, though the clock goes on (`board::now_ms`). A late run
//! reads the pins once and counts as one sample: reading them again at
//! the same instant would tell the debouncers nothing new, and a burst of
//! equal reads would let a bounce pass as steady. What counts time (the
//! jack's window, the power key's hold, the gestures' long press) takes
//! the milliseconds that passed, so a hold is as long as it was.
//!
//! Each change goes to the interface as a raw event with its millisecond
//! ([`RAWS`], read by the thread). Its audible part does not wait for the
//! thread, which may be drawing a frame or walking the card: when the
//! interface is neither locked, hidden by focus mode nor dark, and has
//! seen every input that could change what a key means, an input that
//! [`neo_ui::ui::audible`] maps to a command (volume, pause, skip) is
//! applied here, inside the engine lock, and noted in [`APPLIED`] so the
//! thread does not apply it again ([`applied`]). Pulling the headphones
//! out pauses here too.

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use neo_hal::adc::{Ladder, Sample, Scan};
use neo_hal::battery::{self, Gauge};
use neo_hal::jack::{self, Jack};
use neo_hal::keys::{self, Detents, KeyFilter, Keys, PowerKey, Turn};
use neo_playback::Transport;
use neo_rt::Spsc;
use neo_ui::input::{Button, Gestures, Input, Raw};
use neo_ui::state::Command;
use neo_ui::ui::audible;

use crate::board::Board;
use crate::{Play, view};

/// Raw inputs and their millisecond, for the thread.
pub static RAWS: Spsc<(Raw, u32), 64> = Spsc::new();
/// Commands applied here, and the millisecond of the input that gave them.
static APPLIED: Spsc<(Command, u32), 16> = Spsc::new();
/// Set once the power key has been held long enough to switch off.
pub static POWER_OFF: AtomicBool = AtomicBool::new(false);
/// The jack changed; and whether headphones are in.
pub static JACK_CHANGED: AtomicBool = AtomicBool::new(false);
pub static PLUGGED: AtomicBool = AtomicBool::new(false);
/// The gauge for the thread: 0 until a plausible sample, else the percent
/// in bits 7:0, charging in bit 8, 1 in bit 9 and the millivolts in 31:16.
static BATTERY: AtomicU32 = AtomicU32::new(0);
/// Set once the cell has stayed low long enough to switch off.
pub static BATTERY_EMPTY: AtomicBool = AtomicBool::new(false);

/// The battery as the gauge last showed it.
pub fn battery() -> Option<neo_ui::state::Battery> {
    let bits = BATTERY.load(Ordering::Relaxed);
    (bits & 0x200 != 0).then_some(neo_ui::state::Battery {
        percent: bits as u8,
        charging: bits & 0x100 != 0,
    })
}

/// The cell's filtered millivolts, 0 before a plausible sample.
pub fn battery_mv() -> u32 {
    BATTERY.load(Ordering::Relaxed) >> 16
}

const OPEN: u32 = 1;
const NOW_PLAYING: u32 = 2;
const JACK_PAUSE: u32 = 4;
const COUNTING: u32 = 8;
static MODE: AtomicU32 = AtomicU32::new(0);
static HIDES_AT: AtomicU32 = AtomicU32::new(0);
/// Raw inputs the thread has handed to the interface.
static SEEN: AtomicU32 = AtomicU32::new(0);

/// The interface as of the thread's last raw input.
pub struct Mode {
    /// Not locked, not hidden by focus mode, the screen lit.
    pub open: bool,
    pub now_playing: bool,
    pub jack_pause: bool,
    /// When focus mode would hide the controls.
    pub hides_at: Option<u32>,
    /// Raw inputs handed to the interface so far.
    pub seen: u32,
}

/// The thread, after the interface took its inputs.
pub fn publish(mode: Mode) {
    HIDES_AT.store(mode.hides_at.unwrap_or(0), Ordering::Relaxed);
    let flag = |on: bool, bit: u32| if on { bit } else { 0 };
    let bits = flag(mode.open, OPEN)
        | flag(mode.now_playing, NOW_PLAYING)
        | flag(mode.jack_pause, JACK_PAUSE)
        | flag(mode.hides_at.is_some(), COUNTING);
    MODE.store(bits, Ordering::Release);
    SEEN.store(mode.seen, Ordering::Release);
}

/// The thread, before it applies `cmd` from an input at `now`: true if
/// the handler applied it already. Entries the interface never gave back
/// (it read an input otherwise) are dropped after a second.
pub fn applied(cmd: Command, now: u32) -> bool {
    while let Some((done, at)) = APPLIED.peek() {
        if done == cmd {
            APPLIED.pop();
            return true;
        }
        if now.wrapping_sub(at) as i32 <= 1000 {
            break;
        }
        APPLIED.pop();
    }
    false
}

pub struct Keyboard {
    bus: Board,
    wheel: Detents,
    /// OK and power, debounced.
    filter: KeyFilter,
    shown: Keys,
    /// The press that switched the player on is not an input.
    power_armed: bool,
    power: PowerKey,
    scan: Scan,
    gauge: Gauge,
    ladder: Ladder,
    jack: Jack,
    gestures: Gestures,
    /// Raw inputs queued so far, and how many were queued when the last
    /// input came that the interface may read differently from here.
    pushed: u32,
    unsure: u32,
    /// The millisecond of the last poll.
    polled: u32,
}

impl Keyboard {
    pub fn new(mut bus: Board, wheel: Detents, jack: Jack) -> Self {
        let shown = keys::scan(&mut bus);
        PLUGGED.store(jack.plugged(), Ordering::Relaxed);
        Self {
            bus,
            wheel,
            filter: KeyFilter::new(shown),
            shown,
            power_armed: !shown.power,
            power: PowerKey::default(),
            scan: Scan::default(),
            gauge: Gauge::default(),
            ladder: Ladder::default(),
            jack,
            gestures: Gestures::default(),
            pushed: 0,
            unsure: 0,
            polled: crate::board::now_ms(),
        }
    }

    /// Runs the engine as soon as PendSV returns.
    pub fn pend_engine(&mut self) {
        neo_hal::nvic::pend(&mut self.bus, neo_hal::nvic::MAILBOX);
    }

    /// One sample at `now`, however many milliseconds since the last:
    /// PendSV's handler. Nothing in the same millisecond again.
    pub fn poll(&mut self, now: u32) {
        let elapsed = now.wrapping_sub(self.polled);
        if elapsed == 0 {
            return;
        }
        self.polled = now;
        let bus = &mut self.bus;
        let keys = self.filter.update(keys::scan(bus));
        let mut raws = [None; 4];
        if let Some(turn) = keys::poll_detents(bus, &mut self.wheel) {
            raws[0] = Some(Raw::Wheel(if turn == Turn::Rising { 1 } else { -1 }));
        }
        if keys.ok != self.shown.ok {
            raws[1] = Some(edge(Button::Ok, keys.ok));
        }
        if keys.power != self.shown.power {
            if self.power_armed {
                raws[2] = Some(edge(Button::Power, keys.power));
            }
            self.power_armed |= !keys.power;
        }
        self.shown = keys;
        match self.scan.poll(bus) {
            Some(Sample::Ladder(value)) => {
                let held = self.ladder.held();
                raws[3] = match self.ladder.update(value) {
                    Some(Some(key)) => Some(Raw::Down(view::ladder_button(key))),
                    Some(None) => held.map(|key| Raw::Up(view::ladder_button(key))),
                    None => None,
                };
            }
            Some(Sample::Battery(value)) => {
                self.gauge.sample(value, battery::usb_power(bus));
                if let Some(r) = self.gauge.reading() {
                    let bits = r.millivolts.min(0xFFFF) << 16
                        | 0x200
                        | u32::from(r.charging) << 8
                        | u32::from(r.percent);
                    BATTERY.store(bits, Ordering::Relaxed);
                }
                if self.gauge.must_shut_down() {
                    BATTERY_EMPTY.store(true, Ordering::Release);
                }
            }
            None => {}
        }
        if let Some(plugged) = self.jack.update(jack::read(bus), elapsed) {
            PLUGGED.store(plugged, Ordering::Relaxed);
            JACK_CHANGED.store(true, Ordering::Release);
            if !plugged && MODE.load(Ordering::Acquire) & JACK_PAUSE != 0 {
                crate::with_player(Play::pause);
            }
        }
        if self.power.update(keys.power, elapsed) {
            POWER_OFF.store(true, Ordering::Release);
        }
        for raw in raws.into_iter().flatten() {
            if RAWS.push((raw, now)) {
                self.pushed = self.pushed.wrapping_add(1);
            }
            if let Some(input) = self.gestures.raw(raw, now) {
                self.act(input, now, 0);
            }
        }
        // A long press is read by the interface no earlier than its
        // button's release, one raw input on.
        if let Some(input) = self.gestures.tick(now) {
            self.act(input, now, 1);
        }
    }

    /// Applies `input` here if the interface would give the same command.
    fn act(&mut self, input: Input, now: u32, after: u32) {
        let seen = SEEN.load(Ordering::Acquire);
        let mode = MODE.load(Ordering::Acquire);
        let hides_at = HIDES_AT.load(Ordering::Relaxed);
        let sure = mode & OPEN != 0
            && self.unsure.wrapping_sub(seen) as i32 <= 0
            && (mode & COUNTING == 0 || now.wrapping_sub(hides_at) as i32 + 1 < 0);
        let cmd = audible(input, mode & NOW_PLAYING != 0).filter(|_| sure);
        match cmd {
            Some(cmd) if crate::with_player(|p| fast(cmd, p)) => {
                APPLIED.push((cmd, now));
            }
            _ => self.unsure = self.pushed.wrapping_add(after),
        }
    }
}

/// The audible commands, as the interface's `apply` has them; false for
/// what only the thread does (a start after the queue ended).
fn fast(cmd: Command, player: &mut Play) -> bool {
    match cmd {
        Command::Volume(steps) => {
            for _ in 0..steps.unsigned_abs() {
                crate::step_volume(player, steps > 0);
            }
        }
        Command::Next => player.next(),
        Command::Prev => player.previous(),
        Command::TogglePause => match player.transport() {
            Transport::Playing => player.pause(),
            Transport::Paused => player.play(),
            Transport::Stopped => return false,
        },
        _ => return false,
    }
    true
}

fn edge(button: Button, down: bool) -> Raw {
    if down {
        Raw::Down(button)
    } else {
        Raw::Up(button)
    }
}
