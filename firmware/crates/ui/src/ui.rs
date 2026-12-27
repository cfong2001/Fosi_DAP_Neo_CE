//! The interface's own state: the screen stack, list cursors, the mode,
//! focus mode, the lock and the title scroll clock. Inputs go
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
/// A mode left alone this long goes back to Play.
pub const MODE_MS: u32 = 25_000;
/// The rest after which a new listener is told what Power does.
pub const TEACH_MS: u32 = 1_500;
/// What `taught` in the settings has reached: Power tapped into a mode, and
/// a song's words shown by Find.
const POWER_LEARNT: u8 = 1;
const FOUND_WORDS: u8 = 2;
/// Albums a detent moves the shelf in Find, where they have no letters.
const SHELF_PAGE: u16 = 5;
/// How long the question before a list is deleted stands.
const SURE_MS: u32 = 3_000;
pub const VOLUME_MS: u32 = 800;
/// A new track's cover takes this long to come in from the side skipped to.
pub const COVER_MS: u32 = 180;
/// Home's cover takes this long to grow into Now Playing's, and back.
pub const GROW_MS: u32 = 200;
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
pub const EQ_ROWS: [EqRow; 6] = [
    EqRow::Tone,
    EqRow::Bands,
    EqRow::Preamp,
    EqRow::Flat,
    EqRow::Compare,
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
    /// The library as a city, which Music opens (`neo_city::town`). The
    /// device draws it and has its keys.
    #[cfg(feature = "city")]
    City,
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
    /// Another world for the city.
    #[cfg(feature = "city")]
    World,
    SelfCheck,
}

pub const SETTINGS: [SettingsItem; 17 + cfg!(feature = "city") as usize] = [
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
    #[cfg(feature = "city")]
    SettingsItem::World,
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
    /// Hear the EQ off, and on again.
    Compare,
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
    /// The EQ is off for now, to compare (the editor's Compare row).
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
    /// The queue had no room, or not for all of an album.
    QueueFull,
    /// The volume moved.
    Volume,
    /// Another track plays, by a key pressed away from the player.
    Skip,
    /// The battery is low: said once at each of [`LOW`], by the first input
    /// after it.
    Battery,
    /// The list had no room for a track, or the card cannot keep one.
    ListFull,
    /// The card cannot keep the favourite.
    Unkept,
    /// The made list goes if OK comes again.
    Sure(u8),
    ListGone,
    /// OK on a track while the card's titles are still being sorted.
    Reading,
    /// Power was tapped where there is no mode.
    Hold,
}

/// What the wheel and OK do on a screen: the screen's shape shows it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Mode {
    #[default]
    Play,
    /// The wheel finds: a letter in a list, the time on Now Playing.
    Find,
    /// OK puts what is selected where the panel says.
    Add,
}

/// Where Add puts things: at the queue's head, at its tail, the
/// favourites, then made list `dest - LISTS`.
pub const PLAY_NEXT: u8 = 0;
pub const UP_NEXT: u8 = 1;
/// What OK in Add has just done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Did {
    Added,
    Taken,
}

/// How long the panel says it, but for what is queued to play, which it
/// says until the wheel, a volume key or another track.
pub const DID_MS: u32 = 1_500;
pub const FAVOURITES: u8 = 2;
pub const LISTS: u8 = 3;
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
/// The seconds a detent of Find seeks on Now Playing, and of a fast turn.
pub const SEEK_S: i16 = 10;
pub const SEEK_FAST_S: i16 = 30;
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

const DEPTH: usize = 8;

/// Where a key pressed in the city goes.
#[cfg(feature = "city")]
#[derive(Clone, Copy, Debug)]
pub enum Goes {
    /// Back to Home.
    Out,
    /// To Now playing.
    Player,
    /// Into a room of a landmark (`rooms`).
    Room(u8, u8),
}

#[derive(Clone, Debug)]
pub struct Ui {
    /// Where a key pressed in the city goes.
    #[cfg(feature = "city")]
    goes: Option<Goes>,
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
    /// There is no made list yet: Playlists keeps its last row's place for
    /// the line that says how to make one.
    bare: bool,
    mode: Mode,
    /// Where Add puts things, as last chosen.
    dest: u8,
    /// When the panel came up.
    added: u32,
    /// What OK in Add last did, and when; `None` once a key has moved on.
    did: Option<(Did, u32)>,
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
    /// `Settings::motion`, as of the last input or tick.
    motion: bool,
    /// The initial the jump by letter landed on, shown in Find.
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
/// the pickers), the jump by letter, and Power's and Add's on every screen.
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
            #[cfg(feature = "city")]
            goes: None,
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
            bare: false,
            mode: Mode::Play,
            dest: PLAY_NEXT,
            added: now,
            did: None,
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

