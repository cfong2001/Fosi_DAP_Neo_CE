//! The simulator's stand-in for the rest of the firmware: a small library,
//! tracks with and without tags and covers, presets and playlists, and the
//! effect of each `Command` on them.

use neo_eq::presets::{self, Bank, Choice};
use neo_eq::response;
use neo_ui::scene::BARS;
use neo_ui::state::{
    AppState, Auto, Battery, BtAutoOff, BtLink, BtView, Command, Cover, Crossfeed, DacFilter,
    Entry, EntryKind, EqEdit, EqView, Folder, Grid, Ground, LYRIC_BYTES, LYRIC_WINDOW, Lyrics,
    NowPlaying, PlayMode, Playlist, PlaylistStats, PowerProfile, QUEUE, SelfCheck, Settings,
    Sleeve, Small, Tag, VOLUME_MAX, natural, sort_entries,
};
use neo_ui::ui::EqShown;
use neo_ui::ui::{FAVOURITES, LISTS};

/// The equalizer as the device keeps it (device/src/view.rs): what plays
/// and its name, the listener's presets, and the card's own curve.
#[derive(Clone, Debug)]
pub struct SimEq {
    pub on: bool,
    pub gains: [i16; 31],
    /// Fixed preamp in tenths of a dB, `None` for automatic.
    pub preamp: Option<i16>,
    pub bank: Bank,
    pub choice: Choice,
    /// The curve the card's settings held, a row while no preset has it.
    pub card: [i16; 31],
    /// What the graph shows, as the device computes it.
    curve: Vec<i16>,
    shown_preamp: i16,
    names: Vec<&'static str>,
}

impl SimEq {
    fn new() -> Self {
        SimEq {
            on: false,
            gains: [0; 31],
            preamp: None,
            bank: Bank::EMPTY,
            choice: Choice::Off,
            card: [0; 31],
            curve: vec![0; response::GRAPH],
            shown_preamp: 0,
            names: Vec::new(),
        }
    }

    /// The card's curve has a row.
    fn card_row(&self) -> bool {
        self.card != [0; 31] && self.bank.choose(true, &self.card, None) == Choice::Card
    }

    /// Commits row `row`.
    pub fn set_row(&mut self, row: usize) {
        if let Some(c) = self.bank.choice(row, self.card_row()) {
            self.choice = c;
            self.on = c != Choice::Off;
            if self.on {
                self.gains = self.bank.gains(c, &self.card);
            }
        }
    }

    fn edit(&mut self, e: EqEdit) {
        let mut g = if self.on { self.gains } else { [0; 31] };
        match e {
            EqEdit::Band(b, d) => {
                let b = usize::from(b).min(30);
                g[b] = (g[b] + d).clamp(-neo_eq::MAX_GAIN, neo_eq::MAX_GAIN);
            }
            EqEdit::Tone(s, d) => presets::tone(&mut g, usize::from(s), d),
            EqEdit::Preamp(p) => {
                self.preamp = p;
                return;
            }
            EqEdit::Flat => g = [0; 31],
            EqEdit::Delete => {
                if let Choice::Custom(s) = self.choice {
                    self.bank.remove(s);
                }
                (self.choice, self.on) = (Choice::Off, false);
                return;
            }
        }
        self.choice = self.bank.edit(self.choice, &g);
        if self.choice == Choice::Card {
            self.card = g;
        }
        (self.gains, self.on) = (g, true);
    }

    /// What the EQ screens show for `shown` at `rate`.
    fn prepare(&mut self, shown: Option<EqShown>, rate: u32) {
        let card = self.card_row();
        self.names = presets::NAMES.to_vec();
        for i in 0..self.bank.len() {
            let c = Choice::Custom(self.bank.nth(i).unwrap() as u8);
            self.names.push(leak(self.bank.name(c).unwrap()));
        }
        if card {
            self.names.push("Card EQ");
        }
        let gains = match shown {
            Some(EqShown::Row(r)) => match self.bank.choice(r, card) {
                Some(c) => self.bank.gains(c, &self.card),
                None => self.playing(),
            },
            _ => self.playing(),
        };
        let mut g = [0; response::GRAPH];
        let peak = response::graph(&gains, rate, &mut g);
        self.curve = g.to_vec();
        self.shown_preamp = self.preamp.unwrap_or(response::auto_preamp(peak));
    }

    fn playing(&self) -> [i16; 31] {
        if self.on { self.gains } else { [0; 31] }
    }

    fn view(&self) -> EqView<'_> {
        EqView {
            presets: &self.names,
            customs: self.bank.len(),
            committed: self.bank.row(self.choice).min(self.names.len()),
            curve: &self.curve,
            preamp: self.shown_preamp,
            preamp_auto: self.preamp.is_none(),
            name: if self.on {
                self.bank.name(self.choice).map_or("Card EQ", |n| match n {
                    "card" => "Card EQ",
                    n => n,
                })
            } else {
                "Off"
            },
            gains: self.playing(),
            custom: matches!(self.choice, Choice::Custom(_)),
        }
    }
}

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
    /// An index into [`Sim::lyrics`].
    pub lyrics: Option<usize>,
    /// None: [`Sim::names`] gives it one.
    pub genre: Option<&'static str>,
}

/// A track's lyrics as the device holds them: the table its parser makes
/// from the same bytes, within the device's limits, and each line's text
/// decoded as the device decodes the lines it shows.
pub struct SimLyrics {
    pub parsed: neo_lyrics::Lyrics,
    pub lines: Vec<neo_lyrics::Line>,
    pub texts: Vec<&'static str>,
}

