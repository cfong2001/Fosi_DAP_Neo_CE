//! Every screen as a list of nodes, from the app state and the interface's
//! own state. Layouts follow CE's coordinates where CE has them
//! (`patches/player_ui`, `patches/focus_mode/design.md`) and stock's list
//! geometry: a 40-pixel title band and seven 40-pixel rows.

use neo_ui_assets as icons;

use crate::gfx::{Rect, WIDTH};
use crate::scene::{Align, Buf, Label, Overflow, Paint, Scene, dim};
use crate::state::{
    AppState, BtAutoOff, DacFilter, EntryKind, EqSource, Folder, Initial, Lyrics, NowPlaying,
    PlayMode, PowerProfile, Theme,
};
use crate::text::{Face, Fonts};
use crate::ui::{
    HOME, HomeItem, LYRIC_PITCH, Queued, SETTINGS, Screen, SettingsItem, Toast, Ui, list_len,
    scroll_offset, visible_rows,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub bg: u16,
    pub fg: u16,
    pub dim: u16,
    pub accent: u16,
    pub line: u16,
    /// The player's ground with theater off or no cover.
    pub ground: u16,
    /// The knob's stroke and the badge's tile.
    pub contrast: u16,
    pub panel: u16,
}

pub const DARK: Palette = Palette {
    bg: 0x0000,
    fg: 0xFFFF,
    dim: 0x9CF3,
    accent: 0xF220,
    line: 0x2104,
    ground: 0x10A2,
    contrast: 0xFFFF,
    panel: 0x2945,
};

pub const LIGHT: Palette = Palette {
    bg: 0xFFFF,
    fg: 0x0000,
    dim: 0x6B4D,
    accent: 0xFB20,
    line: 0xE71C,
    ground: 0xFFFF,
    contrast: 0x0000,
    panel: 0xE71C,
};

pub fn palette(theme: Theme) -> &'static Palette {
    match theme {
        Theme::Dark => &DARK,
        Theme::Light => &LIGHT,
    }
}

/// The player's ground: the cover's theater colour (`neo_theater`), or the
/// theme default with theater mode off or no cover.
pub fn player_ground(state: &AppState) -> u16 {
    let p = palette(state.theme);
    match state.playing.and_then(|n| n.cover) {
        Some(cover) if state.settings.theater => cover
            .top
            .map_or(p.ground, |avg| neo_theater::ground(avg, state.theme)),
        _ => p.ground,
    }
}

pub const HEADER: i16 = 40;
pub const ROW: i16 = 40;
const PAD: i16 = 14;
/// The player's art boxes: CE's normal box and focus mode's.
pub const ART: Rect = Rect::new(48, 36, 144, 144);
pub const ART_FOCUS: Rect = Rect::new(25, 8, 190, 190);
/// Where the lyrics show instead: the art box's band, full width.
pub const LYRICS: Rect = Rect::new(8, 34, 224, 150);
pub const LYRICS_FOCUS: Rect = Rect::new(8, 8, 224, 212);
/// Transport glyph centres (CE's row, y 275..307).
pub const TRANSPORT_X: [i16; 5] = [16, 64, 120, 176, 224];

fn text<'a>(
    scene: &mut Scene<'a>,
    rect: Rect,
    label: Label<'a>,
    face: Face,
    color: u16,
    align: Align,
    overflow: Overflow,
) {
    scene.push(
        rect,
        Paint::Text {
            text: label,
            face,
            color,
            align,
            overflow,
        },
    );
}

fn time(ms: u32) -> Buf {
    let s = ms / 1000;
    if s >= 3600 {
        Buf::format(format_args!(
            "{}:{:02}:{:02}",
            s / 3600,
            s / 60 % 60,
            s % 60
        ))
    } else {
        Buf::format(format_args!("{:02}:{:02}", s / 60, s % 60))
    }
}

fn clock(state: &AppState) -> Option<Buf> {
    state
        .clock
        .map(|(h, m)| Buf::format(format_args!("{h}:{m:02}")))
}

/// Battery, Bluetooth and headphones from the right edge; returns the
/// leftmost x used.
fn status_icons(scene: &mut Scene, state: &AppState, y: i16, ink: u16, ground: u16) -> i16 {
    let mut x = WIDTH - 12;
    if let Some(battery) = state.battery {
        x -= 27;
        scene.push(
            Rect::new(x, y + 3, 27, 13),
            Paint::Battery {
                percent: battery.percent,
                charging: battery.charging,
                ink,
                ground,
            },
        );
    }
    if state.bluetooth {
        x -= 18;
        scene.push(
            Rect::new(x, y, 12, 20),
            Paint::Icon {
                icon: icons::BLUETOOTH,
                color: ink,
            },
        );
    }
    if state.headphones {
        x -= 23;
        scene.push(
            Rect::new(x, y, 19, 20),
            Paint::Icon {
                icon: icons::HEADPHONES,
                color: ink,
            },
        );
    }
    x
}

