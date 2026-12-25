//! What the rest of the firmware tells the interface: the library view,
//! the track playing and the settings. The interface only reads it and
//! answers with [`Command`]s; the firmware applies them and updates it.

use core::cmp::Ordering;

pub use neo_core::sort::Initial;
pub use neo_playlist::Stats as PlaylistStats;

/// A background, chosen for the menus and for the player apart. Theater
/// fills with the playing cover's outer frame colour
/// ([`Cover::frame`]); with no cover it falls back to dark.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Ground {
    Dark,
    Light,
    Theater,
}

impl Ground {
    /// In `neo_playback::settings::GROUNDS` order.
    pub const ALL: [Ground; 3] = [Ground::Dark, Ground::Light, Ground::Theater];

    pub fn name(self) -> &'static str {
        match self {
            Ground::Dark => "Dark",
            Ground::Light => "Light",
            Ground::Theater => "Theater",
        }
    }

    pub fn next(self) -> Self {
        Self::ALL[(self as usize + 1) % Self::ALL.len()]
    }

    /// `ALL[i]`, or Dark past the end.
    pub fn from_index(i: u8) -> Self {
        *Self::ALL.get(usize::from(i)).unwrap_or(&Ground::Dark)
    }
}

/// Tracks the queue holds at most (`neo_playback::settings::QUEUE`).
pub const QUEUE: usize = 32;

#[derive(Clone, Copy, Debug)]
pub struct AppState<'a> {
    /// Wall clock, hours and minutes in 24-hour time, when it is set.
    pub clock: Option<(u8, u8)>,
    /// The date the clock gives: year, month and day.
    pub date: Option<(u16, u8, u8)>,
    /// `None` until the device reads its battery.
    pub battery: Option<Battery>,
    pub headphones: bool,
    /// The Bluetooth module is on.
    pub bluetooth: bool,
    pub bt: BtView<'a>,
    pub library: Folder<'a>,
    /// What plays after the track playing: the tracks queued, then the rest
    /// of the play order.
    pub queue: Folder<'a>,
    /// How many of [`AppState::queue`]'s rows were queued.
    pub queued: usize,
    /// Albums stand as a shelf ([`crate::shelf`]) instead of a grid.
    pub shelf: bool,
    pub playing: Option<NowPlaying<'a>>,
    pub settings: Settings,
    pub eq: EqView<'a>,
    pub playlists: &'a [Playlist<'a>],
    /// The favourites there are, when the card can keep them.
    pub favourites: Option<u16>,
    /// How many tracks each of the lists made on the player has.
    pub made: [u16; MADE.len()],
    /// The one of them that is browsed.
    pub opened: Option<u8>,
    /// In Add: whether the destination has what is selected, once that is
    /// known.
    pub has: Option<bool>,
    /// The artists, albums, songs and genres there are ([`Tag::ALL`]);
    /// `None` until the card is indexed.
    pub tags: Option<[u16; 4]>,
    /// The Self-check screen's results.
    pub check: SelfCheck,
    /// The volume, 0 to [`VOLUME_MAX`].
    pub volume: u8,
    /// Minutes until the sleep timer switches off, while it runs.
    pub sleep_min: Option<u16>,
    /// The bars of the sound playing (`neo_core::spectrum::Levels`), when
    /// [`crate::Ui::hears`] asked for them.
    pub spectrum: [u8; neo_core::spectrum::BANDS],
}

/// The volume's top step.
pub const VOLUME_MAX: u8 = 120;

/// The sleep timer's choices in minutes, after Off.
pub const SLEEP_MIN: [u16; 5] = [15, 30, 45, 60, 90];

/// The choice after a timer with `left` minutes to go: the next longer
/// one, then off (0).
pub fn next_sleep(left: Option<u16>) -> u16 {
    let left = left.unwrap_or(0);
    SLEEP_MIN.into_iter().find(|&m| m > left).unwrap_or(0)
}

/// The Bluetooth link as its screens show it (`neo_bt::Link`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BtLink {
    #[default]
    Off,
    /// Waiting for the module.
    Starting,
    /// On, with no link.
    Idle,
    Connecting,
    Connected,
}

