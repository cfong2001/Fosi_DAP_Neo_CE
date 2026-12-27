//! The flight at the start: through stars and a nebula to the player's name,
//! which bubbles up out of them, on through it to the planets of a sun, and down through
//! the air of the one that has the listener's cities.
//!
//! [`Shot::set`] works out a moment, [`Shot::draw`] draws twelve columns of
//! it, with what is in [`Room`]. Every moment looks the same each time. Whole numbers only.

#![no_std]

#[cfg(test)]
extern crate std;

mod bubble;
mod flow;
mod name;
mod orb;
mod soft;
mod stars;

use bubble::{Bubble, Shape};
use flow::{Flow, Work};
use orb::Orb;
use soft::Glow;
use stars::Star;

pub const WIDTH: usize = 240;
pub const HEIGHT: usize = 320;
/// The columns of a tile, as the city's are.
pub const COLS: usize = 12;
pub type Tile = [[u16; COLS]; HEIGHT];

/// The flight's parts, in ms: it stops before the name, goes on, comes to the
/// sun, is close to the planet, where it can wait, and is in its air. Before
/// all that a point of light comes out of the dark screen of the boot, and
/// at `BANG` it bursts.
const BANG: i32 = 240;
pub const STOP: i32 = 2_200;
pub const GO: i32 = 5_000;
pub const SUN: i32 = 6_200;
pub const NEAR: i32 = 8_800;
pub const END: i32 = 10_700;
/// Until then it needs the [`Room`].
pub const ROOM: i32 = SUN;

/// What the flight ends in, and the city comes out of.
pub const AIR: u16 = soft::AIR;

/// Pixels to a unit of the view's depth.
const FOCAL: i32 = 190;
const MID: [i32; 2] = [WIDTH as i32 / 2, HEIGHT as i32 / 2];

/// The most stars there are at once.
const STARS: usize = 290;

/// The name's shape, and what moves the gas. Any bytes are one.
pub struct Room {
    flow: Flow,
    work: Work,
    shape: Shape,
    /// The gas as it was, and the frames drawn from it.
    gas: soft::Gas,
    frames: u32,
}

impl Room {
    pub const NONE: Room = Room {
        flow: [[[0; 2]; 32]; 32],
        work: [[0; 2]; 32 * 32],
        shape: [[[0; 3]; bubble::WIDE]; bubble::TALL],
        gas: [[0; WIDTH / 4 + 1]; HEIGHT / 4 + 1],
        frames: 0,
    };

    /// Once, before the first moment.
    pub fn make(&mut self) {
        bubble::shape(&mut self.shape);
        self.frames = 0;
    }
}

/// The gas's and the clouds' places on the right side of a tile.
pub type Edges = [soft::Edge; 2];
pub const NO_EDGES: Edges = [[0; HEIGHT / 4 + 1]; 2];

pub struct Shot {
    /// How far the nebula has come, and how much of 256 there is of it.
    travel: i32,
    cloud: i32,
    /// How wide all there is has become since the beginning, of 4,096.
    wide: i32,
    /// The gas has come so far, squared.
    front: i32,
    layers: [soft::Layer; 2],
    /// The frame's number while the eye is slow, and 0 at other times.
    turn: u32,
    /// How much of 256 of the air's clouds are over it all, and from there to
    /// 512 how much of them is gone.
    air: i32,
    time: i32,
    stars: [Star; STARS],
    shine: usize,
    /// How bright the name's lines are, of 32.
    line: u32,
    glows: [Glow; 2],
    orbs: [Orb; 5],
    /// How many of them there are, the last one the nearest.
    globes: usize,
    bubble: Bubble,
    /// How much of 256 the gas is stirred.
    stirs: i32,
}

/// `t` of the way from `a` to `b`, 4,096 the whole.
const fn on_way(a: i32, b: i32, t: i32) -> i32 {
    a + (((b - a) as i64 * t as i64) >> 12) as i32
}

/// How far `ms` is from `a` to `b`, of 4,096.
const fn part(ms: i32, a: i32, b: i32) -> i32 {
    let v = (ms - a) * 4_096 / (b - a);
    if v < 0 {
        0
    } else if v > 4_096 {
        4_096
    } else {
        v
    }
}

/// The sine of `a`, of which a turn has 65,536: 4,096ths.
const fn sin(a: i32) -> i32 {
    let half = a & 0x7FFF;
    let q = (half * (0x8000 - half)) >> 18;
    let v = (q << 16) / (5 * 4096 - 4 * q);
    if a & 0x8000 == 0 { v } else { -v }
}

const fn cos(a: i32) -> i32 {
    sin(a + 0x4000)
}