impl SimLyrics {
    /// Parses a sidecar `.lrc` file's bytes.
    pub fn new(src: &[u8]) -> Self {
        let size = (src.len() as u32).min(neo_lyrics::MAX_FILE);
        let mut lines = vec![neo_lyrics::Line::default(); neo_lyrics::LINES];
        let parsed = neo_lyrics::read(
            neo_lyrics::Format::Lrc,
            None,
            size,
            &mut lines,
            |at, buf| {
                let n = buf.len().min(src.len() - at as usize);
                buf[..n].copy_from_slice(&src[at as usize..][..n]);
                n
            },
        );
        lines.truncate(parsed.len);
        let texts = lines
            .iter()
            .map(|l| {
                let mut out = [0u8; LYRIC_BYTES];
                let raw = &src[l.at() as usize..][..l.len()];
                leak(neo_lyrics::decode(raw, parsed.encoding, &mut out))
            })
            .collect();
        Self {
            parsed,
            lines,
            texts,
        }
    }

    /// What an app state shows `elapsed_ms` into a track of `duration_ms`.
    pub fn view(&self, elapsed_ms: u32, duration_ms: u32) -> Lyrics<'static> {
        let current = self.parsed.find(&self.lines, elapsed_ms, duration_ms);
        let first = Lyrics::window(current);
        let mut lines = [""; LYRIC_WINDOW];
        for (k, slot) in lines.iter_mut().enumerate() {
            *slot = self.texts.get(first + k).copied().unwrap_or("");
        }
        Lyrics {
            len: self.parsed.len,
            current,
            first,
            lines,
        }
    }
}

#[derive(Clone)]
pub struct Item {
    pub kind: EntryKind,
    pub file: &'static str,
    pub title: Option<&'static str>,
    pub sub: Option<&'static str>,
    /// A folder index for folders and playlists, a track index for tracks,
    /// a place in its list for what the tags name.
    pub target: usize,
}

pub struct FolderData {
    pub title: &'static str,
    pub items: Vec<Item>,
}

pub struct Sim {
    pub clock: Option<(u8, u8)>,
    pub date: Option<(u16, u8, u8)>,
    pub battery: Option<Battery>,
    pub headphones: bool,
    pub bluetooth: bool,
    /// The link while Bluetooth is on, the saved device, and a scan.
    pub bt_link: BtLink,
    /// The Self-check screen's results, and the code a run gives them.
    pub check: SelfCheck,
    pub check_code: [u16; 5],
    /// What a DAC session counted, for the self-check's last line.
    pub check_usb_audio: Option<neo_ui::state::UsbAudio>,
    pub volume: u8,
    /// Commands that are not the menus' to do, until someone takes them.
    pub asked: Vec<Command>,
    pub sleep: Option<u16>,
    pub spectrum: [u8; BARS],
    pub bt_device: Option<&'static str>,
    pub bt_found: Vec<&'static str>,
    pub bt_scanning: bool,
    pub settings: Settings,
    pub tracks: Vec<Track>,
    pub covers: Vec<Cover<'static>>,
    pub folders: Vec<FolderData>,
    pub path: Vec<usize>,
    /// The list that fills itself being browsed, instead of `path`'s folder.
    pub auto: Option<Auto>,
    /// The list of what the tags name being browsed, and the rows opened
    /// in it.
    pub tags: Option<(Tag, Vec<Item>)>,
    /// The album listed was opened from the player, not from a list.
    pub direct: bool,
    /// The tracks marked, and whether the card can keep them.
    pub favourites: Option<Vec<usize>>,
    /// The lists made on the player, and whether the one being added to has
    /// what is selected.
    pub made: [Vec<usize>; 8],
    pub has: Option<bool>,
    pub playing: Option<usize>,
    pub paused: bool,
    pub elapsed_ms: u32,
    pub no_art: bool,
    pub lyrics: Vec<SimLyrics>,
    /// The screen needs the words, as at the last [`Sim::prepare`].
    words: bool,
    pub eq: SimEq,
    pub playlists: Vec<Playlist<'static>>,
    /// The folder each playlist opens as.
    pub playlist_folders: Vec<usize>,
    /// How deep `path` was with the playlist opened, 0 for none.
    playlist: usize,
    /// Tracks queued to play next, in turn.
    pub queue: Vec<usize>,
    /// The list on show ([`Sim::items`]) since the last command.
    listed: Vec<Item>,
    /// The tracks [`Sim::counts`] counted last, and its answer.
    counted: std::cell::Cell<(usize, [u16; 4])>,
    /// What plays in turn, the list a track was chosen in, and the place in it
    /// of the track that plays or that a queued one followed.
    pub order: Vec<usize>,
    pub base: usize,
    /// Each cover as the album grid's tile, and the tiles of the rows
    /// browsed, when those are albums.
    /// The albums stand as a shelf, not a grid.
    pub shelf: bool,
    /// What the shelf draws of each cover.
    sleeves: Vec<Record>,
    tiles: Vec<Vec<u8>>,
    grid: Option<Vec<Option<usize>>>,
    entries: Vec<Entry<'static>>,
    queued: Vec<Entry<'static>>,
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
        lyrics: None,
        genre: None,
    }
}

fn item(kind: EntryKind, file: &'static str, title: Option<&'static str>, target: usize) -> Item {
    Item {
        kind,
        file,
        title,
        sub: None,
        target,
    }
}

