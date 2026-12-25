//! The built-in presets and the tone controls as band gains, from the
//! tables `build.rs` fits to `points.rs`, and the custom presets a
//! listener makes from them.
//!
//! Each preset's control points are interpolated onto a 1/12-octave grid
//! (monotone cubic in log frequency, [`crate::points::interpolate`]) and
//! the 31 band gains fitted so the bands' realised response follows that
//! curve, as `fit.rs` does for AutoEQ curves. Setting each band to the
//! curve's value at its centre would not do: the bands overlap so much
//! that +6 dB on every band realises about +40 dB.

use crate::design::MAX_GAIN;
pub use crate::points::{NAMES, TONE_CENTRES, TONE_NAMES};

use crate::tables::{PRESET_GAINS, TONE};

/// Built-in presets.
pub const PRESETS: usize = NAMES.len();
/// Tone controls.
pub const TONES: usize = TONE_CENTRES.len();

/// Built-in preset `i`'s band gains, tenths of a dB; flat past the end.
pub fn gains(i: usize) -> [i16; 31] {
    PRESET_GAINS.get(i).map_or([0; 31], |g| g.map(i16::from))
}

/// Moves tone control `s` by `delta` tenths of a dB: each band by its
/// share, rounded half away from zero, so a move and its opposite cancel.
pub fn tone(gains: &mut [i16; 31], s: usize, delta: i16) {
    let Some(row) = TONE.get(s) else {
        return;
    };
    for (g, &w) in gains.iter_mut().zip(row) {
        let p = i32::from(delta) * i32::from(w);
        let step = (p.abs() + 2048) >> 12;
        let step = if p < 0 { -step } else { step };
        *g = (i32::from(*g) + step).clamp(-i32::from(MAX_GAIN), i32::from(MAX_GAIN)) as i16;
    }
}

/// Custom preset slots.
pub const SLOTS: usize = 8;
/// Longest name, in bytes.
pub const NAME_LEN: usize = 24;

/// A custom preset's name: automatic, never typed.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Name {
    len: u8,
    bytes: [u8; NAME_LEN],
}

impl Name {
    pub const EMPTY: Name = Name {
        len: 0,
        bytes: [0; NAME_LEN],
    };

    /// `text` cut to [`NAME_LEN`] bytes on a character boundary, with
    /// nothing a settings line could not carry (`:` and line breaks).
    pub fn new(text: &str) -> Name {
        let mut n = Name::EMPTY;
        for c in text.trim_ascii().chars() {
            let c = if matches!(c, ':' | '\n' | '\r') {
                ' '
            } else {
                c
            };
            let mut buf = [0; 4];
            if !n.push(c.encode_utf8(&mut buf)) {
                break;
            }
        }
        n
    }

    fn push(&mut self, s: &str) -> bool {
        let at = usize::from(self.len);
        let Some(dst) = self.bytes.get_mut(at..at + s.len()) else {
            return false;
        };
        dst.copy_from_slice(s.as_bytes());
        self.len += s.len() as u8;
        true
    }

    fn number(&mut self, mut v: usize) {
        let mut digits = [0u8; 4];
        let mut at = digits.len();
        loop {
            at -= 1;
            digits[at] = b'0' + (v % 10) as u8;
            v /= 10;
            if v == 0 || at == 0 {
                break;
            }
        }
        self.push(core::str::from_utf8(&digits[at..]).unwrap_or("0"));
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..usize::from(self.len)]).unwrap_or("")
    }
}

impl core::fmt::Debug for Name {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{:?}", self.as_str())
    }
}

/// A preset the listener made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Custom {
    pub name: Name,
    pub gains: [i16; 31],
}

/// The custom presets, by slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bank {
    pub slots: [Option<Custom>; SLOTS],
}

/// What plays, as the preset list names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Off,
    BuiltIn(u8),
    Custom(u8),
    /// A curve no preset has: from an older file, an AutoEQ fit, or an
    /// edit made when every slot was taken.
    Card,
}

impl Bank {
    pub const EMPTY: Bank = Bank {
        slots: [None; SLOTS],
    };

