//! The simulator's stand-in for the rest of the firmware: a small library,
//! tracks with and without tags and covers, presets and playlists, and the
//! effect of each `Command` on them.

use neo_ui::state::{
    AppState, Battery, BtAutoOff, Command, Cover, DacFilter, Entry, EntryKind, EqPreset, EqSource,
    Folder, NowPlaying, PlayMode, Playlist, PlaylistStats, PowerProfile, Settings, Theme,
    sort_entries,
};

pub struct Track {
    pub file: &'static str,
    pub title: Option<&'static str>,
    pub artist: Option<&'static str>,
    pub album: Option<&'static str>,
    pub format: &'static str,
    pub rate: u32,
    pub bits: u8,
    pub kbps: u32,
    pub size: u64,
    pub duration_ms: u32,
    pub cover: Option<usize>,
}

pub struct Item {
    pub kind: EntryKind,
    pub file: &'static str,
    pub title: Option<&'static str>,
    /// A folder index for folders and playlists, a track index for tracks.
    pub target: usize,
}

pub struct FolderData {
    pub title: &'static str,
    pub items: Vec<Item>,
}

pub struct Sim {
    pub theme: Theme,
    pub clock: Option<(u8, u8)>,
    pub battery: Battery,
    pub headphones: bool,
    pub bluetooth: bool,
    pub settings: Settings,
    pub tracks: Vec<Track>,
    pub covers: Vec<(u16, u16, Vec<u16>)>,
    pub folders: Vec<FolderData>,
    pub path: Vec<usize>,
    pub playing: Option<usize>,
    pub paused: bool,
    pub elapsed_ms: u32,
    pub no_art: bool,
    pub eq: Vec<EqPreset<'static>>,
    pub playlists: Vec<Playlist<'static>>,
    /// The folder each playlist opens as.
    pub playlist_folders: Vec<usize>,
    entries: Vec<Entry<'static>>,
}

type Names = (
    &'static str,
    Option<&'static str>,
    Option<&'static str>,
    Option<&'static str>,
);

/// A four-minute track: (file, title, artist, album), its codec label,
/// (rate, bits, kbps), its size and its cover.
const fn track(
    (file, title, artist, album): Names,
    format: &'static str,
    (rate, bits, kbps): (u32, u8, u32),
    size: u64,
    cover: Option<usize>,
) -> Track {
    let duration_ms = 240_000;
    Track {
        file,
        title,
        artist,
        album,
        format,
        rate,
        bits,
        kbps,
        size,
        duration_ms,
        cover,
    }
}

fn item(kind: EntryKind, file: &'static str, title: Option<&'static str>, target: usize) -> Item {
    Item {
        kind,
        file,
        title,
        target,
    }
}

const DEMO: &str = "Demonstration Ensemble";

/// The AutoEQ case `neo_eq`'s own tests fit: Sennheiser HD 600.
fn autoeq_hd600() -> ([i16; 31], u16) {
    let cases = include_str!("../../eq/tests/fit_cases.txt");
    let curve = cases
        .split("case HD 600\ncurve ")
        .nth(1)
        .and_then(|rest| rest.lines().next())
        .expect("HD 600 case");
    let mut points = vec![
        neo_eq::Point {
            freq: 0.0,
            gain: 0.0
        };
        1024
    ];
    let points = neo_eq::parse_curve(curve, &mut points).expect("curve parses");
    let mut designed = neo_eq::fit::Designed::new();
    let mut work = Box::new(neo_eq::Workspace::new());
    let fit = neo_eq::fit(points, &mut designed, &mut work);
    (
        fit.gains.map(|g| i16::from(g) * 10),
        (fit.rms_db * 10.0).round() as u16,
    )
}

fn gains(points: [i16; 31]) -> [i16; 31] {
    points.map(|g| g * 10)
}

