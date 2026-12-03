//! What the rest of the firmware tells the interface: the library view,
//! the track playing and the settings. The interface only reads it and
//! answers with [`Command`]s; the firmware applies them and updates it.

use core::cmp::Ordering;

pub use neo_core::sort::Initial;
pub use neo_playlist::Stats as PlaylistStats;
pub use neo_theater::Theme;

/// Tracks the queue holds at most (`neo_playback::settings::QUEUE`).
pub const QUEUE: usize = 32;

#[derive(Clone, Copy, Debug)]
pub struct AppState<'a> {
    pub theme: Theme,
    /// Wall clock, when it is set.
    pub clock: Option<(u8, u8)>,
    /// `None` until the device reads its battery.
    pub battery: Option<Battery>,
    pub headphones: bool,
    pub bluetooth: bool,
    pub library: Folder<'a>,
    /// The tracks queued to play next, in order.
    pub queue: Folder<'a>,
    pub playing: Option<NowPlaying<'a>>,
    pub settings: Settings,
    pub eq_presets: &'a [EqPreset<'a>],
    pub playlists: &'a [Playlist<'a>],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Battery {
    pub percent: u8,
    pub charging: bool,
}

/// The folder (or album, or playlist) being browsed, in display order
/// (the simulator orders it with [`sort_entries`]). It holds `len`
/// entries; `entries` are entries `first..` of them, at least the rows on
/// screen, so a device only materialises what it shows.
#[derive(Clone, Copy, Debug)]
pub struct Folder<'a> {
    pub title: &'a str,
    /// 0 at the music root.
    pub depth: u8,
    pub len: usize,
    pub first: usize,
    pub entries: &'a [Entry<'a>],
    /// The list sorts in two runs, rows `..split` (its folders) and
    /// `split..`, each in natural order; `None` for a list in an order of
    /// its own (a playlist's), which the jump by letter leaves alone.
    pub split: Option<usize>,
    /// Reads any row's initial for the jump by letter; `None` takes it
    /// from `entries`' labels, which must then hold every row.
    pub initials: Option<Rows<'a>>,
}

/// The initials of a windowed list's rows, read one at a time.
pub trait Initials {
    /// The initial of the name row `row` sorts by.
    fn initial(&self, row: usize) -> Initial;
}

#[derive(Clone, Copy)]
pub struct Rows<'a>(pub &'a dyn Initials);

impl core::fmt::Debug for Rows<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("Rows")
    }
}

