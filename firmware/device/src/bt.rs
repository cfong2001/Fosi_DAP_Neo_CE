//! The Bluetooth module and the clock chip on the device
//! (`ref/analysis/bluetooth.md`).
//!
//! The keys' handler drains UART1's receive FIFO into [`RX`] every
//! millisecond while the module is powered, as stock's receive interrupt
//! fills its buffer; the FIFO holds 64 bytes, under 6 ms of replies. The
//! thread hands what arrived to the link (`neo_bt::Bt`) in the "setup"
//! overlay, at once when bytes came or playback started or stopped, and
//! else once a second for its timers, so the overlay loads about once a
//! second while Bluetooth is on and never while it is off. The overlay
//! also holds the Bluetooth and Clock screens and the clock chip's code.
//!
//! The module's power pin and the DAC's pins are on GPIO2, whose data
//! register the engine writes, so the power steps run inside the engine
//! lock; so do the clock chip's transfers, on the DAC's I2C bus.

use core::sync::atomic::{AtomicBool, Ordering};

use neo_bt::{Bt, Link, Port, event};
use neo_hal::rtc::{self, DateTime};
use neo_hal::{battery, board as pins, dac, uart};
use neo_rt::Spsc;
use neo_ui::screens::EqPart;
use neo_ui::state::{Check, ClockSet, Command, SelfCheck, Verdict};

use crate::board::Board;

/// Bytes the module sent, from the keys' handler to the thread: 22 ms of
/// replies at 115,200 baud.
pub static RX: Spsc<u8, 256> = Spsc::new();
/// The module is powered and UART1 open: the keys' handler drains it.
static POWERED: AtomicBool = AtomicBool::new(false);

/// The keys' handler: the receive FIFO into [`RX`].
pub fn drain() {
    if !POWERED.load(Ordering::Acquire) {
        return;
    }
    // SAFETY: the handler runs after `Board::take`.
    let mut bus = unsafe { Board::shared() };
    while let Some(b) = uart::receive(&mut bus) {
        if !RX.push(b) {
            break;
        }
    }
}

/// The module's UART and power pin.
struct Radio;

impl Port for Radio {
    fn send(&mut self, frame: &[u8]) {
        // SAFETY: the thread runs after `Board::take`.
        uart::send(&mut unsafe { Board::shared() }, frame);
    }

    fn power(&mut self, on: bool) {
        if !on {
            POWERED.store(false, Ordering::Release);
        }
        neo_rt::engine(|| {
            // SAFETY: as above.
            let mut bus = unsafe { Board::shared() };
            if on {
                pins::run(&mut bus, uart::POWER_ON);
                uart::open(&mut bus);
            } else {
                pins::run(&mut bus, uart::POWER_OFF);
            }
        });
        if on {
            while RX.pop().is_some() {}
            POWERED.store(true, Ordering::Release);
        }
    }
}

/// The "setup" overlay's entry points.
pub struct Setup {
    /// The link's replies and timers ([`Bt::step`]): its [`event`] bits.
    pub step: fn(&mut Bt, u32, &[u8], bool, u32) -> u8,
    /// A Bluetooth command from the interface: its [`event`] bits.
    pub command: fn(&mut Bt, Command, u32) -> u8,
    /// The Bluetooth and Clock screens under their header.
    pub screens: EqPart,
    /// The clock chip's time as seconds since 2000, set to stock's default
    /// first if the chip lost it.
    pub read_clock: fn(u32) -> Option<u32>,
    /// Sets the chip's time; the seconds since 2000 it set.
    pub set_clock: fn(u32, ClockSet) -> Option<u32>,
    /// The self-check's first half ([`check_start`]).
    pub check_start: fn(&mut SelfCheck, &Bt, Known) -> Option<u32>,
    /// Its second half, [`CHECK_MS`] later ([`check_finish`]).
    pub check_finish: fn(&mut SelfCheck, &Bt, u32, Option<u32>, Option<u32>),
}

/// What the self-check takes from the view.
pub struct Known {
    pub pclk_hz: u32,
    pub card: bool,
    pub headphones: bool,
}

/// How long the self-check waits at least, for the clock chip to count,
/// and at most, for the Bluetooth module's banner (stock waits 5 s).
pub const CHECK_MS: u32 = 1_500;
pub const CHECK_MAX_MS: u32 = neo_bt::BANNER_MS;

crate::overlay! {
    /// Bluetooth's link and the clock chip, and their screens.
    pub static SETUP: Setup = "setup", Setup {
        step,
        command,
        screens: neo_ui::screens::setup_screens,
        read_clock,
        set_clock,
        check_start,
        check_finish,
    };
}

fn step(bt: &mut Bt, now: u32, rx: &[u8], playing: bool, auto_off_ms: u32) -> u8 {
    bt.step(now, rx, playing, auto_off_ms, &mut Radio)
}