/// What the Bluetooth screens show.
#[derive(Clone, Copy, Debug)]
pub struct BtView<'a> {
    pub link: BtLink,
    /// The saved device, which the module reconnects to.
    pub device: Option<&'a str>,
    /// What a scan found, and whether it goes on.
    pub found: &'a [&'a str],
    pub scanning: bool,
}

impl BtView<'_> {
    pub const OFF: BtView<'static> = BtView {
        link: BtLink::Off,
        device: None,
        found: &[],
        scanning: false,
    };
}

/// A date and time the Clock screen sets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ClockSet {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
}

/// A self-check line's result.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Verdict {
    /// Not measured yet.
    #[default]
    Pending = 0,
    Pass = 1,
    Fail = 2,
    /// A state, not a test: the USB cable, the headphones.
    Info = 3,
}

/// What the self-check measures, in the order the screen lists them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Check {
    /// The microSD card mounted. Value: 1 mounted.
    Card,
    /// The clock chip. Value bits: 1 it replied, 2 its time is valid, 4 it
    /// counted 1 to 6 seconds over the check's 1.5 to 5 s.
    ClockChip,
    /// The DAC on I2C. Value: its power register, read back.
    Dac,
    /// The Bluetooth module. Value: the bytes of its banner, at most 14, or
    /// 15 when it was already on and linked.
    Bluetooth,
    /// The battery. Value: the cell in millivolts.
    Battery,
    /// USB power. Value: 1 present.
    Usb,
    /// Headphones. Value: 1 plugged in.
    Headphones,
    /// The note the last restart left. Value: the kind in bits 31:28, the
    /// context in 27:20 and the pc's low 20 bits (module 0 is at
    /// 0x0300_0000), 0 for none.
    Restart,
}

pub const CHECKS: [Check; 8] = [
    Check::Card,
    Check::ClockChip,
    Check::Dac,
    Check::Bluetooth,
    Check::Battery,
    Check::Usb,
    Check::Headphones,
    Check::Restart,
];

/// The self-check's results, line by line in [`CHECKS`] order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SelfCheck {
    pub verdicts: [Verdict; 8],
    pub values: [u32; 8],
    /// The USB audio counters of the last DAC session, once there was one:
    /// buffer underruns and overruns. Not part of the code.
    pub usb_audio: Option<UsbAudio>,
}

/// What a USB DAC session counted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UsbAudio {
    /// The ring ran short, or the DAC ran dry, while the stream played.
    pub underruns: u32,
    /// The host sent more than the ring could take.
    pub overruns: u32,
}

impl SelfCheck {
    pub fn set(&mut self, check: Check, verdict: Verdict, value: u32) {
        self.verdicts[check as usize] = verdict;
        self.values[check as usize] = value;
    }

    pub fn value(&self, check: Check) -> u32 {
        self.values[check as usize]
    }

    /// Every line has a result.
    pub fn done(&self) -> bool {
        !self.verdicts.contains(&Verdict::Pending)
    }

    /// The code the screen shows, five groups of four hex digits:
    /// the verdicts, 2 bits a line with the card's at the top (USB power's
    /// and the headphones' hold 3 for present, 2 for absent); the battery
    /// in millivolts; the clock chip's bits, the Bluetooth bytes and the
    /// DAC's register; then the restart note's two halves.
    pub fn code(&self) -> [u16; 5] {
        let mut verdicts = 0u16;
        for (i, &v) in self.verdicts.iter().enumerate() {
            let slot = match CHECKS[i] {
                Check::Usb | Check::Headphones if v == Verdict::Info => {
                    2 | self.values[i] as u16 & 1
                }
                _ => v as u16,
            };
            verdicts = verdicts << 2 | slot;
        }
        let v = |c: Check| self.value(c);
        let restart = v(Check::Restart);
        [
            verdicts,
            v(Check::Battery).min(0xFFFF) as u16,
            ((v(Check::ClockChip) & 0xF) << 12
                | v(Check::Bluetooth).min(15) << 8
                | v(Check::Dac) & 0xFF) as u16,
            (restart >> 16) as u16,
            restart as u16,
        ]
    }

