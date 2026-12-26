//! Runs scripts of states and inputs through `neo-ui` and renders PNGs.
//!
//! A script is one command per line (`#` starts a comment):
//!
//! ```text
//! theme dark|light          theater on|off       focus on|off
//! menu dark|light|theater   player dark|light|theater
//! clock 9:41 | clock off    battery 72 [charging] | battery off
//! bluetooth on|off          headphones on|off    mode once|all|one|shuffle
//! bt off|starting|idle|connecting|connected [device name]   (the link)
//! btfound <name>, <name>... | btfound off   (what a scan found; off: none)
//! btscan on|off             date 2026-12-04 | date off      clock24 on|off
//! play <track> [paused]     stop                 elapsed <seconds>
//! shelf on|off              (albums as a shelf, not a grid)
//! noart on|off              power <brightness> <screen s> <off min>
//! eq off|<row>              dac <filter>         gain low|high
//! balance <-12..12>
//! preamp auto|<tenths>      (the EQ's preamp)
//! lrc <track> <file>        (lyrics/<file> for a track)
//! motion on|off             visualizer on|off    volume <0..120>
//! taught off|on|words       (what the hints need not say: Power, the words)
//! spectrum <level> ...      (the bars, 0 to 255; the last fills the rest)
//! elapsed-ms <ms>
//! at <ms>                   wait <ms>            (advance the clock, then tick)
//! press <button>            hold <button> <ms>   down <button>   up <button>
//! wheel <steps>             shot <name>
//! ```
//!
//! A script can describe a card instead of the demo library, as a device
//! would read it (tests/test_ui.py writes such a script for the emulated
//! player and compares its panel with the shots):
//!
//! ```text
//! world <root title>
//! folder <path>
//! track <path> | <title> | <artist> | <album> | <format> | <rate> <bits> <kbps> <size> <ms> | <cover.jpg> [| <lyrics.lrc>]
//! playlist <path> | <name> | <entries> <resolved> <missing>
//! custom <name> | <31 gains in tenths of a dB>   (a preset of the listener's)
//! card <31 gains in tenths of a dB>              (the settings' own curve)
//! ```
//!
//! Buttons: ok back play prev next power volup voldown. Each `shot` renders
//! the frame three ways (repainting only the retained model's damage, in
//! full, and in eight 40-row bands) and fails unless all three agree. While a page
//! slides in, a shot is the page over the last shot, as on the panel.

pub mod covers;
pub mod demo;

use std::path::{Path, PathBuf};

use neo_ui::gfx::Damage;
use neo_ui::input::{Button, Raw};
use neo_ui::scene::{Retained, Scene, render};
use neo_ui::state::{
    Battery, BtAutoOff, BtLink, Command, DacFilter, Ground, PlayMode, PowerValues,
};
use neo_ui::text::{Fonts, StockFont};
use neo_ui::{Band, Ui};

pub const PIXELS: usize = 240 * 320;
/// The simulator's time between two detents of one `wheel N`, and after
/// the last: tests/test_ui.py's pace on the emulated wheel.
const WHEEL_DETENT_MS: u32 = 2;
const WHEEL_REST_MS: u32 = 20;
/// test_ui's press: the key held this long, then [`KEY_REST_MS`] of rest,
/// which also follows a hold and a `down` or `up`.
const PRESS_MS: u32 = 60;
const KEY_REST_MS: u32 = 20;

pub fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Stock's Font B table, the fallback for scripts Barlow lacks.
pub fn stock_font_table() -> Result<Vec<u8>, String> {
    let path = crate_dir().join("../../ref/DP3_V137.img");
    let raw = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let start = StockFont::STOCK_OFFSET;
    let table = raw
        .get(start..start + StockFont::LEN)
        .ok_or("DP3_V137.img too short")?;
    // U+6771's first rows, as the stock image holds them.
    let probe = &table[0x6771 * StockFont::RECORD..][..6];
    if probe != [0x01, 0x00, 0x01, 0x00, 0xFF, 0xFE] {
        return Err("DP3_V137.img: Font B not where expected".into());
    }
    Ok(table.to_vec())
}

