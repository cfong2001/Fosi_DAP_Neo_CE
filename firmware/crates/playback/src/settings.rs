//! The player's settings as a small versioned text file on the card
//! (`/NEOCE.CFG`), so it can be read and fixed on a computer.
//!
//! The first line is `neo-settings 1`; a file with another version reads
//! as the defaults. Then one `key value` per line, in any order; unknown
//! keys and bad values keep their defaults, so older and newer firmware
//! share a file. The EQ that plays is `eq`, `eq-gains` and `eq-preamp`, as
//! before custom presets; `eq-preset` names the row it was chosen as, and
//! each custom preset is a line `eq-custom-N name: 31 gains`. [`Settings::write`] always writes every key, padded with
//! newlines to the length asked for, because the device rewrites the file
//! in place and never changes its size.

use crate::Repeat;
use crate::dsp::{Cross, EqSettings, Preamp, RgMode, RgSettings};
use crate::marks::Auto;
use neo_eq::presets::{Bank, Custom, Name, SLOTS};

pub const VERSION: u32 = 1;
const MAGIC: &str = "neo-settings";
/// Longest path kept: the last track, the chosen playlist.
pub const PATH: usize = 384;
/// The written text never needs more: three paths of 384 bytes, eight
/// custom presets of at most 192, the queue and the rest.
pub const MAX_BYTES: usize = 4096;

/// The made lists ([`Auto::Made`]) as the file names them.
const LISTS: [&str; crate::marks::MADE] = [
    "list-1", "list-2", "list-3", "list-4", "list-5", "list-6", "list-7", "list-8",
];

fn made(value: &str) -> Option<ScopeKind> {
    let n = LISTS.iter().position(|&l| l == value)?;
    Some(ScopeKind::Auto(Auto::Made(n as u8)))
}

/// What the play order holds; [`crate::library::Scope`] without the
/// index's record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScopeKind {
    All,
    /// Every song by its title.
    Songs,
    Folder,
    Album,
    Playlist,
    /// A list that fills itself: the favourites, say.
    Auto(Auto),
}

/// What a computer sees when the cable goes in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum UsbMode {
    /// The microSD card as a USB disk.
    #[default]
    Disk,
    /// A USB sound card, played through the player's DAC.
    Dac,
}

/// A path, cut at a character boundary to [`PATH`] bytes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Path {
    bytes: [u8; PATH],
    len: u16,
}

impl Path {
    pub const EMPTY: Path = Path {
        bytes: [0; PATH],
        len: 0,
    };

    pub fn new(text: &str) -> Path {
        let mut path = Path::EMPTY;
        let mut end = text.len().min(PATH);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        path.bytes[..end].copy_from_slice(&text.as_bytes()[..end]);
        path.len = end as u16;
        path
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..usize::from(self.len)]).unwrap_or("")
    }
}

impl core::fmt::Debug for Path {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{:?}", self.as_str())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    /// Stock's volume steps, 0 to 120.
    pub volume: u8,
    /// The Bluetooth headphones' own, in the same steps.
    pub bt_volume: u8,
    pub eq: EqSettings,
    /// The preset list's name for `eq` (`eq-preset`), which picks between
    /// presets with the same gains; empty when the file has none.
    pub eq_preset: Name,
    /// The listener's own presets.
    pub eq_bank: Bank,
    pub rg: RgSettings,
    /// `crossfeed off|light|medium|strong`; off by default.
    pub crossfeed: Cross,
    pub scope: ScopeKind,
    /// The playlist for [`ScopeKind::Playlist`].
    pub playlist: Path,
    pub shuffle: bool,
    pub repeat: Repeat,
    /// Pause when the headphones come out.
    pub jack_pause: bool,
    /// `usb-mode disk|dac`: what the player offers a computer, as the
    /// listener last chose it when the cable went in.
    pub usb_mode: UsbMode,
    /// `usb-eq on`: the EQ that plays also processes the USB stream in DAC
    /// mode; off by default.
    pub usb_eq: bool,
    /// Where playback stood: the track's path and the frame last heard.
    pub last: Path,
    pub last_frame: u64,
    /// How the shuffled order was made: its seed and the track it put
    /// first, so the same order comes back at power-on.
    pub order_seed: u32,
    pub order_first: Path,
    pub look: Look,
    /// The tracks queued to play after the current one.
    pub queue: Queued,
    /// The Bluetooth device last connected, which the module reconnects
    /// to: `bt-device 11:22:33:44:55:66 name`.
    pub bt_device: Option<BtDevice>,
}

