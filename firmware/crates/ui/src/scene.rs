//! The retained widget model.
//!
//! Each frame the screens describe what should be on screen as a flat list
//! of [`Node`]s, back to front: a rectangle and what paints it. [`Retained`]
//! keeps a hash of every node from the last frame, so only the rectangles
//! whose nodes changed, appeared or went away are repainted: a cursor move
//! repaints two rows, a clock tick one label. Painting a damaged rectangle
//! repaints every node under it, clipped to it, so nodes may overlap.

use core::fmt;
use core::hash::{Hash, Hasher};
use core::mem::MaybeUninit;

use neo_ui_assets::Icon;

use crate::gfx::{Canvas, Damage, Framebuffer, Rect, blend};
use crate::state::Cover;
use crate::text::{Face, Fonts};

/// Text a node owns: a borrowed string, or a short formatted one.
#[derive(Clone, Copy, Debug, Hash)]
pub enum Label<'a> {
    Str(&'a str),
    Buf(Buf),
}

impl Label<'_> {
    pub fn as_str(&self) -> &str {
        match self {
            Label::Str(s) => s,
            Label::Buf(b) => b.as_str(),
        }
    }
}

/// A short string formatted in place; longer text is cut at a character.
#[derive(Clone, Copy, Debug, Hash)]
pub struct Buf {
    bytes: [u8; 40],
    len: u8,
}

impl Default for Buf {
    fn default() -> Self {
        Self {
            bytes: [0; 40],
            len: 0,
        }
    }
}

impl Buf {
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..usize::from(self.len)]).unwrap_or("")
    }

    pub fn format(args: fmt::Arguments) -> Self {
        let mut b = Buf::default();
        let _ = fmt::write(&mut b, args);
        b
    }
}