impl Sim {
    pub fn new() -> Self {
        let tracks = vec![
            track(
                (
                    "01 Ember Skyline.flac",
                    Some("Ember Skyline"),
                    Some(DEMO),
                    Some("Horizons"),
                ),
                "FLAC",
                (96_000, 24, 2_304),
                69_120_000,
                Some(0),
            ),
            track(
                (
                    "02 Low Tide.mp3",
                    Some("Low Tide"),
                    Some(DEMO),
                    Some("Horizons"),
                ),
                "MP3",
                (44_100, 0, 320),
                9_600_000,
                Some(1),
            ),
            track(
                ("03 Prism.opus", Some("Prism"), Some(DEMO), Some("Horizons")),
                "OPUS",
                (48_000, 0, 160),
                4_800_000,
                Some(2),
            ),
            track(
                ("Untitled.wav", None, None, None),
                "WAV",
                (44_100, 16, 1_411),
                42_336_000,
                None,
            ),
            track(
                (
                    "04 A Very Long Title That Has To Scroll Across The Player.flac",
                    Some("A Very Long Title That Has To Scroll Across The Player"),
                    Some(DEMO),
                    Some("Horizons"),
                ),
                "FLAC",
                (44_100, 16, 980),
                29_400_000,
                Some(3),
            ),
            track(
                ("Время.mp3", Some("Время"), Some("Ансамбль"), None),
                "MP3",
                (44_100, 0, 256),
                7_680_000,
                Some(1),
            ),
            track(
                ("東京.flac", Some("東京の夜"), Some("デモ"), None),
                "FLAC",
                (48_000, 24, 2_100),
                63_000_000,
                Some(2),
            ),
        ];
        let blue = |n: &'static str, title| item(EntryKind::Track, n, title, 3);
        let folders = vec![
            FolderData {
                title: "Music",
                items: vec![
                    item(EntryKind::Folder, "Horizons", None, 1),
                    item(EntryKind::Folder, "Kind of Blue", None, 2),
                    item(EntryKind::Playlist, "Road trip.m3u8", None, 3),
                    item(EntryKind::Track, "Untitled.wav", None, 3),
                    item(EntryKind::Track, "Track 10.mp3", None, 3),
                    item(EntryKind::Track, "Track 2.mp3", None, 3),
                    item(EntryKind::Track, "Café del Mar.mp3", None, 3),
                    item(EntryKind::Track, "Naïve Melody.flac", None, 3),
                    item(EntryKind::Track, "Dvořák - Largo.ogg", None, 3),
                    item(EntryKind::Track, "Łódź Nocturne.opus", None, 3),
                    item(EntryKind::Track, "Время.mp3", Some("Время"), 5),
                    item(EntryKind::Track, "東京.flac", Some("東京の夜"), 6),
                ],
            },
            FolderData {
                title: "Horizons",
                items: vec![
                    item(
                        EntryKind::Track,
                        "01 Ember Skyline.flac",
                        Some("Ember Skyline"),
                        0,
                    ),
                    item(EntryKind::Track, "02 Low Tide.mp3", Some("Low Tide"), 1),
                    item(EntryKind::Track, "03 Prism.opus", Some("Prism"), 2),
                    item(
                        EntryKind::Track,
                        "04 A Very Long Title That Has To Scroll Across The Player.flac",
                        Some("A Very Long Title That Has To Scroll Across The Player"),
                        4,
                    ),
                ],
            },
            FolderData {
                title: "Kind of Blue",
                items: vec![
                    blue("01 So What.flac", None),
                    blue("02 Freddie Freeloader.flac", None),
                    blue("03 Blue in Green.flac", None),
                    blue("04 All Blues.flac", None),
                    blue("05 Flamenco Sketches.flac", None),
                ],
            },
            FolderData {
                title: "Road trip",
                items: vec![
                    item(EntryKind::Track, "02 Low Tide.mp3", Some("Low Tide"), 1),
                    item(
                        EntryKind::Track,
                        "01 Ember Skyline.flac",
                        Some("Ember Skyline"),
                        0,
                    ),
                    item(EntryKind::Track, "03 Prism.opus", Some("Prism"), 2),
                ],
            },
        ];
        let (hd600, rms) = autoeq_hd600();
        let preset = |name, source, gains| EqPreset {
            name,
            source,
            gains,
        };
        let eq = vec![
            preset("Flat", EqSource::BuiltIn, [0; 31]),
            preset(
                "Bass boost",
                EqSource::BuiltIn,
                gains([
                    6, 6, 6, 6, 5, 5, 4, 3, 2, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                    0, 0, 0, 0, 0,
                ]),
            ),
            preset(
                "Vocal",
                EqSource::BuiltIn,
                gains([
                    -3, -3, -2, -2, -1, -1, 0, 0, 0, 0, 0, 1, 2, 3, 3, 4, 4, 3, 3, 2, 1, 1, 0, 0,
                    0, 0, -1, -1, -2, -2, -2,
                ]),
            ),
            preset(
                "Sennheiser HD 600",
                EqSource::AutoEq { rms_tenths: rms },
                hd600,
            ),
            preset(
                "Treble lift",
                EqSource::BuiltIn,
                gains([
                    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 2, 2, 3, 3,
                    4, 4, 4, 4, 4,
                ]),
            ),
        ];
        let stats = |entries, resolved, missing| PlaylistStats {
            entries,
            resolved,
            missing,
            urls: 0,
            refused: 0,
        };
        let playlists = vec![
            Playlist {
                name: "Road trip",
                stats: stats(4, 3, 1),
            },
            Playlist {
                name: "Late night",
                stats: stats(12, 12, 0),
            },
        ];
        let mut sim = Sim {
            theme: Theme::Dark,
            clock: Some((9, 41)),
            battery: Battery {
                percent: 72,
                charging: false,
            },
            headphones: true,
            bluetooth: false,
            settings: Settings {
                eq: 0,
                dac_filter: DacFilter::FastLowLatency,
                power: PowerProfile::Balanced.values(),
                theater: true,
                focus: true,
                play_mode: PlayMode::All,
                bt_auto_off: BtAutoOff::Min10,
            },
            tracks,
            covers: crate::covers::all(),
            folders,
            path: vec![0],
            playing: None,
            paused: false,
            elapsed_ms: 72_000,
            no_art: false,
            eq,
            playlists,
            playlist_folders: vec![3, 2],
            entries: Vec::new(),
        };
        for f in &mut sim.folders {
            sort_items(&mut f.items);
        }
        sim.refresh();
        sim
    }

