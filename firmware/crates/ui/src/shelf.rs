//! The shelf: the albums side by side as records stand, a spine each, the
//! one selected open to its whole cover.
//!
//! A spine is the middle of its cover (`neo_core::tile`), so an album opens
//! by showing more of the same picture: nothing is scaled, and a frame of
//! the move costs what a still one does. The ground takes its colour from
//! the covers in the middle, as far as the wheel has turned between them.

use neo_core::sort::Initial;

use crate::gfx::{HEIGHT, Rect, WIDTH};
use crate::scene::{Align, Buf, Label, Overflow, Paint, Scene};
use crate::screens::{
    Badge, ListCtx, Palette, ROW, Row, header, list, part_way, scrolled, status_icons, text,
    theater,
};
use crate::state::{AppState, Grid, Record, Sleeve, Small, Spot};
use crate::text::{Face, Fonts};
use crate::ui::{Mode, Screen, Ui};

/// The cover's side, a spine's width and height, and the gap between.
const COVER: i32 = 144;
const SPINE: i32 = 8;
const TALL: i32 = 112;
const GAP: i32 = 2;
/// More room where the initial changes.
const PART: i32 = 7;
/// The middle of every cover.
const MIDDLE: i16 = 128;
/// The open cover's width while the shelf runs past.
const RUNNING: i32 = 56;
const PAD: i16 = 16;
/// How dark a closed spine is, of 256.
const SHADE: i32 = 184;

/// `t` of 256, slow at both ends.
fn soft(t: i32) -> i32 {
    let t = t.clamp(0, 256);
    t * t / 256 * (768 - 2 * t) / 256
}

/// The colours of a screen on a cover's ground: dark enough that white text
/// reads on it, whatever the cover.
pub fn tamed([r, g, b]: [u8; 3]) -> Palette {
    let light = (u32::from(r) * 77 + u32::from(g) * 150 + u32::from(b) * 29) >> 8;
    let keep = if light > 72 { 72 * 256 / light } else { 256 };
    theater([r, g, b].map(|v| ((u32::from(v) * keep) >> 8) as u8))
}

fn colours(c: Option<u16>) -> Palette {
    tamed(c.map_or([28, 30, 36], |c| {
        [(c >> 11) << 3, (c >> 5 & 63) << 2, (c & 31) << 3].map(|v| v as u8)
    }))
}

/// The shelf's colours `at` 1/256 albums along: from one album's to the
/// next's as the wheel goes from one to the other.
fn ground(covers: Grid, at: i32, len: i32) -> Palette {
    let look = |i: i32| colours(covers.0.sleeve(i.max(0) as usize).map(|s| s.ground));
    let next = ((at >> 8) + 1).min(len - 1);
    Palette::between(&look(at >> 8), &look(next), at as u8)
}

/// Where the shelf stands, 1/256 albums along.
fn stands(ui: &Ui, len: i32, now: u32) -> i32 {
    let cursor = i32::from(ui.level().cursor).min(len - 1);
    (cursor * 256 - ui.shelf_behind(now)).clamp(0, (len - 1).max(0) * 256)
}

/// The colours of what lies over the shelf or an album from it.
pub fn palette(ui: &Ui, state: &AppState, now: u32) -> Option<Palette> {
    let library = &state.library;
    if ui.screen() != Screen::Browse || !state.shelved() {
        return None;
    }
    if let Some(r) = library.record {
        return Some(colours(r.sleeve.map(|s| s.ground)));
    }
    let len = library.len as i32;
    Some(ground(library.grid?, stands(ui, len, now), len))
}

/// An album as the shelf stands now.
struct Place {
    /// Px, left edge and width, and how open it is, of 256.
    x: i32,
    w: i32,
    open: i32,
}

/// Where the albums stand, `at` 1/256 albums along.
struct Line {
    at: i32,
    cover: i32,
}

impl Line {
    fn open(&self, i: i32) -> i32 {
        soft(256 - (i * 256 - self.at).abs())
    }

    /// Widths in 1/256 px, so nothing steps as it moves.
    fn wide(&self, i: i32) -> i32 {
        SPINE * 256 + (self.cover - SPINE) * self.open(i)
    }
}