/// A Bluetooth device's address and name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BtDevice {
    pub address: [u8; 6],
    pub name: Name,
}

/// `11:22:33:44:55:66 name`.
fn bt_device(value: &str) -> Option<BtDevice> {
    let (hex, name) = value.split_once(' ').unwrap_or((value, ""));
    let mut address = [0u8; 6];
    let mut parts = hex.split(':');
    for b in address.iter_mut() {
        *b = u8::from_str_radix(parts.next()?, 16).ok()?;
    }
    parts.next().is_none().then_some(BtDevice {
        address,
        name: Name::new(name),
    })
}

/// Tracks the listener queued ("Play next", "Add to queue"), at most this
/// many.
pub const QUEUE: usize = 32;

/// The queue, by library position, and the index those positions belong
/// to (the low word of its fingerprint): a rebuilt index numbers its
/// tracks afresh, so a queue for another index is dropped. The file has
/// it as `queue <index> <position>...`, written last and cut to fit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Queued {
    pub index: u32,
    len: u8,
    tracks: [u16; QUEUE],
}

impl Queued {
    pub const EMPTY: Queued = Queued {
        index: 0,
        len: 0,
        tracks: [0; QUEUE],
    };

    pub fn tracks(&self) -> &[u16] {
        &self.tracks[..usize::from(self.len)]
    }

    pub fn len(&self) -> usize {
        usize::from(self.len)
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn is_full(&self) -> bool {
        self.len() == QUEUE
    }

    /// Puts `position` at `i`; false when full or `i` is past the end.
    pub fn insert(&mut self, i: usize, position: u16) -> bool {
        let n = self.len();
        if n == QUEUE || i > n {
            return false;
        }
        self.tracks.copy_within(i..n, i + 1);
        self.tracks[i] = position;
        self.len += 1;
        true
    }

    /// Takes out the first `n` tracks (all of them, at most).
    pub fn drop_front(&mut self, n: usize) {
        let len = self.len();
        let n = n.min(len);
        self.tracks.copy_within(n..len, 0);
        self.len -= n as u8;
    }

    pub fn remove(&mut self, i: usize) -> Option<u16> {
        let len = self.len();
        let position = *self.tracks[..len].get(i)?;
        self.tracks.copy_within(i + 1..len, i);
        self.len -= 1;
        Some(position)
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }
}

/// The backgrounds' names in the file, in `neo_ui::state::Ground::ALL`
/// order.
pub const GROUNDS: [&str; 3] = ["dark", "light", "theater"];
const THEATER: u8 = 2;

/// What the interface keeps: theme, theater and focus mode, lyrics or
/// the cover on Now Playing, the DAC filter, gain and balance, the power
/// values and the Bluetooth auto-off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Look {
    /// `menu NAME`: the menus' background, an index into `GROUNDS`; dark
    /// by default.
    pub menu: u8,
    /// `player NAME`: the player's background; theater by default.
    pub player: u8,
    pub focus: bool,
    /// `lyrics on`, as earlier builds wrote it: kept so their files stay
    /// whole. Find on Now Playing shows the lyrics now.
    pub lyrics: bool,
    /// `neo_hal::dac::Filter::ALL` index.
    pub dac_filter: u8,
    /// `dac-gain high`: the DAC's 2 V output, for high-impedance
    /// headphones; low by default, as stock.
    pub dac_gain_high: bool,
    /// `balance N`, -12 (left louder) to 12, 0 centred: dB between the
    /// channels (`neo_hal::dac::Balance::from_offset`).
    pub balance: i8,
    pub brightness: u8,
    pub screen_off_s: u16,
    /// 0: never.
    pub power_off_min: u16,
    /// Minutes, 0 for never.
    pub bt_auto_off: u8,
    /// `bluetooth on`: the module is on; off by default.
    pub bluetooth: bool,
    /// `clock 12h`: the time with AM and PM; 24-hour by default.
    pub clock_24h: bool,
    /// `motion off`: the interface changes at once, with no animation; on
    /// by default.
    pub motion: bool,
    /// `visualizer off`: no spectrum in focus mode and on the lock screen;
    /// on by default.
    pub visualizer: bool,
    /// What the screen need not say any more. `taught on` (1): Power has
    /// been tapped into a mode. `taught words` (2): Find has also shown a
    /// song's words. `off` (0) where the file does not say.
    pub taught: u8,
    /// `world N`: the number the city's world is made from, 0 for the one
    /// the card was formatted with; `warmth N` and `rain N`, -100 to 100,
    /// choose what its land is.
    #[cfg(feature = "map")]
    pub world: (u32, i8, i8),
}