impl<'a> Folder<'a> {
    /// Every entry at once, as the simulator holds them, folders first and
    /// each run sorted ([`sort_entries`]).
    pub fn whole(title: &'a str, depth: u8, entries: &'a [Entry<'a>]) -> Self {
        Self {
            title,
            depth,
            len: entries.len(),
            first: 0,
            entries,
            split: Some(
                entries
                    .iter()
                    .take_while(|e| e.kind == EntryKind::Folder)
                    .count(),
            ),
            initials: None,
        }
    }

    /// The initial of row `i`.
    pub fn initial(&self, i: usize) -> Initial {
        match self.initials {
            Some(rows) => rows.0.initial(i),
            None => self
                .entry(i)
                .map_or(Initial::default(), |e| Initial::of_utf8(e.label())),
        }
    }

    /// Entry `i` of the folder, if it is in the window.
    pub fn entry(&self, i: usize) -> Option<&Entry<'a>> {
        self.entries.get(i.checked_sub(self.first)?)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EntryKind {
    Folder,
    Track,
    Playlist,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry<'a> {
    pub kind: EntryKind,
    pub file_name: &'a str,
    /// The title tag, when the file has one.
    pub title: Option<&'a str>,
}

impl<'a> Entry<'a> {
    /// The title tag, or the file name (extension kept) when it is absent
    /// or empty, as CE's `player_title` does.
    pub fn label(&self) -> &'a str {
        label(self.title, self.file_name)
    }
}

fn label<'a>(title: Option<&'a str>, file_name: &'a str) -> &'a str {
    title.filter(|t| !t.trim().is_empty()).unwrap_or(file_name)
}

/// Folders first, then by label in natural order (`neo_core::sort`: digit
/// runs compare by value, case and accents fold), ties by file name.
pub fn sort_entries(entries: &mut [Entry<'_>]) {
    entries.sort_unstable_by(|a, b| {
        let folder = |e: &Entry| e.kind != EntryKind::Folder;
        folder(a)
            .cmp(&folder(b))
            .then_with(|| natural(a.label(), b.label()))
            .then_with(|| natural(a.file_name, b.file_name))
    });
}

/// Natural order of two strings through `neo_core::sort` (UTF-16; names
/// longer than 255 units compare on their first 255).
pub fn natural(a: &str, b: &str) -> Ordering {
    let mut ua = [0u16; 255];
    let mut ub = [0u16; 255];
    let utf16 = |s: &str, out: &mut [u16; 255]| {
        let mut n = 0;
        for (slot, unit) in out.iter_mut().zip(s.encode_utf16()) {
            *slot = unit;
            n += 1;
        }
        n
    };
    let (na, nb) = (utf16(a, &mut ua), utf16(b, &mut ub));
    neo_core::sort::compare(&ua[..na], &ub[..nb])
}

/// A decoded cover: native RGB565, row-major, with the average of its
/// top third that theater mode grounds the player in, sampled once when
/// the cover is made ([`Cover::new`]).
#[derive(Clone, Copy, Debug)]
pub struct Cover<'a> {
    pub width: u16,
    pub height: u16,
    pub pixels: &'a [u16],
    /// `neo_theater::TopAverage` of the pixels; `None` for a cover wider
    /// than 1,024 px.
    pub top: Option<[u8; 3]>,
    /// Changes whenever the pixels do, so a buffer reused for the next
    /// cover is repainted.
    pub serial: u32,
    /// The box the pixels were already scaled and contrasted for
    /// (`gfx::fit_cover`); they are drawn only there.
    pub fitted: Option<crate::gfx::Rect>,
}

impl<'a> Cover<'a> {
    pub fn new(width: u16, height: u16, pixels: &'a [u16], serial: u32) -> Self {
        Self {
            width,
            height,
            pixels,
            top: top_average(width, height, pixels),
            serial,
            fitted: None,
        }
    }
}

/// Averages the cover's top third with `neo_theater::TopAverage`, as the
/// device's row sampler would.
fn top_average(width: u16, height: u16, pixels: &[u16]) -> Option<[u8; 3]> {
    let mut avg = neo_theater::TopAverage::new(
        u32::from(width),
        u32::from(height),
        neo_theater::ByteOrder::Little,
    )?;
    let w = usize::from(width);
    if w > 1024 {
        return None;
    }
    let mut row = [0u8; 2048];
    for y in 0..avg.rows_needed() as usize {
        let src = pixels.get(y * w..(y + 1) * w)?;
        for (out, p) in row.chunks_exact_mut(2).zip(src) {
            out.copy_from_slice(&p.to_le_bytes());
        }
        avg.push_row(&row[..w * 2]);
    }
    avg.finish()
}

#[derive(Clone, Copy, Debug)]
pub struct NowPlaying<'a> {
    /// Changes when the track does; restarts the title scroll.
    pub track: u32,
    pub file_name: &'a str,
    pub title: Option<&'a str>,
    pub artist: Option<&'a str>,
    pub album: Option<&'a str>,
    /// Codec label for the badge and track info: "FLAC", "MP3", "Opus"...
    pub format: &'a str,
    pub sample_rate: u32,
    /// Bits per sample; 0 for lossy formats.
    pub bits: u8,
    pub bitrate_kbps: u32,
    pub size_bytes: u64,
    pub elapsed_ms: u32,
    pub duration_ms: u32,
    pub playing: bool,
    pub cover: Option<Cover<'a>>,
    /// The track's lyrics, when it has them and they were read.
    pub lyrics: Option<Lyrics<'a>>,
}

/// Lines of lyrics an app state lends: what the largest lyrics area
/// shows, and the line scrolling out.
pub const LYRIC_WINDOW: usize = 10;
/// Bytes of a lyric line's text an app state holds (UTF-8, cut at a
/// character): about 90 Latin or 30 CJK characters, past what the
/// widest line scrolls through.
pub const LYRIC_BYTES: usize = 96;

/// A track's lyrics as Now Playing shows them: the line playing and the
/// text of the lines around it.
#[derive(Clone, Copy, Debug)]
pub struct Lyrics<'a> {
    /// Lines in all.
    pub len: usize,
    /// The line playing; `None` before the first line's time.
    pub current: Option<usize>,
    /// `lines[k]` is line `first + k`, [`Lyrics::window`] of `current`.
    pub first: usize,
    pub lines: [&'a str; LYRIC_WINDOW],
}

impl<'a> Lyrics<'a> {
    /// The first line of the window around `current`: the lines a frame
    /// can show are `current - 5 ..= current + 4`.
    pub fn window(current: Option<usize>) -> usize {
        current.map_or(0, |c| c.saturating_sub(LYRIC_WINDOW / 2))
    }

    /// Line `i`'s text; empty outside the window.
    pub fn line(&self, i: usize) -> &'a str {
        i.checked_sub(self.first)
            .and_then(|k| self.lines.get(k))
            .copied()
            .unwrap_or("")
    }
}

impl<'a> NowPlaying<'a> {
    pub fn label(&self) -> &'a str {
        label(self.title, self.file_name)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PlayMode {
    Once,
    All,
    One,
    Shuffle,
}

/// The CS43198's interpolation filters (DS1156F2 7.5.2), in `neo_hal`'s
/// `dac::Filter` order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DacFilter {
    FastLowLatency,
    FastLinearPhase,
    SlowLowLatency,
    SlowLinearPhase,
    NonOversampling,
}