pub fn draw<'a>(scene: &mut Scene<'a>, ui: &Ui, state: &AppState<'a>, covers: Grid<'a>, now: u32) {
    let library = &state.library;
    let len = library.len as i32;
    let cursor = i32::from(ui.level().cursor).min(len - 1);
    let behind = ui.shelf_behind(now);
    let at = stands(ui, len, now);
    // It closes up while it runs, so more goes past and nothing flickers.
    let running = ((behind.abs() - 256) / 4).clamp(0, 256);
    // Coming back from an album: its neighbours close in, its cover opens.
    let shut = ui.shutting(now);
    // Find closes it to spines, so more albums stand under the wheel.
    let find = ui.mode() == Mode::Find;
    let line = Line {
        at,
        cover: if find {
            SPINE
        } else {
            COVER + (RUNNING - COVER) * running / 256
        },
    };
    let sleeve = |i: i32| covers.0.sleeve(i as usize);
    let spot = |i: i32| covers.0.spot(i as usize);
    let (low, part) = (at >> 8, at & 255);
    let p = ground(covers, at, len);
    scene.push(Rect::new(0, 0, WIDTH, HEIGHT), Paint::Fill(p.bg));
    status_icons(scene, state, 8, p.fg, p.bg);
    let count = Buf::format(format_args!("{} of {}", cursor + 1, len.max(0)));
    let label = |scene: &mut Scene<'a>, y: i16, l: Label<'a>, face: Face, color: u16| {
        let area = Rect::new(PAD, y, WIDTH - 2 * PAD, face.line_height());
        text(scene, area, l, face, color, Align::Left, Overflow::Ellipsis);
    };
    if len == 0 {
        label(scene, 236, Label::Str("No albums yet"), Face::Body, p.fg);
        return;
    }
    text(
        scene,
        Rect::new(PAD, 10, 120, 15),
        Label::Buf(count),
        Face::Small,
        p.dim,
        Align::Left,
        Overflow::Clip,
    );

    // The gap before an album, wider where a new initial starts.
    let starts = |i: i32| -> Option<Initial> {
        let own = spot(i)?.initial;
        (i > 0 && own != spot(i - 1)?.initial).then_some(own)
    };
    let gap = |i: i32| if starts(i).is_some() { GAP + PART } else { GAP };
    let mut put = |i: i32, x: i32| {
        let w = line.wide(i);
        let left = ((x + 128) >> 8) + (i - cursor).signum() * shut / 4;
        let place = Place {
            x: left,
            w: ((x + w + 128) >> 8) - left,
            open: line.open(i),
        };
        let from = (i == cursor).then_some(shut).filter(|&s| s > 0);
        album(scene, sleeve(i), spot(i), (&place, from), &p);
        // A letter only where it stands whole.
        let whole = place.x >= 0 && place.x + 24 <= i32::from(WIDTH);
        if let Some(c) = starts(i).and_then(|c| c.letter()).filter(|_| whole) {
            let y = MIDDLE - TALL as i16 / 2 - 22;
            // Clear of the open cover, which is taller.
            let y = y - ((COVER - TALL) / 2 * place.open / 256) as i16;
            let l = Label::Buf(Buf::format(format_args!("{c}")));
            let area = Rect::new(left as i16, y, 24, 20);
            text(
                scene,
                area,
                l,
                Face::Body,
                p.dim,
                Align::Left,
                Overflow::Clip,
            );
        }
        if find && starts(i).is_some() {
            // A divider card stands where the letter changes.
            let card = Rect::new(left as i16 - 5, MIDDLE - 78, 2, 134);
            scene.push(card, Paint::Fill(p.dim));
        }
    };
    // The point between the two albums in the middle that is `part` of the
    // way from one's middle to the next's stands at the screen's.
    let mid = i32::from(WIDTH) * 128;
    let step = if low + 1 < len {
        line.wide(low) / 2 + gap(low + 1) * 256 + line.wide(low + 1) / 2
    } else {
        0
    };
    let start = mid - step * part / 256 - line.wide(low) / 2;
    let (mut i, mut x) = (low, start);
    while i < len && x < i32::from(WIDTH) * 256 {
        put(i, x);
        x += line.wide(i);
        i += 1;
        if i < len {
            x += gap(i) * 256;
        }
    }
    let (mut i, mut x) = (low, start);
    while i > 0 && x > 0 {
        x -= gap(i) * 256;
        i -= 1;
        x -= line.wide(i);
        put(i, x);
    }

    if shut > 0 {
        // On top of the neighbours it goes back between.
        put(cursor, mid - line.wide(cursor) / 2);
    }
    if let Some(entry) = library.entry(cursor as usize) {
        label(scene, 236, Label::Str(entry.label()), Face::Body, p.fg);
        let artist = entry.sub.unwrap_or("");
        label(scene, 260, Label::Str(artist), Face::Body, p.dim);
    }
    let line = if find {
        Some(crate::screens::FINDING)
    } else {
        ui.teaches(now, state)
    };
    if let Some(line) = line {
        let small = Face::Small;
        let l = Label::Str(line);
        text(
            scene,
            Rect::new(PAD, 281, WIDTH - 2 * PAD, 15),
            l,
            small,
            p.dim,
            Align::Left,
            Overflow::Clip,
        );
    }
    // How far along the shelf this is.
    let track = Rect::new(PAD, 299, WIDTH - 2 * PAD, 2);
    scene.push(track, Paint::Fill(p.line));
    let width = (i32::from(track.w) / len).max(10);
    let x = (i32::from(track.w) - width) * at / ((len - 1).max(1) * 256);
    let knob = Rect::new(track.x + x as i16, 297, width as i16, 6);
    let paint = Paint::RoundRect {
        color: p.fg,
        radius: 3,
    };
    scene.push(knob, paint);
}

