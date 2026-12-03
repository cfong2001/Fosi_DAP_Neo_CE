//! The equalizer's screens on the device: what they show, made from the
//! settings, and what their commands do to the settings and the player.
//!
//! The heavy parts run in the "eq" overlay, on the thread and outside the
//! engine lock: the incremental design (`crate::design_eq`), the graph's
//! realised curve, matching a curve to a preset, a preset's gains and an
//! edit. The preset list's row for what plays and whether the card's own
//! curve has a row are worked out there after each change and kept here,
//! so a frame needs no overlay unless the graph changes.

use neo_eq::presets::{self, Bank, Choice, Name, PRESETS, SLOTS};
use neo_eq::response::{self, GRAPH};
use neo_playback::dsp::{Design, EqSettings, Preamp};
use neo_playback::settings::Settings as Stored;
use neo_ui::screens::EqPart;
use neo_ui::state::{Command, EqEdit, EqView};
use neo_ui::ui::EqShown;

use crate::{Play, library};

/// Core 1's lead over the output while the EQ screens show, so a change
/// is heard within tens of milliseconds instead of a PCM ring's worth.
pub const LEAD_MS: u32 = 4;

/// The preset list's rows after Off: the built-ins, the listener's own
/// and the card's curve.
pub const ROWS: usize = PRESETS + SLOTS + 1;

/// The "eq" overlay's entry points.
pub struct EqOverlay {
    pub update: fn(&mut Design, &EqSettings, u32),
    pub graph: fn(&[i16; 31], u32, &mut [i16; GRAPH]) -> i32,
    pub gains: fn(&Bank, Choice, &[i16; 31]) -> [i16; 31],
    pub sync: fn(&Stored, &[i16; 31]) -> (Choice, bool),
    pub edit: fn(&mut Stored, &mut [i16; 31], Choice, EqEdit) -> Choice,
    /// The EQ screens under their header (`View::frame`).
    pub screens: EqPart,
}

crate::overlay! {
    /// The EQ: about 11 KB of code that runs only when the EQ, the
    /// stream's rate or the graph changes.
    pub static EQ: EqOverlay = "eq", EqOverlay {
        update: Design::update,
        graph: response::graph,
        gains: Bank::gains,
        sync,
        edit,
        screens: neo_ui::screens::eq_screens,
    };
}

/// What plays, as the preset list names it, and whether the card's own
/// curve needs a row of its own.
fn sync(s: &Stored, card: &[i16; 31]) -> (Choice, bool) {
    let bank = &s.eq_bank;
    let choice = bank.choose(s.eq.enabled, &s.eq.gains, Some(s.eq_preset.as_str()));
    let card_row = *card != [0; 31] && bank.choose(true, card, None) == Choice::Card;
    (choice, card_row)
}

/// The settings' name for `c`: the file's `eq-preset`.
fn name_of(bank: &Bank, c: Choice) -> Name {
    Name::new(bank.name(c).unwrap_or(""))
}

/// One edit of what plays (`from`); the listener's own preset takes it,
/// made on the first edit of anything else ([`Bank::edit`]). What plays
/// after it.
fn edit(s: &mut Stored, card: &mut [i16; 31], from: Choice, e: EqEdit) -> Choice {
    let mut g = if s.eq.enabled { s.eq.gains } else { [0; 31] };
    match e {
        EqEdit::Band(b, d) => {
            let b = usize::from(b).min(30);
            g[b] = (g[b] + d).clamp(-neo_eq::MAX_GAIN, neo_eq::MAX_GAIN);
        }
        EqEdit::Tone(t, d) => presets::tone(&mut g, usize::from(t), d),
        EqEdit::Preamp(p) => {
            s.eq.preamp = p.map_or(Preamp::Auto, Preamp::Fixed);
            return from;
        }
        EqEdit::Flat => g = [0; 31],
        EqEdit::Delete => {
            if let Choice::Custom(slot) = from {
                s.eq_bank.remove(slot);
            }
            s.eq.enabled = false;
            s.eq_preset = name_of(&s.eq_bank, Choice::Off);
            return Choice::Off;
        }
    }
    let c = s.eq_bank.edit(from, &g);
    if c == Choice::Card {
        *card = g;
    }
    (s.eq.gains, s.eq.enabled) = (g, true);
    s.eq_preset = name_of(&s.eq_bank, c);
    c
}