impl DacFilter {
    pub const ALL: [DacFilter; 5] = [
        DacFilter::FastLowLatency,
        DacFilter::FastLinearPhase,
        DacFilter::SlowLowLatency,
        DacFilter::SlowLinearPhase,
        DacFilter::NonOversampling,
    ];

    pub fn name(self) -> &'static str {
        match self {
            DacFilter::FastLowLatency => "Fast, low latency",
            DacFilter::FastLinearPhase => "Fast, linear phase",
            DacFilter::SlowLowLatency => "Slow, low latency",
            DacFilter::SlowLinearPhase => "Slow, linear phase",
            DacFilter::NonOversampling => "Non-oversampling",
        }
    }

    pub fn note(self) -> &'static str {
        match self {
            DacFilter::FastLowLatency => "Stock: sharp cut-off, no pre-ringing",
            DacFilter::FastLinearPhase => "Sharp cut-off, symmetric ringing",
            DacFilter::SlowLowLatency => "Gentle roll-off, least ringing",
            DacFilter::SlowLinearPhase => "Gentle roll-off, symmetric",
            DacFilter::NonOversampling => "No filter: images above Nyquist",
        }
    }
}

/// The three values a Power Profile sets (`patches/power/profiles`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PowerValues {
    pub brightness_percent: u8,
    pub screen_off_s: u16,
    /// 0: never.
    pub power_off_min: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PowerProfile {
    High,
    Balanced,
    Saver,
}

impl PowerProfile {
    pub const ALL: [PowerProfile; 3] = [
        PowerProfile::High,
        PowerProfile::Balanced,
        PowerProfile::Saver,
    ];

    pub fn name(self) -> &'static str {
        match self {
            PowerProfile::High => "High",
            PowerProfile::Balanced => "Balanced",
            PowerProfile::Saver => "Battery Saver",
        }
    }

    pub fn values(self) -> PowerValues {
        let (brightness_percent, screen_off_s, power_off_min) = match self {
            PowerProfile::High => (100, 60, 0),
            PowerProfile::Balanced => (60, 30, 10),
            PowerProfile::Saver => (20, 10, 5),
        };
        PowerValues {
            brightness_percent,
            screen_off_s,
            power_off_min,
        }
    }

    /// The profile whose three values all match, if any; a value changed
    /// by hand leaves none marked.
    pub fn matching(values: PowerValues) -> Option<PowerProfile> {
        Self::ALL.into_iter().find(|p| p.values() == values)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BtAutoOff {
    Min5,
    Min10,
    Never,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    /// Index into [`AppState::eq_presets`].
    pub eq: usize,
    pub dac_filter: DacFilter,
    pub power: PowerValues,
    pub theater: bool,
    pub focus: bool,
    pub play_mode: PlayMode,
    pub bt_auto_off: BtAutoOff,
    /// Now Playing shows the lyrics instead of the cover, when the track
    /// has them.
    pub lyrics: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EqSource {
    BuiltIn,
    /// Fitted from an AutoEQ GraphicEQ file (`neo_eq::fit`), with the fit's
    /// RMS error in tenths of a dB.
    AutoEq {
        rms_tenths: u16,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EqPreset<'a> {
    pub name: &'a str,
    pub source: EqSource,
    /// Tenths of a dB per band, ±`neo_eq::MAX_GAIN`, on `neo_eq::BANDS`.
    pub gains: [i16; 31],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Playlist<'a> {
    pub name: &'a str,
    /// The import's counts (`neo_playlist::import`).
    pub stats: PlaylistStats,
}

/// What the interface asks the firmware to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// Open or play `library.entries[index]`.
    OpenEntry(usize),
    /// Show the parent of the browsed folder.
    ParentFolder,
    /// Browse the music root.
    BrowseRoot,
    OpenPlaylist(usize),
    TogglePause,
    Next,
    Prev,
    /// Seek by this many seconds.
    Seek(i16),
    Volume(i8),
    SetEq(usize),
    SetDacFilter(DacFilter),
    SetPower(PowerProfile),
    SetTheme(Theme),
    SetTheater(bool),
    SetFocus(bool),
    SetLyrics(bool),
    SetPlayMode(PlayMode),
    SetBtAutoOff(BtAutoOff),
    ToggleBluetooth,
    /// Queue `library.entries[i]`, or the track playing when `None`: at
    /// the queue's head when `next` ("Play next"), else at its tail ("Add
    /// to queue").
    Enqueue {
        entry: Option<usize>,
        next: bool,
    },
    /// Take `queue.entries[i]` out of the queue.
    Unqueue(usize),
}
