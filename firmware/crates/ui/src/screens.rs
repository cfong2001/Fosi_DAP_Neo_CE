//! Every screen as a list of nodes, from the app state and the interface's
//! own state. Layouts follow CE's coordinates where CE has them
//! (`patches/player_ui`, `patches/focus_mode/design.md`) and stock's list
//! geometry: a 40-pixel title band and seven 40-pixel rows.

use neo_ui_assets as icons;

use crate::gfx::{HEIGHT, Rect, WIDTH};
use crate::scene::{Align, Buf, KNOB, Label, Overflow, Paint, Scene, WAVE_PERIOD, dim};
use crate::state::{
    AppState, Auto, BtAutoOff, BtLink, CHECKS, Check, DacFilter, EntryKind, Folder, Grid, Ground,
    Initial, Lyrics, MADE, NowPlaying, PlayMode, PowerProfile, SelfCheck, Small, Tag, VOLUME_MAX,
    Verdict,
};
use crate::text::{Face, Fonts};
use crate::ui::{
    ADD_Y, BT_ROWS, BtRow, CLOCK_ROWS, ClockRow, Did, EQ_ROWS, EqMode, EqRow, FAVOURITES, HOME,
    HOME_SOUND, HomeItem, LISTS, LYRIC_PITCH, Mode, PLAY_NEXT, PlaylistRow, SETTINGS, Screen,
    SettingsItem, Toast, UP_NEXT, Ui, addable, beside, first_cell, list_len, new_list, offers,
    scroll_offset,
};

/// Soft focus's colours for one background.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub bg: u16,
    /// The player's ground runs from `top` to `foot`; both are `bg` on a
    /// plain one.
    pub top: u16,
    pub foot: u16,
    pub fg: u16,
    pub dim: u16,
    /// Grouped cards on the ground.
    pub surf: u16,
    pub accent: u16,
    /// Text on an accent fill: a grabbed control.
    pub on_accent: u16,
    /// The selected row's fill, and the text on it.
    pub sel: u16,
    pub on_sel: u16,
    pub line: u16,
    /// The knob's stroke and the badge's tile.
    pub contrast: u16,
    /// Tiles that must read against the ground, such as the EQ bands'.
    pub panel: u16,
}

impl Palette {
    /// `a` moved `alpha` of 255 of the way to `b`, colour by colour.
    pub fn between(a: &Palette, b: &Palette, alpha: u8) -> Palette {
        let at = |a: u16, b: u16| dim(a, b, alpha);
        Palette {
            bg: at(a.bg, b.bg),
            top: at(a.top, b.top),
            foot: at(a.foot, b.foot),
            fg: at(a.fg, b.fg),
            dim: at(a.dim, b.dim),
            surf: at(a.surf, b.surf),
            accent: at(a.accent, b.accent),
            on_accent: at(a.on_accent, b.on_accent),
            sel: at(a.sel, b.sel),
            on_sel: at(a.on_sel, b.on_sel),
            line: at(a.line, b.line),
            contrast: at(a.contrast, b.contrast),
            panel: at(a.panel, b.panel),
        }
    }

    /// The player's ground.
    fn ground(&self) -> Paint<'static> {
        Paint::Ground {
            top: self.top,
            bottom: self.foot,
        }
    }
}

/// `0xRRGGBB` to RGB565, truncating.
const fn rgb(c: u32) -> u16 {
    (((c >> 19) & 31) << 11 | ((c >> 10) & 63) << 5 | ((c >> 3) & 31)) as u16
}

/// `a` moved `n`/256 of the way to `b`, per 8-bit channel.
const fn mix(a: u32, b: u32, n: u32) -> u32 {
    let mut out = 0;
    let mut shift = 0;
    while shift < 24 {
        let x = (a >> shift) & 255;
        let y = (b >> shift) & 255;
        out |= ((x * (256 - n) + y * n) / 256) << shift;
        shift += 8;
    }
    out
}

/// Soft focus on a dark ground: blue-grey, a pale blue accent.
pub const DARK: Palette = Palette {
    bg: rgb(0x0e1015),
    top: rgb(0x0e1015),
    foot: rgb(0x0e1015),
    fg: rgb(0xe6e7ee),
    dim: rgb(0x9ca1b0),
    surf: rgb(0x1c1f27),
    accent: rgb(0xb1c5ff),
    on_accent: rgb(0x002c71),
    sel: rgb(0x2a4386),
    on_sel: rgb(0xdae2ff),
    line: rgb(0x2c303b),
    contrast: rgb(0xe6e7ee),
    panel: rgb(mix(0x0e1015, 0xe6e7ee, 41)),
};

/// Soft focus on a light ground: white cards, a deep blue accent.
pub const LIGHT: Palette = Palette {
    bg: rgb(0xf4f5fa),
    top: rgb(0xf4f5fa),
    foot: rgb(0xf4f5fa),
    fg: rgb(0x16181d),
    dim: rgb(0x5d6170),
    surf: rgb(0xffffff),
    accent: rgb(0x3a5ba9),
    on_accent: rgb(0xffffff),
    sel: rgb(0xdae2ff),
    on_sel: rgb(0x001848),
    line: rgb(0xdfe1e8),
    contrast: rgb(0x16181d),
    panel: rgb(mix(0xf4f5fa, 0x16181d, 41)),
};

/// The colours of the home tiles, in `HOME` order, on light and dark.
pub const TILES: [[u16; 6]; 2] = [
    [
        rgb(0x3a5ba9),
        rgb(0x5b6fa8),
        rgb(0x8a5b9e),
        rgb(0xa8743a),
        rgb(0x4f8a5b),
        rgb(0x5c5f6a),
    ],
    [
        rgb(0x3a5ba9),
        rgb(0x5b6fa8),
        rgb(0x8a5b9e),
        rgb(0xa8743a),
        rgb(0x4f8a5b),
        rgb(0x7a7d88),
    ],
];

/// A theater palette on a cover's frame colour: the ground is that colour,
/// the ink white or black, whichever contrasts more, and every other
/// colour the ground mixed toward the ink. The accent and the selected
/// row are the ink itself, so nothing clashes with the cover.
pub fn theater(avg: [u8; 3]) -> Palette {
    let [r, g, b] = avg.map(u32::from);
    let ground = r << 16 | g << 8 | b;
    // Relative luminance scaled by 10,000 x 255^2, with sRGB's curve
    // taken as c^2 (4 + c) / 5 (within 0.01 of it): white text contrasts
    // more than black below about 0.18.
    let lin = |c: u32| c * c * (1020 + c) / 1275;
    let lum = 2126 * lin(r) + 7152 * lin(g) + 722 * lin(b);
    let dark = lum < 116_500_000;
    let ink = if dark { 0xffffff } else { 0x000000 };
    Palette {
        bg: rgb(ground),
        // Away from the ink, so nothing on it loses contrast.
        top: rgb(if dark {
            ground
        } else {
            mix(ground, 0xffffff, 96)
        }),
        foot: rgb(if dark {
            mix(ground, 0x000000, 150)
        } else {
            ground
        }),
        fg: rgb(ink),
        dim: rgb(mix(ground, ink, 204)),
        surf: rgb(mix(ground, ink, if dark { 36 } else { 26 })),
        accent: rgb(ink),
        on_accent: rgb(ground),
        sel: rgb(ink),
        on_sel: rgb(ground),
        line: rgb(mix(ground, ink, 61)),
        contrast: rgb(ink),
        panel: rgb(mix(ground, ink, 41)),
    }
}

fn ground_palette(ground: Ground, state: &AppState) -> Palette {
    match ground {
        Ground::Dark => DARK,
        Ground::Light => LIGHT,
        Ground::Theater => state
            .playing
            .and_then(|n| n.cover)
            .and_then(|c| c.frame)
            .map_or(
                DARK,
                if state.shelved() {
                    crate::shelf::tamed
                } else {
                    theater
                },
            ),
    }
}

/// The menus' colours: their background setting, on the playing cover
/// for theater.
pub fn menu_palette(state: &AppState) -> Palette {
    ground_palette(state.settings.menu, state)
}

/// The player's colours, as [`menu_palette`] for its own setting.
pub fn player_palette(state: &AppState) -> Palette {
    ground_palette(state.settings.player, state)
}

/// The home tiles' colours for a palette's ground.
pub fn tiles(p: &Palette) -> &'static [u16; 6] {
    &TILES[(p.bg == LIGHT.bg) as usize]
}

pub const HEADER: i16 = 64;
pub const ROW: i16 = 36;
/// Rows with a smaller line under their label, six on a screen.
pub const TALL: i16 = 42;
/// The compact header the EQ, Settings' own lists and track info keep, and
/// their rows.
const BAR: i16 = 40;
const BAR_ROW: i16 = 40;
const PAD: i16 = 14;
/// The player's art box, in focus mode too: the cover never moves when the
/// controls go. A cover is kept fitted to it (`neo_cover::cache::BOX`).
pub const ART: Rect = Rect::new(32, 34, 176, 176);
/// Now playing's lyrics, between the status row and Find's time.
pub const LYRICS: Rect = Rect::new(8, 32, 224, 182);
pub const ART_HOME: Rect = Rect::new(18, 40, 60, 60);
const HERO: Rect = Rect::new(8, 30, 224, 80);
/// The cover shadow's strength (255 full black).
const SHADOW: u8 = 110;

pub const TRANSPORT_X: [i16; 5] = [16, 64, 120, 176, 224];

pub(crate) fn text<'a>(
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

/// The time, in 24-hour time or with AM and PM as the settings ask.
pub fn clock(state: &AppState) -> Option<Buf> {
    let (h, m) = state.clock?;
    Some(if state.settings.clock_24h {
        Buf::format(format_args!("{h}:{m:02}"))
    } else {
        let half = if h < 12 { "AM" } else { "PM" };
        Buf::format(format_args!("{}:{m:02} {half}", (h + 11) % 12 + 1))
    })
}

/// Battery, Bluetooth and headphones from the right edge; returns the
/// leftmost x used.
pub(crate) fn status_icons(
    scene: &mut Scene,
    state: &AppState,
    y: i16,
    ink: u16,
    ground: u16,
) -> i16 {
    let mut x = WIDTH - 12;
    if let Some(battery) = state.battery {
        x -= 27;
        scene.push(
            Rect::new(x, y + 3, 27, 13),
            Paint::Battery {
                percent: battery.percent,
                charging: battery.charging,
                ink,
            },
        );
    }
    if state.sleep_min.is_some() {
        x -= 20;
        scene.push(
            Rect::new(x, y + 1, 16, 18),
            Paint::Icon {
                icon: icons::SLEEP,
                color: ink,
            },
        );
    }
    if state.bluetooth {
        // Full ink with a link, faint while the module looks for one.
        let color = if state.bt.link == BtLink::Connected {
            ink
        } else {
            dim(ground, ink, 110)
        };
        x -= 18;
        scene.push(
            Rect::new(x, y, 12, 20),
            Paint::Icon {
                icon: icons::BLUETOOTH,
                color,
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

/// The compact header the EQ, the album grid, Settings' own lists and track
/// info keep: the way back and the title in the body face, the status
/// icons, a rule under them.
pub(crate) fn header<'a>(scene: &mut Scene<'a>, state: &AppState, title: &'a str, p: &Palette) {
    scene.push(Rect::new(0, 0, WIDTH, BAR), Paint::Fill(p.bg));
    let left = status_icons(scene, state, 10, p.fg, p.bg);
    scene.push(
        Rect::new(PAD, 14, 7, 12),
        Paint::Icon {
            icon: icons::BACK,
            color: p.accent,
        },
    );
    text(
        scene,
        Rect::new(PAD + 14, 10, left - PAD - 22, 20),
        Label::Str(title),
        Face::Body,
        p.fg,
        Align::Left,
        Overflow::Ellipsis,
    );
    scene.push(Rect::new(0, BAR - 1, WIDTH, 1), Paint::Fill(p.line));
}

/// Soft focus's large header: the clock and status icons on one line, the
/// screen it came from as a caption when there is one, and the title in
/// the title face (`Fonts::title_face`).
fn big_header<'a>(
    scene: &mut Scene<'a>,
    state: &AppState,
    (title, back): (&'a str, Option<&'a str>),
    p: &Palette,
    fonts: &Fonts,
) {
    scene.push(Rect::new(0, 0, WIDTH, HEADER), Paint::Fill(p.bg));
    if let Some(c) = clock(state) {
        text(
            scene,
            Rect::new(PAD, 6, 72, 15),
            Label::Buf(c),
            Face::Small,
            p.fg,
            Align::Left,
            Overflow::Clip,
        );
    }
    status_icons(scene, state, 3, p.fg, p.bg);
    if let Some(back) = back {
        scene.push(
            Rect::new(PAD, 24, 7, 12),
            Paint::Icon {
                icon: icons::BACK,
                color: p.accent,
            },
        );
        text(
            scene,
            Rect::new(PAD + 10, 22, 120, 15),
            Label::Str(back),
            Face::Small,
            p.accent,
            Align::Left,
            Overflow::Ellipsis,
        );
    }
    let face = fonts.title_face(title);
    let y = if face == Face::Title { 36 } else { 41 };
    text(
        scene,
        Rect::new(PAD, y, WIDTH - 2 * PAD, face.line_height()),
        Label::Str(title),
        face,
        p.fg,
        Align::Left,
        Overflow::Ellipsis,
    );
}

/// What sits left of a row's label.
#[derive(Clone, Copy)]
pub(crate) enum Badge {
    /// Home's icon on a rounded tile of its colour.
    Tile(neo_ui_assets::Icon, u16),
    /// An entry's initial in a circle.
    Letter(char),
    /// A track's number.
    Number(u16),
    /// The track that plays, or one that was queued.
    Mark(neo_ui_assets::Icon),
}

/// What one list row shows.
pub(crate) struct Row<'a> {
    label: Label<'a>,
    sub: Option<Label<'a>>,
    value: Option<Label<'a>>,
    chevron: bool,
    radio: Option<bool>,
    pub badge: Option<Badge>,
}

impl<'a> Row<'a> {
    pub fn new(label: Label<'a>) -> Self {
        Self {
            label,
            sub: None,
            value: None,
            chevron: false,
            radio: None,
            badge: None,
        }
    }
}

pub(crate) struct ListCtx<'f> {
    pub top_y: i16,
    pub rows: u16,
    pub len: usize,
    pub first: u16,
    pub cursor: u16,
    pub scroll_ms: u32,
    /// How far the selection is from its row, and the rows from their
    /// places ([`Ui::glide`]).
    pub glide: (i16, i16),
    pub fonts: &'f Fonts<'f>,
    /// Row height: [`ROW`] under the large header, [`BAR_ROW`] under the
    /// compact one.
    pub row: i16,
    /// The rows sit on one rounded card of the surface colour.
    pub card: bool,
}