fn command(bt: &mut Bt, cmd: Command, now: u32) -> u8 {
    let radio = &mut Radio;
    match cmd {
        Command::ToggleBluetooth if bt.on() => bt.power_off(radio) | event::SAVE,
        Command::ToggleBluetooth => {
            bt.power_on(now, radio);
            event::SAVE
        }
        Command::BtScan(on) => {
            bt.scan(on, radio);
            0
        }
        Command::BtPair(i) => {
            bt.pair(i, now, radio);
            0
        }
        Command::BtReconnect => {
            bt.reconnect(now, radio);
            0
        }
        Command::BtForget => bt.forget(now, radio),
        _ => 0,
    }
}

/// Stock's read and boot check (0x0306153a, 0x03062024): a time the chip
/// lost becomes stock's default, and the oscillator is started.
fn read_clock(pclk_hz: u32) -> Option<u32> {
    neo_rt::engine(|| {
        // SAFETY: the thread runs after `Board::take`.
        let bus = &mut unsafe { Board::shared() };
        let t = rtc::read(bus, pclk_hz).ok()?;
        if t.valid() {
            return Some(t.seconds());
        }
        let _ = rtc::start(bus, pclk_hz);
        rtc::set(bus, pclk_hz, &rtc::DEFAULT).ok()?;
        Some(rtc::DEFAULT.seconds())
    })
}

fn set_clock(pclk_hz: u32, c: ClockSet) -> Option<u32> {
    let t = DateTime {
        year: c.year,
        month: c.month,
        day: c.day,
        hour: c.hour,
        minute: c.minute,
        second: 0,
    };
    neo_rt::engine(|| {
        // SAFETY: as above.
        rtc::set(&mut unsafe { Board::shared() }, pclk_hz, &t).ok()
    })?;
    Some(t.seconds())
}

/// The link is up or on its way: the module answers.
fn linked(bt: &Bt) -> bool {
    matches!(bt.link, Link::Idle | Link::Connecting | Link::Connected)
}

fn verdict(ok: bool) -> Verdict {
    if ok { Verdict::Pass } else { Verdict::Fail }
}

/// The checks that need no wait, and the first clock read: its seconds
/// since 2000. With Bluetooth off it powers the module, whose banner the
/// view counts until [`check_finish`].
fn check_start(c: &mut SelfCheck, bt: &Bt, k: Known) -> Option<u32> {
    *c = SelfCheck::default();
    c.set(Check::Card, verdict(k.card), u32::from(k.card));
    c.set(Check::Headphones, Verdict::Info, u32::from(k.headphones));
    let mv = crate::input::battery_mv();
    c.set(Check::Battery, verdict(mv >= battery::PLAUSIBLE_MV), mv);
    let restart = crate::guard::last();
    c.set(Check::Restart, verdict(restart == 0), restart);
    // A link holds the DAC in reset (GPIO2.1), so it cannot reply then.
    let held = bt.link == Link::Connected;
    let (clock, dac, usb) = neo_rt::engine(|| {
        // SAFETY: the thread runs after `Board::take`.
        let bus = &mut unsafe { Board::shared() };
        let clock = rtc::read(bus, k.pclk_hz).ok();
        let dac = (!held).then(|| dac::read(bus, dac::POWER).ok());
        (clock, dac, battery::usb_power(bus))
    });
    c.set(Check::Usb, Verdict::Info, u32::from(usb));
    match dac {
        None => c.set(Check::Dac, Verdict::Info, 0),
        Some(r) => c.set(Check::Dac, verdict(r.is_some()), r.map_or(0, u32::from)),
    }
    if !bt.on() {
        Radio.power(true);
    } else if linked(bt) {
        c.set(Check::Bluetooth, Verdict::Pass, 15);
    }
    match clock {
        Some(t) => {
            c.values[Check::ClockChip as usize] = 1 | u32::from(t.valid()) << 1;
            Some(t.seconds())
        }
        None => {
            c.set(Check::ClockChip, Verdict::Fail, 0);
            None
        }
    }
}

/// The checks that waited: the clock chip read again against `seconds`,
/// and the module's banner, `bytes` of it when this check powered it.
fn check_finish(
    c: &mut SelfCheck,
    bt: &Bt,
    pclk_hz: u32,
    seconds: Option<u32>,
    bytes: Option<u32>,
) {
    if let Some(before) = seconds {
        let after = neo_rt::engine(|| {
            // SAFETY: as above.
            rtc::read(&mut unsafe { Board::shared() }, pclk_hz).ok()
        });
        let mut v = c.value(Check::ClockChip);
        if let Some(t) = after
            && (1..=6).contains(&t.seconds().wrapping_sub(before))
        {
            v |= 4;
        }
        c.set(Check::ClockChip, verdict(v == 7), v);
    }
    if c.verdicts[Check::Bluetooth as usize] == Verdict::Pending {
        let (ok, n) = match bytes {
            Some(n) => {
                if !bt.on() {
                    Radio.power(false);
                }
                (n > 0, n.min(14))
            }
            None => (linked(bt), 15),
        };
        c.set(Check::Bluetooth, verdict(ok), if ok { n } else { 0 });
    }
}
