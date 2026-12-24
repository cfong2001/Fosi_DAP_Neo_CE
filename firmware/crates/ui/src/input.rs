//! Keys and the wheel, turned into presses and long presses.
//!
//! The Neo has OK, Power, Vol+ and Vol− and the wheel; `Back`, `Play`,
//! `Prev` and `Next` are for the simulator and any later device. So every
//! screen works with the Neo's keys alone (`crate::ui`): holding OK goes
//! back (and on Home's Now Playing row opens the track info), OK on Now
//! Playing pauses and resumes, holding Vol+ or Vol− skips, a tap steps the
//! volume, and Power closes the player and opens it (held and let go, it
//! switches Bluetooth; held on, it switches off).
//!
//! A button reports a short press when it is released before
//! [`LONG_PRESS_MS`], or a long press the moment it has been held that
//! long (its release is then silent). Power alone reports its long press
//! when it is let go, and nothing once it has switched off
//! ([`POWER_OFF_MS`]), so switching off does only that. With Power in it the hold is
//! [`POWER_PRESS_MS`], since what it does costs more to undo: Power alone,
//! Power with OK, and a key pressed while Power is down. Wheel steps pass
//! straight through.
//!
//! OK held is also a shift, until its long press fires: the wheel turned
//! then gives [`Input::Letter`] (the jump by letter), and Vol+ or Vol-
//! pressed then gives [`Input::WithOk`] (play next, add to queue), and so
//! does Power let go of again (on Now Playing, the lyrics or the cover).
//! Power held down with OK gives [`Input::HoldWithOk`] (a favourite). Each
//! makes OK's release silent and keeps its long press from firing, so OK
//! alone, the wheel alone and the volume keys alone mean what they did.
//!
//! [`Gestures::wheel_speed`] tells how fast the wheel turned for the last
//! [`Input::Wheel`] or [`Input::Letter`], from the time between detents,
//! so a screen can step further when it spins. [`Input`] itself is as it
//! was, so screens that ignore the speed stay exact. A list steps a page a
//! detent with [`list_steps`] (only lists of over [`LONG_LIST`] rows, so a
//! short menu stays one row a detent):
//!
//! ```ignore
//! Input::Wheel(steps) => {
//!     let len = list_len(screen, state);
//!     let speed = self.gestures.wheel_speed();
//!     let rows = list_steps(steps, speed, len, usize::from(self.shown_rows()));
//!     self.move_cursor(rows, len, now);
//! }
//! ```
//!
//! and a value steps further when [`Speed::Fast`], as the EQ editor's
//! 0.5 dB a detent becomes 1 dB:
//!
//! ```ignore
//! let half_db = i32::from(steps) * if speed == Speed::Fast { 2 } else { 1 };
//! ```
//!
//! The speed comes from the raw inputs' milliseconds. `tests/test_ui.py`
//! turns the emulated wheel a detent every 2 ms, and the simulator turns
//! a script's `wheel N` the same way, so both read [`Speed::Fast`] from
//! the second detent of a `wheel N` on, and [`Speed::Slow`] for a
//! `wheel 1` after a rest.

/// Hold time that makes a press long.
pub const LONG_PRESS_MS: u32 = 350;
/// OK's, which is also the time a wheel turn or a second key has to come
/// in while it is held.
pub const OK_PRESS_MS: u32 = 450;
/// OK held this long goes on, from back to the player ([`Input::Far`]).
pub const FAR_PRESS_MS: u32 = 1000;
/// The same for Power, and for a press that has Power in it.
pub const POWER_PRESS_MS: u32 = 700;
/// Power held this long switches the player off (`neo_hal::keys`).
pub const POWER_OFF_MS: u32 = 2000;

/// How fast the wheel turns.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Speed {
    /// Under 4 detents a second, or the first detent after a pause or a
    /// change of direction.
    #[default]
    Slow,
    Medium,
    /// Over 12 detents a second.
    Fast,
}

/// A detent at least this long after the last is [`Speed::Slow`].
pub const SLOW_MS: u32 = 250;
/// A detent at most this long after the last is [`Speed::Fast`].
pub const FAST_MS: u32 = 83;
/// Once fast, the wheel stays fast while detents come this often (8 a
/// second), so a hand that wavers around 12 a second does not flicker.
pub const STAY_FAST_MS: u32 = 125;
/// Lists longer than this step a page a detent when the wheel is fast.
pub const LONG_LIST: usize = 40;

/// The rows a list of `len` rows, showing `page` at once, moves for
/// `steps` detents at `speed`: a page a detent when fast on a long list,
/// else one row a detent.
pub fn list_steps(steps: i8, speed: Speed, len: usize, page: usize) -> i32 {
    let per = if speed == Speed::Fast && len > LONG_LIST {
        page.max(1) as i32
    } else {
        1
    };
    i32::from(steps) * per
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Button {
    Ok,
    /// Back, or the menu key.
    Back,
    Play,
    Prev,
    Next,
    Power,
    VolUp,
    VolDown,
}

/// What the key and wheel drivers report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Raw {
    /// Wheel detents, clockwise positive.
    Wheel(i8),
    Down(Button),
    Up(Button),
}