const DEMO: &str = "Demonstration Ensemble";

/// The AutoEQ case `neo_eq`'s own tests fit: Sennheiser HD 600.
fn autoeq_hd600() -> [i16; 31] {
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
    fit.gains.map(|g| i16::from(g) * 10)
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
                title: "Folders",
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
        // The card's own curve: the AutoEQ fit neo_eq's tests make for
        // the Sennheiser HD 600.
        let mut eq = SimEq::new();
        eq.card = autoeq_hd600();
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
            clock: Some((9, 41)),
            date: Some((2026, 12, 4)),
            battery: Some(Battery {
                percent: 72,
                charging: false,
            }),
            headphones: true,
            bluetooth: false,
            bt_link: BtLink::Idle,
            check: SelfCheck::default(),
            check_usb_audio: None,
            // A healthy player: every check passed, 3,912 mV, Bluetooth's
            // banner 12 bytes, the DAC's power register 0x81, no USB cable,
            // headphones in.
            check_code: [0x556D, 3_912, 0x7C81, 0, 0],
            bt_device: None,
            bt_found: Vec::new(),
            bt_scanning: false,
            settings: Settings {
                dac_filter: DacFilter::FastLowLatency,
                power: PowerProfile::Balanced.values(),
                menu: Ground::Dark,
                player: Ground::Theater,
                focus: true,
                play_mode: PlayMode::All,
                bt_auto_off: BtAutoOff::Min10,
                gain_high: false,
                balance: 0,
                crossfeed: Crossfeed::Off,
                clock_24h: true,
                motion: false,
                visualizer: true,
                // The demo's listener has found Power; `taught off` for one
                // who has not.
                taught: 2,
            },
            tracks,
            covers: crate::covers::all()
                .into_iter()
                .enumerate()
                .map(|(i, (w, h, px))| fitted(w, h, px, i as u32))
                .collect(),
            folders,
            path: vec![0],
            playing: None,
            paused: false,
            elapsed_ms: 72_000,
            no_art: false,
            lyrics: Vec::new(),
            words: false,
            eq,
            playlists,
            playlist_folders: vec![3, 2],
            playlist: 0,
            queue: Vec::new(),
            listed: Vec::new(),
            counted: Default::default(),
            order: Vec::new(),
            base: 0,
            auto: None,
            tags: None,
            direct: false,
            favourites: Some(Vec::new()),
            made: Default::default(),
            has: None,
            shelf: false,
            sleeves: crate::covers::all()
                .iter()
                .map(|(w, h, px)| Record::of(px, *w, *h))
                .collect(),
            tiles: crate::covers::all()
                .iter()
                .map(|(w, h, px)| tile_of(px, *w, *h))
                .collect(),
            grid: None,
            entries: Vec::new(),
            queued: Vec::new(),
            volume: 50,
            asked: Vec::new(),
            sleep: None,
            spectrum: [0; BARS],
        };
        for f in &mut sim.folders {
            sort_items(&mut f.items);
        }
        sim.refresh();
        sim
    }

    /// The rows browsed: a folder's, or a list's tracks.
    fn items(&self) -> Vec<Item> {
        let of = |tracks: &mut dyn Iterator<Item = usize>| {
            tracks
                .map(|t| {
                    let track = &self.tracks[t];
                    item(EntryKind::Track, track.file, track.title, t)
                })
                .collect()
        };
        if let Some((tag, opened)) = &self.tags {
            return self.tagged(*tag, opened);
        }
        match self.auto {
            None => self.folders[*self.path.last().unwrap()].items.clone(),
            Some(Auto::Favourites) => {
                let mut marked = self.favourites.clone().unwrap_or_default();
                marked.sort_unstable();
                of(&mut marked.into_iter())
            }
            // The demo's last tracks came last, and its first play most.
            Some(Auto::Recent) => of(&mut (0..self.tracks.len()).rev()),
            Some(Auto::Made(n)) => of(&mut self.made[usize::from(n)].iter().copied()),
            Some(Auto::Most) => of(&mut (0..self.tracks.len().min(4))),
        }
    }

    /// The tracks of a row: a track, or an album's.
    fn tracks_of(&self, it: &Item) -> Vec<usize> {
        match (it.kind, &self.tags) {
            (EntryKind::Track, _) => vec![it.target],
            (EntryKind::Album, Some((tag, _))) => {
                let of = self.tagged(*tag, std::slice::from_ref(it));
                of.iter().map(|it| it.target).collect()
            }
            _ => Vec::new(),
        }
    }

    /// The list on show is one of albums.
    pub fn albums(&self) -> bool {
        self.listed
            .first()
            .is_some_and(|it| it.kind == EntryKind::Album)
    }

    /// The cover of row `row` of the list on show: an album's is its first
    /// track's.
    pub fn cover_of(&self, row: usize) -> Option<usize> {
        let track = *self.tracks_of(self.listed.get(row)?).first()?;
        self.tracks[track].cover
    }

    /// Whether Add's destination has all of what is selected, once the
    /// wheel rests on it: the firmware's `REST_MS`.
    pub fn look(&mut self, ui: &neo_ui::Ui, now: u32) {
        let row = match ui.screen() {
            neo_ui::Screen::Browse => Some(usize::from(ui.level().cursor)),
            _ => None,
        };
        let rests = ui.scroll_elapsed(now) >= 120;
        self.has = ui.adding().filter(|_| rests).and_then(|dest| {
            let own = match dest.checked_sub(LISTS) {
                Some(list) => &self.made[usize::from(list)],
                None if dest == FAVOURITES => self.favourites.as_ref()?,
                None => return None,
            };
            let tracks = self.chosen(&self.items(), row);
            (!tracks.is_empty()).then(|| tracks.iter().all(|t| own.contains(t)))
        });
    }

    /// The tracks of row `entry` of `items`, or with `None` the one playing.
    fn chosen(&self, items: &[Item], entry: Option<usize>) -> Vec<usize> {
        match entry {
            Some(i) => items.get(i).map_or(Vec::new(), |it| self.tracks_of(it)),
            None => self.playing.into_iter().collect(),
        }
    }

    /// The list open is a playlist's.
    fn in_playlist(&self) -> bool {
        self.playlist == self.path.len()
    }

    /// The artist, album and title of the track added as number `t`.
    pub fn names_of(&self, t: usize) -> (String, String, String) {
        let t = &self.tracks[t];
        let own = |s: Option<&str>| s.unwrap_or("").to_string();
        (own(t.artist), own(t.album), own(t.title))
    }

    /// A track's artist, album, title and genre, as [`Tag::ALL`], empty for none:
    /// the demo's one named album is its Ambient one.
    fn names(&self, track: usize) -> [&'static str; 4] {
        let t = &self.tracks[track];
        let genre = t.genre.or(t.album.map(|_| "Ambient")).unwrap_or("");
        [
            t.artist.unwrap_or(""),
            t.album.unwrap_or(""),
            t.title.unwrap_or(t.file),
            genre,
        ]
    }

    /// The rows of the artists, albums or genres once `opened` were, as
    /// `neo_playback::catalog` lists them.
    fn tagged(&self, tag: Tag, opened: &[Item]) -> Vec<Item> {
        let shown = |t: Tag, name: &'static str| if name.is_empty() { t.unnamed() } else { name };
        let last = |a: &str, b: &str| a.is_empty().cmp(&b.is_empty()).then_with(|| natural(a, b));
        let group = opened.iter().find(|i| i.kind == EntryKind::Folder);
        let within = |t: &usize| {
            group.is_none_or(|g| self.names(*t)[tag as usize] == self.names(g.target)[tag as usize])
        };
        let mut tracks: Vec<usize> = (0..self.tracks.len()).filter(within).collect();
        if tag == Tag::Song {
            tracks.sort_by(|&a, &b| natural(self.names(a)[2], self.names(b)[2]));
            return tracks
                .into_iter()
                .map(|t| {
                    let track = &self.tracks[t];
                    item(EntryKind::Track, track.file, track.title, t)
                })
                .collect();
        }
        if let Some(album) = opened.iter().find(|i| i.kind == EntryKind::Album) {
            let of = |t: usize| [self.names(t)[0], self.names(t)[1]];
            tracks.retain(|&t| of(t) == of(album.target));
            return tracks
                .into_iter()
                .map(|t| {
                    item(
                        EntryKind::Track,
                        self.tracks[t].file,
                        self.tracks[t].title,
                        t,
                    )
                })
                .collect();
        }
        let albums = tag == Tag::Album || group.is_some();
        tracks.sort_by(|&a, &b| {
            let (a, b) = (self.names(a), self.names(b));
            let which = if albums { [1, 0] } else { [tag as usize; 2] };
            last(a[which[0]], b[which[0]]).then_with(|| last(a[which[1]], b[which[1]]))
        });
        tracks.dedup_by_key(|t| {
            let n = self.names(*t);
            if albums {
                [n[1], n[0]]
            } else {
                [n[tag as usize]; 2]
            }
        });
        tracks
            .into_iter()
            .map(|t| {
                let n = self.names(t);
                if albums {
                    Item {
                        sub: Some(shown(Tag::Artist, n[0])),
                        ..item(EntryKind::Album, shown(Tag::Album, n[1]), None, t)
                    }
                } else {
                    item(EntryKind::Folder, shown(tag, n[tag as usize]), None, t)
                }
            })
            .collect()
    }

    /// The playing track's row in the list shown.
    pub fn playing_row(&self) -> Option<usize> {
        let playing = self.playing?;
        self.items().iter().position(|it| it.target == playing)
    }

    /// How many artists, albums and genres there are, counted once.
    fn counts(&self) -> [u16; 4] {
        let (tracks, counts) = self.counted.get();
        if tracks == self.tracks.len() {
            return counts;
        }
        let counts = Tag::ALL.map(|t| self.tagged(t, &[]).len() as u16);
        self.counted.set((self.tracks.len(), counts));
        counts
    }

    pub(crate) fn refresh(&mut self) {
        self.listed = self.items();
        let items = &self.listed;
        let albums = items.iter().any(|i| i.kind == EntryKind::Album);
        self.grid = albums.then(|| {
            let cover = |i: &Item| self.tracks[i.target].cover.filter(|_| !self.no_art);
            items.iter().map(cover).collect()
        });
        let mixed = self.auto.is_some()
            || matches!(&self.tags, Some((Tag::Song, _)))
            || self.tags.is_none() && self.in_playlist();
        let artist = |t: usize| self.tracks[t].artist.filter(|_| mixed);
        self.entries = items
            .iter()
            .map(|i| Entry {
                kind: i.kind,
                file_name: i.file,
                title: i.title,
                sub: i
                    .sub
                    .or_else(|| (i.kind == EntryKind::Track).then(|| artist(i.target))?),
            })
            .collect();
        // The queue, then the rest in turn.
        let rest = self.order.get(self.base + 1..).unwrap_or(&[]);
        let rest = rest.iter().filter(|_| self.playing.is_some());
        self.queued = self
            .queue
            .iter()
            .chain(rest)
            .map(|&t| Entry {
                kind: EntryKind::Track,
                file_name: self.tracks[t].file,
                title: self.tracks[t].title,
                sub: self.tracks[t].artist,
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
                cover: t.cover.filter(|_| !self.no_art).map(|c| self.covers[c]),
                cover_pending: false,
                favourite: self.favourites.iter().flatten().any(|&f| f == i),
                lyrics: t
                    .lyrics
                    .filter(|_| self.words)
                    .map(|k| self.lyrics[k].view(self.elapsed_ms, t.duration_ms)),
            }
        });
        AppState {
            clock: self.clock,
            date: self.date,
            battery: self.battery,
            headphones: self.headphones,
            bluetooth: self.bluetooth,
            bt: BtView {
                link: if self.bluetooth {
                    self.bt_link
                } else {
                    BtLink::Off
                },
                device: self.bt_device,
                found: &self.bt_found,
                scanning: self.bt_scanning,
            },
            library: match (&self.tags, self.auto) {
                (Some((tag, opened)), _) => Folder {
                    mixed: *tag == Tag::Song,
                    grid: self.grid.is_some().then_some(Grid(self)),
                    record: opened
                        .last()
                        .filter(|i| i.kind == EntryKind::Album)
                        .map(|i| neo_ui::state::Record {
                            artist: self.tracks[i.target].artist.unwrap_or(""),
                            sleeve: self.tracks[i.target].cover.and_then(|c| self.record(c)),
                            tile: self.tile(self.tracks[i.target].cover),
                        }),
                    split: opened
                        .iter()
                        .all(|i| i.kind != EntryKind::Album)
                        .then_some(0),
                    ..Folder::whole(
                        opened.last().map_or(tag.name(), |i| i.file),
                        opened.len() as u8 - u8::from(self.direct),
                        &self.entries,
                    )
                },
                (None, Some(list)) => Folder {
                    split: None,
                    mixed: true,
                    ..Folder::whole(list.name(), 0, &self.entries)
                },
                (None, None) if self.in_playlist() => Folder {
                    split: None,
                    mixed: true,
                    ..Folder::whole(
                        self.folders[*self.path.last().unwrap()].title,
                        0,
                        &self.entries,
                    )
                },
                (None, None) => Folder::whole(
                    self.folders[*self.path.last().unwrap()].title,
                    (self.path.len() - 1) as u8,
                    &self.entries,
                ),
            },
            queue: Folder {
                mixed: true,
                split: None,
                ..Folder::whole("Up next", 0, &self.queued)
            },
            queued: self.queue.len(),
            shelf: self.shelf,
            playing,
            settings: self.settings,
            eq: self.eq.view(),
            playlists: &self.playlists,
            favourites: self.favourites.as_ref().map(|f| f.len() as u16),
            made: std::array::from_fn(|i| self.made[i].len() as u16),
            opened: match self.auto {
                Some(Auto::Made(list)) if self.tags.is_none() => Some(list),
                _ => None,
            },
            has: self.has,
            tags: Some(self.counts()),
            check: self.check,
            volume: self.volume,
            sleep_min: self.sleep,
            spectrum: self.spectrum,
        }
    }

    /// `ms` of sound, into the next track at the end of one.
    pub fn play(&mut self, ms: u32) {
        let Some(t) = self.playing.filter(|_| !self.paused) else {
            return;
        };
        self.elapsed_ms += ms;
        if self.elapsed_ms >= self.tracks[t].duration_ms {
            if self.settings.play_mode == PlayMode::One {
                self.elapsed_ms = 0;
            } else {
                self.apply(Command::Next);
            }
        }
    }

    fn tile(&self, cover: Option<usize>) -> Small<'_> {
        cover.map_or(Small::None, |c| Small::Tile(&self.tiles[c], c as u32))
    }

    fn record(&self, cover: usize) -> Option<Sleeve<'_>> {
        let r = &self.sleeves[cover];
        Some(Sleeve {
            spine: &r.spine,
            cover: Some(&r.cover),
            ground: r.ground,
            serial: cover as u32,
        })
    }

    /// Does what `cmd` asks; for a favourite, [`neo_ui::Ui::marked`]'s
    /// answer.
    pub fn apply(&mut self, cmd: Command) -> Option<Option<bool>> {
        let mut answer = None;
        let items = std::mem::take(&mut self.listed);
        let s = &mut self.settings;
        match cmd {
            Command::OpenEntry(i) => {
                let it = items.get(i)?;
                match it.kind {
                    EntryKind::Track => {
                        let tracks = |r: &[Item]| -> Vec<usize> {
                            let r = r.iter().filter(|it| it.kind == EntryKind::Track);
                            r.map(|it| it.target).collect()
                        };
                        self.order = tracks(&items);
                        self.base = tracks(&items[..i]).len();
                        self.playing = Some(it.target);
                        self.paused = false;
                        self.elapsed_ms = 0;
                    }
                    _ => match &mut self.tags {
                        Some((_, opened)) => opened.push(it.clone()),
                        None => {
                            self.path.push(it.target);
                            let list = it.kind == EntryKind::Playlist;
                            self.playlist = if list { self.path.len() } else { 0 };
                        }
                    },
                }
            }
            Command::ParentFolder => {
                if let Some((_, opened)) = &mut self.tags {
                    opened.pop();
                } else if self.path.len() > 1 {
                    self.path.pop();
                    self.playlist = 0;
                }
            }
            Command::BrowseRoot => {
                self.playlist = 0;
                (self.auto, self.tags) = (None, None);
                self.path.truncate(1);
            }
            Command::OpenTags(tag) => (self.tags, self.direct) = (Some((tag, Vec::new())), false),
            Command::OpenPlaying => {
                let played = self.playing.expect("a track plays");
                let album = self.names(played)[1];
                let albums = self.tagged(Tag::Album, &[]);
                let row = albums
                    .into_iter()
                    .find(|i| self.names(i.target)[1] == album);
                self.tags = Some((Tag::Album, row.into_iter().collect()));
                self.direct = true;
            }
            Command::OpenAuto(list) => (self.auto, self.tags) = (Some(list), None),
            Command::Favourite(entry) => {
                let tracks = self.chosen(&items, entry);
                let own = self.favourites.as_mut().filter(|_| !tracks.is_empty());
                self.has = own.map(|own| turn(own, tracks));
                answer = Some(self.has);
            }
            Command::OpenPlaylist(i) => {
                (self.auto, self.tags) = (None, None);
                if let Some(&folder) = self.playlist_folders.get(i) {
                    self.path.truncate(1);
                    self.path.push(folder);
                    self.playlist = 2;
                }
            }
            Command::TogglePause => self.paused = !self.paused,
            Command::Next | Command::Prev => {
                if let Some(p) = self.playing {
                    let n = self.order.len();
                    let round = s.play_mode != PlayMode::Once;
                    self.playing = match cmd {
                        Command::Next if !self.queue.is_empty() => Some(self.queue.remove(0)),
                        // The last track ends the list, unless it repeats.
                        Command::Next if self.base + 1 >= n && !round => None,
                        Command::Next => {
                            self.base = (self.base + 1) % n;
                            Some(self.order[self.base])
                        }
                        // Back from a queued track to the one it followed.
                        _ if p != self.order[self.base] => Some(self.order[self.base]),
                        _ => {
                            self.base = self.base.saturating_sub(1);
                            Some(self.order[self.base])
                        }
                    };
                    self.elapsed_ms = 0;
                }
            }
            Command::Keep { list, entry } => {
                let tracks = self.chosen(&items, entry);
                if tracks.is_empty() {
                    return None;
                }
                self.has = Some(turn(&mut self.made[usize::from(list)], tracks));
                answer = Some(self.has);
            }
            Command::Clear(list) => self.made[usize::from(list)].clear(),
            Command::Enqueue { entry, next } => {
                let tracks = self.chosen(&items, entry);
                let at = if next { 0 } else { self.queue.len() };
                let room = QUEUE - self.queue.len();
                self.queue.splice(at..at, tracks.into_iter().take(room));
            }
            Command::Unqueue(i) => {
                if i < self.queue.len() {
                    self.queue.remove(i);
                }
            }
            Command::PlayAhead(i) => {
                let queued = i < self.queue.len();
                let track = if queued {
                    self.queue.remove(i)
                } else {
                    self.base = (self.base + 1 + i - self.queue.len()).min(self.order.len() - 1);
                    self.order[self.base]
                };
                (self.playing, self.paused, self.elapsed_ms) = (Some(track), false, 0);
            }
            Command::SeekLine(steps) => {
                let track = &self.tracks[self.playing?];
                let lyrics = &self.lyrics[track.lyrics?];
                let (duration, elapsed) = (track.duration_ms, self.elapsed_ms);
                let at = lyrics.parsed.find(&lyrics.lines, elapsed, duration);
                let to = at.map_or(-1, |c| c as i32) + i32::from(steps);
                let to = to.clamp(0, lyrics.parsed.len as i32 - 1) as usize;
                self.elapsed_ms = lyrics.parsed.start(&lyrics.lines, to, duration);
            }
            Command::Seek(s) => {
                self.elapsed_ms = (self.elapsed_ms as i64 + i64::from(s) * 1000).max(0) as u32
            }
            Command::Volume(n) => {
                self.volume = self.volume.saturating_add_signed(n).min(VOLUME_MAX);
            }
            Command::SetSleep(m) => self.sleep = (m > 0).then_some(m),
            Command::SetEq(row) => self.eq.set_row(row),
            Command::EditEq(e) => self.eq.edit(e),
            // Sound only: nothing the screens show.
            Command::AuditionEq(_) | Command::RestoreEq | Command::CompareEq(_) => {}
            Command::SetDacFilter(f) => s.dac_filter = f,
            Command::SetPower(p) => s.power = p.values(),
            Command::SetMenu(g) => s.menu = g,
            Command::SetPlayer(g) => s.player = g,
            Command::SetFocus(on) => s.focus = on,
            Command::SetMotion(on) => s.motion = on,
            Command::SetVisualizer(on) => s.visualizer = on,
            Command::Taught(level) => s.taught = level,
            Command::SetGain(high) => s.gain_high = high,
            Command::SetBalance(b) => s.balance = b,
            Command::SetCrossfeed(c) => s.crossfeed = c,
            Command::SetPlayMode(m) => s.play_mode = m,
            Command::ShuffleAll => {
                s.play_mode = PlayMode::Shuffle;
                self.order = (0..self.tracks.len()).collect();
                (self.base, self.playing) = (0, Some(0));
                (self.paused, self.elapsed_ms) = (false, 0);
            }
            Command::SetBtAutoOff(v) => s.bt_auto_off = v,
            Command::ToggleBluetooth => {
                self.bluetooth = !self.bluetooth;
                self.bt_scanning = false;
                self.bt_link = if self.bt_device.is_some() {
                    BtLink::Connecting
                } else {
                    BtLink::Idle
                };
            }
            // The scan finds the demo's devices at once.
            Command::BtScan(on) => {
                self.bt_scanning = on;
                if on {
                    self.bt_found = vec!["Headphones", "Living room speaker", "Earbuds"];
                }
            }
            Command::BtPair(i) => {
                self.bt_device = self.bt_found.get(i).copied();
                (self.bt_link, self.bt_scanning) = (BtLink::Connecting, false);
            }
            Command::BtReconnect => self.bt_link = BtLink::Connecting,
            Command::BtForget => (self.bt_device, self.bt_link) = (None, BtLink::Idle),
            Command::SetClock(c) => {
                self.date = Some((c.year, c.month, c.day));
                self.clock = Some((c.hour, c.minute));
            }
            Command::SetClock24(on) => s.clock_24h = on,
            #[cfg(feature = "city")]
            Command::NewWorld | Command::City(_) => self.asked.push(cmd),
            Command::SelfCheck => {
                self.check = SelfCheck::from_code(self.check_code);
                self.check.usb_audio = self.check_usb_audio;
            }
        }
        self.refresh();
        answer
    }
}