    /// The results a [`code`](Self::code) holds.
    pub fn from_code(code: [u16; 5]) -> Self {
        let mut c = SelfCheck::default();
        for (i, &check) in CHECKS.iter().enumerate() {
            let slot = code[0] >> (14 - 2 * i) & 3;
            let (verdict, value) = match (check, slot) {
                (Check::Usb | Check::Headphones, 2 | 3) => (Verdict::Info, u32::from(slot & 1)),
                (_, 1) => (Verdict::Pass, 0),
                (_, 2) => (Verdict::Fail, 0),
                (_, 3) => (Verdict::Info, 0),
                _ => (Verdict::Pending, 0),
            };
            let value = match check {
                Check::Card => u32::from(verdict == Verdict::Pass),
                Check::ClockChip => u32::from(code[2] >> 12),
                Check::Bluetooth => u32::from(code[2] >> 8 & 0xF),
                Check::Dac => u32::from(code[2] & 0xFF),
                Check::Battery => u32::from(code[1]),
                Check::Restart => u32::from(code[3]) << 16 | u32::from(code[4]),
                Check::Usb | Check::Headphones => value,
            };
            c.set(check, verdict, value);
        }
        c
    }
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
    /// The list shows as a grid of these covers: albums.
    pub grid: Option<Grid<'a>>,
    /// The list is an album opened from its artist's or the tags' albums.
    pub record: Option<Record<'a>>,
    /// Its tracks are by several artists: taller rows name each one's.
    pub mixed: bool,
}

/// What an opened album shows over its tracks.
#[derive(Clone, Copy, Debug)]
pub struct Record<'a> {
    pub artist: &'a str,
    /// Its cover, as far as it is known: the shelf's, or the grid's.
    pub sleeve: Option<Sleeve<'a>>,
    pub tile: Small<'a>,
}

/// An album's small cover, as far as it is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Small<'a> {
    /// Not read yet.
    Coming,
    /// The album has none.
    None,
    /// Its pixels (`neo_core::tile`), and a number that changes with them.
    Tile(&'a [u8], u32),
}

/// The small covers of a grid's rows (its cells), read as they show.
pub trait Covers {
    fn small(&self, row: usize) -> Small<'_>;

    /// What the shelf asks of the row at every frame, once it is known.
    fn spot(&self, _row: usize) -> Option<Spot> {
        None
    }

    /// The row's cover for the shelf, as far as it is known.
    fn sleeve(&self, _row: usize) -> Option<Sleeve<'_>> {
        None
    }
}

/// An album's place on the shelf.
#[derive(Clone, Copy, Debug)]
pub struct Spot {
    pub initial: Initial,
    /// The track playing is from it.
    pub plays: bool,
}

/// An album on the shelf (`neo_core::tile::SLEEVE`).
#[derive(Clone, Copy, Debug)]
pub struct Sleeve<'a> {
    pub spine: &'a [u8],
    /// Read once the album is near the middle.
    pub cover: Option<&'a [u8]>,
    /// The ground the cover's colours ask for.
    pub ground: u16,
    /// Changes with the pictures.
    pub serial: u32,
}

#[derive(Clone, Copy)]
pub struct Grid<'a>(pub &'a dyn Covers);

impl core::fmt::Debug for Grid<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("Grid")
    }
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
            grid: None,
            record: None,
            mixed: false,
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
    Album,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry<'a> {
    pub kind: EntryKind,
    pub file_name: &'a str,
    /// The title tag, when the file has one.
    pub title: Option<&'a str>,
    /// A smaller line under it: an album's artist, or a track's in a list
    /// that is [`Folder::mixed`].
    pub sub: Option<&'a str>,
}

impl<'a> Entry<'a> {
    /// The title tag, or the file name (extension kept) when it is absent
    /// or empty, as CE's `player_title` does.
    pub fn label(&self) -> &'a str {
        label(self.title, self.file_name)
    }
}

fn label<'a>(title: Option<&'a str>, file_name: &'a str) -> &'a str {
    title
        .filter(|t| !t.trim_ascii().is_empty())
        .unwrap_or(file_name)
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
/// outer frame that a theater background fills with, sampled once when
/// the cover is made ([`Cover::new`]).
#[derive(Clone, Copy, Debug)]
pub struct Cover<'a> {
    pub width: u16,
    pub height: u16,
    pub pixels: &'a [u16],
    /// The outer frame's average colour (`frame_average`).
    pub frame: Option<[u8; 3]>,
    /// Changes whenever the pixels do, so a buffer reused for the next
    /// cover is repainted.
    pub serial: u32,
    /// The box the pixels were already scaled and contrasted for
    /// (`gfx::fit_cover`); they are drawn only there.
    pub fitted: Option<crate::gfx::Rect>,
}