fn album<'a>(
    scene: &mut Scene<'a>,
    sleeve: Option<Sleeve<'a>>,
    spot: Option<Spot>,
    (place, from): (&Place, Option<i32>),
    p: &Palette,
) {
    let tall = TALL + (COVER - TALL) * place.open / 256;
    let y = MIDDLE - (tall / 2) as i16;
    let window = Rect::new(place.x as i16, y, place.w as i16, tall as i16);
    if window.w <= 0 {
        return;
    }
    let window = from.map_or(window, |left| part_way(window, RECORD, left));
    if spot.is_some_and(|s| s.plays) {
        let mark = Rect::new(window.x + window.w / 2 - 2, window.bottom() + 6, 4, 4);
        scene.push(mark, Paint::Fill(p.fg));
    }
    let shade = (SHADE + (256 - SHADE) * place.open / 256) as u16;
    let paint = |picture: &'a [u8], across, serial| Paint::Sleeve {
        picture,
        across,
        serial,
        shade,
    };
    let Some(s) = sleeve else {
        // No cover: a sleeve in the shelf's own colour, its initial on it.
        scene.push(window, Paint::Fill(p.panel));
        if let Some(c) = spot.and_then(|s| s.initial.letter())
            && window.w > 40
        {
            let area = Rect::new(window.x, MIDDLE - 10, window.w, 20);
            let l = Label::Buf(Buf::format(format_args!("{c}")));
            text(
                scene,
                area,
                l,
                Face::Body,
                p.fg,
                Align::Center,
                Overflow::Clip,
            );
        }
        return;
    };
    match s.cover {
        Some(cover) => scene.push(window, paint(cover, 36, s.serial)),
        None => {
            // Its cover is on the way: its spine on its own ground.
            scene.push(window, Paint::Fill(s.ground));
            let x = window.x + (window.w - SPINE as i16) / 2;
            let spine = Rect::new(x, MIDDLE - TALL as i16 / 2, SPINE as i16, TALL as i16);
            scene.push(spine, paint(s.spine, 2, s.serial));
        }
    }
}

/// An opened album: its cover, small, at the head of its tracks.
const RECORD: Rect = Rect::new(PAD, 36, 80, 80);
/// The same in the grid's image, whose covers are 72 px, under the header.
const TILE: Rect = Rect::new(PAD - 2, 48, 72, 72);
pub(crate) const TRACKS: i16 = 128;
pub const TRACK_ROWS: u16 = 5;