/// Where a card sits in from the screen's sides.
const CARD_X: i16 = 8;

/// An entry's initial for its badge: its first letter or digit, in upper
/// case when that is one character. A leading "The" does not count, as in
/// the order of the lists. Outside ASCII only the blocks of
/// punctuation and symbols a title may start with are passed over: the
/// whole of Unicode's tables would take 2 KB of the overlays' room.
fn initial(label: &str) -> Option<char> {
    let label = match label.split_at_checked(4) {
        Some((the, rest)) if the.eq_ignore_ascii_case("the ") && !rest.is_empty() => rest,
        _ => label,
    };
    let c = label.chars().find(|&c| match c {
        '\0'..='\x7f' => c.is_ascii_alphanumeric(),
        _ => !matches!(c, '\u{80}'..='\u{bf}' | '\u{2000}'..='\u{2bff}'
            | '\u{3000}'..='\u{303f}' | '\u{ff00}'..='\u{ff0f}'),
    })?;
    let mut up = c.to_uppercase();
    Some(match (up.next(), up.next()) {
        (Some(u), None) => u,
        _ => c,
    })
}

/// A title `over` px wider than its box: cut with an ellipsis until it
/// scrolls.
pub(crate) fn scrolled(over: i16, elapsed_ms: u32) -> Overflow {
    match scroll_offset(over, elapsed_ms) {
        0 => Overflow::Ellipsis,
        px => Overflow::Scroll(px),
    }
}

/// Rows of a list. The row source is a `dyn`, so there is one copy of this
/// for all the lists: on the device it sits in module 0, not in each
/// overlay.
pub(crate) fn list<'a>(
    scene: &mut Scene<'a>,
    ctx: &ListCtx,
    p: &Palette,
    row: &dyn Fn(usize) -> Row<'a>,
) {
    let h = ctx.row;
    let area = Rect::new(0, ctx.top_y, WIDTH, h * ctx.rows as i16);
    scene.push(area, Paint::Fill(p.bg));
    let shown = ctx
        .len
        .saturating_sub(usize::from(ctx.first))
        .min(usize::from(ctx.rows)) as i16;
    let (inset, base) = if ctx.card {
        (CARD_X, p.surf)
    } else {
        (0, p.bg)
    };
    if ctx.card && shown > 0 {
        scene.push(
            Rect::new(CARD_X, ctx.top_y, WIDTH - 2 * CARD_X, h * shown),
            Paint::RoundRect {
                color: p.surf,
                radius: 12,
            },
        );
    }
    // The rows on the move, with the one that leaves or comes at an edge,
    // stay inside the list. The selection glides under them, and a row
    // takes its colours while it is over most of that row.
    let (pill, moved) = ctx.glide;
    let first = i32::from(ctx.first);
    let from = -i16::from(moved > 0 && first > 0);
    let to = shown + i16::from(moved < 0 && ctx.first as usize + (shown as usize) < ctx.len);
    let place = |i: i32| ctx.top_y + h * (i - first) as i16 + moved;
    let pill_y = (first..first + i32::from(shown))
        .contains(&i32::from(ctx.cursor))
        .then(|| place(ctx.cursor.into()) + pill);
    let lit = |y: i16| pill_y.is_some_and(|at| (at - y).abs() < h / 2);
    let shift = |scene: &mut Scene<'a>| {
        if let Some(y) = pill_y {
            scene.push(
                Rect::new(inset + 3, y + 2, WIDTH - 2 * inset - 6, h - 4),
                Paint::RoundRect {
                    color: p.sel,
                    radius: 10,
                },
            );
        }
        for slot in from..to {
            let i = (first + i32::from(slot)) as usize;
            let y = place(i as i32);
            let selected = lit(y);
            let ground = if selected { p.sel } else { base };
            let ink = if selected { p.on_sel } else { p.fg };
            let r = row(i);
            let mut left = inset + PAD;
            match r.badge {
                Some(Badge::Tile(icon, color)) => {
                    let tile = Rect::new(left - 2, y + (h - 22) / 2, 22, 22);
                    scene.push(tile, Paint::RoundRect { color, radius: 6 });
                    scene.push(
                        tile,
                        Paint::Icon {
                            icon,
                            color: 0xFFFF,
                        },
                    );
                    left += 30;
                }
                Some(Badge::Letter(c)) => {
                    let disc = Rect::new(left - 2, y + (h - 24) / 2, 24, 24);
                    let (fill, on) = if selected {
                        (p.accent, p.on_accent)
                    } else {
                        (p.panel, p.fg)
                    };
                    scene.push(
                        disc,
                        Paint::RoundRect {
                            color: fill,
                            radius: 12,
                        },
                    );
                    text(
                        scene,
                        Rect::new(disc.x, disc.y + 5, disc.w, 15),
                        Label::Buf(Buf::format(format_args!("{c}"))),
                        Face::Small,
                        on,
                        Align::Center,
                        Overflow::Clip,
                    );
                    left += 32;
                }
                Some(Badge::Mark(icon)) => {
                    let at = Rect::new(left - 2, y + (h - 15) / 2, 20, 15);
                    scene.push(at, Paint::Icon { icon, color: ink });
                    left += 26;
                }
                Some(Badge::Number(n)) => {
                    let at = Rect::new(left - 2, y + (h - 15) / 2, 20, 15);
                    let l = Label::Buf(Buf::format(format_args!("{n}")));
                    let c = dim(ground, ink, 170);
                    text(scene, at, l, Face::Small, c, Align::Center, Overflow::Clip);
                    left += 28;
                }
                None => {}
            }
            // A hairline between card rows, from the label to the card's
            // edge, but not against the selected row.
            let next_selected = lit(y + h);
            if ctx.card && slot + 1 < to && !selected && !next_selected {
                scene.push(
                    Rect::new(left, y + h - 1, WIDTH - inset - left, 1),
                    Paint::Fill(p.line),
                );
            }
            let mut right = WIDTH - inset - PAD;
            let mid = y + (h - 20) / 2;
            if let Some(on) = r.radio {
                right -= 18;
                scene.push(
                    Rect::new(right, mid + 1, 17, 17),
                    Paint::Radio {
                        on,
                        color: ink,
                        ground,
                    },
                );
            }
            if r.chevron {
                right -= 8;
                scene.push(
                    Rect::new(right, mid + 4, 6, 12),
                    Paint::Icon {
                        icon: icons::CHEVRON,
                        color: dim(ground, ink, 160),
                    },
                );
            }
            if let Some(value) = r.value {
                // The value gives way to the label, down to 40 px.
                let room = right - left - ctx.fonts.measure(Face::Body, r.label.as_str()) - 12;
                let w = ctx
                    .fonts
                    .measure(Face::Small, value.as_str())
                    .min(96)
                    .min(room.max(40));
                right -= w + 6;
                text(
                    scene,
                    Rect::new(right, mid + 3, w, 15),
                    value,
                    Face::Small,
                    dim(ground, ink, 190),
                    Align::Right,
                    Overflow::Ellipsis,
                );
            }
            let width = right - left - 6;
            let overflow = if i == usize::from(ctx.cursor) {
                let over = ctx.fonts.measure(Face::Body, r.label.as_str()) - width;
                scrolled(over, ctx.scroll_ms)
            } else {
                Overflow::Ellipsis
            };
            // 20 px of label and 15 of the line under it.
            let two = y + (h - 35) / 2;
            let label_y = if r.sub.is_some() { two } else { mid };
            text(
                scene,
                Rect::new(left, label_y, width, 20),
                r.label,
                Face::Body,
                ink,
                Align::Left,
                overflow,
            );
            if let Some(sub) = r.sub {
                let color = if selected {
                    dim(ground, ink, 220)
                } else {
                    p.dim
                };
                text(
                    scene,
                    Rect::new(left, two + 19, width, 15),
                    sub,
                    Face::Small,
                    color,
                    Align::Left,
                    Overflow::Ellipsis,
                );
            }
        }
    };
    if moved == 0 {
        shift(scene);
    } else {
        scene.within(area, shift);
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

/// Home: what plays on the first card, the library's rows on the next and
/// the sound's on the last, each row with its tile.
fn home<'a>(
    scene: &mut Scene<'a>,
    (ui, now): (&Ui, u32),
    state: &AppState<'a>,
    ctx: &ListCtx,
    p: &Palette,
) {
    let colours = tiles(p);
    let row = |i: usize| {
        let item = HOME[i];
        let (label, icon) = match item {
            HomeItem::NowPlaying => ("Now playing", icons::TILE_NOW),
            HomeItem::Music => ("Music", icons::TILE_MUSIC),
            HomeItem::Playlists => ("Playlists", icons::TILE_LISTS),
            HomeItem::Queue => ("Up next", icons::TILE_QUEUE),
            HomeItem::Equalizer => ("Equalizer", icons::TILE_EQ),
            HomeItem::Settings => ("Settings", icons::TILE_SETTINGS),
        };
        let mut r = Row::new(Label::Str(label));
        r.badge = Some(Badge::Tile(icon, colours[i]));
        r.chevron = true;
        r.value = match item {
            HomeItem::Playlists => Some(Label::Buf(Buf::format(format_args!(
                "{}",
                list_len(Screen::Playlists, state)
                    - usize::from(crate::ui::new_list(state).is_some())
            )))),
            HomeItem::Queue => Some(coming(state)),
            #[cfg(feature = "city")]
            HomeItem::Music => Some(Label::Str("Map")),
            HomeItem::Equalizer => Some(Label::Str(state.eq.row_name(state.eq.committed))),
            _ => None,
        };
        r
    };
    let cursor = usize::from(ctx.cursor);
    let part = |top_y: i16, len: usize, at: usize| ListCtx {
        top_y,
        rows: len as u16,
        len,
        first: 0,
        cursor: cursor
            .checked_sub(at)
            .filter(|&c| c < len)
            .map_or(u16::MAX, |c| c as u16),
        scroll_ms: ctx.scroll_ms,
        glide: ctx.glide,
        fonts: ctx.fonts,
        row: ROW,
        card: true,
    };
    scene.push(Rect::SCREEN, Paint::Fill(p.bg));
    if let Some(c) = clock(state) {
        text(
            scene,
            Rect::new(PAD, 6, 72, 15),
            Label::Buf(c),
            Face::Small,
            p.fg,
            Align::Left,
            Overflow::Clip,
        );
    }
    status_icons(scene, state, 3, p.fg, p.bg);
    let gap = 8;
    let music = HERO.bottom() + gap;
    list(scene, &part(music, HOME_SOUND - 1, 1), p, &|i| row(i + 1));
    let sound = music + ROW * (HOME_SOUND as i16 - 1) + gap;
    list(
        scene,
        &part(sound, HOME.len() - HOME_SOUND, HOME_SOUND),
        p,
        &|i| row(i + HOME_SOUND),
    );
    let (card, ink) = if cursor == 0 {
        (p.sel, p.on_sel)
    } else {
        (p.surf, p.fg)
    };
    scene.push(
        HERO,
        Paint::RoundRect {
            color: card,
            radius: 14,
        },
    );
    let x = ART_HOME.right() + 12;
    let w = HERO.right() - x - 12;
    let (title, artist) = state
        .playing
        .map_or(("Nothing playing", "Pick something below"), |n| {
            (n.label(), n.artist_name())
        });
    let overflow = if cursor == 0 {
        let over = ctx.fonts.measure(Face::Body, title) - w;
        scrolled(over, ctx.scroll_ms)
    } else {
        Overflow::Ellipsis
    };
    text(
        scene,
        Rect::new(x, 40, w, 20),
        Label::Str(title),
        Face::Body,
        ink,
        Align::Left,
        overflow,
    );
    text(
        scene,
        Rect::new(x, 61, w, 15),
        Label::Str(artist),
        Face::Small,
        dim(card, ink, 190),
        Align::Left,
        Overflow::Ellipsis,
    );
    if let Some(np) = &state.playing {
        let at = Rect::new(x - KNOB, 83, w + 2 * KNOB, 12);
        progress(scene, ui, state, np, now, at, (card, ink));
    }
    // The cover last: it may still be on its way back from the player.
    let art = part_way(ART_HOME, ART, ui.growing(now));
    if let Some(cover) = state.playing.and_then(|n| n.cover) {
        scene.push(
            art,
            Paint::Cover {
                cover,
                ground: card,
                radius: 8,
                shadow: 0,
            },
        );
    } else {
        scene.push(
            art,
            Paint::RoundRect {
                color: colours[0],
                radius: 8,
            },
        );
        scene.push(
            art,
            Paint::Icon {
                icon: icons::TILE_NOW,
                color: 0xFFFF,
            },
        );
    }
}