impl fmt::Write for Buf {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for c in s.chars() {
            let mut tmp = [0; 4];
            let enc = c.encode_utf8(&mut tmp).as_bytes();
            let at = usize::from(self.len);
            if at + enc.len() > self.bytes.len() {
                return Err(fmt::Error);
            }
            self.bytes[at..at + enc.len()].copy_from_slice(enc);
            self.len += enc.len() as u8;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Overflow {
    Clip,
    Ellipsis,
    /// Left-aligned and shifted left by this many pixels when too wide.
    Scroll(i16),
}

#[derive(Clone, Copy, Debug)]
pub enum Paint<'a> {
    Fill(u16),
    RoundRect {
        color: u16,
        radius: u8,
    },
    Outline {
        color: u16,
        radius: u8,
        width: u8,
    },
    /// A line of text with its line top at the rectangle's top.
    Text {
        text: Label<'a>,
        face: Face,
        color: u16,
        align: Align,
        overflow: Overflow,
    },
    /// An icon mask centred in the rectangle.
    Icon {
        icon: Icon,
        color: u16,
    },
    /// The cover in the rectangle; with a `shadow` strength (0 none) the
    /// rectangle also holds the shadow's reach ([`shadow_box`]).
    Cover {
        cover: Cover<'a>,
        /// Under the cover's padding when it has no shadow.
        ground: u16,
        radius: u8,
        shadow: u8,
    },
    /// An album grid's small cover (`neo_core::tile`) at the rectangle's
    /// corner; `serial` tells one's pixels from the next's in its place.
    Tile {
        tile: &'a [u8],
        serial: u32,
        radius: u8,
    },
    /// The middle of a picture `across` blocks wide (`neo_core::tile`), as
    /// much of it as the rectangle shows, with `shade` of 256 of its light.
    Sleeve {
        picture: &'a [u8],
        across: u8,
        serial: u32,
        shade: u16,
    },
    /// The ground of the player: `top` to `bottom`, dithered.
    Ground {
        top: u16,
        bottom: u16,
    },
    /// The progress line: a wave up to the played fraction (0..=1000) in
    /// `played`, shifted `phase` px and `swell` (of 255) high, a knob at
    /// its end, and a 2 px line after it in `unplayed`. The knob's radius
    /// ([`KNOB`]) is inside the rectangle at both ends.
    Wave {
        fraction: u16,
        phase: u8,
        swell: u8,
        played: u16,
        unplayed: u16,
    },
    /// The sound's spectrum as [`BARS`] rounded bars standing on the
    /// rectangle's bottom edge, `levels` of 255 its height, fading toward
    /// the bottom. At rest each bar is a dot.
    Spectrum {
        levels: [u8; BARS],
        color: u16,
    },
    Battery {
        percent: u8,
        charging: bool,
        ink: u16,
    },
    /// The no-art music note.
    Note {
        color: u16,
    },
    /// A filled heart as large as the rectangle.
    Heart {
        color: u16,
    },
    /// 31 band gains in tenths of a dB as bars about a zero line, band
    /// `select` in `hi`.
    EqBars {
        gains: [i16; 31],
        bar: u16,
        axis: u16,
        select: u8,
        hi: u16,
    },
    /// A response curve, tenths of a dB at points evenly spread across
    /// the rectangle, ±12 dB its half height: grid lines at ±6 and ±12 dB,
    /// the area to 0 dB in `fill`, the 0 dB line in `zero`, the curve in
    /// `line`.
    Curve {
        points: &'a [i16],
        line: u16,
        fill: u16,
        grid: u16,
        zero: u16,
    },
    /// A radio mark, filled when on.
    Radio {
        on: bool,
        color: u16,
        ground: u16,
    },
    /// A horizontal meter filled to `fraction` (0..=1000).
    Meter {
        fraction: u16,
        fill: u16,
        track: u16,
    },
    /// Body text at [`crate::text::BIG`] times its size, centred in the
    /// rectangle: the jump by letter's initial.
    Big {
        text: Label<'a>,
        color: u16,
    },
    /// A line of lyrics in the body face, its line top at `top`, which
    /// may be above the rectangle: the rectangle is the part of the line
    /// inside the lyrics' area. Centred when it fits, else cut with an
    /// ellipsis, or scrolled by [`Overflow::Scroll`].
    Lyric {
        text: Label<'a>,
        color: u16,
        top: i16,
        overflow: Overflow,
    },
}

impl Hash for Paint<'_> {
    fn hash<H: Hasher>(&self, h: &mut H) {
        core::mem::discriminant(self).hash(h);
        match self {
            Paint::Fill(c) => c.hash(h),
            Paint::RoundRect { color, radius } => (color, radius).hash(h),
            Paint::Outline {
                color,
                radius,
                width,
            } => (color, radius, width).hash(h),
            Paint::Text {
                text,
                face,
                color,
                align,
                overflow,
            } => (text.as_str(), face, color, align, overflow).hash(h),
            Paint::Icon { icon, color } => (icon.offset, icon.width, icon.height, color).hash(h),
            Paint::Cover {
                cover,
                ground,
                radius,
                shadow,
            } => {
                shadow.hash(h);
                (
                    cover.pixels.as_ptr() as usize,
                    cover.pixels.len(),
                    cover.width,
                    cover.height,
                    cover.serial,
                    cover.fitted,
                )
                    .hash(h);
                (ground, radius).hash(h);
            }
            Paint::Tile {
                tile,
                serial,
                radius,
            } => (tile.as_ptr() as usize, serial, radius).hash(h),
            Paint::Sleeve {
                picture,
                across,
                serial,
                shade,
            } => (picture.as_ptr() as usize, across, serial, shade).hash(h),
            Paint::Ground { top, bottom } => (top, bottom).hash(h),
            Paint::Wave {
                fraction,
                phase,
                swell,
                played,
                unplayed,
            } => (fraction, phase, swell, played, unplayed).hash(h),
            Paint::Spectrum { levels, color } => (levels, color).hash(h),
            Paint::Battery {
                percent,
                charging,
                ink,
            } => (percent, charging, ink).hash(h),
            Paint::Note { color } | Paint::Heart { color } => color.hash(h),
            Paint::EqBars {
                gains,
                bar,
                axis,
                select,
                hi,
            } => (gains, bar, axis, select, hi).hash(h),
            Paint::Curve {
                points,
                line,
                fill,
                grid,
                zero,
            } => (points, line, fill, grid, zero).hash(h),
            Paint::Radio { on, color, ground } => (on, color, ground).hash(h),
            Paint::Meter {
                fraction,
                fill,
                track,
            } => (fraction, fill, track).hash(h),
            Paint::Big { text, color } => (text.as_str(), color).hash(h),
            Paint::Lyric {
                text,
                color,
                top,
                overflow,
            } => (text.as_str(), color, top, overflow).hash(h),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Node<'a> {
    pub rect: Rect,
    /// The part of `rect` that shows.
    pub shown: Rect,
    pub paint: Paint<'a>,
}

pub const NODES: usize = 72;

/// The spectrum's bars.
pub const BARS: usize = neo_core::spectrum::BANDS;
/// The progress knob's radius.
pub const KNOB: i16 = 5;
/// The progress wave's length, px, and its height either side of the line,
/// 256ths of a px.
pub const WAVE_PERIOD: i16 = 24;
const WAVE_HEIGHT: i32 = 640;

/// One frame's nodes, back to front.
pub struct Scene<'a> {
    nodes: [Option<Node<'a>>; NODES],
    len: usize,
    /// The part of the panel this frame draws: all of it, but while a page
    /// slides in only the part the page covers. The rest keeps what the
    /// panel's memory holds, the page before.
    window: Rect,
    /// Nodes pushed now show only inside this (in `window`).
    clip: Rect,
    /// Nodes pushed now move by this.
    shift: (i16, i16),
    /// The page is on its way in: covers are drawn quickly
    /// ([`Canvas::moving`]) and once more when this ends.
    pub moving: bool,
}

impl Default for Scene<'_> {
    fn default() -> Self {
        Self {
            nodes: [None; NODES],
            len: 0,
            window: Rect::SCREEN,
            clip: Rect::SCREEN,
            shift: (0, 0),
            moving: false,
        }
    }
}

impl<'a> Scene<'a> {
    /// Makes an empty scene in `place`, a node at a time: no copy of it on
    /// the device's stack, nor in its image.
    pub fn make(place: &mut MaybeUninit<Self>) -> &mut Self {
        let at = place.as_mut_ptr();
        // SAFETY: `at` points at a whole scene, whose every field is written
        // here, none of them read before.
        unsafe {
            for i in 0..NODES {
                (&raw mut (*at).nodes[i]).write(None);
            }
            (&raw mut (*at).len).write(0);
            (&raw mut (*at).window).write(Rect::SCREEN);
            (&raw mut (*at).clip).write(Rect::SCREEN);
            (&raw mut (*at).shift).write((0, 0));
            (&raw mut (*at).moving).write(false);
            place.assume_init_mut()
        }
    }