    fn refresh(&mut self) {
        let folder = &self.folders[*self.path.last().unwrap()];
        self.entries = folder
            .items
            .iter()
            .map(|i| Entry {
                kind: i.kind,
                file_name: i.file,
                title: i.title,
            })
            .collect();
    }

    pub fn state(&self) -> AppState<'_> {
        let playing = self.playing.map(|i| {
            let t = &self.tracks[i];
            NowPlaying {
                track: i as u32,
                file_name: t.file,
                title: t.title,
                artist: t.artist,
                album: t.album,
                format: t.format,
                sample_rate: t.rate,
                bits: t.bits,
                bitrate_kbps: t.kbps,
                size_bytes: t.size,
                elapsed_ms: self.elapsed_ms,
                duration_ms: t.duration_ms,
                playing: !self.paused,
                cover: t.cover.filter(|_| !self.no_art).map(|c| {
                    let (width, height, ref pixels) = self.covers[c];
                    Cover {
                        width,
                        height,
                        pixels,
                    }
                }),
            }
        });
        AppState {
            theme: self.theme,
            clock: self.clock,
            battery: self.battery,
            headphones: self.headphones,
            bluetooth: self.bluetooth,
            library: Folder {
                title: self.folders[*self.path.last().unwrap()].title,
                depth: (self.path.len() - 1) as u8,
                entries: &self.entries,
            },
            playing,
            settings: self.settings,
            eq_presets: &self.eq,
            playlists: &self.playlists,
        }
    }

    pub fn apply(&mut self, cmd: Command) {
        let s = &mut self.settings;
        match cmd {
            Command::OpenEntry(i) => {
                let Some(it) = self.folders[*self.path.last().unwrap()].items.get(i) else {
                    return;
                };
                match it.kind {
                    EntryKind::Track => {
                        self.playing = Some(it.target);
                        self.paused = false;
                        self.elapsed_ms = 0;
                    }
                    _ => self.path.push(it.target),
                }
            }
            Command::ParentFolder => {
                if self.path.len() > 1 {
                    self.path.pop();
                }
            }
            Command::BrowseRoot => self.path.truncate(1),
            Command::OpenPlaylist(i) => {
                if let Some(&folder) = self.playlist_folders.get(i) {
                    self.path.truncate(1);
                    self.path.push(folder);
                }
            }
            Command::TogglePause => self.paused = !self.paused,
            Command::Next | Command::Prev => {
                if let Some(p) = self.playing {
                    let n = self.tracks.len();
                    self.playing = Some(if cmd == Command::Next {
                        (p + 1) % n
                    } else {
                        (p + n - 1) % n
                    });
                    self.elapsed_ms = 0;
                }
            }
            Command::Seek(s) => {
                self.elapsed_ms = (self.elapsed_ms as i64 + i64::from(s) * 1000).max(0) as u32
            }
            Command::Volume(_) => {}
            Command::SetEq(i) => s.eq = i,
            Command::SetDacFilter(f) => s.dac_filter = f,
            Command::SetPower(p) => s.power = p.values(),
            Command::SetTheme(t) => self.theme = t,
            Command::SetTheater(on) => s.theater = on,
            Command::SetFocus(on) => s.focus = on,
            Command::SetPlayMode(m) => s.play_mode = m,
            Command::SetBtAutoOff(v) => s.bt_auto_off = v,
            Command::ToggleBluetooth => self.bluetooth = !self.bluetooth,
        }
        self.refresh();
    }
}

impl Default for Sim {
    fn default() -> Self {
        Self::new()
    }
}

/// Orders a folder the way the device will: `neo_ui::state::sort_entries`.
fn sort_items(items: &mut Vec<Item>) {
    let mut views: Vec<Entry> = items
        .iter()
        .map(|i| Entry {
            kind: i.kind,
            file_name: i.file,
            title: i.title,
        })
        .collect();
    sort_entries(&mut views);
    let mut sorted = Vec::with_capacity(items.len());
    for v in views {
        let at = items.iter().position(|i| i.file == v.file_name).unwrap();
        sorted.push(items.remove(at));
    }
    *items = sorted;
}