/// A setting's name and what it is at. In the parts of the code that show
/// it, not in what is always loaded.
#[inline(always)]
pub(crate) fn setting<'a>(item: SettingsItem, state: &AppState<'a>) -> (&'static str, Label<'a>) {
    let s = &state.settings;
    match item {
        SettingsItem::Eq => (
            "Equalizer",
            Label::Str(state.eq.row_name(state.eq.committed)),
        ),
        SettingsItem::DacFilter => ("DAC filter", Label::Str(s.dac_filter.name())),
        SettingsItem::Power => (
            "Power Profile",
            Label::Str(PowerProfile::matching(s.power).map_or("Custom", |p| p.name())),
        ),
        SettingsItem::Sleep => (
            "Sleep timer",
            match state.sleep_min {
                Some(m) => Label::Buf(Buf::format(format_args!("{m} min"))),
                None => Label::Str("Off"),
            },
        ),
        SettingsItem::Bluetooth => ("Bluetooth", bt_summary(state)),
        SettingsItem::Clock => (
            "Clock",
            clock(state).map_or(Label::Str("Not set"), Label::Buf),
        ),
        SettingsItem::Menu => ("Menu background", Label::Str(s.menu.name())),
        SettingsItem::Player => ("Player background", Label::Str(s.player.name())),
        SettingsItem::Focus => ("Focus mode", on_off(s.focus)),
        SettingsItem::Visualizer => ("Visualizer", on_off(s.visualizer)),
        SettingsItem::Motion => ("Animations", on_off(s.motion)),
        SettingsItem::PlayMode => ("Play order", Label::Str(mode_name(s.play_mode))),
        SettingsItem::Gain => (
            "Output gain",
            Label::Str(if s.gain_high { "High" } else { "Low" }),
        ),
        SettingsItem::Balance => ("Balance", balance_name(s.balance)),
        SettingsItem::Crossfeed => ("Crossfeed", Label::Str(s.crossfeed.name())),
        #[cfg(feature = "city")]
        SettingsItem::World => ("New world", Label::Str("")),
        SettingsItem::SelfCheck => ("Self-check", Label::Str("")),
        SettingsItem::Shortcuts => ("Shortcuts", Label::Str("")),
    }
}

fn on_off(v: bool) -> Label<'static> {
    Label::Str(if v { "On" } else { "Off" })
}

/// "Centre", or the louder side and by how much.
fn balance_name(b: i8) -> Label<'static> {
    if b == 0 {
        return Label::Str("Centre");
    }
    let side = if b < 0 { "Left" } else { "Right" };
    Label::Buf(Buf::format(format_args!("{side} {} dB", b.unsigned_abs())))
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
        Screen::Home => "Home",
        Screen::Music => "Music",
        #[cfg(feature = "city")]
        Screen::City => "Music",
        Screen::Browse => "Folders",
        Screen::Playlists => "Playlists",
        Screen::Settings => "Settings",
        Screen::Eq => "Equalizer",
        Screen::EqEdit => "Edit EQ",
        Screen::DacFilter => "DAC filter",
        Screen::Power => "Power Profile",
        Screen::Balance => "Balance",
        Screen::NowPlaying => "Now playing",
        Screen::TrackInfo => "Track info",
        Screen::Queue => "Up next",
        Screen::Bluetooth => "Bluetooth",
        Screen::BtScan => "Pair new device",
        Screen::Clock => "Clock",
        Screen::SelfCheck => "Self-check",
        Screen::Shortcuts => "Shortcuts",
    }
}

/// Describes the frame for `now` into `scene`.
pub fn build<'a>(ui: &Ui, state: &AppState<'a>, now: u32, fonts: &Fonts, scene: &mut Scene<'a>) {
    build_with(ui, state, now, fonts, scene, overlaid_screens);
}

/// What the device's overlays draw: the Bluetooth and Clock screens'
/// ("setup"), the library's lists and Track info ("browse"), else the
/// EQ's and Settings' other lists ("eq").
fn overlaid_screens<'a>(
    scene: &mut Scene<'a>,
    ui: &Ui,
    state: &AppState<'a>,
    now: u32,
    fonts: &Fonts,
) {
    if !ui.overlaid() {
        player_screen(scene, ui, state, now, fonts);
    } else if ui.setup() {
        setup_screens(scene, ui, state, now, fonts);
    } else if ui.browse() {
        browse_screens(scene, ui, state, now, fonts);
    } else {
        eq_screens(scene, ui, state, now, fonts);
    }
}

/// The library's lists (Library, Music, Playlists, Settings and Queue): the
/// screens [`Ui::browse`] names, which the device keeps in
/// its "browse" overlay.
pub fn browse_screens<'a>(
    scene: &mut Scene<'a>,
    ui: &Ui,
    state: &AppState<'a>,
    now: u32,
    fonts: &Fonts,
) {
    let p = &menu_palette(state);
    lists(scene, ui, state, ui.screen(), now, p, fonts);
}

/// What draws every screen but the closed player's: [`overlaid_screens`] or the
/// device's way to it.
pub type EqPart = for<'a> fn(&mut Scene<'a>, &Ui, &AppState<'a>, u32, &Fonts);

/// [`build`], with the screens drawn by `other`. The device keeps their code
/// in its "player", "eq", "setup" and "browse" overlays and builds
/// and paints those screens while the overlay is in the window, so its
/// strings outlive no frame.
pub fn build_with<'a>(
    ui: &Ui,
    state: &AppState<'a>,
    now: u32,
    fonts: &Fonts,
    scene: &mut Scene<'a>,
    other: EqPart,
) {
    scene.clear();
    let [menu, player_p] = grounds(ui, state, now);
    let on_player = ui.locked() || matches!(ui.screen(), Screen::NowPlaying | Screen::TrackInfo);
    scene.moving = ui.arriving(now);
    if let Some((window, shift)) = ui.page(now) {
        // The page under everything, so no gap shows the page before.
        scene.page(window, shift);
        let ground = if on_player { player_p.bg } else { menu.bg };
        scene.push(Rect::SCREEN, Paint::Fill(ground));
    }
    if ui.locked() {
        lock(scene, state, &player_p);
    } else {
        other(scene, ui, state, now, fonts);
    }
    scene.settle();
    overlay(
        scene,
        ui,
        state,
        now,
        if on_player { &player_p } else { &menu },
    );
}

/// What stands over the city: the volume and what a key did.
#[cfg(feature = "city")]
pub fn over_city<'a>(scene: &mut Scene<'a>, ui: &Ui, state: &AppState<'a>, now: u32) {
    overlay(scene, ui, state, now, &grounds(ui, state, now)[0]);
}

/// The menus' palette and Now playing's, which melt into each other while
/// the cover goes between them.
#[inline(never)]
fn grounds(ui: &Ui, state: &AppState, now: u32) -> [Palette; 2] {
    let menu = crate::shelf::palette(ui, state, now).unwrap_or_else(|| menu_palette(state));
    let player = ui.look(now, state);
    let left = (ui.growing(now) * 255 / 256) as u8;
    [
        Palette::between(&menu, &player, left),
        Palette::between(&player, &menu, left),
    ]
}

/// Now playing, which the device keeps in its "player" overlay.
pub fn player_screen<'a>(
    scene: &mut Scene<'a>,
    ui: &Ui,
    state: &AppState<'a>,
    now: u32,
    fonts: &Fonts,
) {
    let [_, p] = grounds(ui, state, now);
    match state.playing {
        Some(np) => player(scene, ui, state, &np, now, &p, fonts),
        None => empty(scene, state, &p, "Nothing playing"),
    }
}

fn empty<'a>(scene: &mut Scene<'a>, state: &AppState, p: &Palette, msg: &'a str) {
    header(scene, state, "Now Playing", p);
    scene.push(Rect::new(0, BAR, WIDTH, 320 - BAR), Paint::Fill(p.bg));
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

/// The album grid: a small cover's side and the pitch of its cells, where
/// the first is, and where the line about the one selected starts.
const CELL: i16 = neo_core::tile::SIDE as i16;
const PITCH: i16 = CELL + 4;
const GRID_X: i16 = (WIDTH - 2 * PITCH - CELL) / 2;
const GRID_Y: i16 = BAR + 4;
const GRID_END: i16 = GRID_Y + 3 * PITCH + 1;

