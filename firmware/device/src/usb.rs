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
//!
//! # USB DAC mode
//!
//! When a computer is found, the player asks what it should be: a USB disk
//! or a USB DAC ([`choose`]). The choice is remembered as `usb-mode` in
//! `/NEOCE.CFG` and is the highlighted row the next time; it is taken after
//! a few seconds without a key. The controller is taken off the bus for the
//! question and put back after it, so the computer enumerates once, the
//! device the listener chose: a disk at high speed (the session above), or
//! a UAC1 sound card at full speed ([`dac`], `neo_usb::uac`).
//!
//! A DAC session stops playback and closes the card as a disk session does,
//! for the library's arena, which holds its ring. It then takes the
//! computer's isochronous packets into the ring ([`neo_usb::uac::UsbAudio`]),
//! and from the ring, a millisecond at a time, through the host's volume
//! and mute and the EQ if it is on, into the output's staging queue
//! ([`crate::output::Output`]) and so the I2S DMA and the DAC, as the
//! player's own tracks go. The wheel and the volume keys set the DAC's
//! analog volume, as in Now Playing; the computer's volume is applied to
//! the samples. OK turns the EQ on or off. It is polled, as the disk is.
//! The screen dims and goes off after the screen timeout, and wakes with a
//! key.

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use neo_hal::backlight::{self, Backlight};
use neo_hal::card::{self, SdCard};
use neo_hal::panel::Panel;
use neo_hal_regs::{Bus, usb as regs};
use neo_link::Format;
use neo_playback::Sink;
use neo_playback::dsp::{Design, Dsp, EqSettings, to_q28};
use neo_playback::settings::UsbMode;
use neo_ui::input::{Button, Gestures, Input};
use neo_ui::screens::{self, DacView, UsbChoice, UsbView};
use neo_ui::state::{Command, UsbAudio as AudioCounts};
use neo_ui::ui::audible;
use neo_usb::device::{Device, State};
use neo_usb::msc::{Disk, MassStorage};
use neo_usb::uac::{self, AudioRing, Pass, Playout, Stream};
use neo_usb::{Speed, power};

use crate::board::{self, Board, Slot};
use crate::eq::EQ;
use crate::view::View;
use crate::{guard, input, library};

/// The overlay's entry points.
pub struct Table {
    connect: fn(Board, Speed) -> bool,
    disconnect: fn(Board),
    session: fn(Board, &Panel, &mut Backlight, &mut View) -> Ended,
    dac: fn(Board, &Panel, &mut Backlight, &mut View) -> Ended,
}

crate::overlay! {
    /// USB: the controller, the mode chooser, a mass storage session and a
    /// DAC session.
    static OVERLAY: Table = "usb", Table { connect, disconnect, session, dac };
}

/// The "usbchoice" overlay's entry point: the question a computer is
/// answered with, which runs before the session's overlay loads.
pub struct Choice {
    choose: fn(Board, &Panel, &mut Backlight, &mut View, UsbMode) -> Option<UsbMode>,
}