    /// The input of a list, the clock being set, or what moves between
    /// modes and puts things in Add.
    pub fn lists_input(&mut self, input: Input, now: u32, state: &AppState) -> Option<Command> {
        #[cfg(feature = "city")]
        if let Some(to) = self.goes.take() {
            // No input: the way out of the city, which has Settings' code.
            return self.go(to, state, now);
        }
        match input {
            Input::Press(Button::Power) => return self.cycle(now, state),
            Input::Press(Button::VolUp) if self.mode == Mode::Add => self.choose(true, state),
            Input::Press(Button::VolDown) if self.mode == Mode::Add => self.choose(false, state),
            Input::Press(Button::Ok) if self.mode == Mode::Add => return self.put(now, state),
            Input::Wheel(steps) if self.mode == Mode::Find => return self.jump(steps, state, now),
            _ if self.clock.is_some() => return self.clock_input(input),
            _ => return self.list_input(input, now, state),
        }
        None
    }

    /// The one rule of which screen has which mode.
    pub fn has_mode(&self, mode: Mode, state: &AppState) -> bool {
        let cursor = usize::from(self.level().cursor);
        let library = &state.library;
        match (self.screen(), mode) {
            (_, Mode::Play) => true,
            (Screen::NowPlaying, _) => state.playing.is_some(),
            (Screen::Playlists, Mode::Find) => true,
            (Screen::Browse, Mode::Find) => library.len > 0,
            // In, it stays as the wheel passes what cannot be added. So it
            // is on a made list's last row, and on a folder among songs.
            (Screen::Browse, Mode::Add) => {
                library.len > 0
                    && (self.mode == mode
                        || state.opened.is_some()
                        || library.split.is_some_and(|s| s > 0 && s < library.len)
                        || library.entry(cursor).is_some_and(|e| addable(e.kind)))
            }
            (Screen::Queue, Mode::Find) => state.queue.len > 0,
            // A queued track can be taken out.
            (Screen::Queue, Mode::Add) => {
                let queued = state.queued.min(state.queue.len);
                cursor < queued || self.mode == mode && queued > 0
            }
            _ => false,
        }
    }

    /// Power tapped: on to the next mode that means something here. Now
    /// Playing has a fourth step, About: Track info over it, which the next
    /// tap closes.
    fn cycle(&mut self, now: u32, state: &AppState) -> Option<Command> {
        if self.screen() == Screen::TrackInfo {
            self.pop(now);
            return None;
        }
        let mut next = self.mode;
        loop {
            next = match next {
                Mode::Play => Mode::Find,
                Mode::Find => Mode::Add,
                Mode::Add => Mode::Play,
            };
            if next == Mode::Play || self.has_mode(next, state) {
                break;
            }
        }
        if next == self.mode {
            self.show(Toast::Hold, now);
            return None;
        }
        if next == Mode::Play && self.mode == Mode::Add && self.screen() == Screen::NowPlaying {
            self.leave(now, state);
            self.push(Screen::TrackInfo, now);
            return None;
        }
        self.enter(next, now, state);
        // Power has been found: the line that teaches it is done with.
        (state.settings.taught < POWER_LEARNT).then_some(Command::Taught(POWER_LEARNT))
    }