fn header<'a>(scene: &mut Scene<'a>, state: &AppState, title: &'a str, p: &Palette) {
    scene.push(Rect::new(0, 0, WIDTH, HEADER), Paint::Fill(p.bg));
    let left = status_icons(scene, state, 10, p.fg, p.bg);
    text(
        scene,
        Rect::new(PAD, 10, left - PAD - 8, 20),
        Label::Str(title),
        Face::Body,
        p.fg,
        Align::Left,
        Overflow::Ellipsis,
    );
    scene.push(Rect::new(0, HEADER - 1, WIDTH, 1), Paint::Fill(p.line));
}

/// What one list row shows.
struct Row<'a> {
    label: Label<'a>,
    sub: Option<Label<'a>>,
    value: Option<Label<'a>>,
    chevron: bool,
    radio: Option<bool>,
}

impl<'a> Row<'a> {
    fn new(label: Label<'a>) -> Self {
        Self {
            label,
            sub: None,
            value: None,
            chevron: false,
            radio: None,
        }
    }
}

struct ListCtx<'f> {
    top_y: i16,
    rows: u16,
    len: usize,
    first: u16,
    cursor: u16,
    scroll_ms: u32,
    fonts: &'f Fonts<'f>,
}

fn list<'a>(scene: &mut Scene<'a>, ctx: &ListCtx, p: &Palette, row: impl Fn(usize) -> Row<'a>) {
    let area = Rect::new(0, ctx.top_y, WIDTH, ROW * ctx.rows as i16);
    scene.push(area, Paint::Fill(p.bg));
    for slot in 0..ctx.rows {
        let i = usize::from(ctx.first + slot);
        if i >= ctx.len {
            break;
        }
        let y = ctx.top_y + ROW * slot as i16;
        let selected = i == usize::from(ctx.cursor);
        let ground = if selected { p.accent } else { p.bg };
        if selected {
            scene.push(
                Rect::new(4, y + 3, WIDTH - 8, ROW - 6),
                Paint::RoundRect {
                    color: p.accent,
                    radius: 8,
                },
            );
        }
        let r = row(i);
        let mut right = WIDTH - PAD;
        if let Some(on) = r.radio {
            right -= 18;
            scene.push(
                Rect::new(right, y + 12, 17, 17),
                Paint::Radio {
                    on,
                    color: p.fg,
                    ground,
                },
            );
        }
        if r.chevron {
            right -= 8;
            scene.push(
                Rect::new(right, y + 14, 6, 12),
                Paint::Icon {
                    icon: icons::CHEVRON,
                    color: dim(ground, p.fg, 160),
                },
            );
        }
        if let Some(value) = r.value {
            let w = ctx.fonts.measure(Face::Small, value.as_str()).min(96);
            right -= w + 6;
            text(
                scene,
                Rect::new(right, y + 13, w, 15),
                value,
                Face::Small,
                dim(ground, p.fg, 190),
                Align::Right,
                Overflow::Ellipsis,
            );
        }
        let width = right - PAD - 6;
        let overflow = if selected {
            let over = ctx.fonts.measure(Face::Body, r.label.as_str()) - width;
            Overflow::Scroll(scroll_offset(over, ctx.scroll_ms))
        } else {
            Overflow::Ellipsis
        };
        let label_y = if r.sub.is_some() { y + 3 } else { y + 10 };
        text(
            scene,
            Rect::new(PAD, label_y, width, 20),
            r.label,
            Face::Body,
            p.fg,
            Align::Left,
            overflow,
        );
        if let Some(sub) = r.sub {
            let color = if selected {
                dim(ground, p.fg, 220)
            } else {
                p.dim
            };
            text(
                scene,
                Rect::new(PAD, y + 22, width, 15),
                sub,
                Face::Small,
                color,
                Align::Left,
                Overflow::Ellipsis,
            );
        }
    }
    let rows = ctx.rows as usize;
    if ctx.len > rows {
        let h = area.h - 8;
        let thumb = (h as usize * rows / ctx.len).max(12) as i16;
        let y =
            area.y + 4 + ((h - thumb) as usize * usize::from(ctx.first) / (ctx.len - rows)) as i16;
        scene.push(
            Rect::new(WIDTH - 4, y, 3, thumb),
            Paint::RoundRect {
                color: p.dim,
                radius: 1,
            },
        );
    }
}

