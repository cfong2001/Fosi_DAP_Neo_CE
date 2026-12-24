//! The interface's own state: the screen stack, list cursors, focus mode,
//! the lock, the title scroll clock and the Bluetooth indicator. Inputs go
//! in, [`Command`]s come out; nothing here touches the framebuffer.

use crate::gfx::{HEIGHT, Rect, WIDTH};
use crate::input::{Button, Gestures, Input, Raw, Speed, list_steps};
use crate::screens::{HEADER, Palette, ROW, TALL, player_palette};
use crate::state::{
    AppState, Auto, BtAutoOff, CHECKS, ClockSet, Command, DacFilter, EntryKind, EqEdit, Initial,
    MADE, PlayMode, PowerProfile, QUEUE, Tag, next_sleep,
};

/// Idle time after which focus mode hides the player's controls.
pub const FOCUS_HIDE_MS: u32 = 5_000;
/// Pause before a long title starts to scroll, and again at its end.
pub const DWELL_MS: u32 = 1_500;
/// Title scroll speed.
pub const SCROLL_PX_PER_S: u32 = 30;
/// How long a toast stays up: Bluetooth's, whose link takes a while; what
/// a key just did; and the volume, after its last step.
pub const TOAST_MS: u32 = 1_500;
pub const DONE_MS: u32 = 1_000;
/// How long the question before a list is deleted stands.
const SURE_MS: u32 = 3_000;
pub const VOLUME_MS: u32 = 800;
/// A new track's cover takes this long to come in from the side skipped to.
pub const COVER_MS: u32 = 180;
/// Home's cover takes this long to grow into Now Playing's, and back.
pub const GROW_MS: u32 = 200;
/// The heart of a new favourite grows past its size, and settles in it.
pub const HEART_MS: u32 = 240;
/// Power held this long before the Bluetooth indicator shows.
pub const HOLD_HINT_MS: u32 = 150;
/// Lyrics: the distance between two lines, and how long the lines take
/// to scroll one line on when the next starts.
pub const LYRIC_PITCH: i16 = 24;
pub const LYRIC_SCROLL_MS: u32 = 300;
/// The wheel at rest this long on the preset list plays the preset under
/// the cursor. Core 1 lets a new curve settle unheard for 120 ms
/// (`neo_playback::AUDITION_WARM_MS`) before it crossfades in, so it is
/// heard about 250 ms after the wheel stops.
pub const AUDITION_REST_MS: u32 = 100;
/// The editor's step per detent, tenths of a dB, and per detent of a
/// fast turn ([`Speed::Fast`], [`Gestures::wheel_speed`]).
pub const EQ_STEP: i16 = 5;
pub const EQ_FAST_STEP: i16 = 10;
/// The equalizer editor's rows.
pub const EQ_ROWS: [EqRow; 5] = [
    EqRow::Tone,
    EqRow::Bands,
    EqRow::Preamp,
    EqRow::Flat,
    EqRow::Delete,
];

/// Pixels a title `overflow` px wider than its box has scrolled after
/// `elapsed_ms`: a dwell at the start, a steady scroll to the end, a dwell
/// there, then back to the start.
pub fn scroll_offset(overflow: i16, elapsed_ms: u32) -> i16 {
    if overflow <= 0 {
        return 0;
    }
    let overflow = overflow as u32;
    let travel = overflow * 1000 / SCROLL_PX_PER_S;
    let t = elapsed_ms % (DWELL_MS + travel + DWELL_MS);
    let px = t.saturating_sub(DWELL_MS) * SCROLL_PX_PER_S / 1000;
    px.min(overflow) as i16
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Screen {
    Home,
    /// The ways into the card's music: its artists, albums, genres and
    /// folders.
    Music,
    Browse,
    Playlists,
    Settings,
    Eq,
    DacFilter,
    Power,
    /// Balance's 25 steps, from Settings.
    Balance,
    /// The equalizer editor, from the preset list's last row.
    EqEdit,
    NowPlaying,
    TrackInfo,
    /// The tracks queued to play next, from Now Playing.
    Queue,
    /// Bluetooth's switch, device, pairing and auto-off, from Settings.
    Bluetooth,
    /// The devices a scan finds, from Bluetooth.
    BtScan,
    /// The date, the time and their format, from Settings.
    Clock,
    /// The hardware checks and their code, from Settings.
    SelfCheck,
    /// What the keys do when held, from Settings.
    Shortcuts,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HomeItem {
    NowPlaying,
    Music,
    Playlists,
    Queue,
    Equalizer,
    Settings,
}

/// Music's rows: [`Tag::ALL`], then the folders.
pub const MUSIC_ROWS: usize = Tag::ALL.len() + 2;

/// Home's rows: the library's four, then, under Sound, the equalizer and
/// Settings ([`HOME_SOUND`]).
pub const HOME: [HomeItem; 6] = [
    HomeItem::NowPlaying,
    HomeItem::Music,
    HomeItem::Playlists,
    HomeItem::Queue,
    HomeItem::Equalizer,
    HomeItem::Settings,
];

/// The first of Home's rows in its Sound group.
pub const HOME_SOUND: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SettingsItem {
    Eq,
    PlayMode,
    Shortcuts,
    DacFilter,
    Power,
    Sleep,
    Bluetooth,
    Clock,
    Menu,
    Player,
    Focus,
    Visualizer,
    Motion,
    Gain,
    Balance,
    Crossfeed,
    SelfCheck,
}

pub const SETTINGS: [SettingsItem; 17] = [
    SettingsItem::Eq,
    SettingsItem::PlayMode,
    SettingsItem::Shortcuts,
    SettingsItem::DacFilter,
    SettingsItem::Power,
    SettingsItem::Sleep,
    SettingsItem::Bluetooth,
    SettingsItem::Clock,
    SettingsItem::Menu,
    SettingsItem::Player,
    SettingsItem::Focus,
    SettingsItem::Visualizer,
    SettingsItem::Motion,
    SettingsItem::Gain,
    SettingsItem::Balance,
    SettingsItem::Crossfeed,
    SettingsItem::SelfCheck,
];

/// The Bluetooth screen's rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BtRow {
    Power,
    /// The saved device and its link; OK connects to it.
    Device,
    Pair,
    Forget,
    AutoOff,
}

pub const BT_ROWS: [BtRow; 5] = [
    BtRow::Power,
    BtRow::Device,
    BtRow::Pair,
    BtRow::Forget,
    BtRow::AutoOff,
];

/// The Clock screen's rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ClockRow {
    Date,
    Time,
    Format,
}

pub const CLOCK_ROWS: [ClockRow; 3] = [ClockRow::Date, ClockRow::Time, ClockRow::Format];

/// The time a clock that was never set shows on the Clock screen: the
/// clock chip's own default (`neo_hal::rtc::DEFAULT`).
pub const CLOCK_DEFAULT: ClockSet = ClockSet {
    year: 2026,
    month: 6,
    day: 26,
    hour: 12,
    minute: 0,
};

/// The Clock screen's edit of the date (fields 0 to 2: year, month,
/// day) or the time (3 and 4: hour, minute): the wheel sets the field,
/// OK goes to the next and, after the last, sets the clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ClockEdit {
    pub set: ClockSet,
    pub field: u8,
    last: u8,
}

impl ClockEdit {
    fn turn(&mut self, steps: i8) {
        let s = &mut self.set;
        let d = i32::from(steps);
        let wrap =
            |v: u8, lo: i32, hi: i32| ((i32::from(v) + d - lo).rem_euclid(hi - lo + 1) + lo) as u8;
        match self.field {
            0 => s.year = (i32::from(s.year) + d).clamp(2000, 2099) as u16,
            1 => s.month = wrap(s.month, 1, 12),
            2 => {
                s.day = wrap(
                    s.day,
                    1,
                    i32::from(neo_core::calendar::month_days(s.year, s.month)),
                )
            }
            3 => s.hour = wrap(s.hour, 0, 23),
            _ => s.minute = wrap(s.minute, 0, 59),
        }
        s.day = s.day.min(neo_core::calendar::month_days(s.year, s.month));
    }
}

/// Balance's steps, left louder first.
pub const BALANCE_STEPS: usize = 25;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EqRow {
    Tone,
    Bands,
    Preamp,
    Flat,
    /// Only for the listener's own presets.
    Delete,
}

/// What the editor's wheel moves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum EqMode {
    /// The rows.
    #[default]
    Rows,
    /// The five tone controls.
    Tone,
    /// The 31 bands.
    Bands,
}

/// The EQ screens' own state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct EqUi {
    pub mode: EqMode,
    /// The tone control or band the wheel stands on.
    pub tone: u8,
    pub band: u8,
    /// OK took hold of it, or of the preamp row: the wheel sets its value.
    pub grabbed: bool,
    /// Delete was pressed once and waits for a second press.
    pub armed: bool,
    /// The EQ is off for now, to compare (OK held with Power).
    pub compare: bool,
    /// When the wheel last moved the preset list's cursor, until the row
    /// under it plays.
    rest: Option<u32>,
    /// The row playing on the preset list.
    heard: u16,
}

/// What the EQ graph shows (the firmware computes its curve).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EqShown {
    /// The preset list's row.
    Row(usize),
    /// What plays.
    Current,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Level {
    pub screen: Screen,
    pub cursor: u16,
    /// First visible row.
    pub top: u16,
}

