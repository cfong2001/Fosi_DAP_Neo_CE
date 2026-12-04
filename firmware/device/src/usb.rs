//! USB mass storage of the microSD card (crates/usb).
//!
//! Module 0 keeps only [`Watch`], which follows VBUS from the main loop.
//! When power comes, the "usb" overlay powers the controller up and
//! connects it. A computer then resets the bus within a few hundred
//! milliseconds; a charger never does. So a bus reset within
//! [`LISTEN_MS`] starts a session, and without one the controller goes
//! back off and the player charges as before.
//!
//! A session runs whole inside the overlay, polled, with no USB interrupt
//! (the IRQ 5 vector keeps its fault handler). It stops playback, writes
//! the settings as at power off, and closes the card as if it came out:
//! from then on only the computer reaches the card, a transfer at a time
//! inside the engine lock, through the index's RAM. It shows the USB
//! screen, keeps the backlight and the watchdog going, and drops every
//! key but the power key's long press. It ends when the cable comes out,
//! when the computer ejects the card (the player then charges until the
//! cable comes out), or at power off. The main loop then opens the card
//! again as if it went in, so the library rebuilds its index if the
//! computer changed the card.
//!
//! Only the microSD card is offered: the eMMC never is.

use core::sync::atomic::Ordering;

use neo_hal::backlight::{self, Backlight};
use neo_hal::card::{self, SdCard};
use neo_hal::panel::Panel;
use neo_hal_regs::{Bus, usb as regs};
use neo_ui::screens::{self, UsbView};
use neo_usb::device::{Device, State};
use neo_usb::msc::{Disk, MassStorage};
use neo_usb::{Speed, power};

use crate::board::{self, Board};
use crate::view::View;
use crate::{guard, input, library};

/// The overlay's entry points.
pub struct Table {
    connect: fn(Board) -> bool,
    disconnect: fn(Board),
    session: fn(Board, &Panel, &mut Backlight, &mut View) -> Ended,
}

crate::overlay! {
    /// USB: the controller and a mass storage session.
    static OVERLAY: Table = "usb", Table { connect, disconnect, session };
}

/// How long after power comes a bus reset still means a computer.
pub const LISTEN_MS: u32 = 2000;
/// GINTSTS's bus reset bit.
const BUS_RESET: u32 = 1 << 12;
/// The USB screen repaints at most this often while what it shows
/// changes, and at least this often for its clock.
const PAINT_MS: u32 = 100;
const CLOCK_MS: u32 = 1000;

/// How a session ended.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    /// The card is out of the slot: nothing changed.
    NoCard,
    /// The card did not open again for the computer.
    CardFailed,
    Unplugged,
    Ejected,
    /// The power key or an empty battery: the main loop switches off.
    PowerOff,
}

#[derive(Clone, Copy)]
enum Phase {
    Off,
    /// Connected since this millisecond, waiting for a bus reset.
    Listening(u32),
    /// VBUS without a computer, or after a session that did not end with
    /// the cable out.
    Charging,
}

/// Follows VBUS from the main loop.
pub struct Watch {
    phase: Phase,
    /// A computer reset the bus: the screen wakes and the clocks go to the
    /// top profile, and the session starts once they have.
    reset: bool,
}

impl Watch {
    pub const fn new() -> Self {
        Self {
            phase: Phase::Off,
            reset: false,
        }
    }

    /// A computer is waiting for its session (`poll`'s `ready`).
    pub fn waiting(&self) -> bool {
        self.reset
    }

    /// Runs at `now`; `ready`: the screen is lit and the cores run at the
    /// top profile, as a session needs. `Some(true)` after a session took
    /// the card: the main loop opens it again as a card that went in.
    pub fn poll(
        &mut self,
        mut bus: Board,
        now: u32,
        ready: bool,
        panel: &Panel,
        light: &mut Backlight,
        view: &mut View,
    ) -> Option<bool> {
        let power = power::vbus(&mut bus);
        match self.phase {
            Phase::Off if power => {
                self.phase = match OVERLAY.call(|t| (t.connect)(bus)) {
                    Some(true) => Phase::Listening(now),
                    _ => Phase::Charging,
                };
            }
            Phase::Listening(_) if !power => {
                OVERLAY.call(|t| (t.disconnect)(bus));
                self.phase = Phase::Off;
            }
            Phase::Listening(_) if bus.read(regs::GINTSTS) & BUS_RESET != 0 => {
                self.reset = true;
                if !ready {
                    return None;
                }
                self.reset = false;
                take_card(&mut bus);
                let ended = OVERLAY.call(|t| (t.session)(bus, panel, light, view));
                self.phase = match ended {
                    Some(Ended::Unplugged) => Phase::Off,
                    _ => Phase::Charging,
                };
                let took = matches!(
                    ended,
                    Some(Ended::CardFailed | Ended::Unplugged | Ended::Ejected)
                );
                return took.then_some(true);
            }
            Phase::Listening(since) if now.wrapping_sub(since) > LISTEN_MS => {
                OVERLAY.call(|t| (t.disconnect)(bus));
                self.phase = Phase::Charging;
            }
            Phase::Charging if !power => self.phase = Phase::Off,
            _ => {}
        }
        None
    }
}