fn on_off(v: bool) -> Label<'static> {
    Label::Str(if v { "On" } else { "Off" })
}

fn mode_name(m: PlayMode) -> &'static str {
    match m {
        PlayMode::Once => "Play once",
        PlayMode::All => "Repeat all",
        PlayMode::One => "Repeat one",
        PlayMode::Shuffle => "Shuffle",
    }
}

fn power_note(p: PowerProfile) -> Buf {
    let v = p.values();
    let screen = if v.screen_off_s >= 60 {
        Buf::format(format_args!("{} min", v.screen_off_s / 60))
    } else {
        Buf::format(format_args!("{} s", v.screen_off_s))
    };
    if v.power_off_min == 0 {
        Buf::format(format_args!(
            "{}% · screen {} · stays on",
            v.brightness_percent,
            screen.as_str()
        ))
    } else {
        Buf::format(format_args!(
            "{}% · screen {} · off {} min",
            v.brightness_percent,
            screen.as_str(),
            v.power_off_min
        ))
    }
}

fn title_of(screen: Screen) -> &'static str {
    match screen {
        Screen::Home => "Neo",
        Screen::Browse => "Music",
        Screen::Playlists => "Playlists",
        Screen::Settings => "Settings",
        Screen::Eq => "Equalizer",
        Screen::DacFilter => "DAC filter",
        Screen::Power => "Power Profile",
        Screen::NowPlaying => "Now Playing",
        Screen::TrackInfo => "Track info",
        Screen::Queue => "Queue",
    }
}

/// Describes the frame for `now` into `scene`.
pub fn build<'a>(ui: &Ui, state: &AppState<'a>, now: u32, fonts: &Fonts, scene: &mut Scene<'a>) {
    scene.clear();
    let p = palette(state.theme);
    if ui.locked() {
        lock(scene, state, p);
    } else {
        match ui.screen() {
            Screen::NowPlaying => match state.playing {
                Some(np) => player(scene, ui, state, &np, now, p, fonts),
                None => empty(scene, state, p, "Nothing playing"),
            },
            Screen::TrackInfo => track_info(scene, state, p),
            screen => lists(scene, ui, state, screen, now, p, fonts),
        }
    }
    overlay(scene, ui, state, now, p);
}

fn empty<'a>(scene: &mut Scene<'a>, state: &AppState, p: &Palette, msg: &'a str) {
    header(scene, state, "Now Playing", p);
    scene.push(Rect::new(0, HEADER, WIDTH, 320 - HEADER), Paint::Fill(p.bg));
    text(
        scene,
        Rect::new(0, 150, WIDTH, 20),
        Label::Str(msg),
        Face::Body,
        p.dim,
        Align::Center,
        Overflow::Ellipsis,
    );
}

