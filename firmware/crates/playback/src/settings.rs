//! The player's settings as a small versioned text file on the card
//! (`/NEOCE.CFG`), so it can be read and fixed on a computer.
//!
//! The first line is `neo-settings 1`; a file with another version reads
//! as the defaults. Then one `key value` per line, in any order; unknown
//! keys and bad values keep their defaults, so older and newer firmware
//! share a file. [`Settings::write`] always writes every key, padded with
//! newlines to the length asked for, because the device rewrites the file
//! in place and never changes its size.

use crate::Repeat;
use crate::dsp::{EqSettings, Preamp, RgMode, RgSettings};

pub const VERSION: u32 = 1;
const MAGIC: &str = "neo-settings";
/// Longest path kept: the last track, the chosen playlist.
pub const PATH: usize = 384;
/// The written text never needs more.
pub const MAX_BYTES: usize = 2048;

/// What the play order holds; [`crate::library::Scope`] without the
/// index's record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScopeKind {
    All,
    Folder,
    Album,
    Playlist,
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
    pub eq: EqSettings,
    pub rg: RgSettings,
    pub scope: ScopeKind,
    /// The playlist for [`ScopeKind::Playlist`].
    pub playlist: Path,
    pub shuffle: bool,
    pub repeat: Repeat,
    /// Pause when the headphones come out.
    pub jack_pause: bool,
    /// Where playback stood: the track's path and its frame.
    pub last: Path,
    pub last_frame: u64,
    pub look: Look,
}

/// What the interface keeps: theme, theater and focus mode, the DAC
/// filter, the power values and the Bluetooth auto-off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Look {
    /// `theme light`; dark by default.
    pub light: bool,
    pub theater: bool,
    pub focus: bool,
    /// `neo_hal::dac::Filter::ALL` index.
    pub dac_filter: u8,
    pub brightness: u8,
    pub screen_off_s: u16,
    /// 0: never.
    pub power_off_min: u16,
    /// Minutes, 0 for never.
    pub bt_auto_off: u8,
}