/// Albums as their covers, three to a row, the selected one's name and
/// artist below. One without a cover shows its initial and its name.
fn grid<'a>(
    scene: &mut Scene<'a>,
    ui: &Ui,
    state: &AppState<'a>,
    covers: Grid<'a>,
    now: u32,
    p: &Palette,
) {
    let library = &state.library;
    let title = if ui.mode() == Mode::Find {
        FIND
    } else {
        library.title
    };
    header(scene, state, title, p);
    let level = ui.level();
    let cursor = usize::from(level.cursor);
    let first = usize::from(first_cell(level.top, level.cursor));
    let (_, moved) = ui.glide(now, PITCH);
    let area = Rect::new(0, BAR, WIDTH, GRID_END - BAR);
    scene.push(Rect::new(0, BAR, WIDTH, HEIGHT - BAR), Paint::Fill(p.bg));
    let from = first - if moved > 0 { first.min(3) } else { 0 };
    let to = (first + if moved < 0 { 12 } else { 9 }).min(library.len);
    scene.within(area, |scene| {
        for i in from..to {
            let row = (i / 3) as i16 - (first / 3) as i16;
            let cell = Rect::new(
                GRID_X + (i % 3) as i16 * PITCH,
                GRID_Y + row * PITCH + moved,
                CELL,
                CELL,
            );
            if i == cursor {
                scene.push(
                    cell.inset(-3, -3),
                    Paint::RoundRect {
                        color: p.accent,
                        radius: 9,
                    },
                );
            }
            if let Small::Tile(tile, serial) = covers.0.small(i) {
                let radius = 6;
                scene.push(
                    cell,
                    Paint::Tile {
                        tile,
                        serial,
                        radius,
                    },
                );
                continue;
            }
            scene.push(
                cell,
                Paint::RoundRect {
                    color: p.panel,
                    radius: 6,
                },
            );
            let Some(name) = library.entry(i).map(|e| e.label()) else {
                continue;
            };
            let mut line = |y, h, label, face, color| {
                let at = Rect::new(cell.x + 5, cell.y + y, CELL - 10, h);
                text(
                    scene,
                    at,
                    label,
                    face,
                    color,
                    Align::Center,
                    Overflow::Ellipsis,
                );
            };
            if let Some(c) = initial(name) {
                let c = Label::Buf(Buf::format(format_args!("{c}")));
                line(16, 20, c, Face::Body, p.fg);
            }
            line(40, 15, Label::Str(name), Face::Small, p.dim);
        }
    });
    let Some(entry) = library.entry(cursor) else {
        return;
    };
    let line = Rect::new(PAD, GRID_END + 5, WIDTH - 2 * PAD, 20);
    text(
        scene,
        line,
        Label::Str(entry.label()),
        Face::Body,
        p.fg,
        Align::Center,
        Overflow::Ellipsis,
    );
    let under = Rect::new(PAD, line.bottom() + 1, line.w, 15);
    // A new listener reads here what Power does.
    let sub = match ui.teaches(now, state) {
        Some(line) => line,
        None => entry.sub.unwrap_or(library.title),
    };
    text(
        scene,
        under,
        Label::Str(sub),
        Face::Small,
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
    list_screen(scene, ui, state, screen, now, p, fonts);
    if let Some(dest) = ui.adding() {
        add_panel(scene, ui, state, dest, now, fonts);
    }
}

/// Songs of a made list its panel shows as spines.
const SPINES: u16 = 22;
/// The height of the tallest of them, and how far one drops into place.
const SONG: i32 = 24;

/// The panel's songs as spines on the line `foot`, the last of them when
/// there are more than fit, and after them the slot the next one takes.
/// `moving` is how far above its place a song is, and whether it is on its
/// way out, from the slot.
#[inline(always)]
fn song_row(
    scene: &mut Scene,
    foot: i16,
    n: u16,
    slot: bool,
    moving: (i16, bool),
    tints: [u16; 2],
) {
    let (above, out) = moving;
    let shown = n.min(SPINES);
    let mut x = PAD;
    for i in 0..shown {
        let tall = [24, 21, 23, 22, 20][usize::from((n - shown + i) % 5)];
        let drop = if !out && i + 1 == shown { above } else { 0 };
        let at = Rect::new(x, foot - tall - drop, 5, tall);
        scene.push(at, Paint::Fill(tints[usize::from((n - shown + i) % 2)]));
        x += 6;
    }
    let at = Rect::new(x, foot - SONG as i16, 8, SONG as i16);
    if slot {
        let (color, radius) = (tints[0], 2);
        scene.push(
            at,
            Paint::Outline {
                color,
                radius,
                width: 1,
            },
        );
    }
    if out && above > 0 {
        scene.push(Rect::new(x, at.y - above, 5, at.h), Paint::Fill(tints[0]));
    }
}

/// What OK does in Find, and where its line stands on Now Playing and the
/// shelf.
const DONE: &str = "OK when done";
/// The large title of a list while Find lasts.
pub(crate) const FIND: &str = "Find";
/// The line that names Find where a screen has no large title.
pub(crate) const FINDING: &str = "Find: OK when done";
const FOOT: Rect = Rect::new(PAD, 284, WIDTH - 2 * PAD, 15);

/// The first line of Add's panel, a sentence that the destination's name
/// ends: what OK does, the song or album, cut to fit, and "to" or "from".
/// Inlined, so that the two overlays with the panel hold it and module 0 does
/// not.
#[inline(always)]
fn sentence<'a>(
    scene: &mut Scene<'a>,
    y: i16,
    (does, what, to): (&'a str, &'a str, &'a str),
    p: &Palette,
    fonts: &Fonts,
) {
    let end = WIDTH - PAD;
    // Where the name is cut, so that the word after it fits.
    let cut = end - 4 - fonts.measure(Face::Body, to);
    let mut x = PAD;
    let mut color = p.fg;
    for (s, end) in [(does, end), (what, cut), (to, end)] {
        // A pixel over, for the fonts of a test, which have no widths.
        let w = (fonts.measure(Face::Body, s) + 1).min(end - x);
        let at = Rect::new(x, y, w, 20);
        let (l, over) = (Label::Str(s), Overflow::Ellipsis);
        text(scene, at, l, Face::Body, color, Align::Left, over);
        x += w + 3;
        // The middle one, the name, is dim.
        color ^= p.fg ^ p.dim;
    }
}

/// What Add calls destination `d`, and its colour.
#[inline(never)]
fn destination(d: u8) -> (&'static str, [u8; 3]) {
    const OWN: [(&str, [u8; 3]); LISTS as usize] = [
        ("Play next", [70, 72, 78]),
        ("Up next", [60, 84, 104]),
        ("Favourites", [196, 48, 80]),
    ];
    match d.checked_sub(LISTS) {
        Some(list) => MADE[usize::from(list)],
        None => OWN[usize::from(d)],
    }
}

/// The panel of Add, under what is being added: what OK does; the
/// destination's name, the largest text there, on its colour; what the destination
/// holds; and a dot for each destination. Inlined, so that the lists' and
/// Now playing's overlays each hold it and module 0 does not.
#[inline(always)]
fn add_panel<'a>(
    scene: &mut Scene<'a>,
    ui: &Ui,
    state: &AppState<'a>,
    dest: u8,
    now: u32,
    fonts: &Fonts,
) {
    let (called, own) = destination(dest);
    let (rise, bright, fall, took) = ui.added(now);
    let [r, g, b] = own;
    let lit = crate::shelf::tamed([r / 5 * 3, g / 5 * 3, b / 5 * 3]);
    let p = Palette::between(&lit, &theater(own), (bright * 200 / 256) as u8);
    let y = ADD_Y + ((HEIGHT - ADD_Y) as i32 * rise / 256) as i16;
    scene.push(Rect::new(0, y, WIDTH, HEIGHT - y), Paint::Fill(p.bg));
    let list = dest.checked_sub(LISTS).map(usize::from);
    let n = match list {
        Some(list) => state.made[list],
        None if dest == FAVOURITES => state.favourites.unwrap_or(0),
        None => state.queued as u16,
    };
    let cursor = usize::from(ui.level().cursor);
    let what = match ui.screen() {
        Screen::Browse => state.library.entry(cursor).filter(|e| addable(e.kind)),
        Screen::Queue => state.queue.entry(cursor),
        _ => None,
    };
    let what = what.map(|e| e.label()).or_else(|| {
        let playing = ui.screen() == Screen::NowPlaying;
        state.playing.filter(|_| playing).map(|p| p.label())
    });
    // Only what is queued is on the queue's screen, so it comes out.
    let out = state.has == Some(true) || ui.screen() == Screen::Queue;
    // What OK does, what to, and the word that leads on to the name.
    let did = ui.did(now);
    let said = match what {
        _ if did == Some(Did::Taken) => ("Taken out of", "", ""),
        _ if did.is_some() => ("Added", what.unwrap_or(""), "to"),
        None => ("Choose songs or albums to add to", "", ""),
        Some(what) if out => ("OK takes out", what, "from"),
        Some(what) if dest == PLAY_NEXT => ("OK queues", what, "to"),
        Some(what) => ("OK adds", what, "to"),
    };
    // A list its last song has just left keeps its name while that is said.
    let name = if dest >= LISTS && n == 0 && did.is_none() {
        "New playlist"
    } else {
        called
    };
    sentence(scene, y + 6, said, &p, fonts);
    let face = fonts.title_face(name);
    let mut line = |y: i16, x: i16, w: i16, l, face: Face, color, align| {
        let area = Rect::new(x, y, w, face.line_height());
        text(scene, area, l, face, color, align, Overflow::Ellipsis);
    };
    let wide = WIDTH - 2 * PAD;
    line(y + 29, PAD, wide, Label::Str(name), face, p.fg, Align::Left);
    line(
        y + 62,
        PAD,
        wide,
        tracks(n.into()),
        Face::Small,
        p.dim,
        Align::Right,
    );
    let base = u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b);
    let tints = [rgb(mix(base, 0xffffff, 160)), rgb(mix(base, 0xffffff, 110))];
    // How far the song just put in is above its place, or the one taken
    // out above the slot it left.
    let fall = (SONG * if took { 256 - fall } else { fall } / 256) as i16;
    let moving = if took && fall == SONG as i16 { 0 } else { fall };
    song_row(scene, y + 80, n, !out, (moving, took), tints);
    // The dots, in the order Vol+ steps them, the new playlist last.
    let new = new_list(state).map(|list| LISTS + list);
    let queue = ui.screen() == Screen::Queue;
    let mut all = [0u8; LISTS as usize + MADE.len()];
    let mut count = 0;
    for d in 0..LISTS + MADE.len() as u8 {
        let shown = if queue {
            d == UP_NEXT
        } else {
            Some(d) != new && (d == dest || offers(d, state))
        };
        if shown {
            all[count] = d;
            count += 1;
        }
    }
    if let Some(d) = new.filter(|_| !queue) {
        all[count] = d;
        count += 1;
    }
    let mut x = (WIDTH - 12 * count as i16 - 4) / 2;
    // Beside the dots, where Vol- and Vol+ go from here.
    if ui.screen() != Screen::Queue {
        let room = x - 10;
        for up in [false, true] {
            let Some(d) = beside(dest, up, state) else {
                continue;
            };
            let name = destination(d).0;
            let name = if Some(d) == new {
                "New playlist"
            } else {
                // The colour is enough to tell the made lists apart.
                name.strip_suffix(" playlist").unwrap_or(name)
            };
            let sign = if up { '+' } else { '-' };
            let label = Label::Buf(Buf::format(format_args!("{sign} {name}")));
            let (at, align) = if up {
                (WIDTH - 6 - room, Align::Right)
            } else {
                (6, Align::Left)
            };
            let area = Rect::new(at, y + 83, room, 15);
            let (face, over) = (Face::Small, Overflow::Ellipsis);
            text(scene, area, label, face, p.dim, align, over);
        }
    }
    for &d in &all[..count] {
        let size: i16 = if d == dest { 16 } else { 8 };
        let color = if d == dest {
            p.fg
        } else {
            let [r, g, b] = destination(d).1.map(u32::from);
            rgb(mix(r << 16 | g << 8 | b, 0xffffff, 70))
        };
        let dot = Rect::new(x, y + 90 - size / 2, size, size);
        let radius = size as u8 / 2;
        scene.push(dot, Paint::RoundRect { color, radius });
        x += size + 4;
    }
}

/// Row `i` of Music.
///
/// Out of line, here and in [`entry_row`]: the list takes its rows as a
/// closure, whose body the device's build would otherwise hold twice.
#[inline(never)]
fn music_row<'a>(state: &AppState<'a>, p: &Palette, i: usize) -> Row<'a> {
    let colours = tiles(p);
    let (label, icon, colour) = match Tag::ALL.get(i) {
        Some(Tag::Artist) => (Tag::Artist.name(), icons::TILE_ARTIST, 0),
        Some(Tag::Album) => (Tag::Album.name(), icons::TILE_ALBUM, 1),
        Some(Tag::Song) => (Tag::Song.name(), icons::TILE_MUSIC, 4),
        Some(Tag::Genre) => (Tag::Genre.name(), icons::TILE_GENRE, 2),
        None if i == Tag::ALL.len() => (title_of(Screen::Browse), icons::TILE_FOLDER, 3),
        None => ("Shuffle all", icons::TILE_SHUFFLE, 5),
    };
    let mut r = Row::new(Label::Str(label));
    r.badge = Some(Badge::Tile(icon, colours[colour]));
    r.chevron = i <= Tag::ALL.len();
    r.value = state
        .tags
        .and_then(|n| n.get(i).copied())
        .map(|n| Label::Buf(Buf::format(format_args!("{n}"))));
    r
}

fn list_screen<'a>(
    scene: &mut Scene<'a>,
    ui: &Ui,
    state: &AppState<'a>,
    screen: Screen,
    now: u32,
    p: &Palette,
    fonts: &Fonts,
) {
    if let (Screen::Browse, Some(covers)) = (screen, state.library.grid) {
        if state.shelved() {
            return crate::shelf::draw(scene, ui, state, covers, now);
        }
        return grid(scene, ui, state, covers, now, p);
    }
    if let (Screen::Browse, Some(record)) = (screen, state.library.record) {
        return crate::shelf::record(scene, ui, state, record, now, p, fonts);
    }
    let title = match screen {
        _ if ui.mode() == Mode::Find => FIND,
        Screen::Browse if !state.library.title.is_empty() => state.library.title,
        _ => title_of(screen),
    };
    // The screen it came from, for the caption over the title. A list
    // opened from another does not know that one's name.
    let back = match ui.below() {
        Some(_) if screen == Screen::Browse && state.library.depth > 0 => Some("Back"),
        below => below.map(title_of),
    };
    big_header(scene, state, (title, back), p, fonts);
    // The header and seven rows end 4 px short of the panel.
    let row = ui.row();
    let rows_shown = ui.shown_rows() - u16::from(ui.teaches(now, state).is_some());
    let end = HEADER + row * rows_shown as i16;
    scene.push(Rect::new(0, end, WIDTH, HEIGHT - end), Paint::Fill(p.bg));
    let level = ui.level();
    let ctx = ListCtx {
        top_y: HEADER,
        rows: rows_shown,
        len: list_len(screen, state),
        first: level.top,
        cursor: level.cursor,
        scroll_ms: ui.scroll_elapsed(now),
        glide: ui.glide(now, row),
        fonts,
        row,
        card: !matches!(screen, Screen::Browse),
    };
    match screen {
        Screen::Home => home(scene, (ui, now), state, &ctx, p),
        Screen::Music => list(scene, &ctx, p, &|i| music_row(state, p, i)),
        Screen::Browse => {
            if ctx.len == 0 && state.library.split.is_none() {
                let mark = state.library.title == Auto::Favourites.name();
                let how = mark.then_some(HOW);
                hint(scene, p, "Nothing here yet", how);
            } else if ctx.len == 0 {
                let tags = Tag::ALL.iter().any(|t| t.name() == title);
                let msg = if tags {
                    "Nothing here yet"
                } else {
                    "Empty folder"
                };
                hint(scene, p, msg, None);
            } else {
                rows(scene, &ctx, p, &state.library, 0);
            }
        }
        Screen::Queue => {
            if ctx.len == 0 {
                hint(scene, p, "Nothing after this", Some(HOW));
            } else {
                rows(scene, &ctx, p, &state.queue, state.queued);
            }
        }
        Screen::Playlists => {
            let colours = tiles(p);
            list(scene, &ctx, p, &|i| {
                let mut r = Row::new(Label::Str(crate::ui::playlist_name(state, i)));
                let mut r_badge = None;
                let (icon, colour, sub) = match crate::ui::playlist_row(state, i) {
                    PlaylistRow::Auto(Auto::Favourites) => (
                        icons::TILE_HEART,
                        0,
                        match state.favourites {
                            Some(0) => Label::Str(HOW),
                            Some(n) => tracks(n.into()),
                            None => Label::Str("Needs a FAT32 card"),
                        },
                    ),
                    PlaylistRow::Auto(Auto::Recent) => (
                        icons::TILE_RECENT,
                        1,
                        Label::Str("The 100 newest on the card"),
                    ),
                    PlaylistRow::Auto(Auto::Most) => {
                        (icons::TILE_MOST, 4, Label::Str("The 100 played most"))
                    }
                    PlaylistRow::Auto(Auto::Made(n)) => {
                        let n = usize::from(n);
                        let [r, g, b] = MADE[n].1.map(u32::from);
                        let own = Badge::Tile(icons::TILE_LISTS, rgb(r << 16 | g << 8 | b));
                        r_badge = Some(own);
                        let sub = tracks(state.made[n].into());
                        (icons::TILE_LISTS, 2, sub)
                    }
                    PlaylistRow::Card(i) => {
                        let stats = state
                            .playlists
                            .get(i)
                            .map_or(Default::default(), |p| p.stats);
                        let sub = if stats.missing > 0 {
                            Label::Buf(Buf::format(format_args!(
                                "{} tracks · {} not found",
                                stats.resolved, stats.missing
                            )))
                        } else {
                            tracks(stats.resolved)
                        };
                        (icons::TILE_LISTS, 2, sub)
                    }
                };
                r.badge = r_badge.or(Some(Badge::Tile(icon, colours[colour])));
                r.sub = Some(sub);
                r.chevron = true;
                r
            });
            // Lists are made from Add: under the rows, or over the place
            // of the one the list leaves out, how to.
            if crate::ui::unmade(state) {
                let y = HEADER + TALL * ((HEIGHT - HEADER) / TALL - 1);
                scene.push(Rect::new(0, y, WIDTH, HEIGHT - y), Paint::Fill(p.bg));
                text(
                    scene,
                    Rect::new(0, 290, WIDTH, 15),
                    Label::Str(MAKE),
                    Face::Small,
                    p.dim,
                    Align::Center,
                    Overflow::Clip,
                );
            }
        }
        Screen::Settings => list(scene, &ctx, p, &|i| {
            let item = SETTINGS[i];
            let (label, value) = setting(item, state);
            let mut r = Row::new(Label::Str(label));
            r.value = Some(value);
            r.chevron = matches!(
                item,
                SettingsItem::Eq
                    | SettingsItem::DacFilter
                    | SettingsItem::Power
                    | SettingsItem::Bluetooth
                    | SettingsItem::Clock
                    | SettingsItem::Balance
                    | SettingsItem::SelfCheck
                    | SettingsItem::Shortcuts
            );
            r
        }),
        Screen::NowPlaying
        | Screen::TrackInfo
        | Screen::Eq
        | Screen::EqEdit
        | Screen::DacFilter
        | Screen::Power
        | Screen::Balance
        | Screen::Bluetooth
        | Screen::BtScan
        | Screen::Clock
        | Screen::SelfCheck
        | Screen::Shortcuts => {}
        // Drawn by the device.
        #[cfg(feature = "city")]
        Screen::City => {}
    }
}