fn lists<'a>(
    scene: &mut Scene<'a>,
    ui: &Ui,
    state: &AppState<'a>,
    screen: Screen,
    now: u32,
    p: &Palette,
    fonts: &Fonts,
) {
    let title = match screen {
        Screen::Browse if !state.library.title.is_empty() => state.library.title,
        _ => title_of(screen),
    };
    header(scene, state, title, p);
    let level = ui.level();
    let mut ctx = ListCtx {
        top_y: HEADER,
        rows: visible_rows(screen),
        len: list_len(screen, state),
        first: level.top,
        cursor: level.cursor,
        scroll_ms: ui.scroll_elapsed(now),
        fonts,
    };
    let s = state.settings;
    match screen {
        Screen::Home => list(scene, &ctx, p, |i| {
            let mut r = Row::new(Label::Str(match HOME[i] {
                HomeItem::NowPlaying => "Now Playing",
                HomeItem::Music => "Music",
                HomeItem::Playlists => "Playlists",
                HomeItem::Settings => "Settings",
            }));
            r.chevron = true;
            match HOME[i] {
                HomeItem::NowPlaying => {
                    r.sub = Some(Label::Str(
                        state.playing.map_or("Nothing playing", |n| n.label()),
                    ));
                }
                HomeItem::Playlists => {
                    r.sub = Some(Label::Buf(Buf::format(format_args!(
                        "{} playlists",
                        state.playlists.len()
                    ))))
                }
                _ => {}
            }
            r
        }),
        Screen::Browse => {
            if ctx.len == 0 {
                hint(scene, p, "Empty folder", None);
            } else {
                rows(scene, &ctx, p, &state.library);
            }
        }
        Screen::Queue => {
            if ctx.len == 0 {
                hint(
                    scene,
                    p,
                    "Nothing queued",
                    Some("Hold OK, press Vol+ or Vol- on a track"),
                );
            } else {
                rows(scene, &ctx, p, &state.queue);
            }
        }
        Screen::Playlists => list(scene, &ctx, p, |i| {
            let pl = state.playlists[i];
            let mut r = Row::new(Label::Str(pl.name));
            r.sub = Some(Label::Buf(if pl.stats.missing > 0 {
                Buf::format(format_args!(
                    "{} tracks · {} not found",
                    pl.stats.resolved, pl.stats.missing
                ))
            } else {
                Buf::format(format_args!("{} tracks", pl.stats.resolved))
            }));
            r.chevron = true;
            r
        }),
        Screen::Settings => list(scene, &ctx, p, |i| {
            let item = SETTINGS[i];
            let (label, value) = match item {
                SettingsItem::Eq => (
                    "Equalizer",
                    Label::Str(state.eq_presets.get(s.eq).map_or("Off", |e| e.name)),
                ),
                SettingsItem::DacFilter => ("DAC filter", Label::Str(s.dac_filter.name())),
                SettingsItem::Power => (
                    "Power Profile",
                    Label::Str(PowerProfile::matching(s.power).map_or("Custom", |p| p.name())),
                ),
                SettingsItem::Bluetooth => ("Bluetooth", on_off(state.bluetooth)),
                SettingsItem::BtAutoOff => (
                    "Bluetooth auto-off",
                    Label::Str(match s.bt_auto_off {
                        BtAutoOff::Min5 => "5 min",
                        BtAutoOff::Min10 => "10 min",
                        BtAutoOff::Never => "Never",
                    }),
                ),
                SettingsItem::Theater => ("Theater mode", on_off(s.theater)),
                SettingsItem::Focus => ("Focus mode", on_off(s.focus)),
                SettingsItem::Theme => (
                    "Theme",
                    Label::Str(if state.theme == Theme::Dark {
                        "Dark"
                    } else {
                        "Light"
                    }),
                ),
                SettingsItem::PlayMode => ("Play mode", Label::Str(mode_name(s.play_mode))),
            };
            let mut r = Row::new(Label::Str(label));
            r.value = Some(value);
            r.chevron = matches!(
                item,
                SettingsItem::Eq | SettingsItem::DacFilter | SettingsItem::Power
            );
            r
        }),
        Screen::Eq => {
            let graph = Rect::new(0, HEADER, WIDTH, 116);
            scene.push(graph, Paint::Fill(p.bg));
            let shown = state
                .eq_presets
                .get(usize::from(level.cursor))
                .map_or([0; 31], |e| e.gains);
            scene.push(
                Rect::new(12, HEADER + 10, 217, 80),
                Paint::EqBars {
                    gains: shown,
                    bar: p.accent,
                    axis: p.line,
                },
            );
            for (band, label) in [(0, "20"), (10, "200"), (20, "2k"), (30, "20k")] {
                let x = 12 + band * 7 + 2;
                text(
                    scene,
                    Rect::new(x - 20, HEADER + 94, 40, 15),
                    Label::Str(label),
                    Face::Small,
                    p.dim,
                    Align::Center,
                    Overflow::Clip,
                );
            }
            ctx.top_y = HEADER + 116;
            list(scene, &ctx, p, |i| {
                let e = state.eq_presets[i];
                let mut r = Row::new(Label::Str(e.name));
                r.sub = Some(match e.source {
                    EqSource::BuiltIn => Label::Str("31 bands"),
                    EqSource::AutoEq { rms_tenths } => Label::Buf(Buf::format(format_args!(
                        "AutoEQ · fit within {}.{} dB",
                        rms_tenths / 10,
                        rms_tenths % 10
                    ))),
                });
                r.radio = Some(i == s.eq);
                r
            });
        }
        Screen::DacFilter => list(scene, &ctx, p, |i| {
            let f = DacFilter::ALL[i];
            let mut r = Row::new(Label::Str(f.name()));
            r.sub = Some(Label::Str(f.note()));
            r.radio = Some(f == s.dac_filter);
            r
        }),
        Screen::Power => {
            list(scene, &ctx, p, |i| {
                let prof = PowerProfile::ALL[i];
                let mut r = Row::new(Label::Str(prof.name()));
                r.sub = Some(Label::Buf(power_note(prof)));
                r.radio = Some(PowerProfile::matching(s.power) == Some(prof));
                r
            });
            if PowerProfile::matching(s.power).is_none() {
                let v = s.power;
                let note = Buf::format(format_args!(
                    "Custom: {}%, screen off after {} s",
                    v.brightness_percent, v.screen_off_s
                ));
                text(
                    scene,
                    Rect::new(PAD, HEADER + 3 * ROW + 12, WIDTH - 2 * PAD, 15),
                    Label::Buf(note),
                    Face::Small,
                    p.dim,
                    Align::Left,
                    Overflow::Ellipsis,
                );
            }
        }
        Screen::NowPlaying | Screen::TrackInfo => {}
    }
}

