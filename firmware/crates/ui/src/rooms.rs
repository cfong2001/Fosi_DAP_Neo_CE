//! What is in the rooms of the city's landmarks (`neo_city::marks`): a
//! setting each, or a way into the library. OK in a room does what OK on
//! its row of the lists does.

use crate::scene::{Buf, Label};
use crate::screens::setting;
use crate::state::AppState;
use crate::ui::{Screen, SettingsItem};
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
    &[
        Set(SettingsItem::Eq),
        Set(SettingsItem::Crossfeed),
        Set(SettingsItem::Balance),
        Set(SettingsItem::Gain),
        Set(SettingsItem::DacFilter),
        Set(SettingsItem::PlayMode),
    ],
    &[Set(SettingsItem::Bluetooth)],
    &[Set(SettingsItem::Clock), Set(SettingsItem::Sleep)],
    &[
        Set(SettingsItem::Power),
        Set(SettingsItem::Focus),
        Set(SettingsItem::Motion),
        Set(SettingsItem::Visualizer),
        Set(SettingsItem::World),
        Set(SettingsItem::Menu),
        Set(SettingsItem::Player),
        Set(SettingsItem::Shortcuts),
        Set(SettingsItem::SelfCheck),
    ],
];

const _: () = {
    let mut mark = 0;
    while mark < LANDMARKS {
        assert!(INSIDE[mark].len() == COUNT[mark] as usize);
        mark += 1;
    }
};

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