const fn hash(mut x: u32) -> u32 {
    x = (x ^ x >> 15).wrapping_mul(0x2C1B_3C6D);
    x = (x ^ x >> 12).wrapping_mul(0x297A_2D39);
    x ^ x >> 15
}

/// The whole part of a square root.
#[inline(always)]
const fn root(n: i32) -> i32 {
    let mut left = n as u32;
    let (mut v, mut bit) = (0_u32, 1 << 30);
    while bit > left {
        bit >>= 2;
    }
    while bit != 0 {
        if left >= v + bit {
            left -= v + bit;
            v = (v >> 1) + bit;
        } else {
            v >>= 1;
        }
        bit >>= 2;
    }
    v as i32
}

/// A colour's parts with room between them.
const SPREAD: u32 = 0x07E0_F81F;

#[inline(always)]
const fn spread(c: u16) -> u32 {
    (c as u32 | (c as u32) << 16) & SPREAD
}

#[inline(always)]
const fn pack(s: u32) -> u16 {
    (s | s >> 16) as u16
}

/// So many 32nds of `a`, and the rest of `b`: both are spread.
#[inline(always)]
const fn blend(a: u32, b: u32, t: u32) -> u32 {
    ((a * t + b * (32 - t)) >> 5) & SPREAD
}

/// `a` plus the spread colour `s`, each part held at its most.
#[inline(always)]
const fn add(a: u16, s: u32) -> u16 {
    let v = spread(a) + s;
    let over = v & 0x0801_0020;
    pack((v | (over - (over >> 5))) & SPREAD)
}

/// A place in space on the screen, 16ths of a pixel, and how many of those a
/// unit is there, 256ths. None behind the eye.
#[cfg_attr(all(target_os = "none", not(clippy)), optimize(size))]
fn see([x, y, z]: [i32; 3]) -> Option<([i32; 2], i32)> {
    if z < 8 {
        return None;
    }
    let size = (FOCAL * 16 * 256) / z;
    let at = |v: i32, mid: i32| (mid * 16) + ((i64::from(v) * i64::from(size)) >> 8) as i32;
    Some(([at(x, MID[0]), at(y, MID[1])], size))
}

/// How far along the eye is, from the place where it stops: before it, on
/// from it, and out of sight.
fn travel(ms: i32) -> i32 {
    if ms < STOP {
        // It comes in fast and slows down.
        let left = 4_096 - part(ms, 0, STOP);
        return -((((left * left) >> 12) * 2_400) >> 12);
    }
    let drift = (ms - STOP) / 90;
    if ms < GO {
        return drift;
    }
    let t = ms - GO;
    drift + (t / 4) * (t / 4) / 58
}

/// The name at `ms`.
fn blown(ms: i32) -> Bubble {
    let go = travel(ms);
    let t = ms - STOP;
    if t < 0 || go >= 480 {
        return Bubble::NONE;
    }
    // It comes up as a spring does, and swells and sinks a little.
    let up = part(t, 0, 520);
    let up = 4_096 - (((4_096 - up) * (4_096 - up)) >> 12);
    let left = 4_096 - part(t, 300, 1_900);
    let ring = ((((left * left) >> 12) * sin((t - 300) * 150)) >> 12) / 7;
    let much = up + if t > 300 { ring } else { 0 } + sin(t * 24) / 50;
    // It is gone before one is through it.
    let gone = part(go, 160, 480) >> 7;
    Bubble {
        strong: ((up >> 6) - gone * 2).clamp(0, 32) as u32,
        thin: 256 * 4_096 / much.max(700),
        step: 128 * (700 - go) / 700,
        time: ms,
        shakes: 5 + (left >> 8),
    }
}

/// How much of the way the eye has stopped, of 4,096.
const fn held(ms: i32) -> i32 {
    let on = part(ms, STOP - 700, STOP + 300);
    let off = 4_096 - part(ms, GO, GO + 900);
    if on < off { on } else { off }
}

/// Puts so many 32nds of the air over a tile.
#[inline(never)]
pub fn mist(tile: &mut Tile, much: u32) {
    let air = spread(AIR);
    for p in tile.as_flattened_mut() {
        *p = pack(blend(air, spread(*p), much));
    }
}

impl Shot {
    /// Nothing yet. All of it is zeros.
    pub const NONE: Shot = Shot {
        travel: 0,
        cloud: 0,
        wide: 0,
        front: 0,
        layers: [soft::Layer::NONE; 2],
        turn: 0,
        air: 0,
        time: 0,
        stars: [Star::NONE; STARS],
        shine: 0,
        line: 0,
        glows: [Glow::NONE; 2],
        orbs: [Orb::NONE; 5],
        globes: 0,
        bubble: Bubble::NONE,
        stirs: 0,
    };