/// What the screens act on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    Wheel(i8),
    Press(Button),
    Long(Button),
    /// OK stayed down after its long press.
    Far,
    /// The wheel turned while OK was held.
    Letter(i8),
    /// Vol+ or Vol- went down while OK was held, or Power was pressed.
    WithOk(Button),
    /// Power was held for a long press while OK was.
    HoldWithOk,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Held {
    button: Option<Button>,
    since: u32,
    /// The hold that makes it long.
    long: u32,
    fired: bool,
    /// OK's [`Input::Far`] may still come.
    far: bool,
    /// OK held as a shift: the wheel or a volume key came with it.
    chord: bool,
    /// When Power went down under the shift, until it means something.
    power: Option<u32>,
}

impl Held {
    /// Power has been down under the shift for a long press.
    fn power_held(&self, now: u32) -> bool {
        self.power
            .is_some_and(|since| now.wrapping_sub(since) >= POWER_PRESS_MS)
    }
}

/// Tracks the one button being held.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Gestures {
    held: Held,
    /// The last wheel input's millisecond and direction, and its speed.
    wheel_at: u32,
    wheel_dir: i8,
    speed: Speed,
}

impl Gestures {
    pub fn raw(&mut self, raw: Raw, now: u32) -> Option<Input> {
        if let Raw::Wheel(steps) = raw {
            self.spin(steps.signum(), now);
            // It went back and turns now: not a hold any more.
            self.held.far = false;
        }
        let held = &mut self.held;
        let shift = held.button == Some(Button::Ok) && (!held.fired || held.chord);
        match raw {
            Raw::Wheel(steps) if shift => {
                (held.fired, held.chord) = (true, true);
                Some(Input::Letter(steps))
            }
            Raw::Wheel(steps) => Some(Input::Wheel(steps)),
            Raw::Down(Button::Power) if shift => {
                (held.fired, held.chord, held.power) = (true, true, Some(now));
                None
            }
            Raw::Down(button @ (Button::VolUp | Button::VolDown)) if shift => {
                (held.fired, held.chord) = (true, true);
                Some(Input::WithOk(button))
            }
            Raw::Down(button) => {
                // The two fingers of OK and Power, Power first.
                let power = [Some(button), held.button].contains(&Some(Button::Power));
                self.held = Held {
                    button: Some(button),
                    since: now,
                    long: match button {
                        _ if power => POWER_PRESS_MS,
                        Button::Ok => OK_PRESS_MS,
                        _ => LONG_PRESS_MS,
                    },
                    fired: false,
                    far: false,
                    chord: false,
                    power: None,
                };
                None
            }
            // Power let go of under the shift, or OK before it.
            Raw::Up(button @ (Button::Power | Button::Ok)) if held.power.is_some() => {
                let long = held.power_held(now);
                held.power = None;
                if button == Button::Ok {
                    self.held = Held::default();
                }
                Some(if long {
                    Input::HoldWithOk
                } else {
                    Input::WithOk(Button::Power)
                })
            }
            // A volume key let go of under the shift.
            Raw::Up(button) if held.chord && held.button != Some(button) => None,
            Raw::Up(button) => {
                let held = core::mem::take(&mut self.held);
                // The times decide, not when `tick` last ran: the keys'
                // handler and the thread read one press alike.
                if held.button != Some(button) || held.fired {
                    return None;
                }
                let time = now.wrapping_sub(held.since);
                if time < held.long {
                    Some(Input::Press(button))
                } else {
                    let off = button == Button::Power && time >= POWER_OFF_MS;
                    (!off).then_some(Input::Long(button))
                }
            }
        }
    }

    /// Call on every frame: fires the long press of a button held long enough.
    pub fn tick(&mut self, now: u32) -> Option<Input> {
        let held = &mut self.held;
        if held.power_held(now) {
            held.power = None;
            return Some(Input::HoldWithOk);
        }
        let button = held.button?;
        if held.far && now.wrapping_sub(held.since) >= FAR_PRESS_MS {
            held.far = false;
            return Some(Input::Far);
        }
        if held.fired || button == Button::Power || now.wrapping_sub(held.since) < held.long {
            return None;
        }
        (held.fired, held.far) = (true, button == Button::Ok);
        Some(Input::Long(button))
    }

    /// How fast the wheel turned for the last wheel input.
    pub fn wheel_speed(&self) -> Speed {
        self.speed
    }

    fn spin(&mut self, dir: i8, now: u32) {
        let gap = now.wrapping_sub(self.wheel_at);
        self.speed = if dir != self.wheel_dir || gap >= SLOW_MS {
            Speed::Slow
        } else if gap == 0 {
            // Two inputs in one millisecond: no evidence either way.
            self.speed
        } else if gap <= FAST_MS || (self.speed == Speed::Fast && gap <= STAY_FAST_MS) {
            Speed::Fast
        } else {
            Speed::Medium
        };
        (self.wheel_at, self.wheel_dir) = (now, dir);
    }

    /// OK is down and has been used as a shift.
    pub fn chord(&self) -> bool {
        self.held.chord
    }

    /// How long Power has been held under OK, until that fires.
    pub fn power_with_ok(&self, now: u32) -> Option<u32> {
        self.held.power.map(|since| now.wrapping_sub(since))
    }

    /// The button held and for how long, until its long press fires.
    pub fn holding(&self, now: u32) -> Option<(Button, u32)> {
        let held = &self.held;
        let button = held.button?;
        (!held.fired).then(|| (button, now.wrapping_sub(held.since)))
    }
}