/// What the EQ screens need besides the settings.
pub struct Screens {
    /// What plays, as the preset list names it.
    choice: Choice,
    /// The curve the card's settings held, which keeps a row while no
    /// preset has it.
    card: [i16; 31],
    card_row: bool,
    /// `choice` and `card_row` follow the settings; after a card's are
    /// read they wait for a screen that names the preset, so a boot loads
    /// no overlay for them.
    synced: bool,
    /// The graph: what it was drawn for, its points and its peak.
    key: Option<([i16; 31], u32)>,
    curve: [i16; GRAPH],
    peak: i32,
    /// Something other than the settings plays: an audition, or the EQ
    /// off to compare.
    heard: bool,
    /// Core 1 is held near the output.
    near: bool,
}

/// What a command asks the player to play.
pub enum Change {
    /// An edit: heard in tens of milliseconds.
    Edit(EqSettings),
    /// A whole new curve, which settles before it crossfades in.
    Curve(EqSettings),
}

impl Screens {
    pub const fn new() -> Self {
        Screens {
            choice: Choice::Off,
            card: [0; 31],
            card_row: false,
            synced: false,
            key: None,
            curve: [0; GRAPH],
            peak: 0,
            heard: false,
            near: false,
        }
    }

    /// The settings were read from a card: its curve is the card's own.
    pub fn card_changed(&mut self) {
        self.card = library::get().settings.eq.gains;
        self.synced = false;
    }

    fn sync(&mut self) {
        let s = &library::get().settings;
        if let Some((c, row)) = EQ.call(|t| (t.sync)(s, &self.card)) {
            (self.choice, self.card_row, self.synced) = (c, row, true);
        }
    }

    /// Before the app state is made, on the thread: what plays, as the
    /// preset list names it, when a screen names it (`named`); the graph
    /// for what the EQ screens show (`shown`) at `rate`, core 1's lead,
    /// and what plays again once the screens are left.
    pub fn prepare(&mut self, named: bool, shown: Option<EqShown>, rate: u32) {
        if (named || shown.is_some()) && !self.synced {
            self.sync();
        }
        let on = shown.is_some();
        if on != self.near {
            self.near = on;
            crate::with_player(|p| p.set_lead_ms(if on { LEAD_MS } else { 0 }));
        }
        if !on && self.heard {
            self.heard = false;
            let eq = library::get().settings.eq;
            crate::with_player(|p| p.audition_eq(eq));
        }
        let Some(shown) = shown else {
            return;
        };
        let s = &library::get().settings;
        let row = match shown {
            EqShown::Row(r) => s.eq_bank.choice(r, self.card_row),
            EqShown::Current => None,
        };
        let card = self.card;
        let gains = match row {
            Some(Choice::Off) => [0; 31],
            Some(c) => match EQ.call(|t| (t.gains)(&s.eq_bank, c, &card)) {
                Some(g) => g,
                None => return,
            },
            None if s.eq.enabled => s.eq.gains,
            None => [0; 31],
        };
        if self.key == Some((gains, rate)) {
            return;
        }
        let curve = &mut self.curve;
        if let Some(peak) = EQ.call(|t| (t.graph)(&gains, rate, curve)) {
            (self.key, self.peak) = (Some((gains, rate)), peak);
        }
    }

