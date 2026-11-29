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
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Held {
    button: Option<Button>,
    since: u32,
    fired: bool,
}

/// Tracks the one button being held.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Gestures {
    held: Held,
}

impl Gestures {
    pub fn raw(&mut self, raw: Raw, now: u32) -> Option<Input> {
        match raw {
            Raw::Wheel(steps) => Some(Input::Wheel(steps)),
            Raw::Down(button) => {
                self.held = Held {
                    button: Some(button),
                    since: now,
                    fired: false,
                };
                None
            }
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

    /// The button held and for how long, until its long press fires.
    pub fn holding(&self, now: u32) -> Option<(Button, u32)> {
        let held = &self.held;
        let button = held.button?;
        (!held.fired).then(|| (button, now.wrapping_sub(held.since)))
    }
}