/// Strings a script gives last as long as the run.
pub fn leak(s: &str) -> &'static str {
    Box::leak(s.to_string().into_boxed_str())
}

impl Sim {
    /// An empty card: a root folder titled `title`, no tracks, playlists or
    /// presets (the `world` command); `folder`, `track`, `playlist` and
    /// `preset` then fill it, as a device's card and settings would.
    pub fn clear_world(&mut self, title: &str) {
        self.tracks.clear();
        self.folders = vec![FolderData {
            title: leak(title),
            items: Vec::new(),
        }];
        self.path = vec![0];
        self.auto = None;
        self.favourites = Some(Vec::new());
        self.playing = None;
        self.queue.clear();
        self.eq = SimEq::new();
        self.playlists.clear();
        self.playlist_folders.clear();
        self.refresh();
    }

    /// The folder at `path` (`a/b`), made with its parents if new.
    fn folder_at(&mut self, path: &str) -> usize {
        let mut at = 0;
        for name in path.split('/').filter(|n| !n.is_empty()) {
            let found = self.folders[at]
                .items
                .iter()
                .find(|i| i.kind == EntryKind::Folder && i.file == name)
                .map(|i| i.target);
            at = match found {
                Some(f) => f,
                None => {
                    self.folders.push(FolderData {
                        title: leak(name),
                        items: Vec::new(),
                    });
                    let f = self.folders.len() - 1;
                    self.folders[at]
                        .items
                        .push(item(EntryKind::Folder, leak(name), None, f));
                    sort_items(&mut self.folders[at].items);
                    f
                }
            };
        }
        self.refresh();
        at
    }