    pub fn clear(&mut self) {
        self.len = 0;
        self.page(Rect::SCREEN, (0, 0));
        self.moving = false;
    }

    /// Draws only inside `window` from here on, every node moved by `shift`.
    pub fn page(&mut self, window: Rect, shift: (i16, i16)) {
        (self.window, self.clip, self.shift) = (window, window, shift);
    }

    /// Ends the page's move, not its window: what follows stays in place.
    pub fn settle(&mut self) {
        (self.clip, self.shift) = (self.window, (0, 0));
    }

    /// Shows the nodes `f` adds only inside `area`.
    pub fn within(&mut self, area: Rect, f: impl FnOnce(&mut Self)) {
        let saved = self.clip;
        self.clip = saved.intersect(&self.moved(area));
        f(self);
        self.clip = saved;
    }

    fn moved(&self, r: Rect) -> Rect {
        Rect::new(r.x + self.shift.0, r.y + self.shift.1, r.w, r.h)
    }

    /// Adds a node, unless none of it shows; past [`NODES`] the node is dropped (a debug build
    /// panics, since every screen's count is fixed by its layout).
    pub fn push(&mut self, rect: Rect, paint: Paint<'a>) {
        let rect = self.moved(rect);
        let shown = rect.intersect(&self.clip);
        if shown.is_empty() {
            return;
        }
        let mut paint = paint;
        if let Paint::Lyric { top, .. } = &mut paint {
            *top += self.shift.1;
        }
        debug_assert!(self.len < NODES, "scene full");
        if self.len < NODES {
            self.nodes[self.len] = Some(Node { rect, shown, paint });
            self.len += 1;
        }
    }