impl Default for Look {
    /// The interface's Balanced profile, theater and focus on.
    fn default() -> Self {
        Look {
            menu: 0,
            player: THEATER,
            focus: true,
            lyrics: false,
            dac_filter: 0,
            dac_gain_high: false,
            balance: 0,
            brightness: 60,
            screen_off_s: 30,
            power_off_min: 10,
            bt_auto_off: 10,
            bluetooth: false,
            clock_24h: true,
            motion: true,
            visualizer: true,
            taught: 0,
            #[cfg(feature = "map")]
            world: (0, 0, 0),
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            volume: 50,
            bt_volume: 120,
            eq: EqSettings::FLAT,
            eq_preset: Name::EMPTY,
            eq_bank: Bank::EMPTY,
            rg: RgSettings::OFF,
            crossfeed: Cross::Off,
            scope: ScopeKind::All,
            playlist: Path::EMPTY,
            shuffle: false,
            repeat: Repeat::Off,
            jack_pause: true,
            usb_mode: UsbMode::Disk,
            usb_eq: false,
            last: Path::EMPTY,
            last_frame: 0,
            order_seed: 0,
            order_first: Path::EMPTY,
            look: Look::default(),
            queue: Queued::EMPTY,
            bt_device: None,
        }
    }
}

/// The crossfeed's names in the file, in `Cross::ALL` order.
const CROSS: [&str; 4] = ["off", "light", "medium", "strong"];

fn on_off(v: &str) -> Option<bool> {
    match v {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    }
}

impl Settings {
    /// Reads a settings file; anything it cannot use stays at its default.
    pub fn parse(text: &[u8]) -> Settings {
        let mut s = Settings::default();
        s.read(text);
        s
    }