impl Level {
    const fn new(screen: Screen) -> Self {
        Self {
            screen,
            cursor: 0,
            top: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Toast {
    /// Bluetooth switched on (true) or off.
    Bluetooth(bool),
    /// A track was queued or taken out, or the queue was full.
    Queue(Queued),
    /// Now Playing shows the lyrics (true) or the cover.
    Lyrics(bool),
    /// A track became a favourite (true) or stopped being one; `None` when
    /// the card cannot keep it.
    Favourite(Option<bool>),
    /// The volume moved.
    Volume,
    /// Another track plays, by a key pressed away from the player.
    Skip,
    /// The battery is low: said once at each of [`LOW`], by the first input
    /// after it.
    Battery,
    /// The list had no room for a track, or the card cannot keep one.
    ListFull,
    /// The adding ended with tracks in the list.
    ListSaved,
    /// The made list goes if the keys come again.
    Sure(u8),
    ListGone,
    /// OK on a track while the card's titles are still being sorted.
    Reading,
}

/// The interface redraws at most this often without an input: 62.5 frames
/// a second, at or above the panel's own 58 Hz refresh (`neo_hal::panel`,
/// INIT), or 125 with the `panel-119hz` feature.
pub const FRAME_MS: u32 = if cfg!(feature = "panel-119hz") { 8 } else { 16 };

/// How long a page takes to slide in, a list's selection to glide to its
/// row, the player's colours to melt into the next cover's and a toast to
/// drop in.
pub const SLIDE_MS: u32 = 120;
/// Then the frame at rest is drawn as quickly as those before it, and the
/// next one draws the cover finely: a frame and a half.
const SETTLE_MS: u32 = FRAME_MS * 3 / 2;
pub const GLIDE_MS: u32 = 90;
/// The shelf's own move, and the most albums it runs past in one.
pub const SHELF_MS: u32 = 220;
const SHELF_RUN: i32 = 12;
/// Albums a detent of a fast turn is on the shelf.
const SHELF_FAST: i32 = 3;
/// The battery's percents that are said once.
const LOW: [u8; 2] = [15, 5];
pub const MELT_MS: u32 = 450;
pub const DROP_MS: u32 = 100;
/// The seek of OK held with Vol+ or Vol- on Now Playing, seconds, and from
/// the fourth and the ninth press within [`SEEK_RUN_MS`] of the last on.
pub const SEEK_S: i16 = 10;
pub const SEEK_FAST_S: i16 = 30;
pub const SEEK_FAR_S: i16 = 60;
const SEEK_RUN_MS: u32 = 1200;
/// A cover that comes later than this after a skip came by itself.
const SKIP_MS: u32 = 3_000;

/// How far into a move that starts at `since` the frame at `now` is. It
/// starts a frame in, so the first frame after an input already moves.
fn moved(now: u32, since: u32) -> u32 {
    now.wrapping_sub(since).saturating_add(FRAME_MS)
}

/// What is left of a move of `of` ms at `t`, 0..=256, slowing to its end
/// (a cubic).
fn left(t: u32, of: u32) -> i32 {
    let rest = (of - t.min(of)) * 256 / of;
    (rest * rest / 256 * rest / 256) as i32
}

/// Where a new page comes in from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    /// A step in.
    Right,
    /// A step back.
    Left,
    /// The lock screen, over what it locks.
    Top,
    /// What it locked, coming back.
    Bottom,
    /// Nowhere: the cover grows from Home's card to the player, or back.
    Grow,
    /// Nowhere: an album opens from the shelf, or goes back to it.
    Open,
    Shut,
}

impl Side {
    /// Something moves on the page, not the page.
    fn stays(self) -> bool {
        matches!(self, Side::Grow | Side::Open | Side::Shut)
    }
}

/// A list's selection and rows on their way to where they belong, in 64ths
/// of a row.
#[derive(Clone, Copy, Debug, Default)]
struct Glide {
    pill: i16,
    rows: i16,
    since: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Queued {
    /// "Play next": at the queue's head.
    Next,
    /// "Add to queue": at its tail.
    Added,
    /// No longer queued.
    Removed,
    /// The queue holds [`QUEUE`] tracks already.
    Full,
}

const DEPTH: usize = 8;

#[derive(Clone, Debug)]
pub struct Ui {
    stack: [Level; DEPTH],
    depth: usize,
    /// Browse cursors of the folders above the one shown.
    folder_cursors: [u16; DEPTH],
    /// The row of Music last opened, where it opens again.
    way: u16,
    /// The row each of Music's lists was left on.
    places: [u16; MUSIC_ROWS],
    /// The hold of OK under way began on Now Playing.
    from_player: bool,
    /// The list browsed is a grid of covers, as of the last input.
    grid: bool,
    /// It stands as a shelf.
    shelf: bool,
    /// The list browsed is an album opened from it.
    record: bool,
    /// The list browsed is [`crate::state::Folder::mixed`].
    mixed: bool,
    /// Tracks are being added to a made list, and which was last.
    adding: bool,
    target: u8,
    /// When the adding started, and when something was last put in.
    added: (u32, u32),
    gestures: Gestures,
    last_input: u32,
    hidden: bool,
    locked: bool,
    /// How many of [`LOW`] the battery was under.
    low: u8,
    scroll_since: u32,
    track: Option<u32>,
    /// The toast, when it ends and when it came up.
    toast: Option<(Toast, u32, u32)>,
    slide: Option<(Side, u32)>,
    glide: Glide,
    /// The player's colours: melting from the first to the second since.
    look: Option<(Palette, Palette, u32)>,
    /// The track plays (true) or rests, and since when.
    plays: (bool, u32),
    /// The track whose cover came in last, the side it came from (1 the
    /// right, -1 the left) and when.
    art: (Option<u32>, i8, u32),
    /// The last skip's side, and when.
    skip: (i8, u32),
    /// Seeks in a row, and when the last came.
    seeks: (u8, u32),
    /// `Settings::motion`, as of the last input or tick.
    motion: bool,
    /// The initial the jump by letter landed on, shown while OK is held.
    letter: Option<Initial>,
    lyric: LyricClock,
    eq: EqUi,
    /// The Clock screen's edit, while one is under way.
    clock: Option<ClockEdit>,
    /// What takes the lists' inputs and the jump by letter: [`Ui::lists_input`],
    /// or the device's way to it (its "browse" overlay).
    lists: ListsPart,
}

/// What takes the inputs of the lists (browsing, Settings, the queue and
/// the pickers) and the jump by letter.
pub type ListsPart = fn(&mut Ui, Input, u32, &AppState) -> Option<Command>;

/// Which lyric line Now Playing shows, and when it took over from the
/// line before, for the scroll between them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct LyricClock {
    track: Option<u32>,
    /// The line, -1 before the first.
    line: i32,
    from: i32,
    since: u32,
}

pub(crate) fn next_mode(mode: PlayMode) -> PlayMode {
    match mode {
        PlayMode::Once => PlayMode::All,
        PlayMode::All => PlayMode::One,
        PlayMode::One => PlayMode::Shuffle,
        PlayMode::Shuffle => PlayMode::Once,
    }
}

fn next_auto_off(v: BtAutoOff) -> BtAutoOff {
    match v {
        BtAutoOff::Min5 => BtAutoOff::Min10,
        BtAutoOff::Min10 => BtAutoOff::Never,
        BtAutoOff::Never => BtAutoOff::Min5,
    }
}

/// What the player's keys act on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum On {
    /// A list, or any screen but the player's.
    List,
    Player,
    /// Nothing: the player is closed, in a pocket perhaps. The keys still
    /// play, pause, skip and set the volume; the wheel, which a pocket
    /// turns, does nothing.
    Closed,
}

/// The command `input` gives where it is the same on every screen, on Now
/// Playing or with the player closed: the keys' handler acts on it before
/// the interface has seen the input, so the sound changes at once.
pub fn audible(input: Input, on: On) -> Option<Command> {
    match input {
        Input::Long(Button::VolUp) => Some(Command::Next),
        Input::Long(Button::VolDown) => Some(Command::Prev),
        Input::Press(Button::VolUp) => Some(Command::Volume(1)),
        Input::Press(Button::VolDown) => Some(Command::Volume(-1)),
        Input::Wheel(steps) if on == On::Player => Some(Command::Volume(steps)),
        Input::Press(Button::Ok) if on != On::List => Some(Command::TogglePause),
        _ => None,
    }
}

impl Ui {
    pub fn new(now: u32) -> Self {
        Self::with_lists(now, Self::lists_input)
    }

    /// A [`Ui`] whose lists' inputs go to `lists`, which is
    /// [`Ui::lists_input`] or calls it: the device keeps that code in an
    /// overlay.
    pub fn with_lists(now: u32, lists: ListsPart) -> Self {
        Self {
            stack: [Level::new(Screen::Home); DEPTH],
            depth: 1,
            folder_cursors: [0; DEPTH],
            way: 0,
            places: [0; MUSIC_ROWS],
            from_player: false,
            grid: false,
            shelf: false,
            record: false,
            mixed: false,
            adding: false,
            target: 0,
            added: (now, now.wrapping_sub(FLASH_MS)),
            gestures: Gestures::default(),
            last_input: now,
            hidden: false,
            locked: false,
            low: 0,
            scroll_since: now,
            track: None,
            toast: None,
            slide: None,
            glide: Glide::default(),
            look: None,
            plays: (false, now.wrapping_sub(MELT_MS)),
            art: (None, 1, now.wrapping_sub(COVER_MS + SETTLE_MS)),
            skip: (1, now),
            seeks: (0, now),
            motion: false,
            letter: None,
            lyric: LyricClock::default(),
            // The bands start on 1 kHz.
            eq: EqUi {
                band: 17,
                ..EqUi::default()
            },
            clock: None,
            lists,
        }
    }