fn button(name: &str) -> Result<Button, String> {
    Ok(match name {
        "ok" => Button::Ok,
        "back" => Button::Back,
        "power" => Button::Power,
        "volup" => Button::VolUp,
        "voldown" => Button::VolDown,
        _ => return Err(format!("unknown button {name}")),
    })
}

fn ground(word: Option<&str>) -> Result<Ground, String> {
    let word = word.unwrap_or("");
    Ground::ALL
        .into_iter()
        .find(|g| g.name().eq_ignore_ascii_case(word))
        .ok_or(format!("expected dark, light or theater, got {word}"))
}

fn on(word: &str) -> Result<bool, String> {
    match word {
        "on" => Ok(true),
        "off" => Ok(false),
        _ => Err(format!("expected on or off, got {word}")),
    }
}

fn num<T: std::str::FromStr>(word: Option<&str>) -> Result<T, String> {
    let w = word.ok_or("missing number")?;
    w.parse().map_err(|_| format!("bad number {w}"))
}

/// One script's run: the simulated firmware, the interface and the frame.
/// The USB screens, which stand in for the interface's while a session
/// has the player.
#[derive(Clone, Copy)]
enum UsbScreen {
    Disk(neo_ui::screens::UsbView),
    Dac(neo_ui::screens::DacView),
    Choice(neo_ui::screens::UsbChoice),
}

pub struct Run<'f> {
    pub sim: demo::Sim,
    pub ui: Ui,
    pub now: u32,
    retained: Retained,
    frame: Vec<u16>,
    fonts: Fonts<'f>,
    /// The USB screen in place of the interface's (`usb`).
    usb: Option<UsbScreen>,
}

impl<'f> Run<'f> {
    pub fn new(fonts: Fonts<'f>) -> Self {
        Self {
            sim: demo::Sim::new(),
            ui: Ui::new(0),
            now: 0,
            retained: Retained::default(),
            frame: vec![0; PIXELS],
            fonts,
            usb: None,
        }
    }

    /// A key or the wheel, now.
    pub fn feed(&mut self, raw: Raw) {
        self.sim.prepare(&self.ui, self.now);
        self.sim.look(&self.ui, self.now);
        let cmd = {
            let state = self.sim.state();
            self.ui.raw(raw, self.now, &state)
        };
        if let Some(cmd) = cmd {
            self.apply(cmd);
        }
    }

    fn apply(&mut self, cmd: Command) {
        if let Some(answer) = self.sim.apply(cmd) {
            match cmd {
                Command::Keep { .. } => self.ui.kept(self.now, answer),
                _ => self.ui.marked(self.now, answer),
            }
        }
        if cmd == Command::OpenPlaying {
            let row = self.sim.playing_row().unwrap_or(0);
            self.ui.land(row as u16, self.now);
        }
    }

    /// Time passes until `to`.
    pub fn advance(&mut self, to: u32) {
        // Tick every 10 ms, as the device's frame loop would.
        while self.now < to {
            self.now = (self.now + 10).min(to);
            self.sim.prepare(&self.ui, self.now);
            let cmd = {
                let state = self.sim.state();
                self.ui.tick(self.now, &state)
            };
            if let Some(cmd) = cmd {
                self.apply(cmd);
            }
        }
    }

    /// Repaints what changed, as the device does, and gives the panel.
    pub fn frame(&mut self) -> &[u16] {
        self.sim.prepare(&self.ui, self.now);
        self.sim.look(&self.ui, self.now);
        let scene = Self::scene(
            &self.sim,
            &self.ui,
            self.now,
            &self.fonts,
            self.usb.as_ref(),
        );
        let damage = self.retained.update(&scene);
        let mut band = Band {
            top: 0,
            pixels: &mut self.frame,
        };
        render(&scene, &damage, &mut band, &self.fonts);
        &self.frame
    }