impl<'a> Cover<'a> {
    /// The ground its album has on the shelf ([`Sleeve::ground`]).
    pub fn ground(&self) -> u16 {
        let [r, g, b] = self.frame.unwrap_or([40; 3]);
        u16::from(r >> 3) << 11 | u16::from(g >> 2) << 5 | u16::from(b >> 3)
    }

    pub fn new(width: u16, height: u16, pixels: &'a [u16], serial: u32) -> Self {
        Self {
            width,
            height,
            pixels,
            frame: frame_average(width, height, pixels),
            serial,
            fitted: None,
        }
    }
}

/// The rounded per-channel average of the cover's outer frame: the
/// pixels within an eighth of the shorter side (at least 1 px) of any
/// edge. `None` for an empty cover or one short of its pixels.
fn frame_average(width: u16, height: u16, pixels: &[u16]) -> Option<[u8; 3]> {
    let (w, h) = (usize::from(width), usize::from(height));
    if w == 0 || h == 0 || pixels.len() < w * h {
        return None;
    }
    let band = (w.min(h) / 8).max(1);
    let mut sum = [0u64; 3];
    let mut count = 0u64;
    let mut add = |p: u16| {
        let p = u32::from(p);
        sum[0] += u64::from((p >> 11) * 255 / 31);
        sum[1] += u64::from(((p >> 5) & 63) * 255 / 63);
        sum[2] += u64::from((p & 31) * 255 / 31);
        count += 1;
    };
    for (y, row) in pixels[..w * h].chunks_exact(w).enumerate() {
        if y < band || y >= h - band {
            row.iter().for_each(|&p| add(p));
        } else {
            row[..band.min(w)].iter().for_each(|&p| add(p));
            row[w.saturating_sub(band).max(band)..]
                .iter()
                .for_each(|&p| add(p));
        }
    }
    Some(sum.map(|s| ((s + count / 2) / count) as u8))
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
    /// The track has a cover that is not ready yet.
    pub cover_pending: bool,
    /// The listener marked it.
    pub favourite: bool,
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

    pub fn artist_name(&self) -> &'a str {
        self.artist
            .filter(|a| !a.is_empty())
            .unwrap_or("Unknown artist")
    }

    /// How far through the track, 0..=1000, by the second the clock beside
    /// it shows.
    pub fn fraction(&self) -> u16 {
        let at = u64::from(self.elapsed_ms / 1000 * 1000);
        let of = u64::from(self.duration_ms);
        (at.min(of) * 1000).checked_div(of).unwrap_or(0) as u16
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
            DacFilter::FastLowLatency => "Stock: sharp, no pre-ringing",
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

/// How much of each channel reaches the other ear.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Crossfeed {
    Off,
    Light,
    Medium,
    Strong,
}

impl Crossfeed {
    pub const ALL: [Crossfeed; 4] = [
        Crossfeed::Off,
        Crossfeed::Light,
        Crossfeed::Medium,
        Crossfeed::Strong,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Crossfeed::Off => "Off",
            Crossfeed::Light => "Light",
            Crossfeed::Medium => "Medium",
            Crossfeed::Strong => "Strong",
        }
    }

    pub fn next(self) -> Crossfeed {
        Self::ALL[(self as usize + 1) % Self::ALL.len()]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub dac_filter: DacFilter,
    pub power: PowerValues,
    pub menu: Ground,
    pub player: Ground,
    pub focus: bool,
    pub play_mode: PlayMode,
    pub bt_auto_off: BtAutoOff,
    /// The DAC's high output gain, for high-impedance headphones.
    pub gain_high: bool,
    /// -12 (left louder) to 12 (right louder) dB between the channels.
    pub balance: i8,
    pub crossfeed: Crossfeed,
    /// The clock in 24-hour time; else with AM and PM.
    pub clock_24h: bool,
    /// Pages slide, lists glide and colours melt; else they change at once.
    pub motion: bool,
    /// Focus mode and the lock screen show the sound's spectrum.
    pub visualizer: bool,
    /// Power has been tapped into a mode, so no line says what it does.
    pub taught: u8,
}