    /// The preset list's names into `rows`; how many.
    pub fn rows<'a>(&self, s: &'a Stored, rows: &mut [&'a str; ROWS]) -> usize {
        let mut n = 0;
        for (slot, name) in rows.iter_mut().zip(presets::NAMES) {
            *slot = name;
            n += 1;
        }
        for c in s.eq_bank.slots.iter().flatten() {
            rows[n] = c.name.as_str();
            n += 1;
        }
        if self.card_row {
            rows[n] = "Card EQ";
            n += 1;
        }
        n
    }

    /// What the EQ screens show, with the names [`Screens::rows`] gave.
    pub fn view<'a>(&'a self, s: &'a Stored, rows: &'a [&'a str]) -> EqView<'a> {
        let bank = &s.eq_bank;
        let n = rows.len();
        let name = match self.choice {
            Choice::Off => "Off",
            Choice::Card => "Card EQ",
            c => bank.name(c).unwrap_or(""),
        };
        let (preamp, auto) = match s.eq.preamp {
            Preamp::Auto => (response::auto_preamp(self.peak), true),
            Preamp::Fixed(t) => (t, false),
        };
        EqView {
            presets: rows,
            customs: bank.len(),
            committed: bank.row(self.choice).min(n),
            curve: if self.key.is_some() { &self.curve } else { &[] },
            preamp,
            preamp_auto: auto,
            name,
            gains: if s.eq.enabled { s.eq.gains } else { [0; 31] },
            custom: matches!(self.choice, Choice::Custom(_)),
        }
    }

    /// An EQ command's effect on the settings, and what the player is to
    /// play for it; `None` for another command.
    pub fn command(&mut self, cmd: Command) -> Option<Option<Change>> {
        match cmd {
            Command::SetEq(_)
            | Command::AuditionEq(_)
            | Command::RestoreEq
            | Command::CompareEq(_)
            | Command::EditEq(_) => Some(self.change(cmd)),
            _ => None,
        }
    }

    fn change(&mut self, cmd: Command) -> Option<Change> {
        let s = &mut library::get_mut().settings;
        let played = |c: Choice, s: &Stored, card: &[i16; 31]| {
            let gains = match c {
                Choice::Off => Some([0; 31]),
                c => EQ.call(|t| (t.gains)(&s.eq_bank, c, card)),
            }?;
            Some(EqSettings {
                enabled: c != Choice::Off,
                gains,
                preamp: s.eq.preamp,
            })
        };
        match cmd {
            Command::SetEq(row) => {
                let c = s.eq_bank.choice(row, self.card_row)?;
                let eq = played(c, s, &self.card)?;
                s.eq = EqSettings {
                    gains: if eq.enabled { eq.gains } else { s.eq.gains },
                    ..eq
                };
                s.eq_preset = name_of(&s.eq_bank, c);
                self.choice = c;
                self.heard = false;
                Some(Change::Curve(s.eq))
            }
            Command::AuditionEq(row) => {
                self.heard = true;
                match s.eq_bank.choice(row, self.card_row) {
                    Some(c) => played(c, s, &self.card).map(Change::Curve),
                    None => Some(Change::Curve(s.eq)),
                }
            }
            Command::RestoreEq => core::mem::take(&mut self.heard).then_some(Change::Curve(s.eq)),
            Command::CompareEq(on) => {
                self.heard = on;
                Some(Change::Curve(EqSettings {
                    enabled: s.eq.enabled && !on,
                    ..s.eq
                }))
            }
            Command::EditEq(e) => {
                let (from, card) = (self.choice, &mut self.card);
                let c = EQ.call(|t| (t.edit)(s, card, from, e))?;
                self.choice = c;
                self.sync();
                // Comparing, the edit waits to be heard.
                (!self.heard).then_some(Change::Edit(library::get().settings.eq))
            }
            _ => None,
        }
    }
}

impl Change {
    pub fn apply(self, player: &mut Play) {
        match self {
            Change::Edit(eq) => player.set_eq(eq),
            Change::Curve(eq) => player.audition_eq(eq),
        }
    }
}
