//! Stars, and lines as thin as light.

use super::name::{POINTS, each};
use super::{COLS, GO, HEIGHT, SPREAD, STARS, STOP, SUN, Shot, Tile, WIDTH};
use super::{add, hash, part, see, sin, spread, travel};

#[derive(Clone, Copy)]
pub(crate) struct Star {
    /// 16ths of a pixel.
    x: i16,
    y: i16,
    color: u16,
    /// How far its rays reach, in pixels.
    rays: u8,
}

/// Adds `s` to a pixel, if it is in the tile.
#[inline(always)]
fn put(out: &mut Tile, x: i32, y: i32, s: u32) {
    if let Some(p) = out.get_mut(y as usize).and_then(|r| r.get_mut(x as usize)) {
        *p = add(*p, s);
    }
}

impl Star {
    pub(crate) const NONE: Star = Star {
        x: 0,
        y: 0,
        color: 0,
        rays: 0,
    };

    /// Its light goes to the four pixels round it, by how near each is: it
    /// moves without a jump.
    pub(crate) fn draw(&self, left: i32, out: &mut Tile) {
        let x = i32::from(self.x) - left - 8;
        let rays = i32::from(self.rays);
        if x < -16 * (rays + 1) || x >= 16 * (COLS as i32 + rays) {
            return;
        }
        let y = i32::from(self.y) - 8;
        let s = spread(self.color);
        let (fx, fy) = ((x & 15) as u32, (y & 15) as u32);
        let (x, y) = (x >> 4, y >> 4);
        let some = |t: u32| (s * t) >> 5 & SPREAD;
        put(out, x, y, some(((16 - fx) * (16 - fy)) >> 3));
        put(out, x + 1, y, some((fx * (16 - fy)) >> 3));
        put(out, x, y + 1, some(((16 - fx) * fy) >> 3));
        put(out, x + 1, y + 1, some((fx * fy) >> 3));
        let (x, y) = (x + (fx >> 3) as i32, y + (fy >> 3) as i32);
        for i in 1..=rays {
            let s = some((20 * (rays + 1 - i) / (rays + 1)) as u32);
            put(out, x - i, y, s);
            put(out, x + i, y, s);
            put(out, x, y - i, s);
            put(out, x, y + i, s);
        }
    }
}

/// A line between two places, 16ths of a pixel, as bright as `light` of 32.
#[cfg_attr(all(target_os = "none", not(clippy)), optimize(size))]
pub(crate) fn line([ax, ay, bx, by]: [i32; 4], light: u32, left: i32, out: &mut Tile) {
    let (ax, bx) = (ax - left, bx - left);
    if ax.max(bx) < -16 || ax.min(bx) > 16 * COLS as i32 + 16 {
        return;
    }
    let s = spread(0x5D7F);
    let (dx, dy) = (bx - ax, by - ay);
    let level = dx.abs() >= dy.abs();
    let n = dx.abs().max(dy.abs()) >> 4;
    // Each step is a pixel the long way, and its light is shared by the two
    // next to each other the short way.
    for i in 0..=n {
        let (x, y) = (ax + dx * i / n.max(1), ay + dy * i / n.max(1));
        let (part, two) = if level { (y, (0, 1)) } else { (x, (1, 0)) };
        let part = (part & 15) as u32;
        let some = |t: u32| (s * ((t * light) >> 4)) >> 5 & SPREAD;
        put(out, x >> 4, y >> 4, some(16 - part));
        put(out, (x >> 4) + two.0, (y >> 4) + two.1, some(part));
    }
}

/// How far off the stars come up.
const DEEP: i32 = 2_048;
/// How many there are round the eye.
const ROUND: u32 = 120;

impl Shot {
    /// `at` in 16ths of a pixel, `light` of 256 of `color`.
    #[cfg_attr(all(target_os = "none", not(clippy)), optimize(size))]
    pub(crate) fn star(&mut self, at: [i32; 2], light: i32, rays: i32, color: [i32; 3]) {
        let [x, y] = at;
        let on = (-60..WIDTH as i32 * 16 + 60).contains(&x)
            && (-60..HEIGHT as i32 * 16 + 60).contains(&y);
        if light <= 6 || !on || self.shine >= STARS - 1 {
            return;
        }
        let [r, g, b] = color.map(|c| ((c * light.min(256)) >> 8) as u16);
        self.stars[self.shine] = Star {
            x: x as i16,
            y: y as i16,
            color: (r >> 3) << 11 | (g >> 2) << 5 | b >> 3,
            rays: rays as u8,
        };
        self.shine += 1;
    }