    /// Hands the lists' inputs to `lists` from now on.
    pub fn set_lists(&mut self, lists: ListsPart) {
        self.lists = lists;
    }

    /// The input of a list, the jump by letter, which the lists take, or
    /// the clock being set.
    pub fn lists_input(&mut self, input: Input, now: u32, state: &AppState) -> Option<Command> {
        if let Ok(cmd) = self.add_input(input, now, state) {
            return cmd;
        }
        match input {
            Input::Letter(steps) => self.jump(steps, state, now),
            _ if self.clock.is_some() => self.clock_input(input),
            _ => self.list_input(input, now, state),
        }
    }

    /// The EQ screens' state.
    pub fn eq(&self) -> &EqUi {
        &self.eq
    }

    /// What the EQ graph shows, on the EQ screens.
    pub fn eq_shown(&self) -> Option<EqShown> {
        match self.screen() {
            Screen::Eq => Some(EqShown::Row(usize::from(self.level().cursor))),
            Screen::EqEdit => Some(EqShown::Current),
            _ => None,
        }
    }

    /// The screen's code is in one of the device's overlays: the EQ
    /// screens' and the other lists Settings opens in "eq", the
    /// [`Ui::setup`] screens in theirs and the [`Ui::browse`] screens in
    /// "browse". Now playing is in its own, "player".
    pub fn overlaid(&self) -> bool {
        self.screen() != Screen::NowPlaying
    }

    /// The library's lists, Settings, the queue and Track info, whose code
    /// is in the device's "browse" overlay.
    pub fn browse(&self) -> bool {
        matches!(
            self.screen(),
            Screen::Home
                | Screen::Music
                | Screen::Browse
                | Screen::Playlists
                | Screen::Settings
                | Screen::Queue
                | Screen::TrackInfo
        )
    }

    /// The Bluetooth and Clock screens, whose code is in the device's
    /// "setup" overlay.
    pub fn setup(&self) -> bool {
        matches!(
            self.screen(),
            Screen::Bluetooth | Screen::BtScan | Screen::Clock | Screen::SelfCheck
        )
    }

    /// The Clock screen's edit, while one is under way.
    pub fn clock_edit(&self) -> Option<ClockEdit> {
        self.clock
    }

    /// The editor's rows: Delete only for the listener's own presets.
    pub fn eq_rows(state: &AppState) -> usize {
        EQ_ROWS.len() - usize::from(!state.eq.custom)
    }

    /// Where the lyrics stand at `now`: the line playing (-1 before the
    /// first) and how far, in pixels, the lines still sit below (or
    /// above, when negative) their places as they scroll there. The
    /// scroll covers at most one line and slows as it ends. Until a tick
    /// has followed `track`, the lines stand still at `current`.
    pub fn lyric_scroll(&self, now: u32, track: u32, current: Option<usize>) -> (i32, i16) {
        let l = &self.lyric;
        if l.track != Some(track) {
            return (current.map_or(-1, |c| c as i32), 0);
        }
        let t = now.wrapping_sub(l.since);
        if l.from == l.line || t >= LYRIC_SCROLL_MS {
            return (l.line, 0);
        }
        let left = i64::from(LYRIC_SCROLL_MS - t);
        let total = i64::from(LYRIC_SCROLL_MS);
        let px = i64::from(LYRIC_PITCH) * left * left / (total * total);
        let px = if l.line > l.from { px } else { -px };
        (l.line, px as i16)
    }

    /// Milliseconds since the lyric line playing took over: the clock of
    /// its own scroll when it is too wide.
    pub fn lyric_elapsed(&self, now: u32) -> u32 {
        now.wrapping_sub(self.lyric.since)
    }

    pub fn level(&self) -> &Level {
        &self.stack[self.depth - 1]
    }

    pub fn screen(&self) -> Screen {
        self.level().screen
    }

    /// The screens from the bottom of the stack up.
    pub fn stack(&self) -> &[Level] {
        &self.stack[..self.depth]
    }

    /// Focus mode has hidden the player's controls.
    pub fn focus_hidden(&self) -> bool {
        self.hidden
    }

    /// The player is closed: the lock screen shows, when the screen is lit.
    pub fn locked(&self) -> bool {
        self.locked
    }

    /// Closes the player (its screen went dark) or opens it, with no move.
    pub fn close(&mut self, closed: bool) {
        self.locked = closed;
    }

    /// What the keys act on now.
    /// What the keys act on; `None` while the volume keys choose a made
    /// list, which only the interface knows of.
    pub fn on(&self) -> Option<On> {
        match self.screen() {
            _ if self.locked => Some(On::Closed),
            _ if self.adding => None,
            Screen::NowPlaying => Some(On::Player),
            _ => Some(On::List),
        }
    }

    /// The made list tracks are being added to.
    pub fn adding(&self) -> Option<u8> {
        self.adding.then_some(self.target)
    }

    /// How far its panel still is from standing, and how bright it is from
    /// the last addition, of 256.
    pub(crate) fn added(&self, now: u32) -> (i32, i32) {
        let left = |since: u32, ms: u32| {
            let gone = now.wrapping_sub(since).min(ms);
            if self.motion {
                ((ms - gone) * 256 / ms) as i32
            } else {
                0
            }
        };
        (left(self.added.0, SLIDE_MS), left(self.added.1, FLASH_MS))
    }

    /// What became of [`Command::Keep`]: whether the list has it now, or
    /// `None` when it had no room or the card cannot keep it.
    pub fn kept(&mut self, now: u32, has: Option<bool>) {
        // The panel says first what became of it.
        self.scroll_since = now;
        match has {
            Some(true) => self.added.1 = now,
            Some(false) => {}
            None => self.show(Toast::ListFull, now),
        }
    }

    /// Starts or ends the adding, the selected row on screen in what is
    /// left of the list.
    fn add(&mut self, on: bool, state: &AppState, now: u32) {
        self.adding = on;
        self.scroll_since = now;
        self.added.0 = now;
        let len = list_len(self.screen(), state);
        let last = len.saturating_sub(usize::from(self.shown_rows())) as u16;
        let level = &mut self.stack[self.depth - 1];
        level.top = level.top.min(last);
        let cursor = level.cursor;
        self.set_cursor(cursor, len, now);
    }

    /// Opens Music to put tracks in made list `list`.
    fn fill(&mut self, list: u8, now: u32) {
        self.push(Screen::Music, now);
        (self.adding, self.target, self.added.0) = (true, list, now);
    }

    /// The inputs of the adding: OK puts in what is selected or takes it
    /// out, the volume keys go to another list. `Err` for any other.
    fn add_input(
        &mut self,
        input: Input,
        now: u32,
        state: &AppState,
    ) -> Result<Option<Command>, ()> {
        let browsing = self.screen() == Screen::Browse;
        match input {
            Input::WithOk(Button::Power) if self.adding => {
                self.add(false, state, now);
                if state.made[usize::from(self.target)] > 0 {
                    self.show(Toast::ListSaved, now);
                }
            }
            Input::WithOk(Button::Power) if browsing && state.favourites.is_some() => {
                // In a made list, that one.
                self.target = state.opened.unwrap_or(self.target);
                self.add(true, state, now);
            }
            Input::WithOk(Button::Power) if self.screen() == Screen::Playlists => {
                let row = playlist_row(state, self.level().cursor.into());
                let (PlaylistRow::New(list) | PlaylistRow::Auto(Auto::Made(list))) = row else {
                    return Err(());
                };
                self.fill(list, now);
            }
            Input::WithOk(Button::VolDown) if self.screen() == Screen::Playlists => {
                let row = playlist_row(state, self.level().cursor.into());
                let PlaylistRow::Auto(Auto::Made(list)) = row else {
                    return Err(());
                };
                if self.toast(now) != Some(Toast::Sure(list)) {
                    self.show(Toast::Sure(list), now);
                    return Ok(None);
                }
                self.show(Toast::ListGone, now);
                return Ok(Some(Command::Clear(list)));
            }
            _ if !self.adding => return Err(()),
            Input::Press(key @ (Button::VolUp | Button::VolDown)) => {
                let last = MADE.len() as u8 - 1;
                self.target = match key {
                    Button::VolUp => (self.target + 1).min(last),
                    _ => self.target.saturating_sub(1),
                };
                self.scroll_since = now;
            }
            // Into the album, for one of its tracks.
            Input::WithOk(Button::VolUp) if browsing && self.grid => {
                return Ok(self.activate(state, now));
            }
            Input::WithOk(Button::VolUp | Button::VolDown) => {}
            Input::Press(Button::Ok) if browsing => {
                let entry = usize::from(self.level().cursor);
                let kind = state.library.entry(entry).ok_or(())?.kind;
                if !matches!(kind, EntryKind::Track | EntryKind::Album) {
                    return Err(());
                }
                let list = self.target;
                return Ok(Some(Command::Keep { list, entry }));
            }
            _ => return Err(()),
        }
        Ok(None)
    }

