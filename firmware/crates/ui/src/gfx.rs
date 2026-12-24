//! Rectangles, the framebuffer trait and antialiased drawing over it.
//!
//! Everything draws into a [`Canvas`]: a framebuffer plus a clip rectangle.
//! Edges are antialiased by blending into the pixels already there, which
//! is what lets one glyph mask or corner land on any ground (CE baked its
//! edges toward a fixed grey because its blitter could not read back).

use neo_core::tile::SIDE;

use crate::state::Cover;

pub const WIDTH: i16 = 240;
pub const HEIGHT: i16 = 320;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rect {
    pub x: i16,
    pub y: i16,
    pub w: i16,
    pub h: i16,
}

impl Rect {
    pub const SCREEN: Rect = Rect::new(0, 0, WIDTH, HEIGHT);

    pub const fn new(x: i16, y: i16, w: i16, h: i16) -> Self {
        Self { x, y, w, h }
    }

    pub const fn right(&self) -> i16 {
        self.x + self.w
    }

    pub const fn bottom(&self) -> i16 {
        self.y + self.h
    }

    pub const fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }

    pub fn intersect(&self, o: &Rect) -> Rect {
        let x = self.x.max(o.x);
        let y = self.y.max(o.y);
        let r = self.right().min(o.right());
        let b = self.bottom().min(o.bottom());
        Rect::new(x, y, (r - x).max(0), (b - y).max(0))
    }

    pub fn union(&self, o: &Rect) -> Rect {
        if self.is_empty() {
            return *o;
        }
        if o.is_empty() {
            return *self;
        }
        let x = self.x.min(o.x);
        let y = self.y.min(o.y);
        Rect::new(
            x,
            y,
            self.right().max(o.right()) - x,
            self.bottom().max(o.bottom()) - y,
        )
    }

    pub fn contains(&self, x: i16, y: i16) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }

    pub fn inset(&self, dx: i16, dy: i16) -> Rect {
        Rect::new(self.x + dx, self.y + dy, self.w - 2 * dx, self.h - 2 * dy)
    }

    fn area(&self) -> i32 {
        if self.is_empty() {
            0
        } else {
            i32::from(self.w) * i32::from(self.h)
        }
    }
}

/// RGB565 pixels for full-width rows of the 240 x 320 screen. A buffer
/// may hold the whole screen or one band of it, so the device can render
/// in strips when RAM is short: the renderer clips everything to `rows`.
pub trait Framebuffer {
    /// The screen rows this buffer holds.
    fn rows(&self) -> core::ops::Range<i16>;
    /// Row `y` (inside [`Framebuffer::rows`]): 240 pixels.
    fn row_mut(&mut self, y: i16) -> &mut [u16];
    /// Pixels `x0..x1` of row `y` set to `color`. A buffer may do this
    /// faster than a pixel at a time.
    fn fill_span(&mut self, y: i16, x0: usize, x1: usize, color: u16) {
        self.row_mut(y)[x0..x1].fill(color);
    }

    /// Columns `x0..x1` of row `y` in four colours repeating, `four[x % 4]`
    /// at column `x`.
    fn fill_pattern(&mut self, y: i16, x0: usize, x1: usize, four: [u16; 4]) {
        for (x, p) in (x0..x1).zip(&mut self.row_mut(y)[x0..x1]) {
            *p = four[x & 3];
        }
    }
}

/// A band of rows starting at screen row `top`, over a caller's buffer of
/// whole rows. With `top` 0 and 76,800 pixels it is the full screen.
pub struct Band<'a> {
    pub top: i16,
    pub pixels: &'a mut [u16],
}

impl Framebuffer for Band<'_> {
    fn rows(&self) -> core::ops::Range<i16> {
        self.top..self.top + (self.pixels.len() / WIDTH as usize) as i16
    }

    fn row_mut(&mut self, y: i16) -> &mut [u16] {
        let start = (y - self.top) as usize * WIDTH as usize;
        &mut self.pixels[start..start + WIDTH as usize]
    }
}

/// Mixes `fg` over `bg` with coverage `alpha` (0 none, 255 all), per channel.
pub fn blend(bg: u16, fg: u16, alpha: u8) -> u16 {
    match alpha {
        0 => bg,
        255 => fg,
        _ => {
            let a = u32::from(alpha) + 1;
            let mix = |shift: u32, mask: u32| {
                let b = (u32::from(bg) >> shift) & mask;
                let f = (u32::from(fg) >> shift) & mask;
                ((b * (256 - a) + f * a) >> 8) << shift
            };
            (mix(11, 31) | mix(5, 63) | mix(0, 31)) as u16
        }
    }
}

/// `p` scaled to `k` 32nds, the three channels at once.
#[inline(always)]
fn shade(p: &mut u16, k: u32) {
    *p = together((apart(*p) * k) >> 5);
}

/// 8-bit channels to RGB565.
pub const fn rgb(r: u8, g: u8, b: u8) -> u16 {
    ((r as u16 >> 3) << 11) | ((g as u16 >> 2) << 5) | (b as u16 >> 3)
}