    /// The line that says what a tap of Power does here: after a rest, on a
    /// screen with modes, until Power has been tapped into one; and on a
    /// song with words, until Find has shown them.
    #[inline(never)]
    pub(crate) fn teaches(&self, now: u32, state: &AppState) -> Option<&'static str> {
        let words = self.has_words(state);
        let learnt = state.settings.taught >= POWER_LEARNT;
        let resting = self.mode == Mode::Play
            && state.settings.taught < POWER_LEARNT + u8::from(words)
            && !self.locked
            && !self.hidden
            && self.toast(now).is_none()
            && now.wrapping_sub(self.last_input) >= TEACH_MS
            // A list's line takes its last row's place, so it waits
            // while the selection is there.
            && (self.grid && self.screen() == Screen::Browse
                || self.level().cursor + 1 < self.level().top + self.shown_rows());
        let add = resting && self.has_mode(Mode::Add, state);
        if !add && !(resting && self.has_mode(Mode::Find, state)) {
            return None;
        }
        Some(match self.screen() {
            Screen::NowPlaying if words && learnt => "Power: words",
            Screen::NowPlaying if words => "Power: words, add, about",
            Screen::NowPlaying => "Power: find, add, about",
            Screen::Queue if add => "Power: find or take out",
            _ if add => "Power: find or add",
            _ => "Power: find",
        })
    }

    fn enter(&mut self, mode: Mode, now: u32, state: &AppState) {
        self.mode = mode;
        self.scroll_since = now;
        self.hidden = false;
        self.letter = None;
        if mode == Mode::Add {
            // From a playlist, that list; else the last one chosen.
            if self.screen() == Screen::Browse {
                if let Some(list) = state.opened {
                    self.dest = LISTS + list;
                } else if state.library.title == Auto::Favourites.name() {
                    self.dest = FAVOURITES;
                }
            }
            if !offers(self.dest, state) {
                self.dest = PLAY_NEXT;
            }
            self.added = now;
        }
        if mode == Mode::Find && self.screen() != Screen::NowPlaying {
            self.jump(0, state, now);
        }
        self.fit(state, now);
    }

    /// Back to Play.
    fn leave(&mut self, now: u32, state: &AppState) {
        self.mode = Mode::Play;
        self.scroll_since = now;
        self.fit(state, now);
    }

    /// The panel takes rows and gives them back: the selected row on
    /// screen in what is left of the list.
    fn fit(&mut self, state: &AppState, now: u32) {
        let len = list_len(self.screen(), state);
        // A grid scrolls whole rows, however few cells the last one has.
        let whole = if self.gridded() {
            len.next_multiple_of(usize::from(GRID))
        } else {
            len
        };
        let last = whole.saturating_sub(usize::from(self.shown_rows())) as u16;
        let level = &mut self.stack[self.depth - 1];
        level.top = level.top.min(last);
        let cursor = level.cursor;
        self.set_cursor(cursor, len, now);
    }

    /// The next destination, or the one before: play next, up next, the
    /// favourites, the made lists, then a new one.
    fn choose(&mut self, up: bool, state: &AppState) {
        if self.screen() == Screen::Queue {
            return;
        }
        self.dest = beside(self.dest, up, state).unwrap_or(self.dest);
    }

    /// OK in Add: the selection goes where the panel says, or comes out.
    fn put(&mut self, now: u32, state: &AppState) -> Option<Command> {
        // A second OK would queue a copy without a word, take back what the
        // first one did, or take out the song that slid under the same key.
        if self.did(now).is_some() {
            return None;
        }
        let cursor = usize::from(self.level().cursor);
        let entry = match self.screen() {
            Screen::Queue => {
                if cursor >= state.queued.min(state.queue.len) {
                    return None;
                }
                self.set_cursor(cursor as u16, state.queue.len - 1, now);
                self.did = Some((Did::Taken, now));
                return Some(Command::Unqueue(cursor));
            }
            Screen::Browse => {
                state.library.entry(cursor).filter(|e| addable(e.kind))?;
                // The last song row is about to go from the made list open:
                // the cursor goes to the song before, not to Delete.
                let own = state.opened == self.dest.checked_sub(LISTS);
                let len = state.library.len;
                if own && state.opened.is_some() && state.has == Some(true) && cursor + 1 == len {
                    self.set_cursor(cursor.saturating_sub(1) as u16, len, now);
                }
                Some(cursor)
            }
            // The track playing.
            _ => None,
        };
        match self.dest {
            PLAY_NEXT | UP_NEXT => {
                if state.queued >= QUEUE {
                    self.show(Toast::QueueFull, now);
                    return None;
                }
                self.did = Some((Did::Added, now));
                let next = self.dest == PLAY_NEXT;
                Some(Command::Enqueue { entry, next })
            }
            FAVOURITES => Some(Command::Favourite(entry)),
            dest => Some(Command::Keep {
                list: dest - LISTS,
                entry,
            }),
        }
    }

    /// What OK in Add has just done, while the panel says so and another OK
    /// does nothing.
    #[inline(never)]
    pub(crate) fn did(&self, now: u32) -> Option<Did> {
        let (did, at) = self.did?;
        let stays = did == Did::Added && self.dest < FAVOURITES;
        (stays || now.wrapping_sub(at) < DID_MS).then_some(did)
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

    /// The library as a city, which the device draws.
    #[cfg(feature = "city")]
    pub fn city(&self) -> bool {
        self.screen() == Screen::City
    }

    /// The library's lists, Settings and the queue, whose code is in the
    /// device's "browse" overlay.
    pub fn browse(&self) -> bool {
        matches!(
            self.screen(),
            Screen::Home
                | Screen::Music
                | Screen::Browse
                | Screen::Playlists
                | Screen::Settings
                | Screen::Queue
        )
    }

    /// The Bluetooth, Clock and Self-check screens and About, whose code is
    /// in the device's "setup" overlay. About is here because "browse" is
    /// full.
    pub fn setup(&self) -> bool {
        matches!(
            self.screen(),
            Screen::Bluetooth
                | Screen::BtScan
                | Screen::Clock
                | Screen::SelfCheck
                | Screen::TrackInfo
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
        if closed {
            self.mode = Mode::Play;
        }
    }

    /// What the keys act on; `None` while the volume keys choose where to
    /// add, which only the interface knows of.
    pub fn on(&self) -> Option<On> {
        match self.screen() {
            _ if self.locked => Some(On::Closed),
            _ if self.mode == Mode::Add => None,
            // In Find the wheel and OK are the interface's own.
            Screen::NowPlaying if self.mode == Mode::Play => Some(On::Player),
            _ => Some(On::List),
        }
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Where the panel of Add would put things, while it stands.
    pub fn adding(&self) -> Option<u8> {
        // What is queued can only come out of the queue.
        let queue = self.screen() == Screen::Queue;
        (self.mode == Mode::Add).then_some(if queue { UP_NEXT } else { self.dest })
    }

    /// Now Playing's wheel finds a place in the track.
    pub fn seeking(&self) -> bool {
        self.mode == Mode::Find && self.screen() == Screen::NowPlaying
    }

    /// Now playing needs the track's words: Find steps through them, and
    /// the line that teaches Power names them once it is due. The firmware
    /// reads them from the card when this says so, and not else: finding
    /// them reads the song's whole folder.
    pub fn wants_words(&self, taught: u8, now: u32) -> bool {
        self.screen() == Screen::NowPlaying
            && (self.mode == Mode::Find
                || taught < FOUND_WORDS && now.wrapping_sub(self.last_input) >= TEACH_MS)
    }

    /// Now playing's song has words.
    fn has_words(&self, state: &AppState) -> bool {
        self.screen() == Screen::NowPlaying
            && state
                .playing
                .and_then(|p| p.lyrics)
                .is_some_and(|l| l.len > 0)
    }

    /// OK is held on the player past going back: Home comes if it stays.
    pub(crate) fn homing(&self) -> bool {
        self.gestures.homing()
    }

    /// How far its panel still is from standing, how bright it is from the
    /// last addition and how far that song still is from where it goes, of
    /// 256, and whether it was taken out.
    pub(crate) fn added(&self, now: u32) -> (i32, i32, i32, bool) {
        let left = |since: u32, ms: u32| {
            let gone = now.wrapping_sub(since).min(ms);
            if self.motion {
                ((ms - gone) * 256 / ms) as i32
            } else {
                0
            }
        };
        // With nothing done, long enough ago that nothing still moves.
        let long = now.wrapping_sub(FLASH_MS.max(SONG_MS));
        let (did, at) = self.did.unwrap_or((Did::Added, long));
        (
            left(self.added, SLIDE_MS),
            left(at, FLASH_MS),
            left(at, SONG_MS),
            did == Did::Taken,
        )
    }

    /// What became of [`Command::Keep`]: whether the list has it now, or
    /// `None` when it had no room or the card cannot keep it.
    pub fn kept(&mut self, now: u32, has: Option<bool>) {
        match has {
            Some(has) => self.answered(now, has),
            None => self.show(Toast::ListFull, now),
        }
    }

    /// The card did it: the destination has it now, or has it no more.
    fn answered(&mut self, now: u32, has: bool) {
        let did = if has { Did::Added } else { Did::Taken };
        self.did = Some((did, now));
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
        match favourite {
            Some(is) => self.answered(now, is),
            None => self.show(Toast::Unkept, now),
        }
    }

    /// The queue took only some of an album, or none.
    pub fn full(&mut self, now: u32) {
        self.did = None;
        self.show(Toast::QueueFull, now);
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
        self.did = None;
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
        #[cfg(feature = "city")]
        if self.city() && !self.locked {
            return state.playing.is_some();
        }
        state.settings.visualizer
            && state.playing.is_some()
            && (self.locked || self.hidden && self.screen() == Screen::NowPlaying)
    }

    /// The initial Find stands on, in a list.
    pub fn letter(&self) -> Option<Initial> {
        self.letter.filter(|_| self.mode == Mode::Find)
    }

    pub fn raw(&mut self, raw: Raw, now: u32, state: &AppState) -> Option<Command> {
        self.motion = state.settings.motion;
        self.grid = state.library.grid.is_some();
        self.shelf = state.shelved();
        self.record = state.library.record.is_some();
        self.follow_rows(state, now);
        let input = self.gestures.raw(raw, now)?;
        self.input(input, now, state)
    }

    /// Call every frame: long presses, a mode's and focus mode's idle
    /// ends, the scroll clock's restart on a new track.
    pub fn tick(&mut self, now: u32, state: &AppState) -> Option<Command> {
        #[cfg(feature = "city")]
        if self.goes.is_some() {
            // Any input will do.
            let command = (self.lists)(self, Input::Press(Button::Ok), now, state);
            self.goes = None;
            return command;
        }
        if matches!(self.screen(), Screen::Browse | Screen::Playlists) {
            let len = list_len(self.screen(), state);
            if len > 0 && usize::from(self.level().cursor) >= len {
                // The card changed since the list was left, or a made list
                // went.
                self.set_cursor(u16::MAX, len, now);
            }
        }
        if self.mode != Mode::Play {
            // Words to follow are not left alone while they play.
            let follows = self.seeking()
                && state
                    .playing
                    .is_some_and(|p| p.playing && p.lyrics.is_some());
            let idle = !follows && now.wrapping_sub(self.last_input) >= MODE_MS;
            if idle || !self.has_mode(self.mode, state) {
                self.leave(now, state);
            }
            // The list was emptied, or is another card's. It stays while
            // the panel says what OK did to it, so no other takes that OK.
            if self.mode == Mode::Add && self.did(now).is_none() && !offers(self.dest, state) {
                self.dest = new_list(state).map_or(PLAY_NEXT, |list| LISTS + list);
            }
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
                // The panel is about another song.
                self.did = None;
            }
        }
        if self.screen() == Screen::NowPlaying
            && state.settings.focus
            && self.mode == Mode::Play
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
        // Find shows a song's words, so the line that teaches them is done
        // with. The card may give them well after Power.
        if self.mode == Mode::Find && state.settings.taught < FOUND_WORDS && self.has_words(state) {
            return Some(Command::Taught(FOUND_WORDS));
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
            // Held and let go: locks. A tap opens too.
            Input::Long(Button::Power) | Input::Press(Button::Power)
                if self.locked || input == Input::Long(Button::Power) =>
            {
                let closed = !self.locked;
                self.close(closed);
                let side = if closed { Side::Top } else { Side::Bottom };
                self.slide = Some((side, now));
                self.last_input = now;
                return None;
            }
            _ if self.locked && audible(input, On::Closed).is_none() => return None,
            _ => {}
        }
        self.last_input = now;
        self.low_battery(now, state);
        // Any other key moves on from what OK did.
        if !matches!(input, Input::Press(Button::Ok)) {
            self.did = None;
        }
        #[cfg(feature = "city")]
        if self.screen() == Screen::City && !self.locked {
            use neo_city::town::Key;
            let key = match input {
                Input::Wheel(steps) => Some(Key::Turn(steps)),
                Input::Press(Button::Ok) => Some(Key::Ok),
                Input::Press(Button::Power) => Some(Key::Mode),
                Input::Press(Button::Back) | Input::Long(Button::Ok) => Some(Key::Back),
                _ => None,
            };
            if let Some(key) = key {
                self.from_player = false;
                return Some(Command::City(key));
            }
        }
        let lists = match input {
            Input::Press(Button::Power) => true,
            Input::Press(Button::VolUp | Button::VolDown | Button::Ok) => self.mode == Mode::Add,
            _ => false,
        };
        if lists && !self.locked {
            return (self.lists)(self, input, now, state);
        }
        let volume = matches!(input, Input::Press(Button::VolUp | Button::VolDown))
            || matches!(input, Input::Wheel(_))
                && self.screen() == Screen::NowPlaying
                && !self.seeking();
        let side = match input {
            Input::Long(Button::VolUp) => 1,
            Input::Long(Button::VolDown) => -1,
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
            Input::Press(Button::Ok) if self.locked => return Some(Command::TogglePause),
            // The Neo's hold-to-skip, as NeoPod has it.
            Input::Long(Button::VolUp) => return Some(Command::Next),
            Input::Long(Button::VolDown) => return Some(Command::Prev),
            Input::Press(Button::VolUp) => return Some(Command::Volume(1)),
            Input::Press(Button::VolDown) => return Some(Command::Volume(-1)),
            // OK leaves a mode before anything else, and a hold goes no
            // further than that.
            Input::Long(Button::Ok) | Input::Press(Button::Back) if self.mode != Mode::Play => {
                self.gestures.stay();
                self.leave(now, state);
                return None;
            }
            Input::Press(Button::Ok) if self.mode == Mode::Find => {
                self.leave(now, state);
                return None;
            }
            Input::Far => return self.far(now, state),
            Input::Long(Button::Ok) => self.from_player = self.screen() == Screen::NowPlaying,
            _ => {}
        }
        match self.screen() {
            Screen::NowPlaying => match input {
                Input::Wheel(steps) if self.mode == Mode::Find => {
                    // Its words step by line, else the time.
                    if state.playing.is_some_and(|p| p.lyrics.is_some()) {
                        return Some(Command::SeekLine(steps));
                    }
                    let s = match self.gestures.wheel_speed() {
                        Speed::Fast => SEEK_FAST_S,
                        _ => SEEK_S,
                    };
                    Some(Command::Seek(i16::from(steps) * s))
                }
                Input::Wheel(steps) => Some(Command::Volume(steps)),
                Input::Press(Button::Ok) => Some(Command::TogglePause),
                // OK's hold goes back here as it is let go, so that one
                // held on goes Home with no other screen on the way.
                Input::Long(Button::Ok) => {
                    // Let go before a tick saw the hold: no release is to
                    // come, so it goes back now.
                    if !self.gestures.back_on_release() {
                        self.leave_player(now, state);
                    }
                    None
                }
                Input::Press(Button::Back) => {
                    self.leave_player(now, state);
                    None
                }
                _ => None,
            },
            Screen::EqEdit if self.eq.mode != EqMode::Rows || self.eq.grabbed => {
                self.eq_input(input, state)
            }
            _ => (self.lists)(self, input, now, state),
        }
    }

    /// OK held on: to the player, or home when it was held on the player.
    fn far(&mut self, now: u32, state: &AppState) -> Option<Command> {
        // The hold that began on the player has not gone back yet: it does
        // now, unseen on the way to Home.
        if self.screen() == Screen::NowPlaying && self.from_player {
            self.leave_player(now, state);
        }
        let screen = self.screen();
        if matches!(
            screen,
            Screen::NowPlaying | Screen::TrackInfo | Screen::EqEdit
        ) || self.clock.is_some()
        {
            return None;
        }
        self.keep_place(state);
        #[cfg(feature = "city")]
        if screen == Screen::City {
            // The song playing is in the city itself.
            self.depth = 1;
            self.turn_page(Side::Left, now);
            return None;
        }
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

    /// Back from Now Playing: the cover shrinks into Home's card.
    #[inline(never)]
    fn leave_player(&mut self, now: u32, state: &AppState) {
        self.pop(now);
        if self.screen() == Screen::Home {
            self.grow(state, now);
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
    #[inline(always)]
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
            // The Neo has no Back key: holding OK goes back.
            Input::Long(Button::Ok) => self.list_input(Input::Press(Button::Back), now, state),
            _ => None,
        }
    }

    /// The library as text, on the way in taken last.
    fn open_music(&mut self, now: u32) {
        self.push(Screen::Music, now);
        self.set_cursor(self.way, MUSIC_ROWS, now);
    }

    /// Goes from the city to `to`, at the next [`Ui::tick`].
    #[cfg(feature = "city")]
    pub fn from_city(&mut self, to: Goes) {
        self.goes = Some(to);
    }

    /// The city is what one sees first, with Home behind it.
    #[cfg(feature = "city")]
    pub fn begin_in_city(&mut self) {
        self.push(Screen::City, 0);
    }

    /// The card can have no city: its library is text, or Home is there if
    /// one has not asked for it.
    #[cfg(feature = "city")]
    pub fn without_city(&mut self, asked: bool, now: u32) {
        self.pop(now);
        if asked {
            self.open_music(now);
        }
    }

    #[cfg(feature = "city")]
    #[inline(always)]
    fn go(&mut self, to: Goes, state: &AppState, now: u32) -> Option<Command> {
        use crate::rooms::{INSIDE, Room};
        match to {
            Goes::Out => self.pop(now),
            Goes::Player => self.push(Screen::NowPlaying, now),
            Goes::Room(mark, n) => match INSIDE[usize::from(mark)][usize::from(n)] {
                Room::Set(item) => return self.set(item, state, now),
                Room::Go(Screen::Music) => self.open_music(now),
                // Every song, as OK on Music's row of them opens it.
                Room::Go(Screen::Browse) => {
                    self.way = Tag::ALL.iter().position(|&t| t == Tag::Song).unwrap_or(0) as u16;
                    self.open_music(now);
                    return self.activate(state, now);
                }
                Room::Go(Screen::NowPlaying) if state.playing.is_none() => {}
                Room::Go(screen) => self.push(screen, now),
            },
        }
        None
    }

    /// The EQ's preset list, on the row that plays.
    fn open_eq(&mut self, state: &AppState, now: u32) {
        self.push(Screen::Eq, now);
        let row = state.eq.committed;
        self.set_cursor(row as u16, list_len(Screen::Eq, state), now);
        self.eq.heard = row as u16;
        self.eq.rest = None;
    }

    /// OK on a setting: changes it, or opens its screen.
    fn set(&mut self, item: SettingsItem, state: &AppState, now: u32) -> Option<Command> {
        let s = &state.settings;
        match item {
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
            #[cfg(feature = "city")]
            SettingsItem::World => {
                if self.screen() != Screen::City {
                    self.push(Screen::City, now);
                }
                Some(Command::NewWorld)
            }
            SettingsItem::SelfCheck => {
                self.push(Screen::SelfCheck, now);
                Some(Command::SelfCheck)
            }
            SettingsItem::Shortcuts => {
                self.push(Screen::Shortcuts, now);
                None
            }
        }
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
                #[cfg(feature = "city")]
                HomeItem::Music => {
                    self.push(Screen::City, now);
                    None
                }
                #[cfg(not(feature = "city"))]
                HomeItem::Music => {
                    self.open_music(now);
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
            // Its keys never come here.
            #[cfg(feature = "city")]
            Screen::City => None,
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
            Screen::Browse if state.opened.is_some() && cursor == state.library.len => {
                // Its last row: the list goes on the second press.
                let list = state.opened?;
                if self.toast(now) != Some(Toast::Sure(list)) {
                    self.show(Toast::Sure(list), now);
                    return None;
                }
                self.show(Toast::ListGone, now);
                self.pop(now);
                Some(Command::Clear(list))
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
                self.push(Screen::Browse, now);
                Some(match playlist_row(state, cursor) {
                    PlaylistRow::Card(i) => Command::OpenPlaylist(i),
                    PlaylistRow::Auto(list) => Command::OpenAuto(list),
                })
            }
            Screen::Settings => self.set(SETTINGS[cursor], state, now),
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
            // The list stays, to compare with the next one.
            Screen::Eq => Some(Command::SetEq(cursor)),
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
                EqRow::Compare => {
                    self.eq.compare = !self.eq.compare;
                    Some(Command::CompareEq(self.eq.compare))
                }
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
            // About's two rows that lead on: Up next, then the album.
            Screen::TrackInfo if cursor == 0 => {
                self.push(Screen::Queue, now);
                None
            }
            Screen::TrackInfo => {
                state.playing?.album.filter(|a| !a.is_empty())?;
                // The list the track was chosen from gives its place to
                // the album: under the player is Home.
                self.depth = 1;
                self.push(Screen::NowPlaying, now);
                self.push(Screen::Browse, now);
                self.mixed = false;
                Some(Command::OpenPlaying)
            }
            Screen::NowPlaying | Screen::Shortcuts => None,
        }
    }

    /// Find's wheel, `steps` initials on from the cursor, or screenfuls in a
    /// list with none: the row it lands on goes to the top of the list.
    fn jump(&mut self, steps: i8, state: &AppState, now: u32) -> Option<Command> {
        let screen = self.screen();
        let len = list_len(screen, state);
        let cursor = usize::from(self.level().cursor);
        if len == 0 {
            return None;
        }
        let (row, initial) = match screen {
            Screen::Browse if state.library.split.is_some() => {
                let library = &state.library;
                let split = library.split?;
                let (row, initial) =
                    crate::jump::sorted(len, split, cursor, steps, &mut |i| library.initial(i));
                (row, Some(initial))
            }
            // A list in an order of its own has no letters: a screenful a
            // detent. The shelf shows one album large and a few beside it.
            _ => {
                let page = if self.shelved() {
                    SHELF_PAGE
                } else {
                    self.shown_rows()
                };
                let by = isize::from(steps) * page as isize;
                (cursor.saturating_add_signed(by).min(len - 1), None)
            }
        };
        self.letter = initial;
        if steps == 0 {
            // Find has just begun: the list stays where it is.
            return None;
        }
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
        if state.playing.is_some_and(|p| p.cover.is_some()) {
            self.slide = Some((Side::Grow, now));
        }
    }

    #[inline(never)]
    fn turn_page(&mut self, side: Side, now: u32) {
        // A mode is its screen's, and so is a question.
        self.mode = Mode::Play;
        if matches!(self.toast, Some((Toast::Sure(_), ..))) {
            self.toast = None;
        }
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
        self.bare = unmade(state);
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
            if self.mode == Mode::Add {
                2
            } else {
                crate::shelf::TRACK_ROWS
            }
        } else if self.gridded() {
            GRID * if self.mode == Mode::Add {
                GRID - 1
            } else {
                GRID
            }
        } else {
            match self.screen() {
                Screen::Eq | Screen::EqEdit => 4,
                Screen::Playlists if self.bare => ((HEIGHT - HEADER) / TALL) as u16 - 1,
                _ if self.mode == Mode::Add => ((ADD_Y - HEADER) / self.row()) as u16,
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
            if self.mode == Mode::Add {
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
/// player with a track in them, then the card's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaylistRow {
    Auto(Auto),
    Card(usize),
}

/// The made list a new one goes to: the first with no track, on a card that
/// can keep it.
pub(crate) fn new_list(state: &AppState) -> Option<u8> {
    let list = state.made.iter().position(|&n| n == 0)?;
    state.favourites.map(|_| list as u8)
}

/// The destination Vol+ (`up`) or Vol- goes to from `dest`, if it is not at
/// that end. Inlined, so module 0 does not hold it for two overlays.
#[inline(always)]
pub(crate) fn beside(dest: u8, up: bool, state: &AppState) -> Option<u8> {
    let new = new_list(state).map(|list| LISTS + list);
    let place = |d: u8| if Some(d) == new { u8::MAX } else { d };
    let here = place(dest);
    let mut best: Option<u8> = None;
    for d in 0..LISTS + MADE.len() as u8 {
        let at = place(d);
        let past = if up { at > here } else { at < here };
        let closer = best.is_none_or(|b| if up { at < place(b) } else { at > place(b) });
        if past && closer && offers(d, state) {
            best = Some(d);
        }
    }
    best
}

/// Whether Add has destination `dest` on this card: the favourites and the
/// made lists need one that keeps them.
pub(crate) fn offers(dest: u8, state: &AppState) -> bool {
    match dest {
        PLAY_NEXT | UP_NEXT => true,
        FAVOURITES => state.favourites.is_some(),
        _ => {
            let list = dest - LISTS;
            state.favourites.is_some()
                && (state.made[usize::from(list)] > 0 || new_list(state) == Some(list))
        }
    }
}

/// A song or an album.
pub(crate) fn addable(kind: EntryKind) -> bool {
    matches!(kind, EntryKind::Track | EntryKind::Album)
}

/// The card can keep a list, and has none made here yet.
pub(crate) fn unmade(state: &AppState) -> bool {
    state.favourites.is_some() && state.made.iter().all(|&n| n == 0)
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
    PlaylistRow::Card(row - n)
}

/// Where Add's panel starts.
pub(crate) const ADD_Y: i16 = 214;

/// How long it stays bright from an addition.
const FLASH_MS: u32 = 320;
/// A song drops into the panel's row, or leaves it, in this long.
const SONG_MS: u32 = 130;

/// The name of row `row` of Playlists.
pub(crate) fn playlist_name<'a>(state: &AppState<'a>, row: usize) -> &'a str {
    match playlist_row(state, row) {
        PlaylistRow::Auto(list) => list.name(),
        PlaylistRow::Card(i) => state.playlists.get(i).map_or("", |p| p.name),
    }
}

pub fn list_len(screen: Screen, state: &AppState) -> usize {
    match screen {
        Screen::Home => HOME.len(),
        Screen::Music => MUSIC_ROWS,
        #[cfg(feature = "city")]
        Screen::City => 0,
        // An opened made list ends with the row that deletes it.
        Screen::Browse => {
            let len = state.library.len;
            len + usize::from(state.opened.is_some() && len > 0)
        }
        Screen::Playlists => {
            let made = state.made.iter().filter(|&&n| n > 0).count();
            Auto::ALL.len() + made + state.playlists.len()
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
        Screen::NowPlaying => 0,
        // Album and Up next.
        Screen::TrackInfo => 2,
    }
}