    pub fn add_folder(&mut self, path: &str) {
        self.folder_at(path);
    }

    /// A track at `path`, with what the device would read for it.
    /// Reads `lyrics/<file>` for a track; returns its index.
    pub fn add_lyrics(&mut self, file: &str) -> Result<usize, String> {
        let path = crate::crate_dir().join("lyrics").join(file);
        let src = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(self.add_lyrics_text(&src))
    }

    pub fn add_lyrics_text(&mut self, src: &[u8]) -> usize {
        self.lyrics.push(SimLyrics::new(src));
        self.lyrics.len() - 1
    }

    pub fn add_track(&mut self, path: &str, track: Track) {
        let (dir, file) = path.rsplit_once('/').unwrap_or(("", path));
        let folder = self.folder_at(dir);
        let title = track.title;
        self.tracks.push(Track {
            file: leak(file),
            ..track
        });
        let index = self.tracks.len() - 1;
        self.folders[folder]
            .items
            .push(item(EntryKind::Track, leak(file), title, index));
        sort_items(&mut self.folders[folder].items);
        self.refresh();
    }

    /// A playlist file at `path`, listed as `name` with its import counts.
    pub fn add_playlist(&mut self, path: &str, name: &str, stats: PlaylistStats) {
        let (dir, file) = path.rsplit_once('/').unwrap_or(("", path));
        let folder = self.folder_at(dir);
        self.folders[folder]
            .items
            .push(item(EntryKind::Playlist, leak(file), None, folder));
        sort_items(&mut self.folders[folder].items);
        self.playlists.push(Playlist {
            name: leak(name),
            stats,
        });
        self.playlist_folders.push(folder);
        self.refresh();
    }