    /// Milliseconds since the scrolling text last restarted.
    pub fn scroll_elapsed(&self, now: u32) -> u32 {
        now.wrapping_sub(self.scroll_since)
    }

    #[inline(never)]
    pub fn toast(&self, now: u32) -> Option<Toast> {
        self.toast
            .filter(|&(_, until, _)| now.wrapping_sub(until) as i32 <= 0)
            .map(|(t, ..)| t)
    }

    /// Shows `toast`; one of its kind already up stays where it is.
    #[inline(never)]
    fn show(&mut self, toast: Toast, now: u32) {
        let kind = core::mem::discriminant::<Toast>;
        if self.toast(now) == Some(Toast::Battery) {
            return;
        }
        let since = match (self.toast, self.toast(now)) {
            (Some((_, _, since)), Some(up)) if kind(&up) == kind(&toast) => since,
            _ => now,
        };
        let up = match toast {
            Toast::Bluetooth(_) | Toast::Battery => TOAST_MS,
            Toast::Sure(_) => SURE_MS,
            Toast::Volume => VOLUME_MS,
            _ => DONE_MS,
        };
        self.toast = Some((toast, now + up, since));
    }

    /// What became of [`Command::Favourite`]: the track is one now, is one
    /// no more, or the card cannot keep it.
    pub fn marked(&mut self, now: u32, favourite: Option<bool>) {
        self.show(Toast::Favourite(favourite), now);
    }

    /// The queue took only some of an album, or none.
    pub fn full(&mut self, now: u32) {
        self.show(Toast::Queue(Queued::Full), now);
    }

    /// Says once at each of [`LOW`] that the battery is at it.
    fn low_battery(&mut self, now: u32, state: &AppState) {
        let below = match state.battery {
            Some(b) if !b.charging => u8::from(b.percent <= LOW[0]) + u8::from(b.percent <= LOW[1]),
            _ => 0,
        };
        if below > self.low {
            self.show(Toast::Battery, now);
        }
        self.low = below;
    }

    /// The track chosen cannot play yet: the card is still being read, and
    /// its list stays.
    pub fn reading(&mut self, now: u32) {
        if self.screen() == Screen::NowPlaying {
            self.pop(now);
            self.slide = None;
        }
        self.show(Toast::Reading, now);
    }

    /// The list opened starts at its row `row`.
    pub fn land(&mut self, row: u16, now: u32) {
        self.set_cursor(row, usize::from(row) + 1, now);
    }

    /// How far under its place a toast still is, of `height` px.
    pub fn toast_drop(&self, now: u32, height: i16) -> i16 {
        match self.toast {
            Some((_, _, since)) if self.motion => {
                (left(moved(now, since), DROP_MS) * i32::from(height) / 256) as i16
            }
            _ => 0,
        }
    }

    /// The size of a new favourite's heart, 256 once it has settled: it
    /// grows a sixth past that first.
    pub fn heart(&self, now: u32) -> i32 {
        const PEAK: i32 = 300;
        let since = self.toast.map_or(now, |(_, _, since)| since);
        let t = moved(now, since);
        if !self.motion || t >= HEART_MS {
            return 256;
        }
        let half = HEART_MS / 2;
        if t < half {
            PEAK - left(t, half) * PEAK / 256
        } else {
            256 + left(t - half, half) * (PEAK - 256) / 256
        }
    }

    /// How far a new track's cover still is from its place, px.
    pub fn cover_shift(&self, now: u32) -> i16 {
        let (_, side, since) = self.art;
        if !self.motion {
            return 0;
        }
        (left(moved(now, since), COVER_MS) * i32::from(WIDTH) / 256) as i16 * i16::from(side)
    }

    /// While Home's cover grows into Now Playing's, or shrinks back: how
    /// much of the way is left, 256 to 0.
    pub fn growing(&self, now: u32) -> i32 {
        self.left_of(Side::Grow, now)
    }

    /// The same of an album that opens from the shelf, or goes back to it.
    pub fn opening(&self, now: u32) -> i32 {
        self.left_of(Side::Open, now)
    }

    pub fn shutting(&self, now: u32) -> i32 {
        self.left_of(Side::Shut, now)
    }

    fn left_of(&self, what: Side, now: u32) -> i32 {
        match self.slide {
            Some((side, since)) if self.motion && side == what => left(moved(now, since), GROW_MS),
            _ => 0,
        }
    }

    /// While a page slides in: the part of the panel it covers, and how far
    /// it still is from its place.
    pub fn page(&self, now: u32) -> Option<(Rect, (i16, i16))> {
        let (side, since) = self
            .slide
            .filter(|&(side, _)| self.motion && !side.stays())?;
        let t = moved(now, since);
        if t >= SLIDE_MS {
            return None;
        }
        let far = |span: i16| (left(t, SLIDE_MS) * i32::from(span) / 256) as i16;
        let (x, y) = (far(WIDTH), far(HEIGHT));
        let shift = match side {
            Side::Right => (x, 0),
            Side::Left => (-x, 0),
            Side::Top => (0, -y),
            Side::Bottom => (0, y),
            _ => return None,
        };
        let page = Rect::new(shift.0, shift.1, WIDTH, HEIGHT);
        Some((page.intersect(&Rect::SCREEN), shift))
    }

    /// A page or a cover slides in, or came to rest in the last frame.
    pub fn arriving(&self, now: u32) -> bool {
        let slide = self.slide.is_some_and(|(side, since)| {
            let of = if side.stays() { GROW_MS } else { SLIDE_MS };
            moved(now, since) < of + SETTLE_MS
        });
        self.motion && (slide || moved(now, self.art.2) < COVER_MS + SETTLE_MS)
    }

    /// How far, in px of rows `row` high, a list's selection is from its
    /// row and its rows from their places.
    pub fn glide(&self, now: u32, row: i16) -> (i16, i16) {
        self.glide_in(now, row, GLIDE_MS)
    }

    /// How far the shelf still is behind its cursor, 1/256 albums: the
    /// further, the longer it takes.
    pub fn shelf_behind(&self, now: u32) -> i32 {
        let of = SHELF_MS;
        let t = moved(now, self.glide.since);
        if !self.motion || t >= of {
            return 0;
        }
        left(t, of) * i32::from(self.glide.rows) / 64
    }

    fn glide_in(&self, now: u32, row: i16, of: u32) -> (i16, i16) {
        let g = &self.glide;
        let t = moved(now, g.since);
        if !self.motion || t >= of {
            return (0, 0);
        }
        let at = |v: i16| (left(t, of) * i32::from(v) * i32::from(row) / (256 * 64)) as i16;
        (at(g.pill), at(g.rows))
    }

    /// The player's colours now, melting from one cover's to the next's.
    pub fn look(&self, now: u32, state: &AppState) -> Palette {
        match self.look {
            Some((from, to, since)) if self.motion => {
                let t = now.wrapping_sub(since).min(MELT_MS);
                Palette::between(&from, &to, (t * 255 / MELT_MS) as u8)
            }
            _ => player_palette(state),
        }
    }

    /// The progress wave's height, 0..=255: up while the track plays, flat
    /// while it rests.
    pub fn swell(&self, now: u32) -> u8 {
        let (plays, since) = self.plays;
        let t = now.wrapping_sub(since).min(MELT_MS);
        let on = if self.motion { t * 255 / MELT_MS } else { 255 };
        (if plays { on } else { 255 - on }) as u8
    }

    /// The screen shows the spectrum: the firmware is to work it out.
    pub fn hears(&self, state: &AppState) -> bool {
        state.settings.visualizer
            && state.playing.is_some()
            && (self.locked || self.hidden && self.screen() == Screen::NowPlaying)
    }

    /// How far Power has been held toward its long press (0..=1000), once
    /// it has been held long enough to mean it.
    pub fn power_hold(&self, now: u32) -> Option<u16> {
        match self.gestures.holding(now) {
            Some((Button::Power, held)) if held >= HOLD_HINT_MS && !self.locked => Some(
                (held.min(crate::input::POWER_PRESS_MS) * 1000 / crate::input::POWER_PRESS_MS)
                    as u16,
            ),
            _ => None,
        }
    }

    /// How far Power has been held under OK toward marking a favourite
    /// (0..=1000), where there is a track to mark.
    pub fn favourite_hold(&self, now: u32, state: &AppState) -> Option<u16> {
        let held = self.gestures.power_with_ok(now)?;
        (held >= HOLD_HINT_MS && !self.locked && self.favourite(state).is_some()).then(|| {
            (held.min(crate::input::LONG_PRESS_MS) * 1000 / crate::input::LONG_PRESS_MS) as u16
        })
    }

    /// The initial the jump by letter landed on, while OK is still held.
    pub fn letter(&self) -> Option<Initial> {
        self.letter.filter(|_| self.gestures.chord())
    }

    pub fn raw(&mut self, raw: Raw, now: u32, state: &AppState) -> Option<Command> {
        if raw == Raw::Up(Button::Ok) {
            self.letter = None;
        }
        self.motion = state.settings.motion;
        self.grid = state.library.grid.is_some();
        self.shelf = state.shelved();
        self.record = state.library.record.is_some();
        self.follow_rows(state, now);
        let input = self.gestures.raw(raw, now)?;
        self.input(input, now, state)
    }

