//! Keys and the wheel, turned into presses and long presses.
//!
//! The Neo has OK, Power, Vol+ and Vol− and the wheel; `Back`, `Play`,
//! `Prev` and `Next` are for the simulator and any later device. So every
//! screen works with the Neo's keys alone (`crate::ui`): holding OK goes
//! back (and on Home's Now Playing row opens the track info), OK on Now
//! Playing pauses and resumes, holding Vol+ or Vol− skips, a tap steps the
//! volume, and Power locks (held, it switches Bluetooth).
//!
//! A button reports a short press when it is released before
//! [`LONG_PRESS_MS`], or a long press the moment it has been held that
//! long (its release is then silent). Wheel steps pass straight through.
//!
//! OK held is also a shift, until its long press fires: the wheel turned
//! then gives [`Input::Letter`] (the jump by letter), and Vol+ or Vol-
//! pressed then gives [`Input::WithOk`] (play next, add to queue), and so
//! does Power (on Now Playing, the lyrics or the cover). Either
//! makes OK's release silent and keeps its long press from firing, so OK
//! alone, the wheel alone and the volume keys alone mean what they did.

/// Hold time that makes a press long.
pub const LONG_PRESS_MS: u32 = 700;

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
    /// The wheel turned while OK was held.
    Letter(i8),
    /// Vol+, Vol- or Power went down while OK was held.
    WithOk(Button),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Held {
    button: Option<Button>,
    since: u32,
    fired: bool,
    /// OK held as a shift: the wheel or a volume key came with it.
    chord: bool,
}

/// Tracks the one button being held.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Gestures {
    held: Held,
}

impl Gestures {
    pub fn raw(&mut self, raw: Raw, now: u32) -> Option<Input> {
        let held = &mut self.held;
        let shift = held.button == Some(Button::Ok) && (!held.fired || held.chord);
        match raw {
            Raw::Wheel(steps) if shift => {
                (held.fired, held.chord) = (true, true);
                Some(Input::Letter(steps))
            }
            Raw::Wheel(steps) => Some(Input::Wheel(steps)),
            Raw::Down(button @ (Button::VolUp | Button::VolDown | Button::Power)) if shift => {
                (held.fired, held.chord) = (true, true);
                Some(Input::WithOk(button))
            }
            Raw::Down(button) => {
                self.held = Held {
                    button: Some(button),
                    since: now,
                    fired: false,
                    chord: false,
                };
                None
            }
            // A volume key let go of under the shift.
            Raw::Up(button) if held.chord && held.button != Some(button) => None,
            Raw::Up(button) => {
                let held = core::mem::take(&mut self.held);
                (held.button == Some(button) && !held.fired).then_some(Input::Press(button))
            }
        }
    }

    /// Call on every frame: fires the long press of a button held long enough.
    pub fn tick(&mut self, now: u32) -> Option<Input> {
        let held = &mut self.held;
        let button = held.button?;
        if held.fired || now.wrapping_sub(held.since) < LONG_PRESS_MS {
            return None;
        }
        held.fired = true;
        Some(Input::Long(button))
    }

    /// OK is down and has been used as a shift.
    pub fn chord(&self) -> bool {
        self.held.chord
    }

    /// The button held and for how long, until its long press fires.
    pub fn holding(&self, now: u32) -> Option<(Button, u32)> {
        let held = &self.held;
        let button = held.button?;
        (!held.fired).then(|| (button, now.wrapping_sub(held.since)))
    }
}