    pub fn nodes(&self) -> impl Iterator<Item = &Node<'a>> {
        self.nodes[..self.len].iter().flatten()
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// FNV-1a, so hashes are the same on every build.
struct Fnv(u64);

impl Hasher for Fnv {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
        }
    }
}

fn node_hash(node: &Node) -> u64 {
    let mut h = Fnv(0xcbf2_9ce4_8422_2325);
    node.rect.hash(&mut h);
    node.paint.hash(&mut h);
    h.finish()
}

/// The last frame's nodes, as (rectangle, content hash) pairs.
pub struct Retained {
    last: [(Rect, u64); NODES],
    len: usize,
    fresh: bool,
}

impl Default for Retained {
    fn default() -> Self {
        Self {
            last: [(Rect::default(), 0); NODES],
            len: 0,
            fresh: true,
        }
    }
}

impl Retained {
    /// Forgets the last frame, so the next one repaints everything.
    pub fn invalidate(&mut self) {
        self.fresh = true;
    }

    /// The rectangles `scene` changed since the last call, which it then
    /// remembers. Nodes match by rectangle and content, not by position in
    /// the list, so a node added early does not dirty every node after it;
    /// the cost is that reordering two unchanged overlapping nodes is not
    /// seen, which no screen does.
    pub fn update(&mut self, scene: &Scene) -> Damage {
        let mut damage = if self.fresh {
            Damage::full()
        } else {
            Damage::default()
        };
        self.fresh = false;
        let mut matched = [false; NODES];
        let mut next = [(Rect::default(), 0); NODES];
        let mut n = 0;
        for node in scene.nodes() {
            let quick = scene.moving
                && match node.paint {
                    Paint::Cover {
                        cover, shadow: 0, ..
                    } => !crate::gfx::fits(&cover, node.rect),
                    Paint::Cover { cover, .. } => {
                        !crate::gfx::fits(&cover, art_of_shadow_box(node.rect))
                    }
                    _ => false,
                };
            let now = (node.shown, node_hash(node) ^ u64::from(quick));
            match (0..self.len).find(|&i| !matched[i] && self.last[i] == now) {
                Some(i) => matched[i] = true,
                None => damage.add(node.shown),
            }
            next[n] = now;
            n += 1;
        }
        for (i, gone) in self.last[..self.len].iter().enumerate() {
            if !matched[i] {
                damage.add(gone.0.intersect(&scene.window));
            }
        }
        self.last = next;
        self.len = n;
        damage
    }
}

/// Repaints `damage` from `scene` into `fb` (the part `fb` holds).
pub fn render<F: Framebuffer + ?Sized>(scene: &Scene, damage: &Damage, fb: &mut F, fonts: &Fonts) {
    for &area in damage.rects() {
        let mut canvas = Canvas::new(fb, area);
        canvas.moving = scene.moving;
        if canvas.clip().is_empty() {
            continue;
        }
        for node in scene.nodes() {
            canvas.clipped(node.shown, |c| {
                if !c.clip().is_empty() {
                    paint(c, node, fonts);
                }
            });
        }
    }
}