/// A list of folder entries, by label.
fn rows<'a>(scene: &mut Scene<'a>, ctx: &ListCtx, p: &Palette, folder: &Folder<'a>) {
    list(scene, ctx, p, |i| match folder.entry(i) {
        Some(e) => {
            let mut r = Row::new(Label::Str(e.label()));
            r.chevron = e.kind != EntryKind::Track;
            r
        }
        None => Row::new(Label::Str("")),
    });
}

/// An empty list's message, and a smaller line under it.
fn hint<'a>(scene: &mut Scene<'a>, p: &Palette, msg: &'a str, more: Option<&'a str>) {
    scene.push(Rect::new(0, HEADER, WIDTH, 280), Paint::Fill(p.bg));
    text(
        scene,
        Rect::new(0, 150, WIDTH, 20),
        Label::Str(msg),
        Face::Body,
        p.dim,
        Align::Center,
        Overflow::Clip,
    );
    if let Some(more) = more {
        text(
            scene,
            Rect::new(PAD, 176, WIDTH - 2 * PAD, 15),
            Label::Str(more),
            Face::Small,
            p.dim,
            Align::Center,
            Overflow::Ellipsis,
        );
    }
}

/// An initial as the jump by letter shows it: the letter, or for a digit
/// run its first digit and as many zeros as the run has digits after it
/// ("30" for 30 to 39), and "10000+" past five digits.
pub fn initial_label(initial: Initial) -> Buf {
    use core::fmt::Write;
    let mut b = Buf::default();
    if let Some(c) = initial.letter() {
        let _ = b.write_char(c);
    } else if let Some((count, digit)) = initial.digits() {
        let _ = b.write_char(digit);
        for _ in 1..count.min(5) {
            let _ = b.write_char('0');
        }
        if count > 5 {
            let _ = b.write_char('+');
        }
    }
    b
}