    /// Call every frame: long presses, focus mode's idle hide, the scroll
    /// clock's restart on a new track.
    pub fn tick(&mut self, now: u32, state: &AppState) -> Option<Command> {
        let len = state.library.len;
        if self.screen() == Screen::Browse && len > 0 && usize::from(self.level().cursor) >= len {
            // The card changed since the list was left.
            self.set_cursor(u16::MAX, len, now);
        }
        self.motion = state.settings.motion;
        self.follow_lyrics(now, state);
        self.follow_player(now, state);
        let track = state.playing.map(|p| p.track);
        if track != self.track {
            if self.screen() == Screen::Queue && self.track.is_some() {
                // The rows moved up, or down after a skip back: the cursor
                // stays on its song.
                let back = self.skip.0 < 0 && now.wrapping_sub(self.skip.1) < SKIP_MS;
                let row = self.level().cursor;
                let row = if back { row + 1 } else { row.saturating_sub(1) };
                self.set_cursor(row, state.queue.len, now);
            }
            self.track = track;
            if self.screen() == Screen::NowPlaying {
                self.scroll_since = now;
            }
        }
        if self.screen() == Screen::NowPlaying
            && state.settings.focus
            && !self.hidden
            && !self.locked
            && now.wrapping_sub(self.last_input) >= FOCUS_HIDE_MS
        {
            self.hidden = true;
            self.scroll_since = now;
        }
        if let Some(cmd) = self.audition(now) {
            return Some(cmd);
        }
        self.grid = state.library.grid.is_some();
        self.shelf = state.shelved();
        self.record = state.library.record.is_some();
        self.follow_rows(state, now);
        let input = self.gestures.tick(now)?;
        self.input(input, now, state)
    }

    /// The preset under the cursor, once the wheel has rested on it.
    fn audition(&mut self, now: u32) -> Option<Command> {
        let at = self.eq.rest?;
        if self.screen() != Screen::Eq {
            self.eq.rest = None;
            return None;
        }
        if now.wrapping_sub(at) < AUDITION_REST_MS {
            return None;
        }
        self.eq.rest = None;
        let row = self.level().cursor;
        if row == self.eq.heard {
            return None;
        }
        self.eq.heard = row;
        Some(Command::AuditionEq(usize::from(row)))
    }

    /// Notes a new lyric line, so the lines scroll to it; a new track's
    /// lyrics start where they are, with no scroll.
    fn follow_lyrics(&mut self, now: u32, state: &AppState) {
        let Some((track, lyrics)) = state.playing.and_then(|p| Some((p.track, p.lyrics?))) else {
            self.lyric.track = None;
            return;
        };
        let line = lyrics.current.map_or(-1, |c| c as i32);
        let l = &mut self.lyric;
        if l.track != Some(track) {
            *l = LyricClock {
                track: Some(track),
                line,
                from: line,
                since: now,
            };
        } else if l.line != line {
            (l.from, l.line, l.since) = (l.line, line, now);
        }
    }

    /// Starts the melt to a new cover's colours, once it is here, and the
    /// wave's rise or fall.
    fn follow_player(&mut self, now: u32, state: &AppState) {
        let plays = state.playing.is_some_and(|p| p.playing);
        if plays != self.plays.0 {
            self.plays = (plays, now);
        }
        if self.look.is_some() && state.playing.is_some_and(|p| p.cover_pending) {
            return;
        }
        // The first cover is there with its page; each after it comes in
        // from the side of the skip, or from the right by itself.
        let track = state.playing.map(|p| p.track);
        if track != self.art.0 {
            let (side, at) = self.skip;
            let side = if now.wrapping_sub(at) < SKIP_MS {
                side
            } else {
                1
            };
            let still = self.art.0.is_none() || track.is_none();
            let since = if still { self.art.2 } else { now };
            self.art = (track, side, since);
        }
        let to = player_palette(state);
        match self.look {
            Some((_, at, _)) if at == to => {}
            Some(_) => self.look = Some((self.look(now, state), to, now)),
            None => self.look = Some((to, to, now)),
        }
    }

    pub fn input(&mut self, input: Input, now: u32, state: &AppState) -> Option<Command> {
        match input {
            // Closed, a hold only opens it, as a pocket may press it.
            Input::Long(Button::Power) if !self.locked => {
                self.show(Toast::Bluetooth(!state.bluetooth), now);
                return Some(Command::ToggleBluetooth);
            }
            Input::Press(Button::Power) | Input::Long(Button::Power) => {
                self.locked = !self.locked;
                let side = if self.locked { Side::Top } else { Side::Bottom };
                self.slide = Some((side, now));
                self.last_input = now;
                return None;
            }
            _ if self.locked && audible(input, On::Closed).is_none() => return None,
            _ => {}
        }
        self.last_input = now;
        self.low_battery(now, state);
        let adds = match input {
            Input::WithOk(Button::Power) => {
                self.adding || matches!(self.screen(), Screen::Browse | Screen::Playlists)
            }
            Input::Press(Button::VolUp | Button::VolDown)
            | Input::WithOk(Button::VolUp | Button::VolDown) => {
                self.adding
                    || matches!(input, Input::WithOk(_)) && self.screen() == Screen::Playlists
            }
            _ => false,
        };
        if adds && !self.locked {
            return (self.lists)(self, input, now, state);
        }
        let volume = matches!(input, Input::Press(Button::VolUp | Button::VolDown))
            || matches!(input, Input::Wheel(_)) && self.screen() == Screen::NowPlaying;
        let side = match input {
            Input::Long(Button::VolUp) | Input::Press(Button::Next) => 1,
            Input::Long(Button::VolDown) | Input::Press(Button::Prev) => -1,
            _ => 0,
        };
        if side != 0 {
            self.skip = (side, now);
            if !matches!(self.screen(), Screen::NowPlaying | Screen::Home) {
                self.show(Toast::Skip, now);
            }
        }
        if volume {
            self.show(Toast::Volume, now);
        }
        if self.hidden && !volume && side == 0 {
            // The controls focus mode hid come back with what the key does;
            // the volume and a skip work without them.
            self.hidden = false;
            self.scroll_since = now;
        }
        match input {
            Input::Long(Button::Back) => {
                self.depth = 1;
                self.turn_page(Side::Left, now);
                self.scroll_since = now;
                return None;
            }
            Input::Press(Button::Play) => return Some(Command::TogglePause),
            Input::Press(Button::Next) => return Some(Command::Next),
            Input::Press(Button::Prev) => return Some(Command::Prev),
            Input::Long(Button::Next) => return Some(Command::Seek(10)),
            Input::Long(Button::Prev) => return Some(Command::Seek(-10)),
            Input::Press(Button::Ok) if self.locked => return Some(Command::TogglePause),
            // The Neo's hold-to-skip, as NeoPod has it.
            Input::Long(Button::VolUp) => return Some(Command::Next),
            Input::Long(Button::VolDown) => return Some(Command::Prev),
            Input::Press(Button::VolUp) => return Some(Command::Volume(1)),
            Input::Press(Button::VolDown) => return Some(Command::Volume(-1)),
            // OK held and Power in the editor: hear the EQ off, to compare.
            Input::WithOk(Button::Power) if self.screen() == Screen::EqEdit => {
                self.eq.compare = !self.eq.compare;
                return Some(Command::CompareEq(self.eq.compare));
            }
            // OK held and Power on Now Playing: the lyrics or the cover.
            Input::WithOk(Button::Power) => {
                if self.screen() != Screen::NowPlaying {
                    return None;
                }
                let on = !state.settings.lyrics;
                self.show(Toast::Lyrics(on), now);
                return Some(Command::SetLyrics(on));
            }
            Input::HoldWithOk => return self.favourite(state),
            Input::WithOk(button) if self.screen() == Screen::NowPlaying => {
                return Some(Command::Seek(self.seek(button == Button::VolUp, now)));
            }
            Input::WithOk(button) => return self.enqueue(button == Button::VolUp, state, now),
            // OK held on Now Playing: right for what plays next, left for
            // the album the track is on.
            Input::Letter(steps) if self.screen() == Screen::NowPlaying => {
                let album = state.playing.and_then(|p| p.album);
                if steps < 0 && album.is_some_and(|a| !a.is_empty()) {
                    // The list it was chosen from gives its place to the
                    // album: under the player is Home.
                    self.depth = 1;
                    self.push(Screen::NowPlaying, now);
                    self.push(Screen::Browse, now);
                    self.mixed = false;
                    return Some(Command::OpenPlaying);
                }
                self.push(Screen::Queue, now);
                return None;
            }
            Input::Letter(_) => return (self.lists)(self, input, now, state),
            Input::Far => return self.far(now, state),
            Input::Long(Button::Ok) => self.from_player = self.screen() == Screen::NowPlaying,
            _ => {}
        }
        match self.screen() {
            Screen::NowPlaying => match input {
                Input::Wheel(steps) => Some(Command::Volume(steps)),
                Input::Press(Button::Ok) => Some(Command::TogglePause),
                Input::Press(Button::Back) | Input::Long(Button::Ok) => {
                    self.pop(now);
                    if self.screen() == Screen::Home {
                        self.grow(state, now);
                    }
                    None
                }
                _ => None,
            },
            Screen::EqEdit if self.eq.mode != EqMode::Rows || self.eq.grabbed => {
                self.eq_input(input, state)
            }
            Screen::TrackInfo => {
                if matches!(
                    input,
                    Input::Press(Button::Ok | Button::Back) | Input::Long(Button::Ok)
                ) {
                    self.pop(now);
                }
                None
            }
            _ => (self.lists)(self, input, now, state),
        }
    }