    /// The moment `ms` of the flight. `turn` goes on while it waits before
    /// the planet.
    #[cfg_attr(all(target_os = "none", not(clippy)), optimize(size))]
    #[inline(never)]
    pub fn set(&mut self, ms: i32, turn: i32, room: &mut Room) {
        self.travel = travel(ms);
        // Fast, the places of two frames do not go together.
        self.turn = 0;
        if (STOP - 900..GO + 150).contains(&ms) {
            room.frames += 1;
            self.turn = room.frames;
        }
        // All there is comes out of one point.
        let left = 4_096 - part(ms, BANG, BANG + 960);
        let wide = 4_096 - ((((left * left) >> 12) * left) >> 12);
        self.wide = wide;
        self.layers = soft::Layer::two(self.travel, wide);
        // Behind the name it is darker.
        self.cloud = 256 - ((held(ms) * 116) >> 12) - (part(ms, GO + 700, SUN + 500) >> 5);
        self.air = (part(ms, NEAR + 1_050, END - 500) >> 4) + (part(ms, END - 500, END) >> 4);
        self.time = ms.wrapping_add(turn);
        (self.shine, self.globes) = (0, 0);
        self.glows = [Glow::NONE; 2];
        self.bang(ms);
        self.bubble = blown(ms);
        self.stirs = 256 - (part(ms, SUN - 500, SUN) >> 4);
        if self.stirs > 0 {
            flow::stir(ms, &mut room.work, &mut room.flow);
        }
        self.sky(ms);
        if ms < SUN {
            self.write(ms);
        }
        if ms > GO + 500 {
            self.suns(ms, turn);
        }
    }

    /// The beginning: a warm point, and gas in all its colours that bursts out
    /// of it behind a round front. Nothing is white, which would dazzle.
    #[cfg_attr(all(target_os = "none", not(clippy)), optimize(size))]
    fn bang(&mut self, ms: i32) {
        let far = (ms - BANG).max(0) * 5 / 8;
        self.front = far * far;
        let left = 4_096 - part(ms, BANG, BANG + 1_000);
        self.cloud += (left * left) / 43_000;
        self.glows[0] = Glow::sun(
            [MID[0] * 16, MID[1] * 16],
            16 + ms.min(BANG + 160) / 4,
            left >> 4,
        );
    }

    /// The sun and what goes round it, as the eye comes to the planet.
    #[cfg_attr(all(target_os = "none", not(clippy)), optimize(size))]
    fn suns(&mut self, ms: i32, turn: i32) {
        /// Where the sun is, and the planet the eye goes to.
        const SUN_AT: [i32; 3] = [-700, -300, 2_600];
        const HOME: [i32; 3] = [0, 96, 1_390];
        // The planet is 60 units to its surface.
        let near = part(ms, GO + 500, NEAR);
        let near = 4_096 - (((4_096 - near) * (4_096 - near)) >> 12);
        let down = part(ms, NEAR, NEAR + 1_400);
        let down = (down * (down + 4_096)) >> 13;
        let eye = [
            on_way(-140, 0, near),
            on_way(-60, on_way(HOME[1] - 8, HOME[1], down), near),
            on_way(on_way(-1_600, HOME[2] - 128, near), HOME[2] - 26, down),
        ];
        let from = |p: [i32; 3]| [p[0] - eye[0], p[1] - eye[1], p[2] - eye[2]];
        // They come out of the dark.
        let dawn = part(ms, GO + 680, SUN) >> 4;
        if dawn > 0
            && let Some((at, size)) = see(from(SUN_AT))
        {
            self.glows[0] = Glow::sun(at, (size * 120) >> 8, dawn);
        }
        // Each: how far from the sun, where in its turn, its size, its kind.
        const ROUND: [[i32; 4]; 4] = [
            [560, 7_000, 34, 1],
            [900, 26_500, 52, 2],
            [2_050, 53_500, 96, 3],
            [1_500, 60_000, 70, 4],
        ];
        for [far, start, size, kind] in ROUND {
            let a = start + (ms + turn) * 700 / far;
            let at = |a: i32| {
                let (c, s) = ((far * cos(a)) >> 12, (far * sin(a)) >> 12);
                [
                    SUN_AT[0] + c,
                    SUN_AT[1] - s * 3 / 10,
                    SUN_AT[2] + s * 19 / 20,
                ]
            };
            self.orb(from(at(a)), size, kind, dawn);
            for i in 0..48 {
                let Some((p, _)) = see(from(at(a + i * 1_365 + 680))) else {
                    continue;
                };
                self.star(p, dawn / 2, 0, [70, 110, 170]);
            }
        }
        self.orb(from(HOME), 60, 0, dawn);
        // Its own air shines round it.
        if let Some(home) = self.orbs[..self.globes].last() {
            self.glows[1] = Glow::air(home.at, home.r, dawn);
        }
    }