    fn scene<'a>(
        sim: &'a demo::Sim,
        ui: &Ui,
        now: u32,
        fonts: &Fonts,
        usb: Option<&'a UsbScreen>,
    ) -> Scene<'a> {
        let state = sim.state();
        let mut scene = Scene::default();
        match usb {
            Some(UsbScreen::Disk(usb)) => neo_ui::screens::usb(&mut scene, &state, usb, fonts),
            Some(UsbScreen::Dac(dac)) => neo_ui::screens::dac(&mut scene, &state, dac, fonts),
            Some(UsbScreen::Choice(choice)) => {
                neo_ui::screens::usb_choice(&mut scene, &state, choice, fonts)
            }
            None => neo_ui::screens::build(ui, &state, now, fonts, &mut scene),
        }
        scene
    }

    /// Renders the current frame, checked three ways.
    pub fn shot(&mut self) -> Result<Vec<u16>, String> {
        self.frame();
        if self.usb.is_none() && self.ui.page(self.now).is_some() {
            // A page on its way in, over the last shot, which the panel's
            // memory still holds: a full render has only the page.
            return Ok(self.frame.clone());
        }
        let scene = Self::scene(
            &self.sim,
            &self.ui,
            self.now,
            &self.fonts,
            self.usb.as_ref(),
        );
        let mut full = vec![0u16; PIXELS];
        render(
            &scene,
            &Damage::full(),
            &mut Band {
                top: 0,
                pixels: &mut full,
            },
            &self.fonts,
        );
        if full != self.frame {
            return Err("repainting the damage differs from a full render".into());
        }
        // A pixel no item paints keeps what the panel showed before: start
        // the bands from magenta, so such a pixel differs from the full
        // render's black.
        let mut banded = vec![0xF81Fu16; PIXELS];
        for (i, band) in banded.chunks_mut(240 * 40).enumerate() {
            render(
                &scene,
                &Damage::full(),
                &mut Band {
                    top: i as i16 * 40,
                    pixels: band,
                },
                &self.fonts,
            );
        }
        if full != banded {
            let gap = (0..PIXELS).find(|&i| banded[i] == 0xF81F && full[i] == 0);
            return Err(match gap {
                Some(i) => format!("no item paints ({}, {})", i % 240, i / 240),
                None => "rendering in bands differs from a full render".into(),
            });
        }
        Ok(full)
    }

    /// The commands that describe a card instead of the demo library.
    fn world(&mut self, cmd: &str, rest: &str) -> Result<(), String> {
        let fields: Vec<&str> = rest.split('|').map(str::trim).collect();
        let s = &mut self.sim;
        match cmd {
            "world" => s.clear_world(rest),
            "folder" => s.add_folder(rest),
            "track" => {
                let [
                    path,
                    title,
                    artist,
                    album,
                    format,
                    numbers,
                    cover,
                    ref lrc @ ..,
                ] = fields[..]
                else {
                    return Err("track PATH | TITLE | ARTIST | ALBUM | FORMAT | RATE BITS KBPS SIZE MS | COVER [| LYRICS]".into());
                };
                let lyrics = match lrc {
                    [] | [""] => None,
                    [file] => Some(s.add_lyrics(file)?),
                    _ => return Err("track: one lyrics file at most".into()),
                };
                let n: Vec<u64> = numbers
                    .split_whitespace()
                    .map(|v| v.parse().map_err(|_| format!("bad number {v}")))
                    .collect::<Result<_, _>>()?;
                let [rate, bits, kbps, size, ms] = n[..] else {
                    return Err("track numbers: RATE BITS KBPS SIZE MS".into());
                };
                let text = |v: &str| (!v.is_empty()).then(|| demo::leak(v));
                let cover = match cover {
                    "" => None,
                    // One of the simulator's own.
                    n if n.parse().is_ok_and(|n: usize| n < s.covers.len()) => n.parse().ok(),
                    file => {
                        let path = crate_dir().join("covers").join(file);
                        let jpeg =
                            std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
                        Some(s.add_cover(&jpeg)?)
                    }
                };
                s.add_track(
                    path,
                    demo::Track {
                        file: "",
                        title: text(title),
                        artist: text(artist),
                        album: text(album),
                        format: demo::leak(format),
                        rate: rate as u32,
                        bits: bits as u8,
                        kbps: kbps as u32,
                        size,
                        duration_ms: ms as u32,
                        cover,
                        lyrics,
                        genre: None,
                    },
                );
            }
            "playlist" => {
                let [path, name, counts] = fields[..] else {
                    return Err("playlist PATH | NAME | ENTRIES RESOLVED MISSING".into());
                };
                let n: Vec<u32> = counts
                    .split_whitespace()
                    .filter_map(|v| v.parse().ok())
                    .collect();
                let [entries, resolved, missing] = n[..] else {
                    return Err("playlist counts: ENTRIES RESOLVED MISSING".into());
                };
                s.add_playlist(
                    path,
                    name,
                    neo_ui::state::PlaylistStats {
                        entries,
                        resolved,
                        missing,
                        urls: 0,
                        refused: 0,
                    },
                );
            }
            _ => {
                let (name, gains) = match fields[..] {
                    [name, gains] if cmd == "custom" => (name, gains),
                    [gains] if cmd == "card" => ("", gains),
                    _ => return Err("custom NAME | 31 GAINS, or card 31 GAINS".into()),
                };
                let g: Vec<i16> = gains
                    .split_whitespace()
                    .filter_map(|v| v.parse().ok())
                    .collect();
                let g: [i16; 31] = g.try_into().map_err(|_| "31 gains needed")?;
                if cmd == "card" {
                    s.eq.card = g;
                } else {
                    s.add_custom(name, g);
                }
            }
        }
        Ok(())
    }

    /// Runs one script line; a `shot` returns its name and frame.
    pub fn line(&mut self, line: &str) -> Result<Option<(String, Vec<u16>)>, String> {
        let line = line.split('#').next().unwrap_or("").trim();
        let mut words = line.split_whitespace();
        let Some(cmd) = words.next() else {
            return Ok(None);
        };
        let arg = words.next();
        let s = &mut self.sim;
        match cmd {
            // Both backgrounds, but a theater player stays theater.
            "theme" => {
                let g = ground(arg)?;
                s.settings.menu = g;
                if s.settings.player != Ground::Theater {
                    s.settings.player = g;
                }
            }
            "theater" => {
                s.settings.player = if on(arg.unwrap_or(""))? {
                    Ground::Theater
                } else {
                    s.settings.menu
                }
            }
            "menu" => s.settings.menu = ground(arg)?,
            "player" => s.settings.player = ground(arg)?,
            "focus" => s.settings.focus = on(arg.unwrap_or(""))?,
            "motion" => s.settings.motion = on(arg.unwrap_or(""))?,
            "visualizer" => s.settings.visualizer = on(arg.unwrap_or(""))?,
            "taught" => {
                s.settings.taught = match arg {
                    Some("words") => 2,
                    v => u8::from(on(v.unwrap_or(""))?),
                }
            }
            "volume" => s.volume = num(arg)?,
            // The bars' heights, 0 to 255, the last one for the rest.
            "spectrum" => {
                let mut last = 0;
                let mut levels = arg.into_iter().chain(words.by_ref());
                for bar in &mut s.spectrum {
                    if let Some(level) = levels.next() {
                        last = num(Some(level))?;
                    }
                    *bar = last;
                }
            }
            "bluetooth" => s.bluetooth = on(arg.unwrap_or(""))?,
            "headphones" => s.headphones = on(arg.unwrap_or(""))?,
            "bt" => {
                s.bt_link = match arg {
                    Some("off") => BtLink::Off,
                    Some("starting") => BtLink::Starting,
                    Some("idle") => BtLink::Idle,
                    Some("connecting") => BtLink::Connecting,
                    Some("connected") => BtLink::Connected,
                    _ => return Err("bt off|starting|idle|connecting|connected [name]".into()),
                };
                let name = words.collect::<Vec<_>>().join(" ");
                if !name.is_empty() {
                    s.bt_device = Some(demo::leak(&name));
                }
            }
            "btfound" => {
                let rest = line.split_once(' ').map_or("", |(_, r)| r);
                s.bt_found = match rest {
                    "off" | "" => Vec::new(),
                    names => names.split(',').map(|n| demo::leak(n.trim())).collect(),
                };
            }
            "btscan" => s.bt_scanning = on(arg.unwrap_or(""))?,
            // The code the next self-check gives: five groups of hex.
            "selfcheck" => {
                let mut code = [0u16; 5];
                for (i, part) in arg.into_iter().chain(words.by_ref()).enumerate() {
                    *code.get_mut(i).ok_or("selfcheck takes 5 groups")? =
                        u16::from_str_radix(part, 16).map_err(|_| "selfcheck: hex groups")?;
                }
                s.check_code = code;
            }
            // `usbaudio UNDER OVER` or `usbaudio off`: the DAC counters the
            // next self-check shows.
            "usbaudio" => {
                s.check_usb_audio = match arg {
                    Some("off") | None => None,
                    Some(_) => Some(neo_ui::state::UsbAudio {
                        underruns: num(arg)?,
                        overruns: num(words.next())?,
                    }),
                }
            }
            "clock24" => s.settings.clock_24h = on(arg.unwrap_or(""))?,
            "date" => {
                s.date = match arg {
                    Some("off") | None => None,
                    Some(d) => {
                        let mut p = d.split('-');
                        Some((num(p.next())?, num(p.next())?, num(p.next())?))
                    }
                }
            }
            "shelf" => s.shelf = on(arg.unwrap_or(""))?,
            "noart" => s.no_art = on(arg.unwrap_or(""))?,
            "lrc" => {
                let t: usize = num(arg)?;
                let file = words.next().ok_or("lrc TRACK FILE")?;
                let k = s.add_lyrics(file)?;
                s.tracks.get_mut(t).ok_or(format!("no track {t}"))?.lyrics = Some(k);
            }
            "clock" => {
                s.clock = match arg {
                    Some("off") => None,
                    Some(t) => {
                        let (h, m) = t.split_once(':').ok_or("clock H:MM")?;
                        Some((num(Some(h))?, num(Some(m))?))
                    }
                    None => return Err("clock needs a time".into()),
                }
            }
            "battery" => {
                s.battery = match arg {
                    Some("off") => None,
                    _ => Some(Battery {
                        percent: num(arg)?,
                        charging: words.next() == Some("charging"),
                    }),
                }
            }
            "mode" => {
                s.settings.play_mode = match arg {
                    Some("once") => PlayMode::Once,
                    Some("all") => PlayMode::All,
                    Some("one") => PlayMode::One,
                    Some("shuffle") => PlayMode::Shuffle,
                    _ => return Err("mode once|all|one|shuffle".into()),
                }
            }
            "autooff" => {
                s.settings.bt_auto_off = match arg {
                    Some("5") => BtAutoOff::Min5,
                    Some("10") => BtAutoOff::Min10,
                    _ => BtAutoOff::Never,
                }
            }
            "play" => {
                let t: usize = num(arg)?;
                if t >= s.tracks.len() {
                    return Err(format!("no track {t}"));
                }
                s.order = (0..s.tracks.len()).collect();
                (s.playing, s.base) = (Some(t), t);
                s.paused = words.next() == Some("paused");
                // What is up next changed with it.
                s.refresh();
            }
            "stop" => s.playing = None,
            // `marks off`: a card that cannot keep favourites.
            "marks" => s.favourites = on(arg.unwrap_or(""))?.then(Vec::new),
            "elapsed" => s.elapsed_ms = num::<u32>(arg)? * 1000,
            "elapsed-ms" => s.elapsed_ms = num(arg)?,
            "power" => {
                s.settings.power = PowerValues {
                    brightness_percent: num(arg)?,
                    screen_off_s: num(words.next())?,
                    power_off_min: num(words.next())?,
                }
            }
            "eq" => match arg {
                Some("off") => s.eq.set_row(0),
                _ => s.eq.set_row(num(arg)?),
            },
            "preamp" => {
                s.eq.preamp = match arg {
                    Some("auto") => None,
                    _ => Some(num(arg)?),
                }
            }
            "dac" => {
                s.settings.dac_filter = *DacFilter::ALL.get(num::<usize>(arg)?).ok_or("dac 0..4")?
            }
            "gain" => s.settings.gain_high = arg == Some("high"),
            "balance" => s.settings.balance = num::<i8>(arg)?.clamp(-12, 12),
            "at" => self.advance(num(arg)?),
            "wait" => self.advance(self.now + num::<u32>(arg)?),
            // Keys take test_ui's time: held 60 ms for a press, then 20 ms
            // of rest after every change.
            "press" => {
                let b = button(arg.unwrap_or(""))?;
                self.feed(Raw::Down(b));
                self.advance(self.now + PRESS_MS);
                self.feed(Raw::Up(b));
                self.advance(self.now + KEY_REST_MS);
            }
            "hold" => {
                let b = button(arg.unwrap_or(""))?;
                let ms: u32 = num(words.next())?;
                self.feed(Raw::Down(b));
                self.advance(self.now + ms);
                self.feed(Raw::Up(b));
                self.advance(self.now + KEY_REST_MS);
            }
            "down" | "up" => {
                let b = button(arg.unwrap_or(""))?;
                self.feed(if cmd == "down" {
                    Raw::Down(b)
                } else {
                    Raw::Up(b)
                });
                self.advance(self.now + KEY_REST_MS);
            }
            "wheel" => {
                // A detent at a time, 2 ms apart, then 20 ms of rest, as
                // tests/test_ui.py turns the emulated wheel, so the wheel's
                // speed (`Gestures::wheel_speed`) reads the same in both.
                let steps: i8 = num(arg)?;
                for _ in 0..steps.unsigned_abs() {
                    self.feed(Raw::Wheel(steps.signum()));
                    self.advance(self.now + WHEEL_DETENT_MS);
                }
                self.advance(self.now + WHEEL_REST_MS);
            }
            "world" | "folder" | "track" | "playlist" | "custom" | "card" => {
                let rest = line[cmd.len()..].trim();
                self.world(cmd, rest)?;
            }
            // `usb off`, `usb waiting`, `usb connected READ_KIB WRITTEN_KIB`
            // or `usb read-only READ_KIB`: the screen a USB disk session
            // shows. `usb dac waiting`, `usb dac idle VOLUME` and
            // `usb dac live RATE BITS VOLUME HOST_DB [muted] [eq]`: the DAC
            // screen. `usb choose disk|dac SECONDS`: the mode chooser.
            "usb" => {
                let mut view = neo_ui::screens::UsbView::default();
                match arg {
                    Some("off") => {
                        self.usb = None;
                        return Ok(None);
                    }
                    Some("waiting") => {}
                    Some("connected") => {
                        view.connected = true;
                        view.read_kib = num(words.next())?;
                        view.written_kib = num(words.next())?;
                    }
                    Some("read-only") => {
                        (view.connected, view.read_only) = (true, true);
                        view.read_kib = num(words.next())?;
                    }
                    Some("dac") => {
                        let mut dac = neo_ui::screens::DacView::default();
                        match words.next() {
                            Some("waiting") => {}
                            Some("idle") => {
                                dac.connected = true;
                                dac.volume = num(words.next())?;
                            }
                            Some("live") => {
                                dac.connected = true;
                                dac.live = true;
                                dac.rate = num(words.next())?;
                                dac.bits = num(words.next())?;
                                dac.volume = num(words.next())?;
                                dac.host_db = num(words.next())?;
                                for flag in words.by_ref() {
                                    match flag {
                                        "muted" => dac.host_muted = true,
                                        "eq" => dac.eq = true,
                                        _ => return Err("usb dac live: muted or eq".into()),
                                    }
                                }
                            }
                            _ => return Err("usb dac needs waiting, idle or live".into()),
                        }
                        self.usb = Some(UsbScreen::Dac(dac));
                        return Ok(None);
                    }
                    Some("choose") => {
                        let dac = match words.next() {
                            Some("disk") => false,
                            Some("dac") => true,
                            _ => return Err("usb choose needs disk or dac".into()),
                        };
                        let seconds = num(words.next())?;
                        self.usb = Some(UsbScreen::Choice(neo_ui::screens::UsbChoice {
                            dac,
                            seconds,
                        }));
                        return Ok(None);
                    }
                    _ => {
                        return Err(
                            "usb needs off, waiting, connected, read-only, dac or choose".into(),
                        );
                    }
                }
                self.usb = Some(UsbScreen::Disk(view));
            }
            "shot" => {
                let name = arg.ok_or("shot needs a name")?.to_string();
                return Ok(Some((name, self.shot()?)));
            }
            _ => return Err(format!("unknown command {cmd}")),
        }
        Ok(None)
    }
}