    /// OK still held after it went back: on to the player, or home when it
    /// was the player that it left.
    fn far(&mut self, now: u32, state: &AppState) -> Option<Command> {
        let screen = self.screen();
        if matches!(
            screen,
            Screen::NowPlaying | Screen::TrackInfo | Screen::EqEdit
        ) || self.clock.is_some()
        {
            return None;
        }
        self.keep_place(state);
        if state.playing.is_some() && !self.from_player {
            self.open_player(now);
        } else if screen != Screen::Home {
            self.depth = 1;
            self.turn_page(Side::Left, now);
        }
        match screen {
            Screen::Eq => Some(Command::RestoreEq),
            Screen::BtScan => Some(Command::BtScan(false)),
            _ => None,
        }
    }

    /// Now Playing: the one the screen was opened from, else a new one.
    fn open_player(&mut self, now: u32) {
        let below = &self.stack[..self.depth];
        match below.iter().position(|l| l.screen == Screen::NowPlaying) {
            Some(i) => {
                self.depth = i + 2;
                self.pop(now);
            }
            None => self.push(Screen::NowPlaying, now),
        }
    }

    /// The screen under this one, which going back shows.
    pub(crate) fn below(&self) -> Option<Screen> {
        self.depth.checked_sub(2).map(|i| self.stack[i].screen)
    }

    /// Notes where a list Music opened stands, so it opens there again.
    fn keep_place(&mut self, state: &AppState) {
        if self.screen() == Screen::Browse && self.below() == Some(Screen::Music) {
            self.places[usize::from(self.way)] = match state.library.depth {
                0 => self.level().cursor,
                _ => self.folder_cursors[0],
            };
        }
    }

    /// The editor's wheel and OK while a mode or a grab holds them.
    fn eq_input(&mut self, input: Input, state: &AppState) -> Option<Command> {
        let fast = self.gestures.wheel_speed() == Speed::Fast;
        let e = &mut self.eq;
        match input {
            Input::Wheel(steps) if e.grabbed => {
                let step = if fast { EQ_FAST_STEP } else { EQ_STEP };
                let delta = i16::from(steps) * step;
                Some(Command::EditEq(match e.mode {
                    EqMode::Tone => EqEdit::Tone(e.tone, delta),
                    EqMode::Bands => EqEdit::Band(e.band, delta),
                    EqMode::Rows => {
                        // The preamp: fixed in half dBs up to 0, then Auto.
                        let from = if state.eq.preamp_auto {
                            if steps > 0 {
                                return None;
                            }
                            // A step below the automatic value, on the half dB.
                            state.eq.preamp / EQ_STEP * EQ_STEP
                        } else {
                            state.eq.preamp
                        };
                        let to = from + i16::from(steps) * EQ_STEP;
                        EqEdit::Preamp((to <= 0).then_some(to.max(-240)))
                    }
                }))
            }
            Input::Wheel(steps) => {
                let (at, len) = match e.mode {
                    EqMode::Tone => (&mut e.tone, 5),
                    _ => (&mut e.band, 31),
                };
                *at = (i16::from(*at) + i16::from(steps)).clamp(0, len - 1) as u8;
                None
            }
            Input::Press(Button::Ok) => {
                e.grabbed = !e.grabbed;
                None
            }
            Input::Press(Button::Back) | Input::Long(Button::Ok) => {
                if e.grabbed && e.mode != EqMode::Rows {
                    e.grabbed = false;
                } else {
                    (e.grabbed, e.mode) = (false, EqMode::Rows);
                }
                None
            }
            _ => None,
        }
    }

    /// The wheel sets the field, OK goes to the next and sets the clock
    /// after the last, Back leaves the clock as it was.
    fn clock_input(&mut self, input: Input) -> Option<Command> {
        let e = self.clock.as_mut()?;
        match input {
            Input::Wheel(steps) => e.turn(steps),
            Input::Press(Button::Ok) if e.field < e.last => e.field += 1,
            Input::Press(Button::Ok) => {
                let set = e.set;
                self.clock = None;
                return Some(Command::SetClock(set));
            }
            Input::Press(Button::Back) | Input::Long(Button::Ok) => self.clock = None,
            _ => {}
        }
        None
    }

    fn list_input(&mut self, input: Input, now: u32, state: &AppState) -> Option<Command> {
        let screen = self.screen();
        match input {
            Input::Wheel(steps) => {
                let len = list_len(screen, state);
                let speed = self.gestures.wheel_speed();
                let rows = list_steps(steps, speed, len, usize::from(self.shown_rows()));
                let rows = if self.shelved() && speed == Speed::Fast {
                    rows * SHELF_FAST
                } else {
                    rows
                };
                self.move_cursor(rows, len, now);
                if screen == Screen::Eq {
                    self.eq.rest = Some(now);
                }
                self.eq.armed = false;
                None
            }
            Input::Press(Button::Back) if screen == Screen::BtScan => {
                self.pop(now);
                Some(Command::BtScan(false))
            }
            Input::Press(Button::Back) if screen == Screen::Eq => {
                self.pop(now);
                Some(Command::RestoreEq)
            }
            Input::Press(Button::Back) if screen == Screen::EqEdit => {
                // The list, on what plays: an edit may have made it a
                // new row.
                self.pop(now);
                let row = state.eq.committed;
                self.set_cursor(row as u16, list_len(Screen::Eq, state), now);
                (self.eq.heard, self.eq.rest) = (row as u16, None);
                let compare = core::mem::take(&mut self.eq.compare);
                compare.then_some(Command::CompareEq(false))
            }
            Input::Press(Button::Back) => {
                if screen == Screen::Browse && state.library.depth > 0 {
                    let depth = usize::from(state.library.depth);
                    let cursor = self.folder_cursors[(depth - 1).min(DEPTH - 1)];
                    self.set_cursor(
                        cursor,
                        list_len(screen, state).max(usize::from(cursor) + 1),
                        now,
                    );
                    let shut = self.record && state.shelved();
                    self.turn_page(if shut { Side::Shut } else { Side::Left }, now);
                    return Some(Command::ParentFolder);
                }
                self.keep_place(state);
                self.pop(now);
                None
            }
            Input::Press(Button::Ok) => self.activate(state, now),
            // On Home's Now Playing row, holding OK opens the track's info.
            Input::Long(Button::Ok)
                if screen == Screen::Home
                    && HOME[usize::from(self.level().cursor)] == HomeItem::NowPlaying =>
            {
                if state.playing.is_some() {
                    self.push(Screen::TrackInfo, now);
                }
                None
            }
            // The Neo has no Back key: holding OK goes back.
            Input::Long(Button::Ok) => self.list_input(Input::Press(Button::Back), now, state),
            _ => None,
        }
    }

    /// The EQ's preset list, on the row that plays.
    fn open_eq(&mut self, state: &AppState, now: u32) {
        self.push(Screen::Eq, now);
        let row = state.eq.committed;
        self.set_cursor(row as u16, list_len(Screen::Eq, state), now);
        self.eq.heard = row as u16;
        self.eq.rest = None;
    }