pub fn record<'a>(
    scene: &mut Scene<'a>,
    ui: &Ui,
    state: &AppState<'a>,
    Record {
        artist,
        sleeve,
        tile,
    }: Record<'a>,
    now: u32,
    p: &Palette,
    fonts: &Fonts,
) {
    let shelf = state.shelved();
    let library = &state.library;
    let (own, opening);
    let p = if shelf {
        own = colours(sleeve.map(|s| s.ground));
        opening = ui.opening(now);
        &own
    } else {
        opening = 0;
        p
    };
    scene.push(Rect::new(0, 0, WIDTH, HEIGHT), Paint::Fill(p.bg));
    let find = ui.mode() == Mode::Find;
    if shelf {
        status_icons(scene, state, 8, p.fg, p.bg);
        // No header here: Find's name stands in the corner.
        if find {
            let at = Rect::new(PAD, 8, 64, 20);
            let (l, face, over) = (Label::Str(crate::screens::FIND), Face::Body, Overflow::Clip);
            text(scene, at, l, face, p.fg, Align::Left, over);
        }
    } else {
        let title = if find { crate::screens::FIND } else { "Album" };
        header(scene, state, title, p);
    }
    let plays = state
        .playing
        .filter(|n| n.album == Some(library.title))
        .map(|n| n.file_name);
    let whole = Rect::new((WIDTH - COVER as i16) / 2, MIDDLE - 72, 144, 144);
    let level = ui.level();
    let ctx = ListCtx {
        // The tracks come up from below as the cover makes room.
        top_y: TRACKS + (opening * 192 / 256) as i16,
        rows: TRACK_ROWS - u16::from(ui.teaches(now, state).is_some()),
        len: library.len,
        first: level.top,
        cursor: level.cursor,
        scroll_ms: ui.scroll_elapsed(now),
        glide: ui.glide(now, ROW),
        fonts,
        row: ROW,
        card: false,
    };
    list(scene, &ctx, p, &|i| {
        let e = library.entry(i);
        let mut r = Row::new(Label::Str(e.map_or("", |e| e.label())));
        let on = plays.is_some() && plays == e.map(|e| e.file_name);
        r.badge = Some(if on {
            Badge::Mark(neo_ui_assets::TILE_NOW)
        } else {
            Badge::Number(i as u16 + 1)
        });
        r
    });
    let (at, cover) = if shelf {
        let cover = match sleeve {
            Some(Sleeve {
                cover: Some(picture),
                serial,
                ..
            }) => Paint::Sleeve {
                picture,
                across: 36,
                serial,
                shade: 256,
            },
            _ => Paint::Fill(p.panel),
        };
        (part_way(RECORD, whole, opening), cover)
    } else {
        let (radius, color) = (6, p.panel);
        let cover = match tile {
            Small::Tile(tile, serial) => Paint::Tile {
                tile,
                serial,
                radius,
            },
            _ => Paint::RoundRect { color, radius },
        };
        (TILE, cover)
    };
    scene.push(at, cover);
    if opening > 128 {
        return;
    }
    let x = at.right() + 12;
    let w = WIDTH - PAD - x;
    let top = at.y + if shelf { 4 } else { 0 };
    let over = fonts.measure(Face::Body, library.title) - w;
    let line = |scene: &mut Scene<'a>, y: i16, l, face: Face, color, overflow| {
        let area = Rect::new(x, y, w, face.line_height());
        text(scene, area, l, face, color, Align::Left, overflow);
    };
    let scroll = scrolled(over, ui.scroll_elapsed(now));
    line(
        scene,
        top,
        Label::Str(library.title),
        Face::Body,
        p.fg,
        scroll,
    );
    line(
        scene,
        top + 24,
        Label::Str(artist),
        Face::Body,
        p.dim,
        Overflow::Ellipsis,
    );
    let count = Buf::format(format_args!(
        "{} track{}",
        library.len,
        if library.len == 1 { "" } else { "s" }
    ));
    line(
        scene,
        top + 52,
        Label::Buf(count),
        Face::Small,
        p.dim,
        Overflow::Clip,
    );
}