/// CE's cover contrast (`patches/player_ui/artwork.c`): each RGB565
/// component scaled by 1.20 about its midpoint, saturating.
#[inline(always)]
pub fn contrast(word: u16) -> u16 {
    let word = usize::from(word);
    let (r, g, b) = (GAIN5[word >> 11], GAIN6[(word >> 5) & 63], GAIN5[word & 31]);
    u16::from(r) << 11 | u16::from(g) << 5 | u16::from(b)
}

static GAIN5: [u8; 32] = gain();
static GAIN6: [u8; 64] = gain();

/// [`contrast`] of every value of a component that runs to `N` - 1.
const fn gain<const N: usize>() -> [u8; N] {
    let (mut table, mut v) = ([0; N], 0);
    let top = N as i32 - 1;
    while v < N {
        let out = (120 * v as i32 - 10 * top + 50).div_euclid(100);
        table[v] = if out < 0 {
            0
        } else if out > top {
            top as u8
        } else {
            out as u8
        };
        v += 1;
    }
    table
}

/// Where an image of `w` x `h` lands scaled into `rect`: aspect kept,
/// as large as fits, centred.
pub fn fit(rect: Rect, w: u16, h: u16) -> Rect {
    let (sw, sh) = (i32::from(w.max(1)), i32::from(h.max(1)));
    let (bw, bh) = (i32::from(rect.w), i32::from(rect.h));
    let (dw, dh) = if sw * bh >= sh * bw {
        (bw, (bw * sh / sw).max(1))
    } else {
        ((bh * sw / sh).max(1), bh)
    };
    Rect::new(
        rect.x + ((bw - dw) / 2) as i16,
        rect.y + ((bh - dh) / 2) as i16,
        dw as i16,
        dh as i16,
    )
}

fn isqrt(n: u32) -> u32 {
    if n == 0 {
        return 0;
    }
    let mut x = n;
    let mut y = x.div_ceil(2);
    while y < x {
        x = y;
        y = (x + n / x) / 2;
    }
    x
}

/// Coverage (0..=255) of pixel (x, y) by a disc centred at (cx, cy) with
/// radius r, all three in 1/16 px: a one-pixel ramp across the edge.
fn disc_alpha(x: i16, y: i16, cx: i32, cy: i32, r: i32) -> u8 {
    let dx = i32::from(x) * 16 + 8 - cx;
    let dy = i32::from(y) * 16 + 8 - cy;
    let d2 = dx * dx + dy * dy;
    // Off the ramp, no square root: isqrt(d2) <= r - 8 is d2 < (r - 7)^2.
    if r > 7 && d2 < (r - 7) * (r - 7) {
        return 255;
    }
    if d2 >= (r + 8) * (r + 8) {
        return 0;
    }
    let d = isqrt(d2 as u32) as i32;
    ((r - d + 8).clamp(0, 16) * 255 / 16) as u8
}

/// A framebuffer with a clip rectangle.
pub struct Canvas<'a, F: Framebuffer + ?Sized> {
    fb: &'a mut F,
    clip: Rect,
    /// A page on its way in, which comes to rest a moment later.
    pub moving: bool,
}

impl<'a, F: Framebuffer + ?Sized> Canvas<'a, F> {
    pub fn new(fb: &'a mut F, clip: Rect) -> Self {
        let rows = fb.rows();
        let band = Rect::new(0, rows.start, WIDTH, rows.end - rows.start);
        Self {
            clip: clip.intersect(&band).intersect(&Rect::SCREEN),
            moving: false,
            fb,
        }
    }

    pub fn clip(&self) -> Rect {
        self.clip
    }

    /// Runs `f` with the clip narrowed to `rect`.
    pub fn clipped<R>(&mut self, rect: Rect, f: impl FnOnce(&mut Self) -> R) -> R {
        let saved = self.clip;
        self.clip = saved.intersect(&rect);
        let out = f(self);
        self.clip = saved;
        out
    }

    pub fn fill(&mut self, rect: Rect, color: u16) {
        let r = rect.intersect(&self.clip);
        if r.is_empty() {
            return;
        }
        for y in r.y..r.bottom() {
            self.fb
                .fill_span(y, r.x as usize, r.right() as usize, color);
        }
    }

    pub fn blend_pixel(&mut self, x: i16, y: i16, color: u16, alpha: u8) {
        if alpha == 0
            || x < self.clip.x
            || y < self.clip.y
            || x >= self.clip.right()
            || y >= self.clip.bottom()
        {
            return;
        }
        let p = &mut self.fb.row_mut(y)[x as usize];
        *p = blend(*p, color, alpha);
    }

    pub fn put(&mut self, x: i16, y: i16, color: u16) {
        self.blend_pixel(x, y, color, 255);
    }

    /// `color` over the rectangle at `alpha`.
    pub fn tint(&mut self, rect: Rect, color: u16, alpha: u8) {
        let r = rect.intersect(&self.clip);
        if r.is_empty() {
            return;
        }
        for y in r.y..r.bottom() {
            for p in &mut self.fb.row_mut(y)[r.x as usize..r.right() as usize] {
                *p = blend(*p, color, alpha);
            }
        }
    }