impl Default for Look {
    /// The interface's Balanced profile, theater and focus on.
    fn default() -> Self {
        Look {
            light: false,
            theater: true,
            focus: true,
            dac_filter: 0,
            brightness: 60,
            screen_off_s: 30,
            power_off_min: 10,
            bt_auto_off: 10,
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            volume: 50,
            eq: EqSettings::FLAT,
            rg: RgSettings::OFF,
            scope: ScopeKind::All,
            playlist: Path::EMPTY,
            shuffle: false,
            repeat: Repeat::Off,
            jack_pause: true,
            last: Path::EMPTY,
            last_frame: 0,
            look: Look::default(),
        }
    }
}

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
        let text = match core::str::from_utf8(text) {
            Ok(t) => t,
            Err(e) => core::str::from_utf8(&text[..e.valid_up_to()]).unwrap_or(""),
        };
        let mut lines = text.lines().map(str::trim);
        let version = lines
            .next()
            .and_then(|l| l.strip_prefix(MAGIC))
            .and_then(|v| v.trim().parse::<u32>().ok());
        if version != Some(VERSION) {
            return s;
        }
        for line in lines {
            let (key, value) = line.split_once(' ').unwrap_or((line, ""));
            let value = value.trim();
            let tenths = || value.parse::<i16>().ok();
            match key {
                "volume" => {
                    if let Some(v) = value.parse::<u8>().ok().filter(|&v| v <= 120) {
                        s.volume = v;
                    }
                }
                "eq" => s.eq.enabled = on_off(value).unwrap_or(s.eq.enabled),
                "eq-gains" => {
                    let mut gains = [0i16; 31];
                    let mut n = 0;
                    for (g, v) in gains.iter_mut().zip(value.split_whitespace()) {
                        match v.parse::<i16>() {
                            Ok(v) => *g = v.clamp(-neo_eq::MAX_GAIN, neo_eq::MAX_GAIN),
                            Err(_) => break,
                        }
                        n += 1;
                    }
                    if n == 31 {
                        s.eq.gains = gains;
                    }
                }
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
                        "folder" => ScopeKind::Folder,
                        "album" => ScopeKind::Album,
                        "playlist" => ScopeKind::Playlist,
                        _ => s.scope,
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
                "last" => s.last = Path::new(value),
                "last-frame" => s.last_frame = value.parse().unwrap_or(0),
                "theme" => s.look.light = value == "light",
                "theater" => s.look.theater = on_off(value).unwrap_or(s.look.theater),
                "focus" => s.look.focus = on_off(value).unwrap_or(s.look.focus),
                "dac-filter" => {
                    if let Some(f) = value.parse::<u8>().ok().filter(|&f| f < 5) {
                        s.look.dac_filter = f;
                    }
                }
                "brightness" => {
                    if let Some(b) = value.parse::<u8>().ok().filter(|b| (1..=100).contains(b)) {
                        s.look.brightness = b;
                    }
                }
                "screen-off" => s.look.screen_off_s = value.parse().unwrap_or(s.look.screen_off_s),
                "power-off" => s.look.power_off_min = value.parse().unwrap_or(s.look.power_off_min),
                "bt-auto-off" => {
                    s.look.bt_auto_off = match value {
                        "never" => 0,
                        v => v.parse().unwrap_or(s.look.bt_auto_off),
                    }
                }
                _ => {}
            }
        }
        s
    }

    /// Writes every key into `out`, then newlines to its end. Returns the
    /// text's length, or `None` if it does not fit.
    pub fn write(&self, out: &mut [u8]) -> Option<usize> {
        use core::fmt::Write;
        let mut w = Cursor { out, len: 0 };
        let on = |b: bool| if b { "on" } else { "off" };
        let r = (|| -> core::fmt::Result {
            writeln!(w, "{MAGIC} {VERSION}")?;
            writeln!(w, "volume {}", self.volume)?;
            writeln!(w, "eq {}", on(self.eq.enabled))?;
            w.write_str("eq-gains")?;
            for g in self.eq.gains {
                write!(w, " {g}")?;
            }
            w.write_str("\n")?;
            match self.eq.preamp {
                Preamp::Auto => writeln!(w, "eq-preamp auto")?,
                Preamp::Fixed(t) => writeln!(w, "eq-preamp {t}")?,
            }
            let mode = match self.rg.mode {
                RgMode::Off => "off",
                RgMode::Track => "track",
                RgMode::Album => "album",
            };
            writeln!(w, "replaygain {mode}")?;
            writeln!(w, "rg-preamp {}", self.rg.preamp)?;
            writeln!(w, "clip-protect {}", on(self.rg.clip_protect))?;
            let scope = match self.scope {
                ScopeKind::All => "all",
                ScopeKind::Folder => "folder",
                ScopeKind::Album => "album",
                ScopeKind::Playlist => "playlist",
            };
            writeln!(w, "scope {scope}")?;
            writeln!(w, "playlist {}", self.playlist.as_str())?;
            writeln!(w, "shuffle {}", on(self.shuffle))?;
            let repeat = match self.repeat {
                Repeat::Off => "off",
                Repeat::All => "all",
                Repeat::One => "one",
            };
            writeln!(w, "repeat {repeat}")?;
            writeln!(w, "jack-pause {}", on(self.jack_pause))?;
            writeln!(w, "last {}", self.last.as_str())?;
            writeln!(w, "last-frame {}", self.last_frame)?;
            let l = &self.look;
            writeln!(w, "theme {}", if l.light { "light" } else { "dark" })?;
            writeln!(w, "theater {}", on(l.theater))?;
            writeln!(w, "focus {}", on(l.focus))?;
            writeln!(w, "dac-filter {}", l.dac_filter)?;
            writeln!(w, "brightness {}", l.brightness)?;
            writeln!(w, "screen-off {}", l.screen_off_s)?;
            writeln!(w, "power-off {}", l.power_off_min)?;
            match l.bt_auto_off {
                0 => writeln!(w, "bt-auto-off never"),
                m => writeln!(w, "bt-auto-off {m}"),
            }
        })();
        r.ok()?;
        let len = w.len;
        w.out[len..].fill(b'\n');
        Some(len)
    }
}

struct Cursor<'a> {
    out: &'a mut [u8],
    len: usize,
}

impl core::fmt::Write for Cursor<'_> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let end = self.len + s.len();
        if end > self.out.len() {
            return Err(core::fmt::Error);
        }
        self.out[self.len..end].copy_from_slice(s.as_bytes());
        self.len = end;
        Ok(())
    }
}
