//! What is in the rooms of the city's landmarks (`neo_city::marks`): a
//! setting each, or a way into the library. OK in a room does what OK on
//! its row of the lists does.

use crate::scene::{Buf, Label};
use crate::screens::setting;
use crate::state::{AppState, BtLink, Verdict};
use crate::ui::{Screen, SettingsItem};
use neo_city::capital::{self as at, BARS, Dials};
use neo_city::marks::{COUNT, LANDMARKS};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Room {
    Set(SettingsItem),
    Go(Screen),
}

use Room::{Go, Set};

/// The rooms, in the order the wheel goes through them.
pub static INSIDE: [&[Room]; LANDMARKS] = [
    &[
        Go(Screen::Music),
        Go(Screen::Browse),
        Go(Screen::Playlists),
        Go(Screen::Queue),
        Go(Screen::NowPlaying),
    ],
    // As `neo_city::capital` numbers its places.
    &[
        Set(SettingsItem::Eq),
        Set(SettingsItem::Crossfeed),
        Set(SettingsItem::Balance),
        Set(SettingsItem::Gain),
        Set(SettingsItem::DacFilter),
        Set(SettingsItem::PlayMode),
        Set(SettingsItem::Power),
        Set(SettingsItem::Bluetooth),
        Set(SettingsItem::Clock),
        Set(SettingsItem::Sleep),
        Set(SettingsItem::Focus),
        Set(SettingsItem::Motion),
        Set(SettingsItem::Visualizer),
        Set(SettingsItem::Menu),
        Set(SettingsItem::Player),
        Set(SettingsItem::Shortcuts),
        Set(SettingsItem::SelfCheck),
        Set(SettingsItem::World),
    ],
];

const _: () = {
    let mut mark = 0;
    while mark < LANDMARKS {
        assert!(INSIDE[mark].len() == COUNT[mark] as usize);
        mark += 1;
    }
};

/// How the settings are set, for the capital to show.
#[inline(always)]
pub fn dials(state: &AppState) -> Dials {
    let s = &state.settings;
    let mut to = Dials::default();
    let mut set = |n: usize, v: usize| to.of[n] = v as u8;
    set(at::EQ, usize::from(state.eq.committed > 0));
    set(at::CROSSFEED, s.crossfeed as usize);
    set(at::BALANCE, (12 + s.balance).clamp(0, 24) as usize);
    set(at::GAIN, s.gain_high.into());
    set(at::FILTER, s.dac_filter as usize);
    set(at::ORDER, s.play_mode as usize);
    // The brighter the screen, the more power: 20% has two, 60% five.
    set(
        at::POWER,
        1 + usize::from(s.power.brightness_percent) * 8 / 100,
    );
    let bluetooth = match state.bt.link {
        BtLink::Off => 0,
        BtLink::Connected => 2,
        _ => 1,
    };
    set(at::BLUETOOTH, bluetooth);
    set(
        at::CLOCK,
        state
            .clock
            .map_or(0, |(h, _)| (usize::from(h) + 11) % 12 + 1),
    );
    set(
        at::SLEEP,
        usize::from(state.sleep_min.unwrap_or(0))
            .div_ceil(15)
            .min(6),
    );
    set(at::FOCUS, s.focus.into());
    set(at::MOTION, s.motion.into());
    set(at::VISUALIZER, s.visualizer.into());
    set(at::MENU, s.menu as usize);
    set(at::PLAYER, s.player as usize);
    let checks = &state.check.verdicts;
    let check = if checks.contains(&Verdict::Fail) {
        2
    } else {
        checks.contains(&Verdict::Pass).into()
    };
    set(at::CHECK, check);
    if state.eq.committed > 0 {
        for (i, to) in to.bands.iter_mut().enumerate() {
            // Four of the 31 bands each, a floor for 1.5 dB.
            let four = &state.eq.gains[i * 27 / (BARS - 1)..][..4];
            *to = (four.iter().sum::<i16>() / 60) as i8;
        }
    }
    to
}

/// What a room is called, and how it is set.
#[inline(always)]
pub fn room<'a>(state: &AppState<'a>, (mark, n): (usize, usize)) -> (&'static str, Label<'a>) {
    match INSIDE[mark][n] {
        Set(item) => {
            let (name, value) = setting(item, state);
            // These say nothing in the list, where the row's arrow does.
            let value = match item {
                SettingsItem::World => Label::Str("Another map from a new number"),
                SettingsItem::SelfCheck => Label::Str("Tries each part of the player"),
                SettingsItem::Shortcuts => Label::Str("What the keys do when held"),
                _ => value,
            };
            (name, value)
        }
        Go(Screen::Queue) if state.queued > 0 => {
            let n = state.queued;
            (
                "Up next",
                Label::Buf(Buf::format(format_args!("{n} added"))),
            )
        }
        Go(Screen::Queue) => ("Up next", Label::Str("What plays after this")),
        Go(Screen::NowPlaying) => ("Now playing", Label::Str("The song's cover and words")),
        Go(Screen::Browse) => ("Songs by name", Label::Str("Tap Power to jump by letter")),
        Go(Screen::Playlists) => ("Playlists", Label::Str("All lists as text")),
        Go(_) => ("Music", Label::Str("Artists, albums and genres")),
    }
}