    /// One of the listener's presets, as `eq-custom-N` holds it.
    pub fn add_custom(&mut self, name: &str, gains: [i16; 31]) {
        let slot = self.eq.bank.add(Choice::Off, &gains).expect("a free slot");
        if let Some(c) = self.eq.bank.slots[usize::from(slot)].as_mut() {
            c.name = presets::Name::new(name);
        }
    }

    /// What the EQ screens show, for the interface's `shown`, at the
    /// playing track's rate (44.1 kHz with none), as the device has it.
    pub fn prepare(&mut self, ui: &neo_ui::Ui, now: u32) {
        self.words = ui.wants_words(self.settings.taught, now);
        let shown = ui.eq_shown();
        let rate = self.playing.map_or(44100, |t| self.tracks[t].rate);
        self.eq.prepare(shown, rate);
    }

    /// A cover decoded the way the device decodes one (neo-cover, to focus
    /// mode's box); returns its index for a track.
    pub fn add_cover(&mut self, jpeg: &[u8]) -> Result<usize, String> {
        struct Bytes<'a>(&'a [u8]);
        impl neo_cover::Host for Bytes<'_> {
            fn read(&mut self, buf: &mut [u8]) -> usize {
                let n = buf.len().min(self.0.len());
                buf[..n].copy_from_slice(&self.0[..n]);
                self.0 = &self.0[n..];
                n
            }
        }
        let mut scratch = Box::new(neo_cover::Scratch::new());
        let side = neo_core::tile::SIDE;
        let mut small = vec![0u16; side * side];
        let (w, h) = neo_cover::decode(&mut Bytes(jpeg), &mut scratch, &mut small, side as u16)
            .map_err(|e| format!("cover: {e:?}"))?;
        self.tiles.push(tile_of(&small, w, h));
        let mut pixels = vec![0u16; 190 * 190];
        let (w, h) = neo_cover::decode(&mut Bytes(jpeg), &mut scratch, &mut pixels, 190)
            .map_err(|e| format!("cover: {e:?}"))?;
        self.sleeves.push(Record::of(&pixels, w, h));
        let serial = self.covers.len() as u32;
        let art = neo_ui::screens::ART;
        let (w, h) =
            neo_cover::decode_shown(&mut Bytes(jpeg), &mut scratch, &mut pixels, art.w as u16)
                .map_err(|e| format!("cover: {e:?}"))?;
        let frame = scratch.decoder.frame();
        self.covers.push(if scratch.decoder.toned() {
            pixels.truncate(usize::from(w) * usize::from(h));
            Cover {
                width: w,
                height: h,
                pixels: pixels.leak(),
                frame,
                serial,
                fitted: Some(art),
            }
        } else {
            fitted(w, h, pixels, serial)
        });
        Ok(self.covers.len() - 1)
    }
}