    fn activate(&mut self, state: &AppState, now: u32) -> Option<Command> {
        let cursor = usize::from(self.level().cursor);
        let s = &state.settings;
        match self.screen() {
            Screen::Home => match HOME[cursor] {
                HomeItem::NowPlaying => {
                    if state.playing.is_some() {
                        self.push(Screen::NowPlaying, now);
                        self.grow(state, now);
                    }
                    None
                }
                HomeItem::Music => {
                    self.push(Screen::Music, now);
                    self.set_cursor(self.way, MUSIC_ROWS, now);
                    None
                }
                HomeItem::Playlists => {
                    self.push(Screen::Playlists, now);
                    None
                }
                HomeItem::Queue => {
                    self.push(Screen::Queue, now);
                    None
                }
                HomeItem::Equalizer => {
                    self.open_eq(state, now);
                    None
                }
                HomeItem::Settings => {
                    self.push(Screen::Settings, now);
                    None
                }
            },
            Screen::Music if cursor == MUSIC_ROWS - 1 => {
                self.open_player(now);
                Some(Command::ShuffleAll)
            }
            Screen::Music => {
                self.way = cursor as u16;
                self.push(Screen::Browse, now);
                // Its rows, before the state has the list.
                self.mixed = Tag::ALL.get(cursor) == Some(&Tag::Song);
                let place = self.places[cursor];
                self.set_cursor(place, usize::from(place) + 1, now);
                Some(match Tag::ALL.get(cursor) {
                    Some(&tag) => Command::OpenTags(tag),
                    None => Command::BrowseRoot,
                })
            }
            Screen::Browse => {
                let entry = state.library.entry(cursor)?;
                if entry.kind == EntryKind::Track {
                    self.open_player(now);
                } else {
                    let depth = usize::from(state.library.depth).min(DEPTH - 1);
                    self.folder_cursors[depth] = cursor as u16;
                    let shelved = self.shelved();
                    self.set_cursor(0, 1, now);
                    self.turn_page(if shelved { Side::Open } else { Side::Right }, now);
                }
                Some(Command::OpenEntry(cursor))
            }
            Screen::Playlists => {
                let row = playlist_row(state, cursor);
                if let PlaylistRow::New(list) = row {
                    self.fill(list, now);
                    return None;
                }
                self.push(Screen::Browse, now);
                Some(match row {
                    PlaylistRow::Card(i) => Command::OpenPlaylist(i),
                    PlaylistRow::Auto(list) => Command::OpenAuto(list),
                    PlaylistRow::New(_) => return None,
                })
            }
            Screen::Settings => match SETTINGS[cursor] {
                SettingsItem::Eq => {
                    self.open_eq(state, now);
                    None
                }
                SettingsItem::DacFilter => {
                    self.push(Screen::DacFilter, now);
                    let i = DacFilter::ALL
                        .iter()
                        .position(|&f| f == s.dac_filter)
                        .unwrap_or(0);
                    self.set_cursor(i as u16, DacFilter::ALL.len(), now);
                    None
                }
                SettingsItem::Power => {
                    self.push(Screen::Power, now);
                    let i = PowerProfile::matching(s.power)
                        .and_then(|p| PowerProfile::ALL.iter().position(|&q| q == p))
                        .unwrap_or(0);
                    self.set_cursor(i as u16, PowerProfile::ALL.len(), now);
                    None
                }
                SettingsItem::Sleep => Some(Command::SetSleep(next_sleep(state.sleep_min))),
                SettingsItem::Visualizer => Some(Command::SetVisualizer(!s.visualizer)),
                SettingsItem::Motion => Some(Command::SetMotion(!s.motion)),
                SettingsItem::Bluetooth => {
                    self.push(Screen::Bluetooth, now);
                    None
                }
                SettingsItem::Clock => {
                    self.push(Screen::Clock, now);
                    None
                }
                SettingsItem::Menu => Some(Command::SetMenu(s.menu.next())),
                SettingsItem::Player => Some(Command::SetPlayer(s.player.next())),
                SettingsItem::Focus => Some(Command::SetFocus(!s.focus)),
                SettingsItem::PlayMode => Some(Command::SetPlayMode(next_mode(s.play_mode))),
                SettingsItem::Gain => Some(Command::SetGain(!s.gain_high)),
                SettingsItem::Balance => {
                    self.push(Screen::Balance, now);
                    self.set_cursor((s.balance + 12) as u16, BALANCE_STEPS, now);
                    None
                }
                SettingsItem::Crossfeed => Some(Command::SetCrossfeed(s.crossfeed.next())),
                SettingsItem::SelfCheck => {
                    self.push(Screen::SelfCheck, now);
                    Some(Command::SelfCheck)
                }
                SettingsItem::Shortcuts => {
                    self.push(Screen::Shortcuts, now);
                    None
                }
            },
            Screen::SelfCheck => Some(Command::SelfCheck),
            Screen::Eq if cursor == state.eq.edit_row() => {
                self.push(Screen::EqEdit, now);
                self.eq = EqUi {
                    band: self.eq.band,
                    tone: self.eq.tone,
                    ..EqUi::default()
                };
                Some(Command::RestoreEq)
            }
            Screen::Eq => {
                self.pop(now);
                Some(Command::SetEq(cursor))
            }
            Screen::EqEdit => match EQ_ROWS[cursor.min(EQ_ROWS.len() - 1)] {
                EqRow::Tone => {
                    self.eq.mode = EqMode::Tone;
                    None
                }
                EqRow::Bands => {
                    self.eq.mode = EqMode::Bands;
                    None
                }
                EqRow::Preamp => {
                    self.eq.grabbed = true;
                    None
                }
                EqRow::Flat => Some(Command::EditEq(EqEdit::Flat)),
                EqRow::Delete if !self.eq.armed => {
                    self.eq.armed = true;
                    None
                }
                EqRow::Delete => {
                    self.eq.armed = false;
                    self.pop(now);
                    self.set_cursor(0, list_len(Screen::Eq, state), now);
                    self.eq.heard = 0;
                    Some(Command::EditEq(EqEdit::Delete))
                }
            },
            Screen::Bluetooth => {
                let on = state.bluetooth;
                let saved = state.bt.device.is_some();
                match BT_ROWS[cursor] {
                    BtRow::Power => {
                        self.show(Toast::Bluetooth(!on), now);
                        Some(Command::ToggleBluetooth)
                    }
                    BtRow::Device => (on && saved).then_some(Command::BtReconnect),
                    BtRow::Pair if on => {
                        self.push(Screen::BtScan, now);
                        Some(Command::BtScan(true))
                    }
                    BtRow::Pair => None,
                    BtRow::Forget => saved.then_some(Command::BtForget),
                    BtRow::AutoOff => Some(Command::SetBtAutoOff(next_auto_off(s.bt_auto_off))),
                }
            }
            Screen::BtScan if cursor < state.bt.found.len() => {
                self.pop(now);
                Some(Command::BtPair(cursor))
            }
            Screen::BtScan => (!state.bt.scanning).then_some(Command::BtScan(true)),
            Screen::Clock => {
                let (first, last) = match CLOCK_ROWS[cursor] {
                    ClockRow::Date => (0, 2),
                    ClockRow::Time => (3, 4),
                    ClockRow::Format => return Some(Command::SetClock24(!s.clock_24h)),
                };
                let mut set = CLOCK_DEFAULT;
                if let (Some((year, month, day)), Some((hour, minute))) = (state.date, state.clock)
                {
                    set = ClockSet {
                        year,
                        month,
                        day,
                        hour,
                        minute,
                    };
                }
                self.clock = Some(ClockEdit {
                    set,
                    field: first,
                    last,
                });
                None
            }
            Screen::DacFilter => Some(Command::SetDacFilter(DacFilter::ALL[cursor])),
            Screen::Power => Some(Command::SetPower(PowerProfile::ALL[cursor])),
            Screen::Balance => Some(Command::SetBalance(cursor as i8 - 12)),
            Screen::Queue => {
                if cursor >= state.queue.len {
                    return None;
                }
                self.open_player(now);
                Some(Command::PlayAhead(cursor))
            }
            Screen::NowPlaying | Screen::TrackInfo | Screen::Shortcuts => None,
        }
    }

    /// A step through the track, forward or back: longer once several come
    /// in a row.
    fn seek(&mut self, forward: bool, now: u32) -> i16 {
        let (run, at) = self.seeks;
        let run = if now.wrapping_sub(at) < SEEK_RUN_MS {
            run.saturating_add(1)
        } else {
            0
        };
        self.seeks = (run, now);
        let s = match run {
            0..3 => SEEK_S,
            3..8 => SEEK_FAST_S,
            _ => SEEK_FAR_S,
        };
        if forward { s } else { -s }
    }

    /// "Play next" (`next`) or "Add to queue": the track row at the
    /// cursor. In the list of what is up next, `next` off takes a queued
    /// track out.
    fn enqueue(&mut self, next: bool, state: &AppState, now: u32) -> Option<Command> {
        let entry = match self.screen() {
            Screen::Queue => {
                let cursor = usize::from(self.level().cursor);
                if next || cursor >= state.queued.min(state.queue.len) {
                    return None;
                }
                self.set_cursor(cursor as u16, state.queue.len - 1, now);
                self.show(Toast::Queue(Queued::Removed), now);
                return Some(Command::Unqueue(cursor));
            }
            Screen::Browse => {
                let cursor = usize::from(self.level().cursor);
                let kind = state.library.entry(cursor)?.kind;
                matches!(kind, EntryKind::Track | EntryKind::Album).then_some(cursor)?
            }
            _ => return None,
        };
        let shown = match (state.queued >= QUEUE, next) {
            (true, _) => Queued::Full,
            (false, true) => Queued::Next,
            (false, false) => Queued::Added,
        };
        self.show(Toast::Queue(shown), now);
        (shown != Queued::Full).then_some(Command::Enqueue { entry, next })
    }

    /// OK and Power held: the track at the cursor, or the one playing.
    fn favourite(&self, state: &AppState) -> Option<Command> {
        match self.screen() {
            Screen::NowPlaying => state.playing.map(|_| Command::Favourite(None)),
            Screen::Browse => {
                let cursor = usize::from(self.level().cursor);
                let e = state.library.entry(cursor)?;
                (e.kind == EntryKind::Track).then_some(Command::Favourite(Some(cursor)))
            }
            _ => None,
        }
    }

    /// The jump by letter, `steps` initials on from the cursor: the row it
    /// lands on goes to the top of the list.
    fn jump(&mut self, steps: i8, state: &AppState, now: u32) -> Option<Command> {
        let screen = self.screen();
        let len = list_len(screen, state);
        let cursor = usize::from(self.level().cursor);
        let (row, initial) = match screen {
            _ if len == 0 => return None,
            Screen::Browse => {
                let library = &state.library;
                let split = library.split?;
                crate::jump::sorted(len, split, cursor, steps, &mut |i| library.initial(i))
            }
            Screen::Playlists => crate::jump::any(len, cursor, steps, &mut |i| {
                Initial::of_utf8(playlist_name(state, i))
            }),
            _ => return None,
        };
        self.letter = Some(initial);
        let rows = self.shown_rows();
        self.set_cursor(row as u16, len, now);
        let grid = self.gridded();
        let level = &mut self.stack[self.depth - 1];
        level.top = level
            .cursor
            .min(len.saturating_sub(usize::from(rows)) as u16);
        if grid {
            // Whole rows, the last one's cells however few.
            level.top = level.cursor.min((len - 1) as u16) / GRID * GRID;
            level.top = level
                .top
                .min((len.div_ceil(3) * 3).saturating_sub(rows.into()) as u16);
        }
        None
    }