/// Where nothing is yet: what puts it there.
const HOW: &str = "Add songs with Power";
/// The way to a first made list: Add's panel, turned to the new one.
const MAKE: &str = "On a song: Power to Add, + to New playlist";

/// What Home and About say of Up next: what is queued, else what is to come.
#[inline(never)]
fn coming(state: &AppState) -> Label<'static> {
    if state.queued > 0 {
        Label::Buf(Buf::format(format_args!("{} queued", state.queued)))
    } else {
        tracks(state.queue.len as u32)
    }
}

/// "1 track", "12 tracks".
fn tracks(n: u32) -> Label<'static> {
    let s = if n == 1 { "" } else { "s" };
    Label::Buf(Buf::format(format_args!("{n} track{s}")))
}

/// Bluetooth on Settings' row: off, on, or the device it is connected to.
fn bt_summary<'a>(state: &AppState<'a>) -> Label<'a> {
    match (state.bluetooth, state.bt.link, state.bt.device) {
        (false, ..) => Label::Str("Off"),
        (true, BtLink::Connected, Some(name)) => Label::Str(name),
        _ => Label::Str("On"),
    }
}

fn link_name(link: BtLink) -> &'static str {
    match link {
        BtLink::Off => "Bluetooth is off",
        BtLink::Starting => "Starting…",
        BtLink::Idle => "Not connected",
        BtLink::Connecting => "Connecting…",
        BtLink::Connected => "Connected",
    }
}

/// Numbers joined by `sep`, the one at `edit` in brackets: what the wheel
/// sets.
fn fields(parts: &[(u16, usize)], sep: char, edit: Option<usize>) -> Buf {
    use core::fmt::Write;
    let mut b = Buf::default();
    for (i, &(v, width)) in parts.iter().enumerate() {
        if i > 0 {
            let _ = b.write_char(sep);
        }
        let _ = if edit == Some(i) {
            write!(b, "[{v:0width$}]")
        } else {
            write!(b, "{v:0width$}")
        };
    }
    b
}

/// The Bluetooth screen, the devices a scan found and the Clock screen,
/// which the device keeps in its "setup" overlay.
pub fn setup_screens<'a>(
    scene: &mut Scene<'a>,
    ui: &Ui,
    state: &AppState<'a>,
    now: u32,
    fonts: &Fonts,
) {
    let screen = ui.screen();
    if screen == Screen::TrackInfo {
        return track_info(scene, state, ui.level().cursor, &ui.look(now, state));
    }
    let p = &menu_palette(state);
    header(scene, state, title_of(screen), p);
    let level = ui.level();
    let ctx = ListCtx {
        top_y: BAR,
        rows: ui.shown_rows(),
        len: list_len(screen, state),
        first: level.top,
        cursor: level.cursor,
        scroll_ms: ui.scroll_elapsed(now),
        glide: ui.glide(now, BAR_ROW),
        fonts,
        row: BAR_ROW,
        card: false,
    };
    let s = state.settings;
    let bt = state.bt;
    let note = |scene: &mut Scene<'a>, rows: i16, msg: &'a str| {
        text(
            scene,
            Rect::new(PAD, BAR + rows * BAR_ROW + 12, WIDTH - 2 * PAD, 15),
            Label::Str(msg),
            Face::Small,
            p.dim,
            Align::Left,
            Overflow::Ellipsis,
        );
    };
    match screen {
        Screen::Bluetooth => list(scene, &ctx, p, &|i| match BT_ROWS[i] {
            BtRow::Power => {
                let mut r = Row::new(Label::Str("Bluetooth"));
                r.value = Some(on_off(state.bluetooth));
                r
            }
            BtRow::Device => {
                let mut r = Row::new(Label::Str(bt.device.unwrap_or("No device")));
                r.sub = Some(Label::Str(match bt.device {
                    Some(_) => link_name(bt.link),
                    None => "Pair one to connect",
                }));
                r
            }
            BtRow::Pair => {
                let mut r = Row::new(Label::Str("Pair new device"));
                if !state.bluetooth {
                    r.sub = Some(Label::Str("Turn Bluetooth on first"));
                }
                r.chevron = true;
                r
            }
            BtRow::Forget => Row::new(Label::Str("Forget device")),
            BtRow::AutoOff => {
                let mut r = Row::new(Label::Str("Auto-off"));
                r.sub = Some(Label::Str("Off when nothing connects"));
                r.value = Some(Label::Str(match s.bt_auto_off {
                    BtAutoOff::Min5 => "5 min",
                    BtAutoOff::Min10 => "10 min",
                    BtAutoOff::Never => "Never",
                }));
                r
            }
        }),
        Screen::BtScan if bt.found.is_empty() => {
            list(scene, &ctx, p, &|_| Row::new(Label::Str("")));
            let (msg, more) = if bt.scanning {
                ("Searching…", "Put the headphones in pairing mode")
            } else {
                ("No devices found", "Press OK to search again")
            };
            hint(scene, p, msg, Some(more));
        }
        Screen::BtScan => {
            list(scene, &ctx, p, &|i| Row::new(Label::Str(bt.found[i])));
            if bt.scanning && ctx.len < usize::from(ctx.rows) {
                note(scene, ctx.len as i16, "Searching…");
            }
        }
        Screen::SelfCheck => {
            let c = &state.check;
            list(scene, &ctx, p, &|i| match i.checked_sub(1) {
                None => {
                    let mut r = Row::new(Label::Str("Code"));
                    let [a, b, d, e, f] = c.code();
                    r.sub = Some(Label::Buf(Buf::format(format_args!(
                        "{a:04X} {b:04X} {d:04X} {e:04X} {f:04X}"
                    ))));
                    // The code needs the row's width: OK runs the check
                    // again; the README says so.
                    if !c.done() {
                        r.value = Some(Label::Str("Checking…"));
                    }
                    r
                }
                Some(i) if i < CHECKS.len() => check_row(c, CHECKS[i]),
                Some(_) => usb_audio_row(c.usb_audio.unwrap_or_default()),
            });
        }
        _ => {
            let edit = ui.clock_edit();
            let shown = edit.map(|e| e.set);
            let date = shown.map(|c| (c.year, c.month, c.day)).or(state.date);
            let time = shown.map(|c| (c.hour, c.minute)).or(state.clock);
            let field = edit.map(|e| usize::from(e.field));
            list(scene, &ctx, p, &|i| {
                let (label, value) = match CLOCK_ROWS[i] {
                    ClockRow::Date => (
                        "Date",
                        date.map(|(y, m, d)| {
                            let parts = [(y, 4), (u16::from(m), 2), (u16::from(d), 2)];
                            Label::Buf(fields(&parts, '-', field.filter(|&f| f < 3)))
                        }),
                    ),
                    ClockRow::Time => (
                        "Time",
                        match (edit, time) {
                            (Some(_), Some((h, m))) => {
                                let parts = [(u16::from(h), 2), (u16::from(m), 2)];
                                Some(Label::Buf(fields(
                                    &parts,
                                    ':',
                                    field.and_then(|f| f.checked_sub(3)),
                                )))
                            }
                            _ => clock(state).map(Label::Buf),
                        },
                    ),
                    ClockRow::Format => (
                        "Format",
                        Some(Label::Str(if s.clock_24h { "24-hour" } else { "12-hour" })),
                    ),
                };
                let mut r = Row::new(Label::Str(label));
                r.value = Some(value.unwrap_or(Label::Str("Not set")));
                r
            });
            if edit.is_some() {
                note(scene, 3, "Turn to set, OK for the next");
            }
        }
    }
}

/// The line after the checks, once a USB DAC session ran: what its buffer
/// counted. It is information, not a pass or a fail.
fn usb_audio_row<'a>(counts: crate::state::UsbAudio) -> Row<'a> {
    let mut r = Row::new(Label::Str("USB audio"));
    r.value = Some(Label::Str(""));
    r.sub = Some(Label::Buf(Buf::format(format_args!(
        "{} under, {} over",
        counts.underruns, counts.overruns
    ))));
    r
}

/// A self-check line: what it checked, its verdict and what it found.
fn check_row<'a>(c: &SelfCheck, check: Check) -> Row<'a> {
    let v = c.value(check);
    let verdict = c.verdicts[check as usize];
    let (label, sub) = match check {
        Check::Card => (
            "microSD card",
            Label::Str(if v == 1 { "Mounted" } else { "Not mounted" }),
        ),
        Check::ClockChip => (
            "Clock chip",
            Label::Str(match v {
                7 => "Counting",
                _ if v & 1 == 0 => "No reply",
                _ if v & 2 == 0 => "Its time was lost",
                _ => "Not counting",
            }),
        ),
        Check::Dac => (
            "DAC",
            match verdict {
                Verdict::Info => Label::Str("Held for Bluetooth"),
                Verdict::Fail => Label::Str("No reply"),
                _ => Label::Buf(Buf::format(format_args!("Power register {v:02X}"))),
            },
        ),
        Check::Bluetooth => (
            "Bluetooth module",
            match (verdict, v) {
                (Verdict::Fail, _) => Label::Str("No reply"),
                (_, 15) => Label::Str("Replying"),
                _ => Label::Buf(Buf::format(format_args!("{v} bytes of its banner"))),
            },
        ),
        Check::Battery => ("Battery", Label::Buf(Buf::format(format_args!("{v} mV")))),
        Check::Usb => (
            "USB power",
            Label::Str(if v == 1 { "Present" } else { "None" }),
        ),
        Check::Headphones => (
            "Headphones",
            Label::Str(if v == 1 {
                "Plugged in"
            } else {
                "Not plugged in"
            }),
        ),
        Check::Restart => (
            "Last restart",
            if v == 0 {
                Label::Str("None noted")
            } else {
                let kind = match v >> 28 {
                    1 => "Stuck",
                    2 => "Engine",
                    3 => "Core 1",
                    4 => "Fault",
                    _ => "Panic",
                };
                Label::Buf(Buf::format(format_args!(
                    "{kind} at {:08X}",
                    0x0300_0000 | v & 0xF_FFFF
                )))
            },
        ),
    };
    let mut r = Row::new(Label::Str(label));
    r.value = Some(Label::Str(match verdict {
        Verdict::Pending => "…",
        Verdict::Pass => "Pass",
        Verdict::Fail => "Fail",
        Verdict::Info => "",
    }));
    if verdict != Verdict::Pending {
        r.sub = Some(sub);
    }
    r
}

/// What the keys do, and under it what that is good for: the Shortcuts
/// screen's rows. `crate::input` holds the map.
pub(crate) const SHORTCUTS: [(&str, &str); 7] = [
    ("Tap Power", "Find, Add, About, then back"),
    ("Turn in Find", "Letter or page; in a song, seek"),
    ("Vol+ or Vol- in Add", "Choose where it goes"),
    ("Hold OK", "Go back; keep holding for the player"),
    ("Hold Vol+ or Vol-", "Next or previous track"),
    ("Hold Power, let go", "Lock"),
    ("Hold Power for 2 s", "Switch off"),
];

/// The EQ screens: the preset list under its graph, or the editor. And
/// the lists Settings opens but the equalizer's, which the device keeps in
/// the same overlay to spare module 0.
pub fn eq_screens<'a>(
    scene: &mut Scene<'a>,
    ui: &Ui,
    state: &AppState<'a>,
    now: u32,
    fonts: &Fonts,
) {
    let p = &menu_palette(state);
    let screen = ui.screen();
    if !matches!(screen, Screen::Eq | Screen::EqEdit) {
        settings_lists(scene, ui, state, screen, now, p, fonts);
        return;
    }
    let e = &state.eq;
    let title = match screen {
        Screen::EqEdit => e.name,
        _ => title_of(screen),
    };
    header(scene, state, title, p);
    let level = ui.level();
    let mut ctx = ListCtx {
        top_y: BAR + GRAPH_H,
        rows: ui.shown_rows(),
        len: list_len(screen, state),
        first: level.top,
        cursor: level.cursor,
        scroll_ms: ui.scroll_elapsed(now),
        glide: ui.glide(now, BAR_ROW),
        fonts,
        row: BAR_ROW,
        card: false,
    };
    // The header, graph and four rows end 4 px short of the panel.
    let end = BAR + GRAPH_H + BAR_ROW * ctx.rows as i16;
    scene.push(Rect::new(0, end, WIDTH, HEIGHT - end), Paint::Fill(p.bg));
    if screen == Screen::EqEdit {
        eq_edit(scene, ui, state, &mut ctx, p);
        return;
    }
    // Off has no preamp; the last row edits what plays.
    let row = usize::from(level.cursor);
    let left = match row {
        0 => "EQ off",
        r if r == e.edit_row() => e.name,
        _ => "",
    };
    eq_graph(scene, state, p, Label::Str(left), None, row != 0);
    list(scene, &ctx, p, &|i| {
        let mut r = Row::new(Label::Str(e.row_name(i)));
        if i == e.edit_row() {
            r.chevron = true;
        } else {
            r.radio = Some(i == e.committed);
        }
        r
    });
}