fn player<'a>(
    scene: &mut Scene<'a>,
    ui: &Ui,
    state: &AppState<'a>,
    np: &NowPlaying<'a>,
    now: u32,
    p: &Palette,
    fonts: &Fonts,
) {
    let ground = player_ground(state);
    let ink = p.fg;
    let hidden = ui.focus_hidden();
    scene.push(Rect::SCREEN, Paint::Fill(ground));
    if !hidden {
        let mode = match state.settings.play_mode {
            PlayMode::Once => icons::REPEAT,
            PlayMode::All => icons::REPEAT_ARROWS,
            PlayMode::One => icons::REPEAT_ONE,
            PlayMode::Shuffle => icons::SHUFFLE,
        };
        scene.push(
            Rect::new(10, 8, 22, 20),
            Paint::Icon {
                icon: mode,
                color: ink,
            },
        );
        if let Some(c) = clock(state) {
            text(
                scene,
                Rect::new(80, 10, 80, 15),
                Label::Buf(c),
                Face::Small,
                ink,
                Align::Center,
                Overflow::Clip,
            );
        }
        status_icons(scene, state, 8, ink, ground);
    }
    let lyrics = np.lyrics.filter(|l| state.settings.lyrics && l.len > 0);
    if let Some(lyrics) = lyrics {
        let area = if hidden { LYRICS_FOCUS } else { LYRICS };
        lyric_lines(
            scene,
            ui,
            (np.track, &lyrics),
            area,
            (ground, ink),
            now,
            fonts,
        );
    } else {
        art(scene, np, hidden, (ground, ink), p, fonts);
    }
    let (title_y, artist_y) = if hidden { (226, 248) } else { (190, 211) };
    let box_w = WIDTH - 2 * 12;
    let title = np.label();
    let over = fonts.measure(Face::Body, title) - box_w;
    let scroll = Overflow::Scroll(scroll_offset(over, ui.scroll_elapsed(now)));
    text(
        scene,
        Rect::new(12, title_y, box_w, 20),
        Label::Str(title),
        Face::Body,
        ink,
        Align::Center,
        scroll,
    );
    let artist = np
        .artist
        .filter(|a| !a.is_empty())
        .unwrap_or("Unknown artist");
    text(
        scene,
        Rect::new(12, artist_y, box_w, 15),
        Label::Str(artist),
        Face::Small,
        dim(ground, ink, 200),
        Align::Center,
        Overflow::Ellipsis,
    );
    if hidden {
        return;
    }
    text(
        scene,
        Rect::new(20, 232, 90, 20),
        Label::Buf(time(np.elapsed_ms)),
        Face::Body,
        ink,
        Align::Left,
        Overflow::Clip,
    );
    text(
        scene,
        Rect::new(130, 232, 90, 20),
        Label::Buf(time(np.duration_ms)),
        Face::Body,
        ink,
        Align::Right,
        Overflow::Clip,
    );
    let fraction = if np.duration_ms == 0 {
        0
    } else {
        (u64::from(np.elapsed_ms.min(np.duration_ms)) * 1000 / u64::from(np.duration_ms)) as u16
    };
    let cols = neo_theater::progress_columns(ground);
    scene.push(
        Rect::new(13, 252, 214, 18),
        Paint::Progress {
            fraction,
            played: cols.played,
            unplayed: cols.unplayed,
            knob: p.accent,
            stroke: p.contrast,
        },
    );
    let glyphs = [
        icons::CHEV_LEFT,
        icons::PREV,
        if np.playing {
            icons::PAUSE
        } else {
            icons::PLAY
        },
        icons::NEXT,
        icons::CHEV_RIGHT,
    ];
    for (x, icon) in TRANSPORT_X.into_iter().zip(glyphs) {
        scene.push(
            Rect::new(x - 16, 275, 32, 32),
            Paint::Icon { icon, color: ink },
        );
    }
}

/// The lyrics around the line playing, that line in the ink and centred
/// in `area`, the others dimmed with their distance; when a line takes
/// over, the lines scroll one line on in [`crate::ui::LYRIC_SCROLL_MS`].
fn lyric_lines<'a>(
    scene: &mut Scene<'a>,
    ui: &Ui,
    (track, lyrics): (u32, &Lyrics<'a>),
    area: Rect,
    (ground, ink): (u16, u16),
    now: u32,
    fonts: &Fonts,
) {
    let (line, shift) = ui.lyric_scroll(now, track, lyrics.current);
    let centre = area.y + (area.h - LYRIC_PITCH) / 2 + shift;
    for i in lyrics.first..(lyrics.first + crate::state::LYRIC_WINDOW).min(lyrics.len) {
        let away = i as i32 - line;
        let top = centre + (away * i32::from(LYRIC_PITCH)) as i16;
        let rect = area.intersect(&Rect::new(area.x, top, area.w, LYRIC_PITCH));
        if rect.is_empty() {
            continue;
        }
        let text = lyrics.line(i);
        let (color, overflow) = match away.unsigned_abs() {
            0 => {
                let over = fonts.measure(Face::Body, text) - area.w;
                let elapsed = ui.lyric_elapsed(now);
                (ink, Overflow::Scroll(scroll_offset(over, elapsed)))
            }
            1 => (dim(ground, ink, 150), Overflow::Ellipsis),
            2 => (dim(ground, ink, 105), Overflow::Ellipsis),
            _ => (dim(ground, ink, 70), Overflow::Ellipsis),
        };
        scene.push(
            rect,
            Paint::Lyric {
                text: Label::Str(text),
                color,
                top: top + 2,
                overflow,
            },
        );
    }
}