    /// [`Settings::parse`] into `self`, which the device keeps in place: a
    /// `Settings` with its eight custom presets is too large to pass by
    /// value on the thread's stack, which a card's mount already fills.
    pub fn read(&mut self, text: &[u8]) {
        *self = Settings::default();
        let s = self;
        let text = match core::str::from_utf8(text) {
            Ok(t) => t,
            Err(e) => core::str::from_utf8(&text[..e.valid_up_to()]).unwrap_or(""),
        };
        // Not `lines`, whose code is larger: `trim` takes the `\r`.
        let mut lines = text.split('\n').map(str::trim);
        let version = lines
            .next()
            .and_then(|l| l.strip_prefix(MAGIC))
            .and_then(|v| int::<u32>(v.trim_ascii()));
        if version != Some(VERSION) {
            return;
        }
        for line in lines {
            let (key, value) = line.split_once(' ').unwrap_or((line, ""));
            let value = value.trim_ascii();
            let tenths = || int::<i16>(value);
            match key {
                "volume" | "bt-volume" => {
                    if let Some(v) = int::<u8>(value).filter(|&v| v <= 120) {
                        let own = key.len() > "volume".len();
                        *(if own { &mut s.bt_volume } else { &mut s.volume }) = v;
                    }
                }
                "eq" => s.eq.enabled = on_off(value).unwrap_or(s.eq.enabled),
                "eq-gains" => {
                    if let Some(gains) = gains(value) {
                        s.eq.gains = gains;
                    }
                }
                "eq-preset" => s.eq_preset = Name::new(value),
                "eq-preamp" => {
                    s.eq.preamp = match value {
                        "auto" => Preamp::Auto,
                        _ => tenths().map_or(s.eq.preamp, |t| Preamp::Fixed(t.clamp(-240, 120))),
                    }
                }
                "replaygain" => {
                    s.rg.mode = match value {
                        "off" => RgMode::Off,
                        "track" => RgMode::Track,
                        "album" => RgMode::Album,
                        _ => s.rg.mode,
                    }
                }
                "rg-preamp" => s.rg.preamp = tenths().map_or(s.rg.preamp, |t| t.clamp(-240, 120)),
                "clip-protect" => s.rg.clip_protect = on_off(value).unwrap_or(s.rg.clip_protect),
                "scope" => {
                    s.scope = match value {
                        "all" => ScopeKind::All,
                        "songs" => ScopeKind::Songs,
                        "folder" => ScopeKind::Folder,
                        "album" => ScopeKind::Album,
                        "playlist" => ScopeKind::Playlist,
                        "favourites" => ScopeKind::Auto(Auto::Favourites),
                        "recent" => ScopeKind::Auto(Auto::Recent),
                        "most-played" => ScopeKind::Auto(Auto::Most),
                        _ => made(value).unwrap_or(s.scope),
                    }
                }
                "playlist" => s.playlist = Path::new(value),
                "shuffle" => s.shuffle = on_off(value).unwrap_or(s.shuffle),
                "repeat" => {
                    s.repeat = match value {
                        "off" => Repeat::Off,
                        "all" => Repeat::All,
                        "one" => Repeat::One,
                        _ => s.repeat,
                    }
                }
                "jack-pause" => s.jack_pause = on_off(value).unwrap_or(s.jack_pause),
                "usb-mode" => {
                    s.usb_mode = match value {
                        "disk" => UsbMode::Disk,
                        "dac" => UsbMode::Dac,
                        _ => s.usb_mode,
                    }
                }
                "usb-eq" => s.usb_eq = on_off(value).unwrap_or(s.usb_eq),
                "last" => s.last = Path::new(value),
                "last-frame" => s.last_frame = int(value).unwrap_or(0),
                "order-seed" => s.order_seed = int::<i64>(value).unwrap_or(0) as u32,
                "order-first" => s.order_first = Path::new(value),
                "menu" | "player" => {
                    if let Some(i) = GROUNDS.iter().position(|&n| n == value) {
                        let i = i as u8;
                        if key == "menu" {
                            s.look.menu = i;
                        } else {
                            s.look.player = i;
                        }
                    }
                }
                // Files before `menu` and `player` wrote `theme` then
                // `theater`: the theme set both backgrounds, theater on
                // the player's.
                "theme" => {
                    s.look.menu = u8::from(value == "light");
                    if s.look.player != THEATER {
                        s.look.player = s.look.menu;
                    }
                }
                "theater" => match on_off(value) {
                    Some(true) => s.look.player = THEATER,
                    Some(false) => s.look.player = s.look.menu,
                    None => {}
                },
                "focus" => s.look.focus = on_off(value).unwrap_or(s.look.focus),
                "motion" => s.look.motion = on_off(value).unwrap_or(s.look.motion),
                "visualizer" => s.look.visualizer = on_off(value).unwrap_or(s.look.visualizer),
                "lyrics" => s.look.lyrics = on_off(value).unwrap_or(s.look.lyrics),
                #[cfg(feature = "map")]
                "world" => s.look.world.0 = int::<u32>(value).unwrap_or(0),
                #[cfg(feature = "map")]
                "warmth" => s.look.world.1 = percent(value),
                #[cfg(feature = "map")]
                "rain" => s.look.world.2 = percent(value),
                "taught" => {
                    s.look.taught = match value {
                        "words" => 2,
                        v => on_off(v).map_or(s.look.taught, u8::from),
                    }
                }
                "dac-filter" => {
                    if let Some(f) = int::<u8>(value).filter(|&f| f < 5) {
                        s.look.dac_filter = f;
                    }
                }
                "dac-gain" => s.look.dac_gain_high = value == "high",
                "crossfeed" => {
                    if let Some(i) = CROSS.iter().position(|&n| n == value) {
                        s.crossfeed = Cross::ALL[i];
                    }
                }
                "balance" => {
                    if let Some(b) = tenths().filter(|b| (-12..=12).contains(b)) {
                        s.look.balance = b as i8;
                    }
                }
                "brightness" => {
                    if let Some(b) = int::<u8>(value).filter(|b| (1..=100).contains(b)) {
                        s.look.brightness = b;
                    }
                }
                "screen-off" => s.look.screen_off_s = int(value).unwrap_or(s.look.screen_off_s),
                "power-off" => s.look.power_off_min = int(value).unwrap_or(s.look.power_off_min),
                "bt-auto-off" => {
                    s.look.bt_auto_off = match value {
                        "never" => 0,
                        v => int(v).unwrap_or(s.look.bt_auto_off),
                    }
                }
                "bluetooth" => s.look.bluetooth = on_off(value).unwrap_or(s.look.bluetooth),
                "clock" => s.look.clock_24h = value != "12h",
                "bt-device" => s.bt_device = bt_device(value),
                "queue" => {
                    let mut words = value.split_ascii_whitespace();
                    let mut q = Queued::EMPTY;
                    q.index = words.next().and_then(int).unwrap_or(0);
                    for w in words {
                        match int(w) {
                            Some(p) if q.insert(q.len(), p) => {}
                            _ => break,
                        }
                    }
                    s.queue = q;
                }
                _ => {
                    if let Some((slot, custom)) = custom(key, value) {
                        s.eq_bank.slots[slot] = Some(custom);
                    }
                }
            }
        }
    }