/// The DAC filters, the power profiles or Balance's steps.
fn settings_lists<'a>(
    scene: &mut Scene<'a>,
    ui: &Ui,
    state: &AppState<'a>,
    screen: Screen,
    now: u32,
    p: &Palette,
    fonts: &Fonts,
) {
    header(scene, state, title_of(screen), p);
    let level = ui.level();
    let ctx = ListCtx {
        top_y: BAR,
        rows: ui.shown_rows(),
        len: list_len(screen, state),
        first: level.top,
        cursor: level.cursor,
        scroll_ms: ui.scroll_elapsed(now),
        glide: ui.glide(now, BAR_ROW),
        fonts,
        row: BAR_ROW,
        card: false,
    };
    let s = state.settings;
    match screen {
        Screen::DacFilter => list(scene, &ctx, p, &|i| {
            let f = DacFilter::ALL[i];
            let mut r = Row::new(Label::Str(f.name()));
            r.sub = Some(Label::Str(f.note()));
            r.radio = Some(f == s.dac_filter);
            r
        }),
        Screen::Shortcuts => list(scene, &ctx, p, &|i| {
            let (keys, does) = SHORTCUTS[i];
            let mut r = Row::new(Label::Str(keys));
            r.sub = Some(Label::Str(does));
            r
        }),
        Screen::Power => {
            list(scene, &ctx, p, &|i| {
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
                    Rect::new(PAD, BAR + 3 * BAR_ROW + 12, WIDTH - 2 * PAD, 15),
                    Label::Buf(note),
                    Face::Small,
                    p.dim,
                    Align::Left,
                    Overflow::Ellipsis,
                );
            }
        }
        _ => list(scene, &ctx, p, &|i| {
            let b = i as i8 - 12;
            let mut r = Row::new(balance_name(b));
            r.radio = Some(b == s.balance);
            r
        }),
    }
}

/// The EQ graph's height under the header.
const GRAPH_H: i16 = 116;
/// Where the curve is drawn: 212 px for 61 points, 6 px a sixth of an
/// octave; ±12 dB in 72 px.
const PLOT: Rect = Rect::new(14, BAR + 22, 212, 74);
/// The tone controls' centres across the plot, thousandths of its width
/// (log10(f / 20 Hz) / 3).
const TONE_X: [i16; 5] = [159, 366, 566, 767, 926];

/// Tenths of a dB as "+3.5 dB", "-12.0 dB" or "0.0 dB".
fn db(tenths: i16) -> Buf {
    let sign = match tenths {
        t if t > 0 => "+",
        t if t < 0 => "-",
        _ => "",
    };
    let t = tenths.unsigned_abs();
    Buf::format(format_args!("{sign}{}.{} dB", t / 10, t % 10))
}

/// A band's centre, tenths of a hertz, as "31.5 Hz", "250 Hz", "1.0 kHz"
/// or "12.5 kHz".
fn hertz(tenths: u32) -> Buf {
    let hz = tenths / 10;
    if hz >= 1000 {
        let frac = hz % 1000 / 10;
        if frac.is_multiple_of(10) {
            Buf::format(format_args!("{}.{} kHz", hz / 1000, frac / 10))
        } else {
            Buf::format(format_args!("{}.{:02} kHz", hz / 1000, frac))
        }
    } else if !tenths.is_multiple_of(10) {
        Buf::format(format_args!("{hz}.{} Hz", tenths % 10))
    } else {
        Buf::format(format_args!("{hz} Hz"))
    }
}

/// The EQ graph: the realised curve of what the screen shows, a readout
/// on its left, the preamp on its right when `preamp`, and a marker at
/// `marker` (thousandths of the plot's width).
fn eq_graph<'a>(
    scene: &mut Scene<'a>,
    state: &AppState<'a>,
    p: &Palette,
    left: Label<'a>,
    marker: Option<i16>,
    preamp: bool,
) {
    let e = &state.eq;
    scene.push(Rect::new(0, BAR, WIDTH, GRAPH_H), Paint::Fill(p.bg));
    let line = Rect::new(PAD, BAR + 5, WIDTH - 2 * PAD, 15);
    text(
        scene,
        line,
        left,
        Face::Small,
        p.fg,
        Align::Left,
        Overflow::Clip,
    );
    if preamp {
        let preamp = Buf::format(format_args!("Preamp {}", db(e.preamp).as_str()));
        text(
            scene,
            line,
            Label::Buf(preamp),
            Face::Small,
            p.dim,
            Align::Right,
            Overflow::Clip,
        );
    }
    if e.curve.len() > 61 {
        scene.push(
            PLOT,
            Paint::Curve {
                points: &e.curve[..61],
                line: p.accent,
                fill: dim(p.bg, p.accent, 56),
                grid: p.line,
                zero: dim(p.bg, p.fg, 96),
            },
        );
    }
    if let Some(at) = marker {
        let x = PLOT.x + (i32::from(PLOT.w - 1) * i32::from(at) / 1000) as i16;
        scene.push(Rect::new(x, PLOT.y, 1, PLOT.h), Paint::Fill(p.fg));
    }
    for (k, label) in ["20", "200", "2k", "20k"].into_iter().enumerate() {
        let x = PLOT.x + (PLOT.w - 1) * k as i16 / 3;
        text(
            scene,
            Rect::new(x - 20, BAR + 98, 40, 15),
            Label::Str(label),
            Face::Small,
            p.dim,
            Align::Center,
            Overflow::Clip,
        );
    }
}

/// The equalizer editor: the graph, then its rows, the tone controls or
/// the bands, as the wheel's mode has it.
fn eq_edit<'a>(
    scene: &mut Scene<'a>,
    ui: &Ui,
    state: &AppState<'a>,
    ctx: &mut ListCtx,
    p: &Palette,
) {
    let e = &state.eq;
    let u = ui.eq();
    let tone = usize::from(u.tone.min(4));
    let band = usize::from(u.band.min(30));
    let (left, marker) = match u.mode {
        _ if u.compare => (Label::Str("EQ off to compare"), None),
        EqMode::Rows => (Label::Str(""), None),
        EqMode::Tone => (
            Label::Str(neo_eq::presets::TONE_NAMES[tone]),
            Some(TONE_X[tone]),
        ),
        EqMode::Bands => (
            Label::Buf(hertz(neo_eq::BANDS[band].centre)),
            Some(band as i16 * 1000 / 30),
        ),
    };
    eq_graph(scene, state, p, left, marker, true);
    let top = BAR + GRAPH_H;
    let area = Rect::new(0, top, WIDTH, 320 - top);
    let hint = if u.grabbed {
        "Turn to set, OK when done"
    } else {
        "OK to adjust, hold OK for the list"
    };
    match u.mode {
        EqMode::Rows => {
            ctx.top_y = top;
            list(scene, ctx, p, &|i| {
                let row = EQ_ROWS[i];
                let mut r = Row::new(Label::Str(match row {
                    EqRow::Tone => "Tone",
                    EqRow::Bands => "Bands",
                    EqRow::Preamp => "Preamp",
                    EqRow::Flat => "Reset to flat",
                    EqRow::Compare if u.compare => "Hear the EQ again",
                    EqRow::Compare => "Compare with EQ off",
                    EqRow::Delete if u.armed => "OK again to delete",
                    EqRow::Delete => "Delete",
                }));
                match row {
                    EqRow::Tone => {
                        r.sub = Some(Label::Str("Bass, mids, presence, air"));
                        r.chevron = true;
                    }
                    EqRow::Bands => {
                        r.sub = Some(Label::Str("31 bands, 20 Hz to 20 kHz"));
                        r.chevron = true;
                    }
                    EqRow::Preamp => {
                        r.value = Some(Label::Str(if e.preamp_auto { "Auto" } else { "Fixed" }));
                        r.sub = Some(if u.grabbed {
                            Label::Str(hint)
                        } else {
                            Label::Buf(db(e.preamp))
                        });
                    }
                    _ => {}
                }
                r
            });
        }
        EqMode::Tone => {
            scene.push(area, Paint::Fill(p.bg));
            for (s, name) in neo_eq::presets::TONE_NAMES.into_iter().enumerate() {
                let y = top + 2 + 28 * s as i16;
                let selected = s == tone;
                let ground = if selected && !u.grabbed {
                    p.accent
                } else if selected {
                    p.panel
                } else {
                    p.bg
                };
                let ink = if ground == p.accent {
                    p.on_accent
                } else {
                    p.fg
                };
                if selected {
                    let pill = Rect::new(4, y, WIDTH - 8, 26);
                    scene.push(
                        pill,
                        Paint::RoundRect {
                            color: ground,
                            radius: 8,
                        },
                    );
                    if u.grabbed {
                        scene.push(
                            pill,
                            Paint::Outline {
                                color: p.accent,
                                radius: 8,
                                width: 2,
                            },
                        );
                    }
                }
                let row = Rect::new(PAD, y + 4, WIDTH - 2 * PAD, 20);
                text(
                    scene,
                    row,
                    Label::Str(name),
                    Face::Body,
                    ink,
                    Align::Left,
                    Overflow::Clip,
                );
                let centre = neo_eq::presets::TONE_CENTRES[s] * 10;
                let label = Rect::new(96, y + 6, 70, 15);
                let sub = dim(ground, ink, 160);
                text(
                    scene,
                    label,
                    Label::Buf(hertz(centre)),
                    Face::Small,
                    sub,
                    Align::Left,
                    Overflow::Clip,
                );
                let value = e.curve.get(61 + s).copied().unwrap_or(0);
                text(
                    scene,
                    row,
                    Label::Buf(db(value)),
                    Face::Body,
                    ink,
                    Align::Right,
                    Overflow::Clip,
                );
            }
            eq_hint(scene, p, hint);
        }
        EqMode::Bands => {
            scene.push(area, Paint::Fill(p.bg));
            let pill = Rect::new(40, top + 4, WIDTH - 80, 28);
            let ground = if u.grabbed { p.accent } else { p.panel };
            let ink = if u.grabbed { p.on_accent } else { p.fg };
            scene.push(
                pill,
                Paint::RoundRect {
                    color: ground,
                    radius: 14,
                },
            );
            let readout = Buf::format(format_args!(
                "{}  {}",
                hertz(neo_eq::BANDS[band].centre).as_str(),
                db(e.gains[band]).as_str()
            ));
            text(
                scene,
                Rect::new(pill.x, pill.y + 4, pill.w, 20),
                Label::Buf(readout),
                Face::Body,
                ink,
                Align::Center,
                Overflow::Clip,
            );
            scene.push(
                Rect::new(12, top + 42, 217, 112),
                Paint::EqBars {
                    gains: e.gains,
                    bar: dim(p.bg, p.fg, 120),
                    axis: p.line,
                    select: band as u8,
                    hi: p.accent,
                },
            );
            eq_hint(scene, p, hint);
        }
    }
}

fn eq_hint<'a>(scene: &mut Scene<'a>, p: &Palette, hint: &'a str) {
    text(
        scene,
        Rect::new(PAD, 300, WIDTH - 2 * PAD, 15),
        Label::Str(hint),
        Face::Small,
        p.dim,
        Align::Center,
        Overflow::Ellipsis,
    );
}

/// A list of folder entries, by label; off a card, each with its initial.
/// A folder's rows; the first `queued` of what is up next are marked.
fn rows<'a>(scene: &mut Scene<'a>, ctx: &ListCtx, p: &Palette, folder: &Folder<'a>, queued: usize) {
    let card = ctx.card;
    list(scene, ctx, p, &|i| entry_row(folder, i, queued, card));
}

/// Row `i` of a folder's list.
#[inline(never)]
fn entry_row<'a>(folder: &Folder<'a>, i: usize, queued: usize, card: bool) -> Row<'a> {
    match folder.entry(i) {
        Some(e) => {
            let mut r = Row::new(Label::Str(e.label()));
            r.chevron = e.kind != EntryKind::Track;
            r.sub = e.sub.map(Label::Str);
            if i < queued {
                r.badge = Some(Badge::Mark(icons::TILE_QUEUE));
            } else if e.kind != EntryKind::Track && !card {
                r.badge = initial(e.label()).map(Badge::Letter);
            }
            r
        }
        // Past an opened made list's last track.
        None => Row::new(Label::Str(if i == folder.len {
            "Delete this playlist"
        } else {
            ""
        })),
    }
}

