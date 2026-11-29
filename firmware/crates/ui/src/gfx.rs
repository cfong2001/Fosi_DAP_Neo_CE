//! Rectangles, the framebuffer trait and antialiased drawing over it.
//!
//! Everything draws into a [`Canvas`]: a framebuffer plus a clip rectangle.
//! Edges are antialiased by blending into the pixels already there, which
//! is what lets one glyph mask or corner land on any ground (CE baked its
//! edges toward a fixed grey because its blitter could not read back).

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

/// 8-bit channels to RGB565.
pub const fn rgb(r: u8, g: u8, b: u8) -> u16 {
    ((r as u16 >> 3) << 11) | ((g as u16 >> 2) << 5) | (b as u16 >> 3)
}

/// CE's cover contrast (`patches/player_ui/artwork.c`): each RGB565
/// component scaled by 1.20 about its midpoint, saturating.
pub fn contrast(word: u16) -> u16 {
    let gain = |v: u16, top: i32| {
        (120 * i32::from(v) - 10 * top + 50)
            .div_euclid(100)
            .clamp(0, top) as u16
    };
    gain(word >> 11, 31) << 11 | gain((word >> 5) & 63, 63) << 5 | gain(word & 31, 31)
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
    let d = isqrt((dx * dx + dy * dy) as u32) as i32;
    ((r - d + 8).clamp(0, 16) * 255 / 16) as u8
}

/// A framebuffer with a clip rectangle.
pub struct Canvas<'a, F: Framebuffer + ?Sized> {
    fb: &'a mut F,
    clip: Rect,
}

impl<'a, F: Framebuffer + ?Sized> Canvas<'a, F> {
    pub fn new(fb: &'a mut F, clip: Rect) -> Self {
        let rows = fb.rows();
        let band = Rect::new(0, rows.start, WIDTH, rows.end - rows.start);
        Self {
            clip: clip.intersect(&band).intersect(&Rect::SCREEN),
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
        for y in r.y..r.bottom() {
            self.fb.row_mut(y)[r.x as usize..r.right() as usize].fill(color);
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
            for x in r.x..r.right() {
                let cx = if x < rect.x + radius {
                    rect.x + radius
                } else if x >= rect.right() - radius {
                    rect.right() - radius
                } else {
                    self.put(x, y, color);
                    continue;
                };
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
        for y in r.y..r.bottom() {
            for x in r.x..r.right() {
                let corner = |lo: i16, hi: i16, v: i16| {
                    if v < lo + radius {
                        Some(lo + radius)
                    } else if v >= hi - radius {
                        Some(hi - radius)
                    } else {
                        None
                    }
                };
                let a = match (
                    corner(rect.x, rect.right(), x),
                    corner(rect.y, rect.bottom(), y),
                ) {
                    (Some(cx), Some(cy)) => {
                        let (cx, cy) = (i32::from(cx) * 16, i32::from(cy) * 16);
                        let outer = i32::from(disc_alpha(x, y, cx, cy, ro));
                        let hole = i32::from(disc_alpha(x, y, cx, cy, ri));
                        (outer - hole).max(0) as u8
                    }
                    _ => {
                        let inside =
                            x >= inner.x && x < inner.right() && y >= inner.y && y < inner.bottom();
                        if inside { 0 } else { 255 }
                    }
                };
                self.blend_pixel(x, y, color, a);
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

    /// A 4-bit coverage mask (high nibble first, rows padded to a byte)
    /// with its top-left at (x, y), inked in `color`.
    pub fn mask(&mut self, x: i16, y: i16, w: u8, h: u8, data: &[u8], color: u16) {
        let stride = usize::from(w).div_ceil(2);
        for row in 0..i16::from(h) {
            let py = y + row;
            if py < self.clip.y || py >= self.clip.bottom() {
                continue;
            }
            let line = &data[row as usize * stride..][..stride];
            for col in 0..i16::from(w) {
                let byte = line[col as usize / 2];
                let level = if col % 2 == 0 { byte >> 4 } else { byte & 15 };
                self.blend_pixel(x + col, py, color, level * 17);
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
    /// contrast and antialiased corners of `radius` px. Padding is `ground`.
    /// Downscaling averages each output pixel's source footprint.
    pub fn cover(&mut self, rect: Rect, cover: &Cover, radius: i16, ground: u16) {
        let (sw, sh) = (i32::from(cover.width), i32::from(cover.height));
        if sw == 0 || sh == 0 || cover.pixels.len() < (sw * sh) as usize {
            self.fill(rect, ground);
            return;
        }
        let image = fit(rect, cover.width, cover.height);
        let (dw, dh) = (i32::from(image.w), i32::from(image.h));
        self.fill(rect, ground);
        let radius = radius.min(image.w / 2).min(image.h / 2);
        let rr = i32::from(radius) * 16;
        let r = image.intersect(&self.clip);
        for y in r.y..r.bottom() {
            let dy = i32::from(y - image.y);
            let (y0, y1) = (dy * sh / dh, ((dy + 1) * sh / dh).max(dy * sh / dh + 1));
            for x in r.x..r.right() {
                let dx = i32::from(x - image.x);
                let (x0, x1) = (dx * sw / dw, ((dx + 1) * sw / dw).max(dx * sw / dw + 1));
                let mut sum = [0u32; 3];
                for sy in y0..y1 {
                    for &p in &cover.pixels[(sy * sw + x0) as usize..(sy * sw + x1) as usize] {
                        sum[0] += u32::from(p >> 11);
                        sum[1] += u32::from((p >> 5) & 63);
                        sum[2] += u32::from(p & 31);
                    }
                }
                let n = ((y1 - y0) * (x1 - x0)) as u32;
                let avg = sum.map(|s| ((s + n / 2) / n) as u16);
                let color = contrast(avg[0] << 11 | avg[1] << 5 | avg[2]);
                let cx = if x < image.x + radius {
                    Some(image.x + radius)
                } else if x >= image.right() - radius {
                    Some(image.right() - radius)
                } else {
                    None
                };
                let cy = if y < image.y + radius {
                    Some(image.y + radius)
                } else if y >= image.bottom() - radius {
                    Some(image.bottom() - radius)
                } else {
                    None
                };
                let a = match (cx, cy) {
                    (Some(cx), Some(cy)) => {
                        disc_alpha(x, y, i32::from(cx) * 16, i32::from(cy) * 16, rr)
                    }
                    _ => 255,
                };
                self.blend_pixel(x, y, color, a);
            }
        }
    }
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

    pub fn add(&mut self, r: Rect) {
        let r = r.intersect(&Rect::SCREEN);
        if r.is_empty() {
            return;
        }
        if let Some(hit) = self.rects[..self.len]
            .iter_mut()
            .find(|d| !d.intersect(&r).is_empty())
        {
            *hit = hit.union(&r);
            return;
        }
        if self.len < self.rects.len() {
            self.rects[self.len] = r;
            self.len += 1;
            return;
        }
        let best = (0..self.len)
            .min_by_key(|&i| self.rects[i].union(&r).area() - self.rects[i].area())
            .unwrap_or(0);
        self.rects[best] = self.rects[best].union(&r);
    }

    pub fn rects(&self) -> &[Rect] {
        &self.rects[..self.len]
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}