    /// Writes every key into `out`, then newlines to its end. Returns the
    /// text's length, or `None` if it does not fit. One line per key, a
    /// value a call, with no formatting machinery: the device runs it from
    /// an overlay.
    #[inline(never)]
    pub fn write(&self, out: &mut [u8]) -> Option<usize> {
        let mut w = Cursor {
            out,
            len: 0,
            ok: true,
        };
        let on = |b: bool| if b { "on" } else { "off" };
        let l = &self.look;
        w.line(MAGIC, Value::Number(VERSION.into()));
        w.line("volume", Value::Number(self.volume.into()));
        w.line("bt-volume", Value::Number(self.bt_volume.into()));
        w.line("eq", Value::Text(on(self.eq.enabled)));
        w.put("eq-gains");
        for g in self.eq.gains {
            w.put(" ");
            w.number(g.into());
        }
        w.put("\n");
        w.line(
            "eq-preamp",
            match self.eq.preamp {
                Preamp::Auto => Value::Text("auto"),
                Preamp::Fixed(t) => Value::Number(t.into()),
            },
        );
        if !self.eq_preset.as_str().is_empty() {
            w.line("eq-preset", Value::Text(self.eq_preset.as_str()));
        }
        for (i, slot) in self.eq_bank.slots.iter().enumerate() {
            if let Some(c) = slot {
                w.put("eq-custom-");
                w.number(i as i64 + 1);
                w.put(" ");
                w.put(c.name.as_str());
                w.put(":");
                for g in c.gains {
                    w.put(" ");
                    w.number(g.into());
                }
                w.put("\n");
            }
        }
        let mode = match self.rg.mode {
            RgMode::Off => "off",
            RgMode::Track => "track",
            RgMode::Album => "album",
        };
        let scope = match self.scope {
            ScopeKind::All => "all",
            ScopeKind::Songs => "songs",
            ScopeKind::Folder => "folder",
            ScopeKind::Album => "album",
            ScopeKind::Playlist => "playlist",
            ScopeKind::Auto(Auto::Favourites) => "favourites",
            ScopeKind::Auto(Auto::Recent) => "recent",
            ScopeKind::Auto(Auto::Most) => "most-played",
            ScopeKind::Auto(Auto::Made(n)) => LISTS[usize::from(n) % LISTS.len()],
        };
        let repeat = match self.repeat {
            Repeat::Off => "off",
            Repeat::All => "all",
            Repeat::One => "one",
        };
        let lines = [
            ("replaygain", Value::Text(mode)),
            ("rg-preamp", Value::Number(self.rg.preamp.into())),
            ("clip-protect", Value::Text(on(self.rg.clip_protect))),
            ("scope", Value::Text(scope)),
            ("playlist", Value::Text(self.playlist.as_str())),
            ("shuffle", Value::Text(on(self.shuffle))),
            ("repeat", Value::Text(repeat)),
            ("jack-pause", Value::Text(on(self.jack_pause))),
            (
                "usb-mode",
                Value::Text(match self.usb_mode {
                    UsbMode::Disk => "disk",
                    UsbMode::Dac => "dac",
                }),
            ),
            ("usb-eq", Value::Text(on(self.usb_eq))),
            ("last", Value::Text(self.last.as_str())),
            ("last-frame", Value::Number(self.last_frame as i64)),
            ("order-seed", Value::Number(self.order_seed.into())),
            ("order-first", Value::Text(self.order_first.as_str())),
            ("menu", Value::Text(ground_name(l.menu))),
            ("player", Value::Text(ground_name(l.player))),
            ("focus", Value::Text(on(l.focus))),
            ("lyrics", Value::Text(on(l.lyrics))),
            ("motion", Value::Text(on(l.motion))),
            ("visualizer", Value::Text(on(l.visualizer))),
            (
                "taught",
                Value::Text(["off", "on", "words"][usize::from(l.taught.min(2))]),
            ),
            ("dac-filter", Value::Number(l.dac_filter.into())),
            (
                "dac-gain",
                Value::Text(if l.dac_gain_high { "high" } else { "low" }),
            ),
            ("balance", Value::Number(l.balance.into())),
            ("crossfeed", Value::Text(CROSS[self.crossfeed as usize])),
            ("brightness", Value::Number(l.brightness.into())),
            ("screen-off", Value::Number(l.screen_off_s.into())),
            ("power-off", Value::Number(l.power_off_min.into())),
            (
                "bt-auto-off",
                match l.bt_auto_off {
                    0 => Value::Text("never"),
                    m => Value::Number(m.into()),
                },
            ),
        ];
        for (key, value) in lines {
            w.line(key, value);
        }
        #[cfg(feature = "map")]
        for (key, n) in [
            ("world", l.world.0.into()),
            ("warmth", l.world.1.into()),
            ("rain", l.world.2.into()),
        ] {
            w.line(key, Value::Number(n));
        }
        w.line("bluetooth", Value::Text(on(l.bluetooth)));
        w.line(
            "clock",
            Value::Text(if l.clock_24h { "24h" } else { "12h" }),
        );
        if let Some(d) = &self.bt_device {
            w.put("bt-device ");
            for (i, b) in d.address.iter().enumerate() {
                const HEX: &[u8; 16] = b"0123456789ABCDEF";
                let pair = [HEX[usize::from(b >> 4)], HEX[usize::from(b & 15)], b':'];
                let n = if i == 5 { 2 } else { 3 };
                w.put(core::str::from_utf8(&pair[..n]).unwrap_or(""));
            }
            w.put(" ");
            w.put(d.name.as_str());
            w.put("\n");
        }
        // Last, as many tracks as fit: a long path elsewhere costs the
        // queue its tail, never the settings.
        if !self.queue.is_empty() && w.out.len() >= w.len + 18 {
            w.put("queue ");
            w.number(self.queue.index.into());
            for &p in self.queue.tracks() {
                if w.out.len() < w.len + 7 {
                    break;
                }
                w.put(" ");
                w.number(p.into());
            }
            w.put("\n");
        }
        let len = w.len;
        if !w.ok {
            return None;
        }
        w.out[len..].fill(b'\n');
        Some(len)
    }
}