    #[inline(never)]
    fn push(&mut self, screen: Screen, now: u32) {
        if self.depth < DEPTH {
            self.depth += 1;
        }
        self.stack[self.depth - 1] = Level::new(screen);
        self.turn_page(Side::Right, now);
        self.clock = None;
        self.scroll_since = now;
        self.last_input = now;
        self.hidden = false;
    }

    #[inline(never)]
    fn pop(&mut self, now: u32) {
        if self.depth > 1 {
            self.depth -= 1;
            self.turn_page(Side::Left, now);
        }
        self.clock = None;
        self.scroll_since = now;
        self.hidden = false;
    }

    /// Between Home and Now Playing the cover moves instead of the page,
    /// when both show it.
    fn grow(&mut self, state: &AppState, now: u32) {
        let shown = |p: crate::state::NowPlaying| {
            p.cover.is_some() && !(state.settings.lyrics && p.lyrics.is_some_and(|l| l.len > 0))
        };
        if state.playing.is_some_and(shown) {
            self.slide = Some((Side::Grow, now));
        }
    }

    fn turn_page(&mut self, side: Side, now: u32) {
        // The adding is for the lists of the card and what leads to them.
        self.adding &= matches!(self.screen(), Screen::Browse | Screen::Music);
        self.slide = Some((side, now));
        self.glide = Glide::default();
    }

    fn move_cursor(&mut self, steps: i32, len: usize, now: u32) {
        if len == 0 {
            return;
        }
        let (pill, rows) = self.glide(now, 64);
        let old = *self.level();
        let cursor = (i32::from(self.level().cursor) + steps).clamp(0, len as i32 - 1) as u16;
        self.set_cursor(cursor, len, now);
        // Both start where they are on the panel. A long way is cut to
        // the last row or two of it, so nothing scrolls past unread.
        let new = *self.level();
        if self.shelved() {
            let behind = self.shelf_behind(now) / 4;
            let by = (i32::from(new.cursor) - i32::from(old.cursor)) * 64;
            self.glide = Glide {
                pill: 0,
                rows: (behind + by).clamp(-64 * SHELF_RUN, 64 * SHELF_RUN) as i16,
                since: now,
            };
            return;
        }
        if self.gridded() {
            // A cell is not a row down: the covers glide a row at a time,
            // the selection steps.
            let rows =
                i32::from(rows) + (i32::from(new.top / GRID) - i32::from(old.top / GRID)) * 64;
            self.glide = Glide {
                pill: 0,
                rows: rows.clamp(-64, 64) as i16,
                since: now,
            };
            return;
        }
        let by = |a: u16, b: u16| (i32::from(a) - i32::from(b)) * 64;
        let moved = i32::from(rows) + by(new.top, old.top);
        let shown = moved.clamp(-64, 64);
        let was = i32::from(pill) + i32::from(rows) + by(old.cursor, old.top);
        let pill = was - by(new.cursor, new.top) - shown;
        self.glide = Glide {
            pill: pill.clamp(-128, 128) as i16,
            rows: shown as i16,
            since: now,
        };
    }

    /// The list browsed stands as a shelf.
    fn shelved(&self) -> bool {
        cfg!(feature = "shelf") && self.shelf && self.grid && self.screen() == Screen::Browse
    }

    /// The list browsed shows as a grid of covers.
    fn gridded(&self) -> bool {
        cfg!(feature = "grid") && self.grid && !self.shelf && self.screen() == Screen::Browse
    }

    /// Taller rows are fewer: the selected one stays on screen.
    fn follow_rows(&mut self, state: &AppState, now: u32) {
        if self.mixed != state.library.mixed {
            self.mixed = state.library.mixed;
            self.set_cursor(self.level().cursor, usize::from(u16::MAX), now);
        }
    }

    /// The height of the list's rows under the large header.
    pub(crate) fn row(&self) -> i16 {
        match self.screen() {
            Screen::Queue | Screen::Playlists => TALL,
            Screen::Browse if self.mixed => TALL,
            _ => ROW,
        }
    }

    /// Rows of the list, or cells of the grid, on screen.
    pub(crate) fn shown_rows(&self) -> u16 {
        if self.shelved() {
            1
        } else if self.record && self.screen() == Screen::Browse {
            if self.adding {
                2
            } else {
                crate::shelf::TRACK_ROWS
            }
        } else if self.gridded() {
            GRID * if self.adding { GRID - 1 } else { GRID }
        } else {
            match self.screen() {
                Screen::Eq | Screen::EqEdit => 4,
                _ if self.adding => ((ADD_Y - HEADER) / self.row()) as u16,
                _ => ((HEIGHT - HEADER) / self.row()) as u16,
            }
        }
    }

    #[inline(never)]
    fn set_cursor(&mut self, cursor: u16, len: usize, now: u32) {
        let rows = self.shown_rows();
        let grid = self.gridded();
        let level = &mut self.stack[self.depth - 1];
        let cursor = cursor.min(len.saturating_sub(1) as u16);
        if cursor != level.cursor {
            self.scroll_since = now;
        }
        level.cursor = cursor;
        if cursor < level.top {
            level.top = cursor;
        } else if cursor >= level.top + rows {
            level.top = cursor + 1 - rows;
        }
        if grid {
            level.top = first_cell(level.top, cursor);
            if self.adding {
                // Its row is one of the two over the panel.
                level.top = level.top.max((cursor / GRID).saturating_sub(1) * GRID);
            }
        }
    }
}

/// Covers in a row of the album grid, and rows on screen.
pub const GRID: u16 = 3;

/// The first cell on screen for a grid whose list would start at `top` with
/// the cursor on cell `cursor`: the start of a row, the cursor's row on
/// screen.
pub fn first_cell(top: u16, cursor: u16) -> u16 {
    let row = cursor / GRID;
    let top = (top / GRID).clamp((row + 1).saturating_sub(GRID), row);
    top * GRID
}

/// A row of Playlists: the lists that fill themselves, those made on the
/// player with a track in them, a new one, then the card's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaylistRow {
    Auto(Auto),
    New(u8),
    Card(usize),
}

/// The made list a new one goes to: the first with no track, on a card that
/// can keep it.
pub(crate) fn new_list(state: &AppState) -> Option<u8> {
    let list = state.made.iter().position(|&n| n == 0)?;
    state.favourites.map(|_| list as u8)
}

pub fn playlist_row(state: &AppState, row: usize) -> PlaylistRow {
    let Some(row) = row.checked_sub(Auto::ALL.len()) else {
        return PlaylistRow::Auto(Auto::ALL[row]);
    };
    let mut own = (0u8..).zip(state.made).filter(|m| m.1 > 0);
    let n = own.clone().count();
    if let Some((list, _)) = own.nth(row) {
        return PlaylistRow::Auto(Auto::Made(list));
    }
    let row = row - n;
    let new = new_list(state);
    match (row, new) {
        (0, Some(list)) => PlaylistRow::New(list),
        _ => PlaylistRow::Card(row - usize::from(new.is_some())),
    }
}

/// Where the panel of the adding starts.
pub(crate) const ADD_Y: i16 = 214;

/// How long it stays bright from an addition.
const FLASH_MS: u32 = 320;

/// The name of row `row` of Playlists.
pub(crate) fn playlist_name<'a>(state: &AppState<'a>, row: usize) -> &'a str {
    match playlist_row(state, row) {
        PlaylistRow::Auto(list) => list.name(),
        PlaylistRow::New(_) => "New playlist",
        PlaylistRow::Card(i) => state.playlists.get(i).map_or("", |p| p.name),
    }
}

pub fn list_len(screen: Screen, state: &AppState) -> usize {
    match screen {
        Screen::Home => HOME.len(),
        Screen::Music => MUSIC_ROWS,
        Screen::Browse => state.library.len,
        Screen::Playlists => {
            let made = state.made.iter().filter(|&&n| n > 0).count();
            Auto::ALL.len() + made + usize::from(new_list(state).is_some()) + state.playlists.len()
        }
        Screen::Settings => SETTINGS.len(),
        Screen::Eq => state.eq.edit_row() + 1,
        Screen::EqEdit => Ui::eq_rows(state),
        Screen::DacFilter => DacFilter::ALL.len(),
        Screen::Power => PowerProfile::ALL.len(),
        Screen::Balance => BALANCE_STEPS,
        Screen::Queue => state.queue.len,
        Screen::Bluetooth => BT_ROWS.len(),
        Screen::BtScan => state.bt.found.len(),
        Screen::Clock => CLOCK_ROWS.len(),
        // The code, then a line a check.
        Screen::Shortcuts => crate::screens::SHORTCUTS.len(),
        Screen::SelfCheck => 1 + CHECKS.len() + usize::from(state.check.usb_audio.is_some()),
        Screen::NowPlaying | Screen::TrackInfo => 0,
    }
}