    /// The stars one flies by.
    #[cfg_attr(all(target_os = "none", not(clippy)), optimize(size))]
    pub(crate) fn sky(&mut self, ms: i32) {
        // How far one comes in a frame: fast, they have a tail.
        let fast = self.travel - travel(ms - 16);
        for i in 0..ROUND {
            let h = hash(i + 77);
            let x = (h & 0xFFF) as i32 * 5 / 8 - 1_280;
            let y = (h >> 12 & 0xFFF) as i32 * 7 / 8 - 1_792;
            let from = (hash(h) & 0x7FF) as i32;
            let z = (from - self.travel).rem_euclid(DEEP);
            // Half of them do not come nearer: they are behind it all.
            let [x, y] = [x, y].map(|v| (v * self.wide) >> 12);
            let (x, y, z) = if i % 2 == 0 {
                (x, y, z)
            } else {
                (x, y, DEEP - 200)
            };
            let Some((at, _)) = see([x, y, z]) else {
                continue;
            };
            let own = 120 + (h >> 24) as i32 * 2 / 3;
            let still = 256 + (sin(ms * (20 + (h >> 28) as i32) + h as u16 as i32) >> 6);
            let near = if i % 2 == 0 {
                ((DEEP - z) / 3).min(256)
            } else {
                200
            };
            let light = (((near * own) >> 8) * still) >> 8;
            let color = [[255, 214, 180], [190, 214, 255], [255, 255, 255]][(h >> 20) as usize % 3];
            self.star(
                at,
                light,
                i32::from(z < 420 || h >> 29 == 0) + i32::from(z < 180) + i32::from(z < 90),
                color,
            );
            if fast > 9
                && i % 2 == 0
                && let Some((at, _)) = see([x, y, z + fast * 2])
            {
                self.star(at, light / 3, 0, color);
            }
        }
    }

    /// The name. Each star of it is as far off as it likes: from the one
    /// place where the eye stops, they stand in line.
    #[cfg_attr(all(target_os = "none", not(clippy)), optimize(size))]
    pub(crate) fn write(&mut self, ms: i32) {
        let near = part(ms, 300, STOP - 500) >> 4;
        let gone = 256 - (part(ms, GO + 500, SUN) >> 4);
        let light = (near * gone) >> 8;
        // The eye comes from the side.
        let side = 4_096 - part(ms, 0, STOP);
        let side = [
            (((side * side) >> 12) * 300) >> 12,
            (((side * side) >> 12) * -120) >> 12,
        ];
        for i in 0..POINTS {
            let Some((x, y, corner)) = each(i) else {
                break;
            };
            let h = hash(i as u32 + 9);
            let deep = 520 + (h & 511) as i32;
            let place = |v: i32| v * deep / (super::FOCAL * 16);
            let at = [place(x) + side[0], place(y) + side[1], deep - self.travel];
            let Some((at, _)) = see(at) else {
                continue;
            };
            let wave = sin(ms * (26 + (h >> 27) as i32) + (h >> 8) as u16 as i32);
            let bright = if corner {
                256
            } else {
                216 - 5 * self.bubble.strong as i32
            } + (wave >> 6);
            // In the bubbles only a few are left, at the corners.
            let inside = self.bubble.strong > 24;
            let rays = i32::from(!inside) + i32::from(corner) + i32::from(wave > 2_600) * 2;
            self.star(
                at,
                (bright * light) >> 8,
                (rays * light) >> 8,
                [226, 238, 255],
            );
        }
        // Lines join them while one stands still.
        let on = part(ms, STOP - 500, STOP).min(4_096 - part(ms, STOP + 200, STOP + 600));
        self.line = ((on * 14) >> 12) as u32;
    }
}