impl neo_ui::state::Covers for Sim {
    fn small(&self, row: usize) -> Small<'_> {
        self.tile(self.grid.as_ref().and_then(|g| *g.get(row)?))
    }

    fn spot(&self, row: usize) -> Option<neo_ui::state::Spot> {
        let name = self.entries.get(row)?.label();
        let plays = self.playing.and_then(|t| self.tracks[t].album);
        Some(neo_ui::state::Spot {
            initial: neo_ui::state::Initial::of_utf8(name),
            plays: plays == Some(name),
        })
    }

    fn sleeve(&self, row: usize) -> Option<Sleeve<'_>> {
        self.record((*self.grid.as_ref()?.get(row)?)?)
    }
}

/// A cover as the device keeps it: fitted once to the player's box, and
/// every other size drawn from that.
fn fitted(w: u16, h: u16, mut pixels: Vec<u16>, serial: u32) -> Cover<'static> {
    let art = neo_ui::screens::ART;
    let frame = Cover::new(w, h, &pixels, serial).frame;
    let room = usize::from(art.w as u16) * usize::from(art.h as u16);
    pixels.resize(pixels.len().max(room), 0);
    let (w, h) = neo_ui::gfx::fit_cover(&mut pixels, w, h, art).expect("a cover that fits");
    pixels.truncate(usize::from(w) * usize::from(h));
    Cover {
        width: w,
        height: h,
        pixels: pixels.leak(),
        frame,
        serial,
        fitted: Some(art),
    }
}