/// An empty list's message, and a smaller line under it.
fn hint<'a>(scene: &mut Scene<'a>, p: &Palette, msg: &'a str, more: Option<&'a str>) {
    scene.push(
        Rect::new(0, HEADER, WIDTH, HEIGHT - HEADER),
        Paint::Fill(p.bg),
    );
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
    let ground = p.bg;
    let ink = p.fg;
    let hidden = ui.focus_hidden();
    let find = ui.seeking();
    scene.push(Rect::SCREEN, p.ground());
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
        if np.favourite {
            scene.push(
                Rect::new(38, 12, 12, 12),
                Paint::Icon {
                    icon: icons::TILE_HEART,
                    color: ink,
                },
            );
        }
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
    // Lent only when `Ui::wants_words` says so, or since it last did.
    let words = np.lyrics.filter(|l| l.len > 0);
    // Find on a song with words: they stand where the cover did.
    if let Some(lyrics) = words.filter(|_| find) {
        lyric_lines(
            scene,
            ui,
            (np.track, &lyrics),
            LYRICS,
            (ground, ink),
            now,
            fonts,
        );
    } else {
        art(scene, (ui, now), np, (ground, ink), p);
        if let Some(dest) = ui.adding() {
            return add_panel(scene, ui, state, dest, now, fonts);
        }
    }
    // The words come up into place while the cover grows.
    let up = (ui.growing(now) * 24 / 256) as i16;
    let box_w = WIDTH - 2 * 12;
    let title = np.label();
    let over = fonts.measure(Face::Body, title) - box_w;
    let scroll = scrolled(over, ui.scroll_elapsed(now));
    if find {
        // The place in the track, large, in the words' stead.
        let at = Rect::new(12, 217, box_w, Face::Large.line_height());
        let l = Label::Buf(time(np.elapsed_ms));
        text(
            scene,
            at,
            l,
            Face::Large,
            ink,
            Align::Center,
            Overflow::Clip,
        );
        let small = Face::Small;
        text(
            scene,
            FOOT,
            Label::Str(if words.is_some() {
                "Find words: OK when done"
            } else {
                FINDING
            }),
            small,
            ink,
            Align::Center,
            Overflow::Clip,
        );
        let at = Rect::new(20 - KNOB, 264, 200 + 2 * KNOB, 12);
        return progress(scene, ui, state, np, now, at, (ground, ink));
    }
    text(
        scene,
        Rect::new(12, 219 + up, box_w, 20),
        Label::Str(title),
        Face::Body,
        ink,
        Align::Center,
        scroll,
    );
    text(
        scene,
        Rect::new(12, 240 + up, box_w, 20),
        Label::Str(np.artist_name()),
        Face::Body,
        dim(ground, ink, 200),
        Align::Center,
        Overflow::Ellipsis,
    );
    let side = |scene: &mut Scene<'a>, label: Label<'a>, align: Align| {
        text(
            scene,
            Rect::new(
                if align == Align::Left { 20 } else { 150 },
                282 + up,
                70,
                20,
            ),
            label,
            Face::Body,
            ink,
            align,
            Overflow::Clip,
        );
    };
    // The volume takes the progress line's place while it moves, so it
    // covers nothing.
    if let Some(Toast::Volume) = ui.toast(now) {
        scene.push(
            Rect::new(20, 267, 200, 6),
            Paint::Meter {
                fraction: (u32::from(state.volume) * 1000 / u32::from(VOLUME_MAX)) as u16,
                fill: ink,
                track: dim(ground, ink, 60),
            },
        );
        side(scene, Label::Str("Volume"), Align::Left);
        side(
            scene,
            Label::Buf(Buf::format(format_args!("{}", state.volume))),
            Align::Right,
        );
        return;
    }
    if hidden {
        if state.settings.visualizer {
            scene.push(SPECTRUM, spectrum(state, ink));
        }
        return;
    }
    let line = if ui.homing() {
        Some("Keep holding: Home")
    } else {
        ui.teaches(now, state)
    };
    if let Some(line) = line {
        // In the times' row, where Find's line goes.
        let small = Face::Small;
        let line = Label::Str(line);
        text(scene, FOOT, line, small, ink, Align::Center, Overflow::Clip);
    } else {
        side(scene, Label::Buf(time(np.elapsed_ms)), Align::Left);
        side(scene, Label::Buf(time(np.duration_ms)), Align::Right);
        quality(scene, np, 284 + up, (ground, ink), p, fonts);
    }
    let at = Rect::new(20 - KNOB, 264 + up, 200 + 2 * KNOB, 12);
    progress(scene, ui, state, np, now, at, (ground, ink));
}

/// The progress line in `at`. The played part is a wave, which moves on
/// with the sound and lies down in a pause; the rest is a quiet line.
fn progress<'a>(
    scene: &mut Scene<'a>,
    ui: &Ui,
    state: &AppState,
    np: &NowPlaying,
    now: u32,
    at: Rect,
    (ground, ink): (u16, u16),
) {
    let swell = ui.swell(now);
    let phase = if state.settings.motion {
        (np.elapsed_ms / WAVE_MS_PER_PX % WAVE_PERIOD as u32) as u8
    } else {
        0
    };
    scene.push(
        at,
        Paint::Wave {
            fraction: np.fraction(),
            phase: if swell == 0 { 0 } else { phase },
            swell,
            played: ink,
            unplayed: dim(ground, ink, 80),
        },
    );
}

/// The format between the times, with a lossless track's bits and rate:
/// "FLAC 16/44.1". Finer than a CD, it stands on a pill.
fn quality<'a>(
    scene: &mut Scene<'a>,
    np: &NowPlaying<'a>,
    y: i16,
    (ground, ink): (u16, u16),
    p: &Palette,
    fonts: &Fonts,
) {
    if np.format.is_empty() {
        return;
    }
    let (khz, tenth) = (np.sample_rate / 1000, np.sample_rate % 1000 / 100);
    let label = match (np.bits >= 16 && khz > 0, tenth) {
        (false, _) => Label::Str(np.format),
        (_, 0) => Label::Buf(Buf::format(format_args!(
            "{}  {}/{khz}",
            np.format, np.bits
        ))),
        _ => Label::Buf(Buf::format(format_args!(
            "{}  {}/{khz}.{tenth}",
            np.format, np.bits
        ))),
    };
    let fine = np.bits > 16 || np.bits > 0 && np.sample_rate > 48_000;
    let w = (fonts.measure(Face::Small, label.as_str()) + 16).min(112);
    let at = Rect::new((WIDTH - w) / 2, y - 1, w, 18);
    if fine {
        scene.push(
            at,
            Paint::RoundRect {
                color: p.panel,
                radius: 9,
            },
        );
    }
    text(
        scene,
        Rect::new(at.x, y + 1, w, 15),
        label,
        Face::Small,
        if fine { ink } else { dim(ground, ink, 170) },
        Align::Center,
        Overflow::Clip,
    );
}

/// The spectrum's place under focus mode's art and the lock screen's text.
const SPECTRUM: Rect = Rect::new(12, 268, 216, 44);
/// The wave moves this slowly.
const WAVE_MS_PER_PX: u32 = 50;

fn spectrum(state: &AppState, ink: u16) -> Paint<'static> {
    Paint::Spectrum {
        levels: state.spectrum,
        color: ink,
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
                (ink, scrolled(over, elapsed))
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

/// The cover, or the no-art tile.
fn art<'a>(
    scene: &mut Scene<'a>,
    (ui, now): (&Ui, u32),
    np: &NowPlaying<'a>,
    (ground, ink): (u16, u16),
    p: &Palette,
) {
    let mut art = part_way(ART, ART_HOME, ui.growing(now));
    // At rest, what OK does next: seen from across a table.
    let rests = !np.playing && ui.growing(now) == 0;
    art.x += ui.cover_shift(now);
    match np.cover {
        // Its place stays free until it is there.
        None if np.cover_pending => return,
        // The cover lifted off its ground by a soft shadow.
        Some(cover) => scene.push(
            crate::scene::shadow_box(art),
            Paint::Cover {
                cover,
                ground,
                radius: 10,
                shadow: SHADOW,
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
            if !rests {
                scene.push(art, Paint::Note { color: ink });
            }
        }
    }
    if rests {
        let at = Rect::new(art.x + art.w / 2 - 28, art.y + art.h / 2 - 28, 56, 56);
        scene.push(
            at,
            Paint::RoundRect {
                color: p.accent,
                radius: 28,
            },
        );
        scene.push(
            Rect::new(at.x + 2, at.y, at.w, at.h),
            Paint::Icon {
                icon: icons::PLAY,
                color: p.on_accent,
            },
        );
    }
}

/// `a` with `left` 256ths of the way to `b`.
pub(crate) fn part_way(a: Rect, b: Rect, left: i32) -> Rect {
    let at = |a: i16, b: i16| a + (i32::from(b - a) * left / 256) as i16;
    Rect::new(at(a.x, b.x), at(a.y, b.y), at(a.w, b.w), at(a.h, b.h))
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

fn track_info<'a>(scene: &mut Scene<'a>, state: &AppState<'a>, cursor: u16, p: &Palette) {
    header(scene, state, "Track info", p);
    scene.push(Rect::new(0, BAR, WIDTH, 320 - BAR), Paint::Fill(p.bg));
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
    let tenths = (np.size_bytes + 50_000) / 100_000;
    let size = Label::Buf(Buf::format(format_args!(
        "{} kbps, {}.{} MB",
        np.bitrate_kbps,
        tenths / 10,
        tenths % 10
    )));
    // The two rows that lead on, then the facts.
    let rows: [(&str, Label<'a>); 7] = [
        ("Up next", coming(state)),
        ("Album", unknown(np.album)),
        ("Title", Label::Str(np.label())),
        ("Artist", unknown(np.artist)),
        ("Format", unknown(Some(np.format))),
        ("Resolution", resolution),
        ("Bitrate and size", size),
    ];
    for (i, (label, value)) in rows.into_iter().enumerate() {
        let y = BAR + BAR_ROW * i as i16;
        if i == usize::from(cursor) {
            let at = Rect::new(CARD_X, y, WIDTH - 2 * CARD_X, BAR_ROW - 1);
            let (color, radius) = (p.panel, 8);
            scene.push(at, Paint::RoundRect { color, radius });
        }
        if i < 2 {
            scene.push(
                Rect::new(WIDTH - PAD - 7, y + 14, 7, 12),
                Paint::Icon {
                    icon: icons::CHEVRON,
                    color: p.accent,
                },
            );
        }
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
                Rect::new(PAD, y + BAR_ROW - 1, WIDTH - 2 * PAD, 1),
                Paint::Fill(p.line),
            );
        }
    }
}

/// The lock screen: the time of day and the date, what plays and how far
/// it is, and the spectrum.
fn lock<'a>(scene: &mut Scene<'a>, state: &AppState<'a>, p: &Palette) {
    let soft = dim(p.bg, p.fg, 180);
    let line = |scene: &mut Scene<'a>, y: i16, label: Label<'a>, face: Face, color: u16| {
        text(
            scene,
            Rect::new(16, y, WIDTH - 32, face.line_height()),
            label,
            face,
            color,
            Align::Center,
            Overflow::Ellipsis,
        );
    };
    scene.push(Rect::SCREEN, p.ground());
    status_icons(scene, state, 8, p.fg, p.bg);
    scene.push(
        Rect::new(12, 8, 18, 20),
        Paint::Icon {
            icon: icons::HOLD,
            color: p.fg,
        },
    );
    let clock = clock(state);
    if let Some(c) = clock {
        line(scene, 56, Label::Buf(c), Face::Large, p.fg);
        if let Some((year, month, day)) = state.date {
            line(
                scene,
                102,
                Label::Buf(long_date(year, month, day)),
                Face::Body,
                soft,
            );
        }
    }
    let Some(np) = state.playing else {
        line(scene, 292, Label::Str(UNLOCK), Face::Small, soft);
        return;
    };
    let passed = Buf::format(format_args!(
        "{}{} / {}",
        if !np.playing { "Paused at " } else { "" },
        time(np.elapsed_ms).as_str(),
        time(np.duration_ms).as_str()
    ));
    if clock.is_none() {
        line(
            scene,
            70,
            Label::Buf(time(np.elapsed_ms)),
            Face::Large,
            p.fg,
        );
    }
    line(scene, 158, Label::Str(np.label()), Face::Body, p.fg);
    line(scene, 180, Label::Str(np.artist_name()), Face::Body, soft);
    scene.push(
        Rect::new(40, 208, 160, 4),
        Paint::Meter {
            fraction: np.fraction(),
            fill: p.fg,
            track: dim(p.bg, p.fg, 70),
        },
    );
    line(scene, 218, Label::Buf(passed), Face::Small, soft);
    line(
        scene,
        242,
        Label::Str(UNLOCK),
        Face::Small,
        dim(p.bg, p.fg, 130),
    );
    if state.settings.visualizer {
        scene.push(SPECTRUM, spectrum(state, p.fg));
    }
}

const UNLOCK: &str = "Press Power to open";

/// "Friday, 4 December".
fn long_date(year: u16, month: u8, day: u8) -> Buf {
    const DAYS: [&str; 7] = [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ];
    const MONTHS: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    let weekday = DAYS[usize::from(neo_core::calendar::weekday(year, month, day))];
    let month = MONTHS[usize::from(month.clamp(1, 12)) - 1];
    Buf::format(format_args!("{weekday}, {day} {month}"))
}