/// A whole number that fits a `T`: one parser for them all, where the core
/// library's is code again for each. The digits wrap at 64 bits.
/// -100 to 100; past them, the nearest.
#[cfg(feature = "map")]
fn percent(text: &str) -> i8 {
    int::<i64>(text).unwrap_or(0).clamp(-100, 100) as i8
}

fn int<T: TryFrom<i64>>(text: &str) -> Option<T> {
    fn digits(text: &str) -> Option<i64> {
        let (minus, digits) = match text.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, text),
        };
        if digits.is_empty() {
            return None;
        }
        let mut n = 0i64;
        for b in digits.bytes() {
            let d = b.wrapping_sub(b'0');
            if d > 9 {
                return None;
            }
            n = n.wrapping_mul(10).wrapping_add(d.into());
        }
        Some(if minus { n.wrapping_neg() } else { n })
    }
    T::try_from(digits(text)?).ok()
}

/// 31 gains in tenths of a dB, clamped; `None` unless all 31 are there.
fn gains(value: &str) -> Option<[i16; 31]> {
    let mut gains = [0i16; 31];
    let mut words = value.split_ascii_whitespace();
    for g in gains.iter_mut() {
        let v = int::<i16>(words.next()?)?;
        *g = v.clamp(-neo_eq::MAX_GAIN, neo_eq::MAX_GAIN);
    }
    Some(gains)
}