    /// A ground from `top` to `bottom` down the rectangle, ordered dither
    /// on a 4 x 4 cell hiding RGB565's steps. Equal ends give a flat fill.
    pub fn gradient(&mut self, rect: Rect, top: u16, bottom: u16) {
        if top == bottom {
            return self.fill(rect, top);
        }
        const CELL: [[i32; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
        let r = rect.intersect(&self.clip);
        let span = i32::from(rect.h - 1).max(1);
        let split = |c: u16| [c >> 11, c >> 5 & 63, c & 31].map(i32::from);
        let (a, b) = (split(top), split(bottom));
        for y in r.y..r.bottom() {
            let d = i32::from(y - rect.y);
            // The row's colour in 16ths of a step, then a pixel per threshold.
            let [red, green, blue] =
                core::array::from_fn(|i| a[i] * 16 + (b[i] - a[i]) * 16 * d / span);
            let line = CELL[(y & 3) as usize];
            let four = line
                .map(|t| ((red + t) >> 4 << 11 | (green + t) >> 4 << 5 | (blue + t) >> 4) as u16);
            self.fb
                .fill_pattern(y, r.x as usize, r.right() as usize, four);
        }
    }

    /// A filled rectangle with antialiased corners of `radius` px.
    pub fn round_rect(&mut self, rect: Rect, radius: i16, color: u16) {
        let radius = radius.min(rect.w / 2).min(rect.h / 2).max(0);
        let r = rect.intersect(&self.clip);
        let rr = i32::from(radius) * 16;
        for y in r.y..r.bottom() {
            let cy = if y < rect.y + radius {
                Some(rect.y + radius)
            } else if y >= rect.bottom() - radius {
                Some(rect.bottom() - radius)
            } else {
                None
            };
            let Some(cy) = cy else {
                self.fill(Rect::new(r.x, y, r.w, 1), color);
                continue;
            };
            // The corners pixel by pixel, the straight run between as a span.
            let (left, right) = (rect.x + radius, rect.right() - radius);
            self.fill(Rect::new(left, y, right - left, 1), color);
            for x in (r.x..left.min(r.right())).chain(right.max(r.x)..r.right()) {
                let cx = if x < left { left } else { right };
                let a = disc_alpha(x, y, i32::from(cx) * 16, i32::from(cy) * 16, rr);
                self.blend_pixel(x, y, color, a);
            }
        }
    }

    /// A rounded outline `width` px wide over whatever is inside it.
    pub fn round_outline(&mut self, rect: Rect, radius: i16, width: i16, color: u16) {
        let inner = rect.inset(width, width);
        let r = rect.intersect(&self.clip);
        let ro = i32::from(radius) * 16;
        let ri = i32::from(radius - width).max(0) * 16;
        let (left, right) = (rect.x + radius, rect.right() - radius);
        for y in r.y..r.bottom() {
            // Rows above and below the hole are solid between the corners.
            let solid = y < inner.y || y >= inner.bottom();
            let cy = if y < rect.y + radius {
                Some(rect.y + radius)
            } else if y >= rect.bottom() - radius {
                Some(rect.bottom() - radius)
            } else {
                None
            };
            let Some(cy) = cy else {
                if solid {
                    self.fill(Rect::new(r.x, y, r.w, 1), color);
                } else {
                    self.fill(Rect::new(r.x, y, (inner.x - r.x).max(0), 1), color);
                    let x0 = inner.right().max(r.x);
                    self.fill(Rect::new(x0, y, (r.right() - x0).max(0), 1), color);
                }
                continue;
            };
            if solid {
                self.fill(Rect::new(left, y, right - left, 1), color);
            }
            // The corners pixel by pixel.
            let cy = i32::from(cy) * 16;
            for x in (r.x..left.min(r.right())).chain(right.max(r.x)..r.right()) {
                let cx = i32::from(if x < left { left } else { right }) * 16;
                let outer = i32::from(disc_alpha(x, y, cx, cy, ro));
                let hole = i32::from(disc_alpha(x, y, cx, cy, ri));
                self.blend_pixel(x, y, color, (outer - hole).max(0) as u8);
            }
        }
    }

    /// The round top half of a bar at `alpha`.
    pub fn cap(&mut self, bar: Rect, color: u16, alpha: u8) {
        let r = i32::from(bar.w) * 8;
        let (cx, cy) = (i32::from(bar.x) * 16 + r, i32::from(bar.y) * 16 + r);
        for y in bar.y..bar.y + bar.w / 2 {
            for x in bar.x..bar.right() {
                let a = u32::from(disc_alpha(x, y, cx, cy, r)) * u32::from(alpha) / 255;
                self.blend_pixel(x, y, color, a as u8);
            }
        }
    }

    /// A filled disc; centre and radius in 1/16 px.
    pub fn disc(&mut self, cx: i32, cy: i32, r: i32, color: u16) {
        let x0 = ((cx - r) / 16 - 1) as i16;
        let y0 = ((cy - r) / 16 - 1) as i16;
        let n = (2 * r / 16 + 3) as i16;
        for y in y0..y0 + n {
            for x in x0..x0 + n {
                self.blend_pixel(x, y, color, disc_alpha(x, y, cx, cy, r));
            }
        }
    }

    /// A heart as wide as `rect`: a square on its corner, and on each of
    /// its upper sides a disc as wide as the side.
    pub fn heart(&mut self, rect: Rect, color: u16) {
        let r = rect.intersect(&self.clip);
        if r.is_empty() {
            return;
        }
        // In 1/16 px: `half` is half the square's diagonal, and the whole
        // is 1 + sqrt 2 of the diagonal wide.
        let half = i32::from(rect.w) * 16 * 424 / 1024;
        let round = half * 724 / 1024;
        let cx = i32::from(rect.x) * 16 + i32::from(rect.w) * 8;
        let cy = i32::from(rect.y) * 16 + half * 1236 / 1024;
        for y in r.y..r.bottom() {
            let dy = i32::from(y) * 16 + 8 - cy;
            for x in r.x..r.right() {
                let dx = (i32::from(x) * 16 + 8 - cx).abs();
                // How far inside the square's nearest side, in 1/16 px.
                let square = (half - dx - dy.abs()) * 724 / 1024;
                let mut alpha = ((square + 8).clamp(0, 16) * 255 / 16) as u8;
                if alpha < 255 && dy < 0 {
                    // Both discs mirror into one, right of the middle.
                    let at = (cx + dx) / 16;
                    let disc = disc_alpha(at as i16, y, cx + half / 2, cy - half / 2, round);
                    alpha = alpha.max(disc);
                }
                self.blend_pixel(x, y, color, alpha);
            }
        }
    }

    /// A 4-bit coverage mask (high nibble first, rows padded to a byte)
    /// with its top-left at (x, y), inked in `color`.
    pub fn mask(&mut self, x: i16, y: i16, w: u8, h: u8, data: &[u8], color: u16) {
        let stride = usize::from(w).div_ceil(2);
        // The columns inside the clip, as blend_pixel would keep them.
        let first = (self.clip.x - x).clamp(0, i16::from(w));
        let last = (self.clip.right() - x).clamp(first, i16::from(w));
        if first == last {
            return;
        }
        for row in 0..i16::from(h) {
            let py = y + row;
            if py < self.clip.y || py >= self.clip.bottom() {
                continue;
            }
            let line = &data[row as usize * stride..][..stride];
            let out = &mut self.fb.row_mut(py)[(x + first) as usize..(x + last) as usize];
            for (col, p) in (first..last).zip(out) {
                let byte = line[col as usize / 2];
                let level = if col % 2 == 0 { byte >> 4 } else { byte & 15 };
                match level {
                    0 => {}
                    15 => *p = color,
                    _ => *p = blend(*p, color, level * 17),
                }
            }
        }
    }

    /// The soft shadow under a cover drawn at `image`, darkening what is
    /// already there: the box dropped `SHADOW_DROP` px and blurred `SHADOW`
    /// px past its edges, from the baked `corner` mask (mirrored to all four
    /// corners) and `edge` profile (`neo_ui_assets::SHADOW_CORNER`,
    /// `SHADOW_EDGE`), black at `strength` (255 full). The cover drawn over
    /// it hides the inside, which is left as it is.
    pub fn shadow(&mut self, image: Rect, corner: &[u8], edge: &[u8], strength: u8) {
        use neo_ui_assets::{SHADOW, SHADOW_DROP, SHADOW_RADIUS};
        let (s, r) = (i16::from(SHADOW), i16::from(SHADOW_RADIUS));
        let stride = ((s + r) as usize).div_ceil(2);
        let level = |data: &[u8], stride: usize, x: i16, y: i16| {
            let byte = data[y as usize * stride + x as usize / 2];
            usize::from(if x % 2 == 0 { byte >> 4 } else { byte & 15 })
        };
        let edge_level = |d: i16| {
            if d < s {
                level(edge, (s as usize).div_ceil(2), d, 0)
            } else {
                15
            }
        };
        // What is left of a pixel, in 32nds, one step per coverage.
        let mut lut = [32u32; 16];
        for (cov, k) in lut.iter_mut().enumerate() {
            *k -= (cov as u32 * u32::from(strength) * 32 + 15 * 127) / (15 * 255);
        }
        let b = Rect::new(image.x, image.y + i16::from(SHADOW_DROP), image.w, image.h);
        // Distance into the shadow from its outer edge, in a corner or edge
        // zone; `None` in the middle, where the shadow is full.
        let zone = |v: i16, lo: i16, hi: i16| {
            if v < lo + r {
                Some(v - (lo - s))
            } else if v >= hi - r {
                Some(hi + s - 1 - v)
            } else {
                None
            }
        };
        let inside = image.inset(r, r);
        let full = Rect::new(b.x - s, b.y - s, b.w + 2 * s, b.h + 2 * s);
        let area = full.intersect(&self.clip);
        if area.is_empty() {
            return;
        }
        let (l, rt) = (b.x + r, b.right() - r);
        for y in area.y..area.bottom() {
            let zy = zone(y, b.y, b.bottom());
            let mid = lut[zy.map_or(15, edge_level)];
            // The cover hides the shadow's middle: only the spans beside it.
            let (gap0, gap1) = if y >= inside.y && y < inside.bottom() {
                let gap0 = inside.x.clamp(area.x, area.right());
                (gap0, inside.right().clamp(gap0, area.right()))
            } else {
                (area.right(), area.right())
            };
            let row = self.fb.row_mut(y);
            let cov = |zx: i16| match zy {
                Some(zy) => level(corner, stride, zx, zy),
                None => edge_level(zx),
            };
            for (x0, x1) in [(area.x, gap0), (gap1, area.right())] {
                for x in x0..x1.min(l) {
                    shade(&mut row[x as usize], lut[cov(x - (b.x - s))]);
                }
                let (m0, m1) = (x0.max(l), x1.min(rt));
                if m0 < m1 {
                    for p in &mut row[m0 as usize..m1 as usize] {
                        shade(p, mid);
                    }
                }
                for x in x0.max(rt)..x1 {
                    shade(&mut row[x as usize], lut[cov(b.right() + s - 1 - x)]);
                }
            }
        }
    }

    /// One 16 x 16 cell of 1-bit rows, bit 15 the leftmost pixel.
    pub fn mono16(&mut self, x: i16, y: i16, rows: &[u16; 16], color: u16) {
        for (r, bits) in rows.iter().enumerate() {
            for c in 0..16 {
                if bits & (0x8000 >> c) != 0 {
                    self.put(x + c, y + r as i16, color);
                }
            }
        }
    }

    /// A cover scaled to fit `rect` (aspect kept, centred), with CE's 20%
    /// contrast and antialiased corners of `radius` px. Padding is `ground`;
    /// with `over`, the cover's corners blend into what is already drawn
    /// (a shadow) and the padding is left as it is.
    /// Downscaling averages each output pixel's source footprint. A cover
    /// [`fit_cover`] made for `rect` already is that, and is copied.
    /// While the page is [`Canvas::moving`], one that is not is drawn from
    /// its nearest pixels, for a fraction of the work.
    pub fn cover(&mut self, rect: Rect, cover: &Cover, radius: i16, ground: u16, over: bool) {
        let (w, h) = (cover.width, cover.height);
        if w == 0 || h == 0 || cover.pixels.len() < usize::from(w) * usize::from(h) {
            self.fill(rect, ground);
            return;
        }
        let fitted = fits(cover, rect);
        let image = cover_image(rect, cover);
        if !over {
            self.fill(rect, ground);
        }
        let radius = radius.min(image.w / 2).min(image.h / 2);
        let rr = i32::from(radius) * 16;
        let corner = |v: i16, lo: i16, hi: i16| {
            if v < lo + radius {
                Some(lo + radius)
            } else if v >= hi - radius {
                Some(hi - radius)
            } else {
                None
            }
        };
        let r = image.intersect(&self.clip);
        if r.is_empty() {
            return;
        }
        let (iw, ih) = (image.w as u16, image.h as u16);
        let tone: Tone = if cover.fitted.is_some() {
            as_is
        } else {
            contrast
        };
        let pixel = |dx: u16, dy: u16| {
            if fitted {
                cover.pixels[usize::from(dy) * usize::from(w) + usize::from(dx)]
            } else {
                footprint(cover.pixels, (w, h), (iw, ih), (dx, dy), tone)
            }
        };
        for y in r.y..r.bottom() {
            let dy = (y - image.y) as u16;
            let cy = corner(y, image.y, image.bottom());
            // Between the corners every pixel is the cover's own.
            let (left, right) = match cy {
                Some(_) => (image.x + radius, image.right() - radius),
                None => (image.x, image.right()),
            };
            let m0 = left.clamp(r.x, r.right());
            let m1 = right.clamp(m0, r.right());
            let row = self.fb.row_mut(y);
            if fitted {
                let at = usize::from(dy) * usize::from(w);
                let (s0, s1) = (at + (m0 - image.x) as usize, at + (m1 - image.x) as usize);
                row[m0 as usize..m1 as usize].copy_from_slice(&cover.pixels[s0..s1]);
            } else {
                let out = &mut row[m0 as usize..m1 as usize];
                let from = (m0 - image.x) as u16;
                if self.moving {
                    nearest_row(cover.pixels, (w, h), (iw, ih), (from, dy), out, tone);
                } else {
                    scale_row(cover.pixels, (w, h), (iw, ih), (from, dy), out, tone);
                }
            }
            // The corners, blended into what is under them.
            if let Some(cy) = cy {
                for x in (r.x..m0).chain(m1..r.right()) {
                    let cx = if x < left { left } else { right };
                    let a = disc_alpha(x, y, i32::from(cx) * 16, i32::from(cy) * 16, rr);
                    if a != 0 {
                        let p = &mut row[x as usize];
                        *p = blend(*p, pixel((x - image.x) as u16, dy), a);
                    }
                }
            }
        }
    }

    /// The middle of `picture`, `across` blocks wide, through the window
    /// `rect`, which is no larger than it.
    pub fn sleeve(&mut self, rect: Rect, picture: &[u8], across: usize, shade: u16) {
        let r = rect.intersect(&self.clip);
        let rows = picture.len() / (across * 8).max(1) * 4;
        if r.is_empty() || rect.w as usize > across * 4 || rect.h as usize > rows {
            return;
        }
        let x = (across * 4 - rect.w as usize) / 2 + (r.x - rect.x) as usize;
        let top = (rows - rect.h as usize) / 2;
        let mut colours = neo_core::tile::Colours::shaded(shade);
        for y in r.y..r.bottom() {
            let out = &mut self.fb.row_mut(y)[r.x as usize..r.right() as usize];
            let from = top + (y - rect.y) as usize;
            neo_core::tile::row_of(picture, across, from, x, &mut colours, out);
        }
    }

    /// An album grid's small cover (`neo_core::tile`) at `rect`'s corner,
    /// with antialiased corners of `radius` px blended into what is under
    /// them.
    pub fn tile(&mut self, rect: Rect, tile: &[u8], radius: i16) {
        let side = SIDE as i16;
        let image = Rect::new(rect.x, rect.y, side, side);
        let r = image.intersect(&self.clip);
        if r.is_empty() || tile.len() < neo_core::tile::BYTES {
            return;
        }
        let rr = i32::from(radius) * 16;
        let (left, right) = (image.x + radius, image.right() - radius);
        let from = (r.x - image.x) as usize;
        let mut colours = neo_core::tile::Colours::default();
        for y in r.y..r.bottom() {
            let dy = (y - image.y) as usize;
            let out = &mut self.fb.row_mut(y)[r.x as usize..r.right() as usize];
            let cy = if y < image.y + radius {
                image.y + radius
            } else if y >= image.bottom() - radius {
                image.bottom() - radius
            } else {
                neo_core::tile::row(tile, dy, from, &mut colours, out);
                continue;
            };
            let mut line = [0u16; SIDE];
            let line = &mut line[..r.w as usize];
            neo_core::tile::row(tile, dy, from, &mut colours, line);
            for ((x, p), &own) in (r.x..).zip(out).zip(&*line) {
                if (left..right).contains(&x) {
                    *p = own;
                    continue;
                }
                let cx = if x < left { left } else { right };
                let a = disc_alpha(x, y, i32::from(cx) * 16, i32::from(cy) * 16, rr);
                *p = blend(*p, own, a);
            }
        }
    }
}

/// `cover` was scaled for a box of `rect`'s size, wherever it is now.
pub(crate) fn fits(cover: &Cover, rect: Rect) -> bool {
    cover.fitted.is_some_and(|f| (f.w, f.h) == (rect.w, rect.h))
}

/// Where [`Canvas::cover`] puts `cover` in `rect`.
pub fn cover_image(rect: Rect, cover: &Cover) -> Rect {
    if fits(cover, rect) {
        centred(rect, cover.width, cover.height)
    } else {
        fit(rect, cover.width, cover.height)
    }
}

/// `w` x `h` centred in `rect`, as [`fit`] places its result.
fn centred(rect: Rect, w: u16, h: u16) -> Rect {
    let (w, h) = (w as i16, h as i16);
    Rect::new(rect.x + (rect.w - w) / 2, rect.y + (rect.h - h) / 2, w, h)
}

/// What a scaled pixel still goes through: [`contrast`], or nothing for a
/// cover whose pixels had it when they were fitted.
type Tone = fn(u16) -> u16;

fn as_is(word: u16) -> u16 {
    word
}

/// Pixel (dx, dy) of a `sw` x `sh` image scaled to `dw` x `dh`: the
/// average of its source footprint, with CE's contrast.
fn footprint(
    pixels: &[u16],
    (sw, sh): (u16, u16),
    (dw, dh): (u16, u16),
    (dx, dy): (u16, u16),
    tone: Tone,
) -> u16 {
    let (sw, sh, dw, dh) = (u32::from(sw), u32::from(sh), u32::from(dw), u32::from(dh));
    let (dx, dy) = (u32::from(dx), u32::from(dy));
    let (y0, y1) = (dy * sh / dh, ((dy + 1) * sh / dh).max(dy * sh / dh + 1));
    let (x0, x1) = (dx * sw / dw, ((dx + 1) * sw / dw).max(dx * sw / dw + 1));
    let mut sum = [0u32; 3];
    for sy in y0..y1 {
        for &p in &pixels[(sy * sw + x0) as usize..(sy * sw + x1) as usize] {
            sum[0] += u32::from(p >> 11);
            sum[1] += u32::from((p >> 5) & 63);
            sum[2] += u32::from(p & 31);
        }
    }
    let n = (y1 - y0) * (x1 - x0);
    let avg = sum.map(|s| ((s + n / 2) / n) as u16);
    tone(avg[0] << 11 | avg[1] << 5 | avg[2])
}

/// [`footprint`] of the pixels of row `dy` from `from` on, into `out`. A
/// frame that shows a cover larger or smaller than its box does this for
/// every pixel, so the footprints of up to 2 x 2 pixels (a decoded cover is
/// less than twice its box) are summed with the components side by side in
/// a word, and nothing divides.
fn scale_row(
    pixels: &[u16],
    (sw, sh): (u16, u16),
    (dw, dh): (u16, u16),
    (from, dy): (u16, u16),
    out: &mut [u16],
    tone: Tone,
) {
    let (w, step, per) = (usize::from(sw), u32::from(sw), u32::from(dw));
    let y0 = u32::from(dy) * u32::from(sh) / u32::from(dh);
    let y1 = (u32::from(dy + 1) * u32::from(sh) / u32::from(dh)).max(y0 + 1);
    let above = &pixels[y0 as usize * w..][..w];
    let below = &pixels[(y1 - 1) as usize * w..][..w];
    let at = u32::from(from) * step;
    let (mut x, mut rest) = ((at / per) as usize, at % per);
    if y1 - y0 > 2 || step > 2 * per {
        for (dx, out) in (from..).zip(out) {
            *out = footprint(pixels, (sw, sh), (dw, dh), (dx, dy), tone);
        }
        return;
    }
    // Source columns a pixel is wide, 0 when it repeats the last one.
    let mut next = || {
        let x0 = x;
        rest += step;
        while rest >= per {
            rest -= per;
            x += 1;
        }
        (x0, x - x0)
    };
    // A half in each component, for the rounding.
    const HALF: u32 = 0x0020_0801;
    if y1 - y0 == 1 {
        for out in out {
            let (x, wide) = next();
            *out = tone(if wide == 2 {
                together((apart(above[x]) + apart(above[x + 1]) + HALF) >> 1)
            } else {
                above[x]
            });
        }
    } else {
        for out in out {
            let (x, wide) = next();
            let sum = apart(above[x]) + apart(below[x]);
            *out = tone(together(if wide == 2 {
                (sum + apart(above[x + 1]) + apart(below[x + 1]) + 2 * HALF) >> 2
            } else {
                (sum + HALF) >> 1
            }));
        }
    }
}

/// Row `dy` from `from` on as [`scale_row`] places it, each pixel the one
/// source pixel at its middle.
fn nearest_row(
    pixels: &[u16],
    (sw, sh): (u16, u16),
    (dw, dh): (u16, u16),
    (from, dy): (u16, u16),
    out: &mut [u16],
    tone: Tone,
) {
    let middle =
        |d: u16, s: u16, of: u16| (2 * u32::from(d) + 1) * u32::from(s) / (2 * u32::from(of));
    let row = &pixels[middle(dy, sh, dh) as usize * usize::from(sw)..][..usize::from(sw)];
    // Source columns in 16-bit fixed point.
    let step = (u32::from(sw) << 16) / u32::from(dw);
    let mut x = u32::from(from) * step + step / 2;
    for out in out {
        *out = tone(row[(x >> 16) as usize]);
        x += step;
    }
}

/// The components of a pixel apart in a word, with room to add 32 of them,
/// and back.
const APART: u32 = 0x07E0_F81F;

#[inline(always)]
fn apart(p: u16) -> u32 {
    (u32::from(p) | u32::from(p) << 16) & APART
}

#[inline(always)]
fn together(wide: u32) -> u16 {
    let wide = wide & APART;
    (wide | wide >> 16) as u16
}

/// Scales a `width` x `height` cover in `pixels` to fit `rect`, with CE's
/// contrast, in place, row-major from the start: the pixels
/// [`Canvas::cover`] draws for `rect`, made once instead of every frame.
/// Returns the new size, or `None` (the pixels left alone) when `pixels`
/// cannot hold the fit, or the fit grows one side and shrinks the other.
/// `rect` is no wider than the panel. Shrinking, each row's footprints lie
/// at or after its own place in the source, so none is overwritten before
/// the last row that reads it. Growing, the pass runs backwards for the
/// same reason.
pub fn fit_cover(pixels: &mut [u16], width: u16, height: u16, rect: Rect) -> Option<(u16, u16)> {
    fit_cover_rows(pixels, width, height, rect, 0..u16::MAX)
}

/// [`fit_cover`]'s output rows `rows` only, so the pass can be split:
/// called for consecutive ranges from row 0, it gives the same pixels.
/// A growing fit counts its rows from the bottom.
pub fn fit_cover_rows(
    pixels: &mut [u16],
    width: u16,
    height: u16,
    rect: Rect,
    rows: core::ops::Range<u16>,
) -> Option<(u16, u16)> {
    if width == 0 || height == 0 || pixels.len() < usize::from(width) * usize::from(height) {
        return None;
    }
    let image = fit(rect, width, height);
    let (dw, dh) = (image.w as u16, image.h as u16);
    let grows = dw >= width && dh >= height && (dw, dh) != (width, height);
    if !grows && (dw > width || dh > height) {
        return None;
    }
    if grows && pixels.len() < usize::from(dw) * usize::from(dh) {
        return None;
    }
    let mut line = [0; Rect::SCREEN.w as usize];
    for r in rows.start..rows.end.min(dh) {
        // Growing, rows run from the bottom: each reads one source row at
        // or before its own place, and every row written already lies
        // after it.
        let dy = if grows { dh - 1 - r } else { r };
        let line = &mut line[..usize::from(dw)];
        scale_row(pixels, (width, height), (dw, dh), (0, dy), line, contrast);
        let at = usize::from(dy) * line.len();
        pixels[at..at + line.len()].copy_from_slice(line);
    }
    Some((dw, dh))
}

/// Up to four damaged rectangles; a fifth merges into the one it grows least.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Damage {
    rects: [Rect; 4],
    len: usize,
}

impl Damage {
    pub fn full() -> Self {
        let mut d = Self::default();
        d.add(Rect::SCREEN);
        d
    }