    pub fn len(&self) -> usize {
        self.slots.iter().flatten().count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The `n`th filled slot.
    pub fn nth(&self, n: usize) -> Option<usize> {
        self.slots
            .iter()
            .enumerate()
            .filter(|(_, s)| s.is_some())
            .nth(n)
            .map(|(i, _)| i)
    }

    /// What `enabled` and `gains` are, given the name the file chose
    /// (`hint`), which wins between presets with the same gains.
    pub fn choose(&self, enabled: bool, gains: &[i16; 31], hint: Option<&str>) -> Choice {
        if !enabled {
            return Choice::Off;
        }
        let built = (0..PRESETS).filter(|&i| self::gains(i) == *gains);
        let custom = (0..SLOTS).filter(|&i| self.slots[i].is_some_and(|c| c.gains == *gains));
        let named = |c: &Choice| hint.is_some_and(|h| self.name(*c) == Some(h));
        let mut first = None;
        for c in custom
            .map(|i| Choice::Custom(i as u8))
            .chain(built.map(|i| Choice::BuiltIn(i as u8)))
        {
            if named(&c) {
                return c;
            }
            first = first.or(Some(c));
        }
        first.unwrap_or(Choice::Card)
    }

    /// A choice's name; the file writes it as `eq-preset`.
    pub fn name(&self, c: Choice) -> Option<&str> {
        match c {
            Choice::Off => Some("off"),
            Choice::BuiltIn(i) => NAMES.get(usize::from(i)).copied(),
            Choice::Custom(i) => self
                .slots
                .get(usize::from(i))
                .and_then(|s| s.as_ref())
                .map(|s| s.name.as_str()),
            Choice::Card => Some("card"),
        }
    }

    /// A new custom preset with `gains`, named after `from`, in the first
    /// free slot: `None` when every slot is taken.
    pub fn add(&mut self, from: Choice, gains: &[i16; 31]) -> Option<u8> {
        let slot = self.slots.iter().position(Option::is_none)?;
        let name = match from {
            Choice::BuiltIn(i) => {
                let base = NAMES.get(usize::from(i)).copied().unwrap_or("Preset");
                let mut n = Name::EMPTY;
                n.push(base);
                n.push(" edit");
                let mut k = 2;
                while self.has(&n) {
                    n = Name::EMPTY;
                    n.push(base);
                    n.push(" edit ");
                    n.number(k);
                    k += 1;
                }
                n
            }
            _ => {
                let mut k = 1;
                loop {
                    let mut n = Name::EMPTY;
                    n.push("Custom ");
                    n.number(k);
                    if !self.has(&n) {
                        break n;
                    }
                    k += 1;
                }
            }
        };
        self.slots[slot] = Some(Custom {
            name,
            gains: *gains,
        });
        Some(slot as u8)
    }

    /// The preset list's rows: Off, the built-ins, the filled slots, then
    /// the card's curve when `card`. Row `row`'s choice; `None` past them
    /// ("Edit current…").
    pub fn choice(&self, row: usize, card: bool) -> Option<Choice> {
        let customs = self.len();
        match row {
            0 => Some(Choice::Off),
            r if r <= PRESETS => Some(Choice::BuiltIn((r - 1) as u8)),
            r if r <= PRESETS + customs => {
                self.nth(r - 1 - PRESETS).map(|s| Choice::Custom(s as u8))
            }
            r if card && r == PRESETS + customs + 1 => Some(Choice::Card),
            _ => None,
        }
    }

    /// The row of `c` on the preset list ([`Bank::choice`]).
    pub fn row(&self, c: Choice) -> usize {
        match c {
            Choice::Off => 0,
            Choice::BuiltIn(i) => 1 + usize::from(i),
            Choice::Custom(s) => {
                let before = self.slots[..usize::from(s).min(SLOTS)]
                    .iter()
                    .flatten()
                    .count();
                1 + PRESETS + before
            }
            Choice::Card => 1 + PRESETS + self.len(),
        }
    }

    /// The gains `c` plays; `card` for the card's curve, flat when off.
    pub fn gains(&self, c: Choice, card: &[i16; 31]) -> [i16; 31] {
        match c {
            Choice::Off => [0; 31],
            Choice::BuiltIn(i) => gains(usize::from(i)),
            Choice::Custom(s) => self
                .slots
                .get(usize::from(s))
                .and_then(|c| c.as_ref())
                .map_or([0; 31], |c| c.gains),
            Choice::Card => *card,
        }
    }

    /// `gains`, edited from what `from` played: the listener's own preset
    /// takes them, anything else makes a new one in the first free slot,
    /// or with every slot taken they stay the card's curve. What now
    /// plays.
    pub fn edit(&mut self, from: Choice, gains: &[i16; 31]) -> Choice {
        match from {
            Choice::Custom(s) if self.slots.get(usize::from(s)).is_some_and(Option::is_some) => {
                self.set(s, gains);
                from
            }
            _ => self.add(from, gains).map_or(Choice::Card, Choice::Custom),
        }
    }

    /// Gives custom preset `slot` new gains.
    pub fn set(&mut self, slot: u8, gains: &[i16; 31]) {
        if let Some(Some(c)) = self.slots.get_mut(usize::from(slot)) {
            c.gains = *gains;
        }
    }

    /// Empties `slot`.
    pub fn remove(&mut self, slot: u8) {
        if let Some(s) = self.slots.get_mut(usize::from(slot)) {
            *s = None;
        }
    }

    fn has(&self, name: &Name) -> bool {
        self.slots.iter().flatten().any(|c| c.name == *name) || NAMES.contains(&name.as_str())
    }
}