/// `eq-custom-N name: gains`, N from 1 to [`SLOTS`]: the slot and preset.
fn custom(key: &str, value: &str) -> Option<(usize, Custom)> {
    let n = int::<usize>(key.strip_prefix("eq-custom-")?)?;
    let slot = n.checked_sub(1).filter(|&s| s < SLOTS)?;
    let (name, rest) = value.split_once(':')?;
    let name = Name::new(name);
    if name.as_str().is_empty() {
        return None;
    }
    Some((
        slot,
        Custom {
            name,
            gains: gains(rest)?,
        },
    ))
}

#[derive(Clone, Copy)]
enum Value<'a> {
    Text(&'a str),
    Number(i64),
}

struct Cursor<'a> {
    out: &'a mut [u8],
    len: usize,
    /// Everything fitted.
    ok: bool,
}

impl Cursor<'_> {
    fn put(&mut self, s: &str) {
        let end = self.len + s.len();
        match self.out.get_mut(self.len..end) {
            Some(dst) if self.ok => {
                dst.copy_from_slice(s.as_bytes());
                self.len = end;
            }
            _ => self.ok = false,
        }
    }

    fn number(&mut self, v: i64) {
        let mut digits = [0u8; 20];
        let mut n = v.unsigned_abs();
        let mut at = digits.len();
        loop {
            at -= 1;
            digits[at] = b'0' + (n % 10) as u8;
            n /= 10;
            if n == 0 {
                break;
            }
        }
        if v < 0 {
            self.put("-");
        }
        self.put(core::str::from_utf8(&digits[at..]).unwrap_or("0"));
    }

    fn line(&mut self, key: &str, value: Value) {
        self.put(key);
        self.put(" ");
        match value {
            Value::Text(t) => self.put(t),
            Value::Number(n) => self.number(n),
        }
        self.put("\n");
    }
}

fn ground_name(i: u8) -> &'static str {
    GROUNDS[usize::from(i).min(GROUNDS.len() - 1)]
}