/// The cover, or the no-art tile, with the format's badge.
fn art<'a>(
    scene: &mut Scene<'a>,
    np: &NowPlaying<'a>,
    hidden: bool,
    (ground, ink): (u16, u16),
    p: &Palette,
    fonts: &Fonts,
) {
    let art = if hidden { ART_FOCUS } else { ART };
    match np.cover {
        Some(cover) => scene.push(
            art,
            Paint::Cover {
                cover,
                ground,
                radius: 10,
            },
        ),
        None => {
            scene.push(
                art,
                Paint::Outline {
                    color: ink,
                    radius: 10,
                    width: 2,
                },
            );
            scene.push(art, Paint::Note { color: ink });
        }
    }
    if !np.format.is_empty() {
        let w = fonts.measure(Face::Small, np.format) + 14;
        let image = np
            .cover
            .map_or(art, |c| crate::gfx::fit(art, c.width, c.height));
        let badge = Rect::new(image.right() - 5 - w, image.bottom() - 5 - 18, w, 18);
        let tile = if np.cover.is_some() {
            dim(p.contrast, p.bg, 220)
        } else {
            ground
        };
        scene.push(
            badge,
            Paint::RoundRect {
                color: tile,
                radius: 9,
            },
        );
        text(
            scene,
            Rect::new(badge.x, badge.y + 2, badge.w, 15),
            Label::Str(np.format),
            Face::Small,
            ink,
            Align::Center,
            Overflow::Clip,
        );
    }
}

fn unknown(v: Option<&str>) -> Label<'_> {
    Label::Str(v.filter(|s| !s.is_empty()).unwrap_or("Unknown"))
}

fn rate(hz: u32) -> Buf {
    if hz.is_multiple_of(1000) {
        Buf::format(format_args!("{} kHz", hz / 1000))
    } else {
        Buf::format(format_args!("{}.{} kHz", hz / 1000, hz % 1000 / 100))
    }
}

fn track_info<'a>(scene: &mut Scene<'a>, state: &AppState<'a>, p: &Palette) {
    header(scene, state, "Track info", p);
    scene.push(Rect::new(0, HEADER, WIDTH, 320 - HEADER), Paint::Fill(p.bg));
    let Some(np) = state.playing else { return };
    let resolution = match (np.sample_rate, np.bits) {
        (0, _) => Label::Str("Unknown"),
        (hz, 0) => Label::Buf(rate(hz)),
        (hz, bits) => Label::Buf(Buf::format(format_args!(
            "{}-bit / {}",
            bits,
            rate(hz).as_str()
        ))),
    };
    let bitrate = match np.bitrate_kbps {
        0 => Label::Str("Unknown"),
        k => Label::Buf(Buf::format(format_args!("{k} kbps"))),
    };
    let tenths = (np.size_bytes + 50_000) / 100_000;
    let size = Label::Buf(Buf::format(format_args!(
        "{}.{} MB",
        tenths / 10,
        tenths % 10
    )));
    let rows: [(&str, Label<'a>); 7] = [
        ("Title", Label::Str(np.label())),
        ("Artist", unknown(np.artist)),
        ("Album", unknown(np.album)),
        ("Format", unknown(Some(np.format))),
        ("Resolution", resolution),
        ("Bitrate", bitrate),
        ("Size", size),
    ];
    for (i, (label, value)) in rows.into_iter().enumerate() {
        let y = HEADER + ROW * i as i16;
        text(
            scene,
            Rect::new(PAD, y + 3, 200, 15),
            Label::Str(label),
            Face::Small,
            p.dim,
            Align::Left,
            Overflow::Clip,
        );
        text(
            scene,
            Rect::new(PAD, y + 17, WIDTH - 2 * PAD, 20),
            value,
            Face::Body,
            p.fg,
            Align::Left,
            Overflow::Ellipsis,
        );
        if i < 6 {
            scene.push(
                Rect::new(PAD, y + ROW - 1, WIDTH - 2 * PAD, 1),
                Paint::Fill(p.line),
            );
        }
    }
}