    #[cfg_attr(all(target_os = "none", not(clippy)), optimize(size))]
    fn orb(&mut self, at: [i32; 3], size: i32, kind: i32, dawn: i32) {
        if let (Some((p, unit)), Some(to)) = (see(at), self.orbs.get_mut(self.globes)) {
            let r = (unit * size) >> 8;
            let seen = |v: i32, most: usize| (-r..most as i32 * 16 + r).contains(&v);
            if r >= 12 && seen(p[0], WIDTH) && seen(p[1], HEIGHT) {
                *to = Orb::new(p, r, kind as usize, self.time, dawn);
                self.globes += 1;
            }
        }
    }

    /// Draws the tile whose first column is `left`, after the one before it,
    /// which leaves the places on its right side in `edges`. The `room` is
    /// there until [`ROOM`], and is not looked at later.
    #[inline(never)]
    pub fn draw(&self, room: &mut Room, edges: &mut Edges, left: usize, out: &mut Tile) {
        let at = left as i32 * 16;
        // What a planet hides, or the clouds, need not be drawn.
        let orbs = &self.orbs[..self.globes];
        let hidden = self.air >= 256 || orbs.last().is_some_and(|o| o.fills(at));
        if hidden {
            edges[0] = [soft::UNKNOWN; HEIGHT / 4 + 1];
        } else {
            self.soft(room, left, &mut edges[0], out);
            if self.bubble.strong > 0 {
                self.bubble.draw(&room.shape, &room.flow, left, out);
            }
            for s in &self.stars[..self.shine] {
                s.draw(at, out);
            }
            if self.line > 0 {
                for s in &name::STROKES {
                    let [a, b, c, d] = s.ends();
                    let [x, y] = MID.map(|v| v * 16);
                    let l = [a + x, b + y, c + x, d + y];
                    stars::line(l, self.line, at, out);
                }
            }
        }
        if self.air < 256 {
            for o in orbs.iter().skip(if hidden { orbs.len() - 1 } else { 0 }) {
                o.draw(at, out);
            }
        }
        if self.air > 0 {
            self.clouds(left, &mut edges[1], out);
        }
    }

    /// The whole picture, for a machine with room.
    pub fn picture(&self, room: &mut Room, out: &mut [u16]) {
        let (mut tile, mut edges) = ([[0; COLS]; HEIGHT], NO_EDGES);
        for left in (0..WIDTH).step_by(COLS) {
            self.draw(room, &mut edges, left, &mut tile);
            for (row, from) in out.chunks_exact_mut(WIDTH).zip(&tile) {
                row[left..left + COLS].copy_from_slice(from);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec;

    #[test]
    fn every_moment_can_be_drawn() {
        let (mut shot, mut room) = (Shot::NONE, Room::NONE);
        room.make();
        let mut px = vec![0; WIDTH * HEIGHT];
        let dir = std::env::var("INTRO_SHOTS").ok();
        // The gas comes from two frames: as far apart as on the player.
        let step = if dir.is_some() { 20 } else { 97 };
        for ms in (0..=END).step_by(step) {
            shot.set(ms, 0, &mut room);
            assert!(shot.shine < STARS);
            shot.picture(&mut room, &mut px);
            if let Some(dir) = dir.as_ref().filter(|_| ms % 100 == 0) {
                let mut out = b"P6 240 320 255\n".to_vec();
                for p in &px {
                    let p = u32::from(*p);
                    out.extend([p >> 8 & 0xF8, p >> 3 & 0xFC, p << 3 & 0xF8].map(|v| v as u8));
                }
                std::fs::write(std::format!("{dir}/{ms:05}.ppm"), out).unwrap();
            }
            // There is always something to see, and at the end the air alone.
            let first = px[0];
            assert!(ms == END || px.iter().any(|&p| p != first), "{ms}");
            if ms == END {
                assert!(px.iter().all(|&p| p == AIR), "{:04X}", px[0]);
            }
        }
    }

    #[test]
    fn it_never_jumps() {
        for ms in 0..SUN {
            let d = travel(ms + 16) - travel(ms);
            assert!((0..60).contains(&d), "{ms}: {d}");
        }
    }
}