crate::overlay! {
    /// Asks whether the player is a USB disk or a USB DAC.
    static CHOICE: Choice = "usbchoice", Choice { choose };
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
                self.phase = match OVERLAY.call(|t| (t.connect)(bus, Speed::High)) {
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
                return self.session(bus, panel, light, view);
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

impl Watch {
    /// A computer is there: it is asked what the player should be, then
    /// the player is that. `Some(true)` after a session took the card.
    #[inline(never)]
    fn session(
        &mut self,
        mut bus: Board,
        panel: &Panel,
        light: &mut Backlight,
        view: &mut View,
    ) -> Option<bool> {
        let current = library::get().settings.usb_mode;
        // An overlay that does not load answers as a cable that came out.
        let chosen = CHOICE
            .call(|t| (t.choose)(bus, panel, light, view, current))
            .flatten();
        let Some(mode) = chosen else {
            // The cable came out, or the power key was held, meanwhile.
            self.phase = if power::vbus(&mut bus) {
                Phase::Charging
            } else {
                Phase::Off
            };
            return None;
        };
        if mode != current {
            library::get_mut().settings.usb_mode = mode;
            crate::settings_changed();
        }
        let had_card = card::present(&mut bus);
        if mode == UsbMode::Disk && !had_card {
            // Nothing to offer: the player charges as before.
            self.phase = Phase::Charging;
            return None;
        }
        // Before the computer is back on the bus: what takes a while.
        take_card(&mut bus);
        if mode == UsbMode::Dac {
            prepare_eq();
        }
        let speed = match mode {
            UsbMode::Disk => Speed::High,
            UsbMode::Dac => Speed::Full,
        };
        if OVERLAY.call(|t| (t.connect)(bus, speed)) != Some(true) {
            self.phase = Phase::Charging;
            return had_card.then_some(true);
        }
        let ended = match mode {
            UsbMode::Disk => OVERLAY.call(|t| (t.session)(bus, panel, light, view)),
            UsbMode::Dac => OVERLAY.call(|t| (t.dac)(bus, panel, light, view)),
        };
        self.phase = match ended {
            Some(Ended::Unplugged) => Phase::Off,
            _ => Phase::Charging,
        };
        let took = matches!(
            ended,
            Some(Ended::CardFailed | Ended::Unplugged | Ended::Ejected)
        );
        (took && had_card).then_some(true)
    }
}

/// The EQ's design at each rate the DAC takes, for a DAC session's EQ: the
/// curve of the player's EQ settings, whether or not the player's own EQ
/// is on. Made in module 0 before the session, since the design is the
/// "eq" overlay's and an overlay cannot call another.
static DESIGNS: Slot<[Design; 2]> = Slot::new();
static DESIGNS_MADE: AtomicBool = AtomicBool::new(false);
/// The session's filter chain: 3.3 KB, so not on the stack.
static DSP: Slot<Dsp> = Slot::new();
static DSP_MADE: AtomicBool = AtomicBool::new(false);

/// What the last DAC session counted, for the self-check.
static SEEN: AtomicBool = AtomicBool::new(false);
static UNDERRUNS: AtomicU32 = AtomicU32::new(0);
static OVERRUNS: AtomicU32 = AtomicU32::new(0);

/// The counters of the last DAC session, once there was one.
pub fn audio_counts() -> Option<AudioCounts> {
    SEEN.load(Ordering::Relaxed).then(|| AudioCounts {
        underruns: UNDERRUNS.load(Ordering::Relaxed),
        overruns: OVERRUNS.load(Ordering::Relaxed),
    })
}

#[inline(never)]
fn prepare_eq() {
    if !DESIGNS_MADE.swap(true, Ordering::AcqRel) {
        DESIGNS.put_with(|| [Design::FLAT; 2]);
    }
    // SAFETY: the thread's only reference, for this call.
    let designs = unsafe { DESIGNS.get() };
    let mut eq: EqSettings = library::get().settings.eq;
    eq.enabled = true;
    for (design, rate) in designs.iter_mut().zip(uac::RATES) {
        if eq.gains.iter().all(|&g| g == 0) {
            *design = Design::FLAT;
        } else if EQ.call(|t| (t.update)(design, &eq, rate)).is_none() {
            // An EQ whose overlay does not load plays flat.
            *design = Design::FLAT;
        }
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

/// Powers the controller up and connects it at `speed`.
fn connect(mut bus: Board, speed: Speed) -> bool {
    power::up(&mut bus, speed).is_ok()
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
    view.forget_card();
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

/// What the keys do while no player is behind them.
const CLOSED: input::Mode = input::Mode {
    open: false,
    now_playing: false,
    jack_pause: false,
    hides_at: None,
    seen: 0,
};

/// Seconds the chooser waits for a key before it takes the row it shows.
const CHOOSE_S: u32 = 5;

/// A key's effect on the chooser or the DAC screen, from the raw inputs
/// since the last pass.
struct Keys {
    gestures: Gestures,
}

impl Keys {
    fn new() -> Self {
        Self {
            gestures: Gestures::default(),
        }
    }

    /// The gestures the raw inputs make, with the millisecond of the
    /// last raw input.
    fn read(&mut self, now: u32, each: &mut dyn FnMut(Input)) -> Option<u32> {
        let mut last = None;
        while let Some((raw, at)) = input::RAWS.pop() {
            last = Some(at);
            if let Some(i) = self.gestures.raw(raw, at) {
                each(i);
            }
        }
        if let Some(i) = self.gestures.tick(now) {
            each(i);
        }
        last
    }
}

/// Asks what the player should be. The controller comes off the bus for
/// it; module 0 puts it back, at the speed the answer needs. The row
/// shown first is the last choice; the wheel or a volume key moves to the
/// other, OK takes the one shown, and so do [`CHOOSE_S`] seconds without a
/// key. `None` when the cable came out or power is going.
fn choose(
    mut bus: Board,
    panel: &Panel,
    light: &mut Backlight,
    view: &mut View,
    current: UsbMode,
) -> Option<UsbMode> {
    power::down(&mut bus);
    input::publish(CLOSED);
    let mut dac = current == UsbMode::Dac;
    let mut keys = Keys::new();
    let mut since = board::now_ms();
    let mut shown = None;
    loop {
        let now = board::now_ms();
        let mut taken = false;
        let moved = keys.read(now, &mut |i| match i {
            Input::Press(Button::Ok) => taken = true,
            Input::Wheel(_) | Input::Press(Button::VolUp | Button::VolDown) => dac = !dac,
            _ => {}
        });
        if moved.is_some() {
            since = now;
        }
        if !power::vbus(&mut bus)
            || input::POWER_OFF.load(Ordering::Acquire)
            || input::BATTERY_EMPTY.load(Ordering::Acquire)
        {
            return None;
        }
        let left = (CHOOSE_S * 1000).saturating_sub(now.wrapping_sub(since));
        if taken || left == 0 {
            return Some(if dac { UsbMode::Dac } else { UsbMode::Disk });
        }
        let choice = UsbChoice {
            dac,
            seconds: left.div_ceil(1000) as u8,
        };
        if shown != Some(choice) {
            let headphones = input::PLUGGED.load(Ordering::Relaxed);
            view.paint_with(headphones, &mut bus, panel, |scene, state, fonts| {
                screens::usb_choice(scene, state, &choice, fonts)
            });
            shown = Some(choice);
        }
        light.aim(backlight::position_for_low(View::brightness()), now);
        light.tick(&mut bus, now);
        guard::feed(&mut bus);
    }
}

/// Bytes of the library's arena the ring takes: 85 ms of 48 kHz, 24-bit
/// stereo.
const RING_BYTES: usize = 24 * 1024;
/// Frames a pass moves at once, on the stack.
const PASS_FRAMES: usize = 128;
/// The DAC screen repaints at most this often while what it shows
/// changes, and at least this often otherwise (the clock, the battery).
const DAC_PAINT_MS: u32 = 100;
const DAC_REFRESH_MS: u32 = 30_000;

/// A DAC session, from the bus reset the computer's enumeration starts
/// with. Polled flat out: an isochronous packet comes every millisecond
/// and the controller's receive FIFO holds one and a half, so the loop
/// reads the controller every pass and does the rest once a millisecond.
fn dac(mut bus: Board, panel: &Panel, light: &mut Backlight, view: &mut View) -> Ended {
    input::publish(CLOSED);
    view.forget_card();
    let arena = neo_rt::engine(|| library::get_mut().lend_arena());
    let ring_bytes = RING_BYTES.min(arena.len());
    let mut audio = uac::UsbAudio::new(AudioRing::new(&mut arena[..ring_bytes]));
    if !DSP_MADE.swap(true, Ordering::AcqRel) {
        DSP.put_with(Dsp::new);
    }
    // SAFETY: the thread's only references, for the session.
    let (dsp, designs) = unsafe { (DSP.get(), DESIGNS.get()) };
    let mut device = Device::new(bus);
    let mut play = Playout::new();
    let mut keys = Keys::new();
    let mut eq_on = library::get().settings.usb_eq;
    let mut stream: Option<Stream> = None;
    let sink_underruns = with_sink(|o| o.underruns);
    let mut out = [0u8; PASS_FRAMES * 6];
    let mut shown: Option<DacView> = None;
    let start = board::now_ms();
    let (mut painted_at, mut last_input, mut awake_at) = (start, start, start.wrapping_sub(10_000));
    let (mut served, mut asleep) = (start, false);
    let ended = loop {
        device.poll(&mut audio);
        let now = board::now_ms();
        if now == served {
            continue;
        }
        served = now;
        if !power::vbus(&mut bus) {
            break Ended::Unplugged;
        }
        if input::POWER_OFF.load(Ordering::Acquire) || input::BATTERY_EMPTY.load(Ordering::Acquire)
        {
            break Ended::PowerOff;
        }
        // What the computer changed: another alternate setting or rate.
        if let Some(change) = audio.take_change() {
            play.restart();
            stream = change;
            match change {
                Some(s) => {
                    let format = Format {
                        rate: s.rate,
                        channels: 2,
                        bits: s.bits,
                    };
                    with_sink(|o| {
                        o.flush();
                        o.configure(format);
                    });
                    let design = &designs[usize::from(s.rate != uac::RATES[0])];
                    dsp.set_bands(design);
                    dsp.set_gain(to_q28(design.preamp));
                    dsp.reset();
                }
                None => with_sink(|o| o.flush()),
            }
        }
        // The keys: the player's own volume, and OK for the EQ. A key
        // while the screen is dark only wakes it.
        let off_ms = View::screen_off_ms();
        let idle = now.wrapping_sub(last_input) as i32;
        let was_dark = off_ms > 0 && idle >= off_ms as i32;
        let mut woke = false;
        let at = keys.read(now, &mut |input| {
            if was_dark {
                woke = woke || matches!(input, Input::Press(_) | Input::Long(_) | Input::Wheel(_));
                return;
            }
            match input {
                Input::Press(Button::Ok) => {
                    eq_on = !eq_on;
                    library::get_mut().settings.usb_eq = eq_on;
                    crate::settings_changed();
                }
                other => {
                    if let Some(Command::Volume(steps)) = audible(other, true) {
                        for _ in 0..steps.unsigned_abs() {
                            crate::with_player(|p| crate::step_volume(p, steps > 0));
                        }
                    }
                }
            }
        });
        if let Some(at) = at {
            last_input = at;
        }
        let _ = woke;
        // The ring to the DAC: a pass of up to PASS_FRAMES, while the
        // output has room and the ring has frames.
        let controls = audio.controls;
        if let Some(s) = stream {
            let frame = 2 * usize::from(s.bits / 8);
            let format = Format {
                rate: s.rate,
                channels: 2,
                bits: s.bits,
            };
            for _ in 0..4 {
                let (space, pending) = with_sink(|o| (o.space(), o.pending()));
                let pass = Pass {
                    bits: s.bits,
                    rate: s.rate,
                    controls,
                    room: space / frame,
                    staged: pending / frame,
                };
                let n = play.pass(&mut audio.ring, &pass, &mut out, |pcm| {
                    if eq_on {
                        dsp.process(pcm, format);
                    }
                });
                if n == 0 {
                    break;
                }
                with_sink(|o| o.write(&out[..n * frame]));
            }
        }
        UNDERRUNS.store(
            audio.ring.underruns + with_sink(|o| o.underruns).wrapping_sub(sink_underruns),
            Ordering::Relaxed,
        );
        OVERRUNS.store(audio.ring.overruns, Ordering::Relaxed);
        // The screen: the dim and off stages of the screen timeout, as the
        // main loop does them.
        let idle = now.wrapping_sub(last_input) as i32;
        let dark = off_ms > 0 && idle >= off_ms as i32;
        if asleep && !dark {
            panel.wake(&mut bus);
            (asleep, awake_at) = (false, now);
        }
        let target = if dark {
            backlight::DARK
        } else {
            let set = backlight::position_for_low(View::brightness());
            let dim = off_ms > 0 && idle >= (off_ms - 5000.min(off_ms / 2)) as i32;
            if dim { backlight::dimmed(set) } else { set }
        };
        light.aim(target, now);
        light.tick(&mut bus, now);
        if dark && !asleep && light.at(now) == backlight::DARK {
            panel.sleep_after(&mut bus, now.wrapping_sub(awake_at));
            asleep = true;
        }
        if !asleep {
            let level = crate::with_player(|p| p.sink().volume().level());
            let host_db = (i32::from(controls.volume.max(uac::VOLUME_MIN)) - 128).div_euclid(256);
            let shows = DacView {
                connected: device.state() == State::Configured,
                live: play.live() && stream.is_some(),
                rate: stream.map_or(0, |s| s.rate),
                bits: stream.map_or(0, |s| s.bits),
                volume: level,
                host_db: host_db.clamp(-60, 0) as i16,
                host_muted: controls.gain() == 0,
                eq: eq_on,
            };
            let since = now.wrapping_sub(painted_at);
            if (shown != Some(shows) && since >= DAC_PAINT_MS)
                || since >= DAC_REFRESH_MS
                || shown.is_none()
            {
                let headphones = input::PLUGGED.load(Ordering::Relaxed);
                view.paint_with(headphones, &mut bus, panel, |scene, state, fonts| {
                    screens::dac(scene, state, &shows, fonts)
                });
                (shown, painted_at) = (Some(shows), now);
            }
        }
        guard::feed(&mut bus);
    };
    SEEN.store(true, Ordering::Relaxed);
    power::down(&mut bus);
    with_sink(|o| o.flush());
    crate::with_player(|p| p.sink_mut().idle());
    if asleep {
        panel.wake(&mut bus);
    }
    ended
}

/// Runs `f` on the output inside the engine lock.
fn with_sink<R>(f: impl FnOnce(&mut crate::output::Output) -> R) -> R {
    crate::with_player(|p| f(p.sink_mut()))
}