fn paint<F: Framebuffer + ?Sized>(c: &mut Canvas<'_, F>, node: &Node, fonts: &Fonts) {
    let r = node.rect;
    match node.paint {
        Paint::Fill(color) => c.fill(r, color),
        Paint::RoundRect { color, radius } => c.round_rect(r, i16::from(radius), color),
        Paint::Outline {
            color,
            radius,
            width,
        } => c.round_outline(r, i16::from(radius), i16::from(width), color),
        Paint::Text {
            text,
            face,
            color,
            align,
            overflow,
        } => text_line(
            c,
            fonts,
            (r, r.y),
            text.as_str(),
            face,
            color,
            align,
            overflow,
        ),
        Paint::Lyric {
            text,
            color,
            top,
            overflow,
        } => text_line(
            c,
            fonts,
            (r, top),
            text.as_str(),
            Face::Body,
            color,
            Align::Center,
            overflow,
        ),
        Paint::Icon { icon, color } => {
            let x = r.x + (r.w - i16::from(icon.width)) / 2;
            let y = r.y + (r.h - i16::from(icon.height)) / 2;
            if let Some(data) = fonts.icon(icon) {
                c.mask(x, y, icon.width, icon.height, data, color);
            }
        }
        Paint::Cover {
            cover,
            ground,
            radius,
            shadow: 0,
        } => c.cover(r, &cover, i16::from(radius), ground, false),
        Paint::Cover {
            cover,
            ground,
            radius,
            shadow,
        } => {
            let art = art_of_shadow_box(r);
            if let (Some(corner), Some(edge)) = (
                fonts.icon(neo_ui_assets::SHADOW_CORNER),
                fonts.icon(neo_ui_assets::SHADOW_EDGE),
            ) {
                c.shadow(crate::gfx::cover_image(art, &cover), corner, edge, shadow);
            }
            c.cover(art, &cover, i16::from(radius), ground, true);
        }
        Paint::Tile { tile, radius, .. } => c.tile(r, tile, i16::from(radius)),
        Paint::Sleeve {
            picture,
            across,
            shade,
            ..
        } => c.sleeve(r, picture, usize::from(across), shade),
        Paint::Ground { top, bottom } => c.gradient(r, top, bottom),
        Paint::Heart { color } => c.heart(r, color),
        Paint::Wave {
            fraction,
            phase,
            swell,
            played,
            unplayed,
        } => wave(c, r, (fraction, phase, swell), played, unplayed),
        Paint::Spectrum { levels, color } => {
            let pitch = r.w / BARS as i16;
            for (i, level) in (0..).zip(levels) {
                let w = pitch * 3 / 5;
                let h = w + (i32::from(r.h - w) * i32::from(level) / 255) as i16;
                let x = r.x + i * pitch + (pitch - w) / 2;
                let bar = Rect::new(x, r.bottom() - h, w, h);
                // A round cap, then the column in steps down to a glow.
                c.cap(bar, color, 235);
                let (body, foot) = (bar.y + w / 2, bar.bottom());
                let mut y = body;
                while y < foot {
                    let n = 4.min(foot - y);
                    let deep = i32::from(y - body) * 175 / i32::from(r.h);
                    c.tint(Rect::new(x, y, w, n), color, (235 - deep) as u8);
                    y += n;
                }
            }
        }
        Paint::Battery {
            percent,
            charging,
            ink,
        } => {
            let shell = Rect::new(r.x, r.y, r.w - 3, r.h);
            c.round_outline(shell, 3, 2, ink);
            c.round_rect(Rect::new(shell.right(), r.y + r.h / 2 - 3, 3, 6), 1, ink);
            let inner = shell.inset(3, 3);
            let w = (i32::from(inner.w) * i32::from(percent.min(100)) / 100).max(1) as i16;
            let fill = if charging {
                0x3E8A
            } else if percent <= 15 {
                0xE8E4
            } else {
                ink
            };
            c.round_rect(Rect::new(inner.x, inner.y, w, inner.h), 1, fill);
        }
        Paint::Note { color } => {
            // Stem, flag and an elliptical head, after CE's placeholder.
            let (cx, top) = (r.x + r.w / 2, r.y + r.h / 2 - 24);
            c.fill(Rect::new(cx + 2, top, 4, 40), color);
            c.round_rect(Rect::new(cx + 2, top, 16, 6), 2, color);
            let head = Rect::new(cx - 14, top + 34, 20, 13);
            c.round_rect(head, 6, color);
        }
        Paint::EqBars {
            gains,
            bar,
            axis,
            select,
            hi,
        } => {
            let mid = r.y + r.h / 2;
            c.fill(Rect::new(r.x, mid, r.w, 1), axis);
            let pitch = r.w / 31;
            let half = r.h / 2 - 1;
            for (i, &g) in gains.iter().enumerate() {
                let len = (i32::from(g) * i32::from(half) / i32::from(neo_eq::MAX_GAIN)) as i16;
                let x = r.x + i as i16 * pitch;
                let bar_rect = if len >= 0 {
                    Rect::new(x, mid - len, pitch - 2, len + 1)
                } else {
                    Rect::new(x, mid, pitch - 2, 1 - len)
                };
                let color = if i == usize::from(select) { hi } else { bar };
                c.round_rect(bar_rect, 1, color);
            }
        }
        Paint::Curve {
            points,
            line,
            fill,
            grid,
            zero,
        } => curve(c, r, points, [line, fill, grid, zero]),
        Paint::Radio { on, color, ground } => {
            let (cx, cy) = (
                i32::from(r.x) * 16 + i32::from(r.w) * 8,
                i32::from(r.y) * 16 + i32::from(r.h) * 8,
            );
            c.disc(cx, cy, 8 * 16, color);
            c.disc(cx, cy, 6 * 16, ground);
            if on {
                c.disc(cx, cy, 4 * 16, color);
            }
        }
        Paint::Meter {
            fraction,
            fill,
            track,
        } => {
            c.round_rect(r, r.h / 2, track);
            let w = (i32::from(r.w) * i32::from(fraction.min(1000)) / 1000) as i16;
            if w > 0 {
                c.round_rect(Rect::new(r.x, r.y, w.max(r.h), r.h), r.h / 2, fill);
            }
        }
        Paint::Big { text, color } => fonts.draw_big(c, r, text.as_str(), color),
    }
}