/// Runs a script; returns its shots in order.
pub fn run_script(script: &str, fonts: Fonts) -> Result<Vec<(String, Vec<u16>)>, String> {
    let mut run = Run::new(fonts);
    let mut shots = Vec::new();
    for (n, line) in script.lines().enumerate() {
        if let Some(shot) = run.line(line).map_err(|e| format!("line {}: {e}", n + 1))? {
            shots.push(shot);
        }
    }
    Ok(shots)
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// An RGB565 frame as an 8-bit RGB PNG (channels expanded as CE's tools
/// do, `v * 255 / max`), every row Sub-filtered, zlib level 9.
pub fn png(pixels: &[u16], width: usize, height: usize) -> Vec<u8> {
    let mut raw = Vec::with_capacity(height * (1 + width * 3));
    for row in pixels.chunks(width).take(height) {
        raw.push(1);
        let mut prev = [0u8; 3];
        for &p in row {
            let rgb = [
                ((p >> 11) as u32 * 255 / 31) as u8,
                (((p >> 5) & 63) as u32 * 255 / 63) as u8,
                ((p & 31) as u32 * 255 / 31) as u8,
            ];
            for i in 0..3 {
                raw.push(rgb[i].wrapping_sub(prev[i]));
            }
            prev = rgb;
        }
    }
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8], data: &[u8]| {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc32(&body).to_be_bytes());
    };
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&(width as u32).to_be_bytes());
    ihdr.extend_from_slice(&(height as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(b"IHDR", &ihdr);
    chunk(
        b"IDAT",
        &miniz_oxide::deflate::compress_to_vec_zlib(&raw, 9),
    );
    chunk(b"IEND", &[]);
    out
}

/// Every script in `scenarios/`, by file name.
pub fn scenarios() -> Result<Vec<PathBuf>, String> {
    let dir = crate_dir().join("scenarios");
    let mut paths: Vec<PathBuf> = std::fs::read_dir(&dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "txt"))
        .collect();
    paths.sort();
    Ok(paths)
}