/// Find's letter and the toast, over any screen.
fn overlay<'a>(scene: &mut Scene<'a>, ui: &Ui, state: &AppState<'a>, now: u32, p: &Palette) {
    // A toast comes up from under the screen, clear of the cover and of
    // the list's first rows, or above the selected row if that is one of
    // the last two.
    let level = ui.level();
    let low = matches!(ui.screen(), Screen::Browse | Screen::Queue)
        && !state.shelved()
        && level.cursor + 2 >= level.top + ui.shown_rows();
    let at: i16 = if low { 188 } else { 272 };
    // Over the city's progress line.
    #[cfg(feature = "city")]
    let at = if ui.city() { 240 } else { at };
    let drop = ui.toast_drop(now, HEIGHT - at + 12);
    let pill = Rect::new(40, at + drop, 160, 40);
    let player = ui.screen() == Screen::NowPlaying;
    if let Some(initial) = ui.letter() {
        let label = initial_label(initial);
        // A letter or two digits in a square-ish tile; "10000+" across.
        let shelf = state.shelved() && state.library.grid.is_some();
        let tile = if shelf {
            // Over the shelf, clear of the covers.
            Rect::new(80, 6, 80, 46)
        } else if label.as_str().chars().count() <= 2 {
            Rect::new(60, 112, 120, 96)
        } else {
            Rect::new(10, 112, 220, 96)
        };
        // Under the letter, what OK does; the shelf has a line for it.
        let under = if shelf { 0 } else { 18 };
        let back = Rect::new(tile.x, tile.y, tile.w, tile.h + under);
        scene.push(
            back,
            Paint::RoundRect {
                color: p.panel,
                radius: 16,
            },
        );
        if !shelf {
            let line = Rect::new(tile.x, tile.bottom(), tile.w, 15);
            let small = Face::Small;
            text(
                scene,
                line,
                Label::Str(DONE),
                small,
                p.dim,
                Align::Center,
                Overflow::Clip,
            );
        }
        scene.push(
            tile,
            Paint::Big {
                text: Label::Buf(label),
                color: p.fg,
            },
        );
    } else if let Some(Toast::Volume) = ui.toast(now).filter(|_| !player || ui.mode() != Mode::Play)
    {
        scene.push(
            pill,
            Paint::RoundRect {
                color: p.panel,
                radius: 20,
            },
        );
        text(
            scene,
            Rect::new(pill.x + 20, pill.y + 6, 80, 15),
            Label::Str("Volume"),
            Face::Small,
            p.fg,
            Align::Left,
            Overflow::Clip,
        );
        text(
            scene,
            Rect::new(pill.right() - 60, pill.y + 6, 40, 15),
            Label::Buf(Buf::format(format_args!("{}", state.volume))),
            Face::Small,
            p.fg,
            Align::Right,
            Overflow::Clip,
        );
        scene.push(
            Rect::new(pill.x + 20, pill.y + 25, pill.w - 40, 5),
            Paint::Meter {
                fraction: (u32::from(state.volume) * 1000 / u32::from(VOLUME_MAX)) as u16,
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
    } else {
        // A toast that says something, or the line that teaches Power.
        let said = match ui.toast(now) {
            Some(Toast::QueueFull) => "Queue full",
            Some(Toast::Skip) => state.playing.map_or("", |p| p.title.unwrap_or(p.file_name)),
            Some(Toast::Battery) => "Battery low",
            Some(Toast::ListFull) => "No room for it",
            Some(Toast::Sure(_)) => "Again to delete",
            Some(Toast::ListGone) => "Deleted",
            Some(Toast::Reading) => "Reading the card…",
            Some(Toast::Hold) => "Tap Power on a song or album",
            Some(Toast::Unkept) => "Can't be kept",
            _ => "",
        };
        let (label, pill, face) = if !said.is_empty() {
            // The longest of them needs nearly the screen.
            let pill = if said.len() > 20 {
                Rect::new(8, pill.y, WIDTH - 16, pill.h)
            } else {
                pill
            };
            (said, pill, Face::Body)
        } else {
            // In the last row's place, which the list leaves to it. Now
            // playing, the grid and the shelf hold the line in their own
            // layout.
            let Some(line) = ui.teaches(now, state) else {
                return;
            };
            if player || state.library.grid.is_some() && ui.screen() == Screen::Browse {
                return;
            }
            let top = if state.library.record.is_some() && ui.screen() == Screen::Browse {
                crate::shelf::TRACKS
            } else {
                HEADER
            };
            let y = top + ui.row() * (ui.shown_rows() as i16 - 1);
            (line, Rect::new(40, y, 160, 36), Face::Small)
        };
        let (color, radius) = (p.panel, pill.h as u8 / 2);
        scene.push(pill, Paint::RoundRect { color, radius });
        let area = Rect::new(pill.x + 4, pill.y + 10, pill.w - 8, 20);
        let label = Label::Str(label);
        text(
            scene,
            area,
            label,
            face,
            p.fg,
            Align::Center,
            Overflow::Ellipsis,
        );
    }
}

/// What the USB screen shows while a computer has the card.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UsbView {
    /// The computer configured the device: it sees the card.
    pub connected: bool,
    /// The card takes no writes (the read-only build).
    pub read_only: bool,
    /// KiB the computer read and wrote.
    pub read_kib: u32,
    pub written_kib: u32,
}

/// `kib` as megabytes with one decimal.
fn megabytes(kib: u32) -> Buf {
    let tenths = u64::from(kib) * 10 / 1024;
    Buf::format(format_args!("{}.{} MB", tenths / 10, tenths % 10))
}

/// The card under a USB screen's header: what the player is to the
/// computer, and whether it is in use. The line where the rest starts.
fn usb_card<'a>(
    scene: &mut Scene<'a>,
    icon: neo_ui_assets::Icon,
    title: &'a str,
    (status, color): (&'a str, u16),
    p: &Palette,
) -> i16 {
    let card = Rect::new(CARD_X, HEADER + 8, WIDTH - 2 * CARD_X, 60);
    scene.push(
        card,
        Paint::RoundRect {
            color: p.surf,
            radius: 12,
        },
    );
    scene.push(
        Rect::new(CARD_X + 12, card.y + 10, 16, 16),
        Paint::Icon {
            icon,
            color: p.accent,
        },
    );
    let mut line = |y, h, label, face, color| {
        text(
            scene,
            Rect::new(CARD_X + 40, card.y + y, 170, h),
            Label::Str(label),
            face,
            color,
            Align::Left,
            Overflow::Ellipsis,
        );
    };
    line(8, 20, title, Face::Body, p.fg);
    line(33, 15, status, Face::Small, color);
    card.y + card.h + 12
}

/// The USB screen: the card belongs to a computer until it is unplugged
/// or ejected. A card under the large header names the card and the
/// link, the amounts moved sit under it, and a hint says how to end it.
pub fn usb<'a>(scene: &mut Scene<'a>, state: &AppState, usb: &UsbView, fonts: &Fonts) {
    scene.clear();
    let p = menu_palette(state);
    big_header(scene, state, ("USB", None), &p, fonts);
    scene.push(
        Rect::new(0, HEADER, WIDTH, HEIGHT - HEADER),
        Paint::Fill(p.bg),
    );
    let (status, color) = if usb.connected {
        ("Connected to a computer", p.accent)
    } else {
        ("Waiting for the computer", p.dim)
    };
    let top = usb_card(scene, icons::CARD, "microSD card", (status, color), &p);
    let moved = [("Read", usb.read_kib), ("Written", usb.written_kib)];
    for (i, (label, kib)) in moved.into_iter().enumerate() {
        let y = top + 4 + i as i16 * 24;
        text(
            scene,
            Rect::new(PAD + 8, y, 100, 15),
            Label::Str(label),
            Face::Small,
            p.dim,
            Align::Left,
            Overflow::Clip,
        );
        let value = if i == 1 && usb.read_only {
            Label::Str("read only")
        } else {
            Label::Buf(megabytes(kib))
        };
        text(
            scene,
            Rect::new(WIDTH / 2, y, WIDTH / 2 - PAD - 8, 15),
            value,
            Face::Small,
            p.fg,
            Align::Right,
            Overflow::Clip,
        );
    }
    for (i, line) in ["Eject the card on the computer,", "then unplug the cable."]
        .into_iter()
        .enumerate()
    {
        text(
            scene,
            Rect::new(PAD, 268 + i as i16 * 20, WIDTH - 2 * PAD, 15),
            Label::Str(line),
            Face::Small,
            p.dim,
            Align::Center,
            Overflow::Ellipsis,
        );
    }
}

/// What the USB DAC screen shows while a computer plays through the player.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DacView {
    /// The computer configured the device.
    pub connected: bool,
    /// A stream is playing: the computer selected a format and the sound
    /// is running. Otherwise the DAC is idle.
    pub live: bool,
    /// The stream's rate in Hz and depth in bits; 0 while idle.
    pub rate: u32,
    pub bits: u8,
    /// The player's own volume, 0 to 120 steps: the analog level.
    pub volume: u8,
    /// The computer's volume in whole dB (0 or less) and its mute.
    pub host_db: i16,
    pub host_muted: bool,
    /// The EQ processes the stream.
    pub eq: bool,
}

/// `hz` as kHz with up to one decimal: 44.1 kHz, 48 kHz.
fn khz(hz: u32) -> Buf {
    let tenths = (hz + 50) / 100;
    if tenths.is_multiple_of(10) {
        Buf::format(format_args!("{} kHz", tenths / 10))
    } else {
        Buf::format(format_args!("{}.{} kHz", tenths / 10, tenths % 10))
    }
}

/// The USB DAC screen: the player is a sound card for a computer. A card
/// under the large header says what the player is and whether sound is
/// running; the rate, depth, the computer's volume and the EQ sit below,
/// then the player's volume as a meter. The status bar shows the battery
/// and its charging.
pub fn dac<'a>(scene: &mut Scene<'a>, state: &AppState, dac: &DacView, fonts: &Fonts) {
    scene.clear();
    let p = menu_palette(state);
    big_header(scene, state, ("USB DAC", None), &p, fonts);
    scene.push(
        Rect::new(0, HEADER, WIDTH, HEIGHT - HEADER),
        Paint::Fill(p.bg),
    );
    let (status, color) = match (dac.connected, dac.live) {
        (false, _) => ("Waiting for the computer", p.dim),
        (true, false) => ("Idle", p.dim),
        (true, true) => ("Live", p.accent),
    };
    let top = usb_card(
        scene,
        icons::HEADPHONES,
        "Headphone amp",
        (status, color),
        &p,
    );
    let rate = match dac.rate {
        0 => Label::Str("none"),
        hz => Label::Buf(khz(hz)),
    };
    let depth = match dac.bits {
        0 => Label::Str("none"),
        bits => Label::Buf(Buf::format(format_args!("{bits} bit"))),
    };
    let host = if dac.host_muted {
        Label::Str("muted")
    } else {
        Label::Buf(Buf::format(format_args!("{} dB", dac.host_db)))
    };
    let eq = Label::Str(if dac.eq { "on" } else { "off" });
    let lines = [
        ("Sample rate", rate),
        ("Bit depth", depth),
        ("Computer volume", host),
        ("EQ", eq),
    ];
    for (i, (label, value)) in lines.into_iter().enumerate() {
        let y = top + i as i16 * 22;
        text(
            scene,
            Rect::new(PAD + 8, y, 110, 15),
            Label::Str(label),
            Face::Small,
            p.dim,
            Align::Left,
            Overflow::Clip,
        );
        text(
            scene,
            Rect::new(WIDTH / 2, y, WIDTH / 2 - PAD - 8, 15),
            value,
            Face::Small,
            p.fg,
            Align::Right,
            Overflow::Clip,
        );
    }
    let y = top + 4 * 22 + 6;
    text(
        scene,
        Rect::new(PAD + 8, y, 90, 15),
        Label::Str("Volume"),
        Face::Small,
        p.dim,
        Align::Left,
        Overflow::Clip,
    );
    text(
        scene,
        Rect::new(WIDTH / 2, y, WIDTH / 2 - PAD - 8, 15),
        Label::Buf(Buf::format(format_args!("{}", dac.volume))),
        Face::Small,
        p.fg,
        Align::Right,
        Overflow::Clip,
    );
    scene.push(
        Rect::new(PAD + 8, y + 20, WIDTH - 2 * PAD - 16, 6),
        Paint::Meter {
            fraction: (u32::from(dac.volume.min(120)) * 1000 / 120) as u16,
            fill: p.accent,
            track: p.surf,
        },
    );
    for (i, line) in ["OK turns the EQ on or off.", "Unplug the cable to leave."]
        .into_iter()
        .enumerate()
    {
        text(
            scene,
            Rect::new(PAD, 276 + i as i16 * 20, WIDTH - 2 * PAD, 15),
            Label::Str(line),
            Face::Small,
            p.dim,
            Align::Center,
            Overflow::Ellipsis,
        );
    }
}

/// The choice offered when a computer is found: the card as a disk, or the
/// player as a sound card.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UsbChoice {
    /// The highlighted row: the USB DAC (else the disk).
    pub dac: bool,
    /// Whole seconds before the highlighted row is taken.
    pub seconds: u8,
}

/// The mode chooser: two cards, the highlighted one filled, and a line
/// that counts down to taking it.
pub fn usb_choice<'a>(scene: &mut Scene<'a>, state: &AppState, choice: &UsbChoice, fonts: &Fonts) {
    scene.clear();
    let p = menu_palette(state);
    big_header(scene, state, ("USB", None), &p, fonts);
    scene.push(
        Rect::new(0, HEADER, WIDTH, HEIGHT - HEADER),
        Paint::Fill(p.bg),
    );
    let rows = [
        ("USB disk", "The card, for copying files", false),
        ("USB DAC", "A sound card for the computer", true),
    ];
    for (i, (title, sub, dac)) in rows.into_iter().enumerate() {
        let on = choice.dac == dac;
        let card = Rect::new(
            CARD_X,
            HEADER + 8 + i as i16 * (2 * ROW + 8),
            WIDTH - 2 * CARD_X,
            2 * ROW,
        );
        scene.push(
            card,
            Paint::RoundRect {
                color: if on { p.sel } else { p.surf },
                radius: 12,
            },
        );
        text(
            scene,
            Rect::new(CARD_X + 14, card.y + 12, card.w - 28, 20),
            Label::Str(title),
            Face::Body,
            if on { p.on_sel } else { p.fg },
            Align::Left,
            Overflow::Ellipsis,
        );
        text(
            scene,
            Rect::new(CARD_X + 14, card.y + 38, card.w - 28, 15),
            Label::Str(sub),
            Face::Small,
            if on { p.on_sel } else { p.dim },
            Align::Left,
            Overflow::Ellipsis,
        );
    }
    text(
        scene,
        Rect::new(PAD, 236, WIDTH - 2 * PAD, 15),
        Label::Buf(Buf::format(format_args!("Starts in {} s", choice.seconds))),
        Face::Small,
        p.dim,
        Align::Center,
        Overflow::Clip,
    );
    text(
        scene,
        Rect::new(PAD, 276, WIDTH - 2 * PAD, 15),
        Label::Str("Turn to choose, OK to start."),
        Face::Small,
        p.dim,
        Align::Center,
        Overflow::Ellipsis,
    );
}