/// Points on the EQ graph (`neo_eq::response::GRAPH`): 61 about a sixth
/// of an octave apart from 20 Hz to 20 kHz, then the tone controls'
/// centres.
pub const GRAPH: usize = 66;

/// The equalizer as its screens show it. The preset list's rows are Off,
/// then `presets`, then "Edit current…".
#[derive(Clone, Copy, Debug)]
pub struct EqView<'a> {
    /// The built-in presets, the listener's own, and the card's curve
    /// when no preset has it, by name.
    pub presets: &'a [&'a str],
    /// How many of `presets` are the listener's own, after the built-ins.
    pub customs: usize,
    /// The row that plays off these screens: 0 for Off.
    pub committed: usize,
    /// The realised response of what the screen shows, tenths of a dB at
    /// the [`GRAPH`] points (`Ui::eq_shown` says which), or empty.
    pub curve: &'a [i16],
    /// The preamp it gets, tenths of a dB, and whether that is automatic.
    pub preamp: i16,
    pub preamp_auto: bool,
    /// What the editor edits: what plays.
    pub name: &'a str,
    /// Tenths of a dB per band, ±`neo_eq::MAX_GAIN`, on `neo_eq::BANDS`.
    pub gains: [i16; 31],
    /// One of the listener's own presets, which can be deleted.
    pub custom: bool,
}

impl<'a> EqView<'a> {
    pub const EMPTY: EqView<'static> = EqView {
        presets: &[],
        customs: 0,
        committed: 0,
        curve: &[],
        preamp: 0,
        preamp_auto: true,
        name: "Off",
        gains: [0; 31],
        custom: false,
    };

    /// Row `row`'s name; "Off" for 0.
    pub fn row_name(&self, row: usize) -> &'a str {
        match row {
            0 => "Off",
            r => self.presets.get(r - 1).copied().unwrap_or("Edit current…"),
        }
    }

    /// The preset list's last row, "Edit current…".
    pub fn edit_row(&self) -> usize {
        self.presets.len() + 1
    }
}

/// One change the EQ editor makes to what plays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EqEdit {
    /// Band `b` up by this many tenths of a dB.
    Band(u8, i16),
    /// Tone control `s` (`neo_eq::presets::TONE_NAMES`) up by tenths.
    Tone(u8, i16),
    /// The preamp: automatic, or fixed in tenths of a dB.
    Preamp(Option<i16>),
    /// Every band to 0 dB.
    Flat,
    /// Delete the listener's own preset; the EQ goes off.
    Delete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Playlist<'a> {
    pub name: &'a str,
    /// The import's counts (`neo_playlist::import`).
    pub stats: PlaylistStats,
}

/// The lists that fill themselves, ahead of the card's playlists.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Auto {
    Favourites,
    Recent,
    Most,
    /// One made on the player ([`MADE`]).
    Made(u8),
}

/// The lists made on the player, each known by its colour.
pub const MADE: [(&str, [u8; 3]); 8] = [
    ("Red playlist", [196, 48, 52]),
    ("Orange playlist", [214, 104, 24]),
    ("Yellow playlist", [190, 150, 20]),
    ("Green playlist", [52, 142, 66]),
    ("Teal playlist", [20, 140, 140]),
    ("Blue playlist", [44, 98, 206]),
    ("Violet playlist", [126, 72, 200]),
    ("Pink playlist", [206, 66, 140]),
];

impl Auto {
    /// The lists that fill themselves.
    pub const ALL: [Auto; 3] = [Auto::Favourites, Auto::Recent, Auto::Most];

    pub fn name(self) -> &'static str {
        match self {
            Auto::Favourites => "Favourites",
            Auto::Recent => "Recently added",
            Auto::Most => "Most played",
            Auto::Made(n) => MADE[usize::from(n) % MADE.len()].0,
        }
    }
}

/// What Music lists the card by, besides its folders.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tag {
    Artist,
    Album,
    Song,
    Genre,
}

impl Tag {
    pub const ALL: [Tag; 4] = [Tag::Artist, Tag::Album, Tag::Song, Tag::Genre];