fn lock<'a>(scene: &mut Scene<'a>, state: &AppState<'a>, p: &Palette) {
    let ground = if state.playing.is_some() {
        player_ground(state)
    } else {
        p.bg
    };
    scene.push(Rect::SCREEN, Paint::Fill(ground));
    if let Some(c) = clock(state) {
        text(
            scene,
            Rect::new(80, 10, 80, 15),
            Label::Buf(c),
            Face::Small,
            p.fg,
            Align::Center,
            Overflow::Clip,
        );
    }
    status_icons(scene, state, 8, p.fg, ground);
    scene.push(
        Rect::new(104, 44, 32, 40),
        Paint::Lock {
            color: p.accent,
            ground,
        },
    );
    match state.playing {
        Some(np) => {
            text(
                scene,
                Rect::new(0, 100, WIDTH, 41),
                Label::Buf(time(np.elapsed_ms)),
                Face::Large,
                p.fg,
                Align::Center,
                Overflow::Clip,
            );
            let total = Buf::format(format_args!("of {}", time(np.duration_ms).as_str()));
            text(
                scene,
                Rect::new(0, 146, WIDTH, 20),
                Label::Buf(total),
                Face::Body,
                dim(ground, p.fg, 180),
                Align::Center,
                Overflow::Clip,
            );
            text(
                scene,
                Rect::new(16, 196, WIDTH - 32, 20),
                Label::Str(np.label()),
                Face::Body,
                p.fg,
                Align::Center,
                Overflow::Ellipsis,
            );
            let artist = np
                .artist
                .filter(|a| !a.is_empty())
                .unwrap_or("Unknown artist");
            text(
                scene,
                Rect::new(16, 218, WIDTH - 32, 15),
                Label::Str(artist),
                Face::Small,
                dim(ground, p.fg, 200),
                Align::Center,
                Overflow::Ellipsis,
            );
        }
        None => {
            if let Some(c) = clock(state) {
                text(
                    scene,
                    Rect::new(0, 110, WIDTH, 41),
                    Label::Buf(c),
                    Face::Large,
                    p.fg,
                    Align::Center,
                    Overflow::Clip,
                );
            }
        }
    }
    text(
        scene,
        Rect::new(0, 292, WIDTH, 15),
        Label::Str("Locked · press Power to unlock"),
        Face::Small,
        dim(ground, p.fg, 150),
        Align::Center,
        Overflow::Clip,
    );
}

/// The Bluetooth hold indicator and toast, over any screen.
fn overlay(scene: &mut Scene, ui: &Ui, state: &AppState, now: u32, p: &Palette) {
    let pill = Rect::new(40, 46, 160, 40);
    if let Some(initial) = ui.letter() {
        let label = initial_label(initial);
        // A letter or two digits in a square-ish tile; "10000+" across.
        let tile = if label.as_str().chars().count() <= 2 {
            Rect::new(60, 112, 120, 96)
        } else {
            Rect::new(10, 112, 220, 96)
        };
        scene.push(
            tile,
            Paint::RoundRect {
                color: p.panel,
                radius: 16,
            },
        );
        scene.push(
            tile,
            Paint::Big {
                text: Label::Buf(label),
                color: p.fg,
            },
        );
    } else if let Some(progress) = ui.power_hold(now) {
        scene.push(
            pill,
            Paint::RoundRect {
                color: p.panel,
                radius: 20,
            },
        );
        scene.push(
            Rect::new(pill.x + 12, pill.y + 10, 12, 20),
            Paint::Icon {
                icon: icons::BLUETOOTH,
                color: p.fg,
            },
        );
        let label = if state.bluetooth {
            "Hold: Bluetooth off"
        } else {
            "Hold: Bluetooth on"
        };
        text(
            scene,
            Rect::new(pill.x + 32, pill.y + 6, 120, 15),
            Label::Str(label),
            Face::Small,
            p.fg,
            Align::Left,
            Overflow::Clip,
        );
        scene.push(
            Rect::new(pill.x + 32, pill.y + 25, 112, 5),
            Paint::Meter {
                fraction: progress,
                fill: p.accent,
                track: dim(p.panel, p.fg, 60),
            },
        );
    } else if let Some(Toast::Bluetooth(on)) = ui.toast(now) {
        scene.push(
            pill,
            Paint::RoundRect {
                color: p.panel,
                radius: 20,
            },
        );
        scene.push(
            Rect::new(pill.x + 14, pill.y + 10, 12, 20),
            Paint::Icon {
                icon: icons::BLUETOOTH,
                color: if on { p.accent } else { p.fg },
            },
        );
        let label = if on { "Bluetooth on" } else { "Bluetooth off" };
        text(
            scene,
            Rect::new(pill.x + 34, pill.y + 10, 116, 20),
            Label::Str(label),
            Face::Body,
            p.fg,
            Align::Left,
            Overflow::Clip,
        );
    } else if let Some(toast @ (Toast::Queue(_) | Toast::Lyrics(_))) = ui.toast(now) {
        scene.push(
            pill,
            Paint::RoundRect {
                color: p.panel,
                radius: 20,
            },
        );
        let label = match toast {
            Toast::Queue(Queued::Next) => "Plays next",
            Toast::Queue(Queued::Added) => "Added to queue",
            Toast::Queue(Queued::Full) => "Queue full",
            Toast::Lyrics(true) => "Lyrics on",
            _ => "Lyrics off",
        };
        text(
            scene,
            Rect::new(pill.x, pill.y + 10, pill.w, 20),
            Label::Str(label),
            Face::Body,
            p.fg,
            Align::Center,
            Overflow::Clip,
        );
    }
}