/// Renders `scripts` to PNG bytes by shot name; names must be unique.
pub fn render_scripts(scripts: &[PathBuf]) -> Result<Vec<(String, Vec<u8>)>, String> {
    let table = stock_font_table()?;
    let stock = StockFont { table: &table };
    let assets =
        neo_ui_assets::Assets::parse(neo_ui_assets::BLOB).map_err(|e| format!("ui.blob: {e:?}"))?;
    let fonts = Fonts {
        assets: Some(&assets),
        fallback: Some(&stock),
    };
    let mut out: Vec<(String, Vec<u8>)> = Vec::new();
    for path in scripts {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        for (name, frame) in
            run_script(&text, fonts).map_err(|e| format!("{}: {e}", path.display()))?
        {
            if out.iter().any(|(n, _)| *n == name) {
                return Err(format!("{}: shot {name} named twice", path.display()));
            }
            out.push((name, png(&frame, 240, 320)));
        }
    }
    Ok(out)
}

/// The goldens that differ from a fresh render, or are missing or extra.
pub fn check(dir: &Path, shots: &[(String, Vec<u8>)]) -> Vec<String> {
    let mut bad: Vec<String> = shots
        .iter()
        .filter(|(name, png)| {
            std::fs::read(dir.join(format!("{name}.png"))).ok().as_ref() != Some(png)
        })
        .map(|(name, _)| format!("{name}.png differs or is missing"))
        .collect();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            let file = e.file_name().to_string_lossy().into_owned();
            if let Some(name) = file.strip_suffix(".png")
                && !shots.iter().any(|(n, _)| n == name)
            {
                bad.push(format!("{file} has no shot"));
            }
        }
    }
    bad.sort();
    bad
}