/// The row `v` tenths of a dB sits at in `r`, clamped to ±12 dB.
fn curve_y(r: Rect, v: i32) -> i16 {
    let half = i32::from(r.h / 2);
    r.y + (half - v.clamp(-120, 120) * half / 120) as i16
}

/// [`Paint::Curve`]: column by column, the value between the two points
/// either side of it.
fn curve<F: Framebuffer + ?Sized>(
    c: &mut Canvas<'_, F>,
    r: Rect,
    points: &[i16],
    [line, fill, grid, zero]: [u16; 4],
) {
    let n = points.len();
    if n < 2 || r.w < 2 {
        return;
    }
    for db in [-120, -60, 60, 120] {
        c.fill(
            Rect::new(r.x, curve_y(r, db).min(r.bottom() - 1), r.w, 1),
            grid,
        );
    }
    let mid = curve_y(r, 0);
    let at = |x: i16| {
        let pos = i32::from(x) * (n as i32 - 1) * 256 / i32::from(r.w - 1);
        let (i, f) = ((pos >> 8) as usize, pos & 255);
        let next = points[(i + 1).min(n - 1)];
        curve_y(
            r,
            (i32::from(points[i]) * (256 - f) + i32::from(next) * f) >> 8,
        )
    };
    for x in 0..r.w {
        let y = at(x);
        c.fill(Rect::new(r.x + x, y.min(mid), 1, (y - mid).abs()), fill);
    }
    c.fill(Rect::new(r.x, mid, r.w, 1), zero);
    let mut last = at(0);
    for x in 0..r.w {
        let y = at(x);
        let (top, bottom) = (y.min(last), y.max(last));
        c.fill(Rect::new(r.x + x, top - 1, 1, bottom - top + 2), line);
        last = y;
    }
}