    /// Adds `r`. Rectangles never overlap: one that meets `r` merges into
    /// it, and so on while the merged one meets another, so no pixel is
    /// drawn and sent twice.
    pub fn add(&mut self, r: Rect) {
        let mut r = r.intersect(&Rect::SCREEN);
        if r.is_empty() {
            return;
        }
        loop {
            if let Some(i) = (0..self.len).find(|&i| !self.rects[i].intersect(&r).is_empty()) {
                r = r.union(&self.take(i));
            } else if self.len == self.rects.len() {
                let best = (0..self.len)
                    .min_by_key(|&i| self.rects[i].union(&r).area() - self.rects[i].area())
                    .unwrap_or(0);
                r = r.union(&self.take(best));
            } else {
                self.rects[self.len] = r;
                self.len += 1;
                return;
            }
        }
    }

    fn take(&mut self, i: usize) -> Rect {
        let r = self.rects[i];
        self.len -= 1;
        self.rects[i] = self.rects[self.len];
        r
    }

    pub fn rects(&self) -> &[Rect] {
        &self.rects[..self.len]
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;

    /// Every size a cover is decoded to and both boxes it shows in, from
    /// any column on.
    #[test]
    fn a_scaled_row_is_each_pixels_footprint() {
        let mut seed = 0x2F6E_2B1Du32;
        let pixels: Vec<u16> = (0..300 * 300)
            .map(|_| {
                seed = seed.wrapping_mul(0x0019_660D).wrapping_add(0x3C6E_F35F);
                (seed >> 16) as u16
            })
            .collect();
        let sizes = [
            (190, 190),
            (95, 95),
            (150, 100),
            (144, 190),
            (300, 290),
            (1, 190),
            (190, 1),
        ];
        for (sw, sh) in sizes {
            for side in [144, 190] {
                let image = fit(Rect::new(0, 0, side, side), sw, sh);
                let (dw, dh) = (image.w as u16, image.h as u16);
                for dy in 0..dh {
                    let from = dy % dw;
                    let mut out = std::vec![0; usize::from(dw - from)];
                    scale_row(&pixels, (sw, sh), (dw, dh), (from, dy), &mut out, contrast);
                    for (dx, &got) in (from..).zip(&out) {
                        let want = footprint(&pixels, (sw, sh), (dw, dh), (dx, dy), contrast);
                        assert_eq!(got, want, "{sw} x {sh} in {side}: ({dx}, {dy})");
                    }
                }
            }
        }
    }

    /// On a picture that changes slowly the nearest pixel is within a step
    /// of the average, so a moving cover sits where the settled one does.
    #[test]
    fn a_moving_row_is_the_scaled_row_within_a_step() {
        for (sw, sh) in [(190, 190), (190, 107), (95, 95)] {
            let pixels: Vec<u16> = (0..sh)
                .flat_map(|y| (0..sw).map(move |x| (x / 8) << 11 | (y / 4) << 5 | (x / 8)))
                .collect();
            let image = fit(Rect::new(0, 0, 144, 144), sw, sh);
            let (dw, dh) = (image.w as u16, image.h as u16);
            for dy in 0..dh {
                let from = dy % dw;
                let mut out = [
                    std::vec![0; usize::from(dw - from)],
                    std::vec![0; usize::from(dw - from)],
                ];
                let [a, b] = &mut out;
                scale_row(&pixels, (sw, sh), (dw, dh), (from, dy), a, contrast);
                nearest_row(&pixels, (sw, sh), (dw, dh), (from, dy), b, contrast);
                for (&a, &b) in a.iter().zip(b.iter()) {
                    for (shift, mask) in [(11, 31), (5, 63), (0, 31)] {
                        let (a, b) = (a >> shift & mask, b >> shift & mask);
                        assert!(a.abs_diff(b) <= 2, "{sw} x {sh}, row {dy}: {a} and {b}");
                    }
                }
            }
        }
    }

    #[test]
    fn contrast_is_a_fifth_more_about_the_middle() {
        assert_eq!(contrast(0), 0);
        assert_eq!(contrast(0xFFFF), 0xFFFF);
        assert_eq!((contrast(20 << 5) >> 5, contrast(20)), (18, 21));
    }
}