    /// The list's name.
    pub fn name(self) -> &'static str {
        match self {
            Tag::Artist => "Artists",
            Tag::Album => "Albums",
            Tag::Song => "Songs",
            Tag::Genre => "Genres",
        }
    }

    /// What stands for the name of what has none.
    pub fn unnamed(self) -> &'static str {
        match self {
            Tag::Artist => "Unknown artist",
            Tag::Album => "Unknown album",
            Tag::Song => "Unknown song",
            Tag::Genre => "No genre",
        }
    }
}

/// What the interface asks the firmware to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// Another world for the city.
    #[cfg(feature = "city")]
    NewWorld,
    /// A key pressed in the city.
    #[cfg(feature = "city")]
    City(neo_city::town::Key),
    /// Open or play `library.entries[index]`.
    OpenEntry(usize),
    /// Show the parent of the browsed folder.
    ParentFolder,
    /// Browse the music root.
    BrowseRoot,
    /// Browse the artists, the albums, the songs or the genres.
    OpenTags(Tag),
    /// Lists the tracks of the album the track playing is on.
    OpenPlaying,
    OpenPlaylist(usize),
    /// Browse a list that fills itself, playing nothing yet.
    OpenAuto(Auto),
    /// Mark `library.entries[index]`, or with `None` the track playing, as
    /// a favourite, or take the mark off. [`crate::Ui::marked`] answers.
    Favourite(Option<usize>),
    /// Take every track out of the made list.
    Clear(u8),
    /// Put `library.entries[entry]`, a track or an album, or with `None`
    /// the track playing, into the made list `list`, or take it out if it
    /// is all there. [`crate::Ui::kept`] answers.
    Keep {
        list: u8,
        entry: Option<usize>,
    },
    TogglePause,
    Next,
    Prev,
    /// Seek by this many seconds.
    Seek(i16),
    /// Seek to the start of the lyric line this many after the one playing
    /// (before it when negative).
    SeekLine(i8),
    Volume(i8),
    /// Commit preset list row `row` (0 for Off).
    SetEq(usize),
    /// Play row `row` for now, to hear it; [`Command::RestoreEq`] or
    /// [`Command::SetEq`] follows.
    AuditionEq(usize),
    /// Play what is committed again.
    RestoreEq,
    EditEq(EqEdit),
    /// Hear the EQ off (true) or on, to compare.
    CompareEq(bool),
    SetDacFilter(DacFilter),
    SetGain(bool),
    SetBalance(i8),
    SetCrossfeed(Crossfeed),
    SetPower(PowerProfile),
    SetMenu(Ground),
    SetPlayer(Ground),
    SetFocus(bool),
    SetMotion(bool),
    /// Power has been tapped into a mode: keep it.
    Taught(u8),
    SetVisualizer(bool),
    /// Switch off after this many minutes, or never with 0.
    SetSleep(u16),
    SetPlayMode(PlayMode),
    /// Every song shuffled, from any one of them; the play mode is Shuffle
    /// after it.
    ShuffleAll,
    SetBtAutoOff(BtAutoOff),
    ToggleBluetooth,
    /// Start (true) or stop a scan for devices to pair.
    BtScan(bool),
    /// Pair with the scan's device `i`.
    BtPair(usize),
    /// Connect to the saved device now.
    BtReconnect,
    /// Drop the link and the saved device.
    BtForget,
    SetClock(ClockSet),
    SetClock24(bool),
    /// Run the self-check again.
    SelfCheck,
    /// Queue `library.entries[entry]`, a track or an album, or with `None`
    /// the track playing: at the queue's head when `next` ("Play next"),
    /// else at its tail ("Up next").
    Enqueue {
        entry: Option<usize>,
        next: bool,
    },
    /// Take row `i` of [`AppState::queue`], a queued one, out of it.
    Unqueue(usize),
    /// Play row `i` of [`AppState::queue`] now, what else was queued after
    /// it.
    PlayAhead(usize),
}

impl AppState<'_> {
    /// Albums show as a shelf: a constant with one of the two features.
    #[inline(always)]
    pub fn shelved(&self) -> bool {
        cfg!(feature = "shelf") && (self.shelf || !cfg!(feature = "grid"))
    }
}