/// One line of text across `r`, its line top at `y`.
#[allow(clippy::too_many_arguments)]
fn text_line<F: Framebuffer + ?Sized>(
    c: &mut Canvas<'_, F>,
    fonts: &Fonts,
    (r, y): (Rect, i16),
    s: &str,
    face: Face,
    color: u16,
    align: Align,
    overflow: Overflow,
) {
    let width = fonts.measure(face, s);
    let fits = width <= r.w;
    match overflow {
        Overflow::Ellipsis if !fits => {
            let (end, _) = fonts.fit(face, s, r.w);
            let x = fonts.draw(c, face, r.x, y, &s[..end], color);
            fonts.draw(c, face, x, y, "…", color);
        }
        Overflow::Scroll(offset) if !fits => {
            fonts.draw(c, face, r.x - offset, y, s, color);
        }
        _ => {
            let x = match align {
                Align::Left => r.x,
                Align::Center => r.x + (r.w - width) / 2,
                Align::Right => r.right() - width,
            };
            fonts.draw(c, face, x, y, s, color);
        }
    }
}

/// The sine of `t` 256ths of a turn, 256ths, a parabola a half turn.
fn sine(t: i32) -> i32 {
    let half = t & 127;
    let v = half * (128 - half) / 16;
    if t & 128 == 0 { v } else { -v }
}

/// [`Paint::Wave`]: the stroke 2.4 px thick across its own direction, a
/// column at a time.
fn wave<F: Framebuffer + ?Sized>(
    c: &mut Canvas<'_, F>,
    r: Rect,
    (fraction, phase, swell): (u16, u8, u8),
    played: u16,
    unplayed: u16,
) {
    let line = r.inset(KNOB, 0);
    // The knob's centre, 16ths of a px.
    let at = i32::from(line.x) * 16 + i32::from(line.w) * 16 * i32::from(fraction.min(1000)) / 1000;
    let split = (at / 16) as i16;
    let mid = r.y + r.h / 2;
    c.fill(Rect::new(split, mid - 1, line.right() - split, 2), unplayed);
    let (first, last) = (line.x.max(c.clip().x), split.min(c.clip().right()));
    for x in first..last {
        let turn = (i32::from(x - line.x) - i32::from(phase)) * 256 / i32::from(WAVE_PERIOD);
        // It rises from the line over its first 12 px.
        let height = i32::from(swell) * i32::from((x - line.x).min(12)) / 12 * WAVE_HEIGHT / 255;
        let y = i32::from(mid) * 256 + sine(turn) * height / 256;
        let slope = sine(turn + 64) * height / 256 * 804 / i32::from(WAVE_PERIOD) / 128;
        // Thicker down the column where it is steep: 1 + slope^2 / 2.2.
        let half = 307 + 307 * (slope * slope / 256) / 563;
        for dy in -5..5 {
            let far = (i32::from(mid + dy) * 256 + 128 - y).abs();
            let cover = (half + 128 - far).clamp(0, 255);
            c.blend_pixel(x, mid + dy, played, cover as u8);
        }
    }
    c.disc(at, i32::from(mid) * 16, i32::from(KNOB) * 16, played);
}

/// `fg` dimmed toward `bg` (alpha 0..=255 of `fg`).
pub fn dim(bg: u16, fg: u16, alpha: u8) -> u16 {
    blend(bg, fg, alpha)
}

/// The rectangle a cover with a shadow takes: `art` and the shadow's reach
/// past it, the drop added below and taken off above.
pub fn shadow_box(art: Rect) -> Rect {
    let s = i16::from(neo_ui_assets::SHADOW);
    let d = i16::from(neo_ui_assets::SHADOW_DROP);
    Rect::new(art.x - s, art.y - s + d, art.w + 2 * s, art.h + 2 * s)
}

fn art_of_shadow_box(r: Rect) -> Rect {
    let s = i16::from(neo_ui_assets::SHADOW);
    let d = i16::from(neo_ui_assets::SHADOW_DROP);
    Rect::new(r.x + s, r.y + s - d, r.w - 2 * s, r.h - 2 * s)
}