/// A picture as the shelf draws it.
struct Record {
    spine: Vec<u8>,
    cover: Vec<u8>,
    ground: u16,
}

impl Record {
    fn of(pixels: &[u16], w: u16, h: u16) -> Self {
        use neo_core::tile::{SLEEVE, SLEEVE_BYTES, SPINE_BYTES, encode_square, spine};
        let mut cover = Box::new([0u8; SLEEVE_BYTES]);
        for row in 0..SLEEVE {
            encode_square(pixels, (w.into(), h.into()), row, &mut *cover);
        }
        let mut thin = [0u8; SPINE_BYTES];
        spine(&cover, &mut thin);
        Record {
            spine: thin.to_vec(),
            cover: cover.to_vec(),
            ground: Cover::new(w, h, pixels, 0).ground(),
        }
    }
}

/// A picture as the device keeps it for the album grid.
fn tile_of(pixels: &[u16], w: u16, h: u16) -> Vec<u8> {
    let mut out = Box::new([0u8; neo_core::tile::BYTES]);
    for row in 0..neo_core::tile::ROWS {
        neo_core::tile::encode(pixels, (w.into(), h.into()), row, &mut out);
    }
    out.to_vec()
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
            sub: i.sub,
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

/// Puts `tracks` in a list, or takes them out if it had them all: whether
/// it has them now.
fn turn(own: &mut Vec<usize>, tracks: Vec<usize>) -> bool {
    let all = tracks.iter().all(|t| own.contains(t));
    own.retain(|t| !(all && tracks.contains(t)));
    for t in tracks {
        if !all && !own.contains(&t) {
            own.push(t);
        }
    }
    !all
}