/// Before a session: playback stops, the settings are written as at power
/// off and the card is closed as if it came out. In module 0, since the
/// settings writer is in another overlay, which the session's cannot load.
#[inline(never)]
fn take_card(bus: &mut Board) {
    if !card::present(bus) {
        return;
    }
    crate::with_player(|player| {
        crate::note(player);
        player.stop();
    });
    neo_rt::engine(|| library::get_mut().eject());
}

/// Powers the controller up and connects it as a high-speed device.
fn connect(mut bus: Board) -> bool {
    power::up(&mut bus, Speed::High).is_ok()
}

fn disconnect(mut bus: Board) {
    power::down(&mut bus);
}

/// The microSD card for the computer: each transfer inside the engine
/// lock, as every other card access.
struct Sd {
    card: SdCard,
    bus: Board,
}

impl Disk for Sd {
    fn blocks(&self) -> u32 {
        self.card.0.blocks
    }

    fn writable(&self) -> bool {
        cfg!(not(feature = "read-only"))
    }

    fn read(&mut self, lba: u32, buf: &mut [u8]) -> bool {
        let (card, bus) = (&self.card, &mut self.bus);
        neo_rt::engine(|| card.0.read(bus, lba, buf)).is_ok()
    }

    #[cfg(not(feature = "read-only"))]
    fn write(&mut self, lba: u32, data: &[u8]) -> bool {
        let (card, bus) = (&self.card, &mut self.bus);
        neo_rt::engine(|| card.write(bus, lba, data)).is_ok()
    }

    #[cfg(feature = "read-only")]
    fn write(&mut self, _lba: u32, _data: &[u8]) -> bool {
        false
    }
}

/// A mass storage session, from the bus reset that started it.
fn session(mut bus: Board, panel: &Panel, light: &mut Backlight, view: &mut View) -> Ended {
    if !card::present(&mut bus) {
        power::down(&mut bus);
        return Ended::NoCard;
    }
    // Keys apply nothing to the player from here (`input::Keyboard`).
    input::publish(input::Mode {
        open: false,
        now_playing: false,
        jack_pause: false,
        hides_at: None,
        seen: 0,
    });
    let opened = neo_rt::engine(|| SdCard::open(&mut bus, library::get_mut().source()));
    view.card_changed();
    let Ok(card) = opened else {
        power::down(&mut bus);
        return Ended::CardFailed;
    };
    let buf = neo_rt::engine(|| library::get_mut().lend_arena());
    let mut msc = MassStorage::new(Sd { card, bus }, buf);
    let mut device = Device::new(bus);
    let mut shown = None;
    let mut painted_at = board::now_ms();
    let ended = loop {
        device.poll(&mut msc);
        while input::RAWS.pop().is_some() {}
        if !power::vbus(&mut bus) {
            break Ended::Unplugged;
        }
        if msc.ejected() && msc.idle() {
            break Ended::Ejected;
        }
        if input::POWER_OFF.load(Ordering::Acquire) || input::BATTERY_EMPTY.load(Ordering::Acquire)
        {
            break Ended::PowerOff;
        }
        let now = board::now_ms();
        let counters = msc.counters;
        let shows = UsbView {
            connected: device.state() == State::Configured,
            read_only: !msc.disk.writable(),
            read_kib: counters.read_blocks / 2,
            written_kib: counters.written_blocks / 2,
        };
        let since = now.wrapping_sub(painted_at);
        if (shown != Some(shows) && since >= PAINT_MS) || since >= CLOCK_MS || shown.is_none() {
            let headphones = input::PLUGGED.load(Ordering::Relaxed);
            view.paint_with(headphones, &mut bus, panel, |scene, state, fonts| {
                screens::usb(scene, state, &shows, fonts)
            });
            (shown, painted_at) = (Some(shows), now);
        }
        light.aim(backlight::position_for_low(View::brightness()), now);
        light.tick(&mut bus, now);
        guard::feed(&mut bus);
    };
    power::down(&mut bus);
    neo_rt::engine(|| msc.disk.card.close(&mut bus));
    ended
}
