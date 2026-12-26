//! The parts of the map near the eye, read from the card as it moves: three
//! windows at doubling scales, the coarsest and widest first, so there is
//! always something to draw. What a finer window still lacks is filled from
//! the coarser one, blockier, until its sector is read.

use crate::plan::{LEVELS, Plan, TILE};
use crate::plate::{City, Eye, GRIDS, Grid, LOT, Lot, Spot};
use crate::{Disk, cos, sin};

/// Tiles along each window, and its lots.
pub(crate) const TILES: [i32; GRIDS] = [6, 6, 4];
pub const AREA: [usize; GRIDS] = [
    (TILES[0] * TILES[0]) as usize * 256,
    (TILES[1] * TILES[1]) as usize * 256,
    (TILES[2] * TILES[2]) as usize * 256,
];
/// What the windows take.
pub const LOTS: usize = AREA[0] + AREA[1] + AREA[2];
/// Up to this high, in units, a scale is fine enough; a little lower the
/// next finer one comes back.
const HIGH: i32 = 62;
const LOW: i32 = 27;
/// The coarsest window must have a scale on the card.
const SCALES: u32 = (LEVELS - GRIDS) as u32;

/// Where the windows are. The lots themselves are the caller's, [`LOTS`] of
/// them.
#[derive(Clone, Copy, Debug, Default)]
pub struct Maps {
    pub scale: u32,
    /// Each window's corner, in its own tiles.
    from: [(i32, i32); GRIDS],
    /// Which tiles are as the card has them, by rows.
    have: [u64; GRIDS],
    /// The unit it all lies round.
    eye: (i32, i32),
    set: bool,
    /// A tile of the capital was read: the card has only its lawn.
    pub(crate) fresh: bool,
}

fn split(lots: &mut [Lot]) -> [&mut [Lot]; GRIDS] {
    let (a, rest) = lots.split_at_mut(AREA[0]);
    let (b, c) = rest.split_at_mut(AREA[1]);
    [a, b, c]
}

#[inline(always)]
const fn bit(g: usize, x: i32, z: i32) -> u64 {
    1 << (z * TILES[g] + x)
}

impl Maps {
    /// Moves the windows to where the eye looks. The first time, and after a
    /// change of scale, some of what they show is still to be read.
    #[inline(never)]
    pub fn aim(&mut self, plan: &Plan, eye: &Eye, lots: &mut [Lot]) {
        let mut lots = split(lots);
        if !self.set {
            while (eye.y / LOT) >> self.scale > HIGH && self.scale < SCALES {
                self.scale += 1;
            }
        }
        while self.set {
            let high = (eye.y / LOT) >> self.scale;
            if high > HIGH && self.scale < SCALES {
                self.coarser(plan, &mut lots);
            } else if high < LOW && self.scale > 0 {
                self.finer(plan, &mut lots);
            } else {
                break;
            }
        }
        // It sees ahead: more so from higher up.
        let units = |v: i32| (v / LOT) >> self.scale;
        let ahead = 26 + (units(eye.y) >> 1);
        let x = units(eye.x) + ((ahead * sin(eye.yaw)) >> 14);
        let z = units(eye.z) + ((ahead * cos(eye.yaw)) >> 14);
        self.eye = (x, z);
        for g in (0..GRIDS).rev() {
            let side = TILE << g;
            // The corner that has the place in the middle; it stays while
            // the place is near it, or it would go to and fro.
            let corner = |v: i32, was: i32| {
                let want = v - side * TILES[g] / 2;
                let off = want - was * side;
                if self.set && off.abs() <= side * 3 / 4 {
                    was
                } else {
                    (want + side / 2).div_euclid(side)
                }
            };
            let to = (corner(x, self.from[g].0), corner(z, self.from[g].1));
            if !self.set {
                self.from[g] = to;
                self.clear(plan, g, &mut lots);
            } else if to != self.from[g] {
                self.slide(plan, g, to, &mut lots);
            }
        }
        self.set = true;
    }

    /// Everything is to be read again; what is there stays till then.
    pub fn stale(&mut self) {
        self.have = [0; GRIDS];
    }

    /// The place at `spot` has changed on the card.
    pub fn stale_at(&mut self, spot: Spot) {
        for (g, side) in TILES.into_iter().enumerate() {
            let half = self.scale + g as u32 + TILE.trailing_zeros();
            let x = (i32::from(spot.0) >> half) - self.from[g].0;
            let z = (i32::from(spot.1) >> half) - self.from[g].1;
            if (0..side).contains(&x) && (0..side).contains(&z) {
                self.have[g] &= !bit(g, x, z);
            }
        }
    }

    /// Window `g`'s corner, in its own lots.
    pub(crate) fn corner(&self, g: usize) -> (i32, i32) {
        (self.from[g].0 * TILE, self.from[g].1 * TILE)
    }

    /// Whether everything is as the card has it.
    pub fn whole(&self) -> bool {
        (0..GRIDS).all(|g| self.have[g] == all(g))
    }

    fn coarser(&mut self, plan: &Plan, lots: &mut [&mut [Lot]; GRIDS]) {
        let [a, b, c] = lots;
        a.copy_from_slice(b);
        (self.from[0], self.have[0]) = (self.from[1], self.have[1]);
        // 4 by 4 tiles into the middle of 6 by 6.
        b.fill(Lot::WATER);
        for (row, from) in c.chunks_exact(4 * 16).enumerate() {
            b[(16 + row) * 96 + 16..][..64].copy_from_slice(from);
        }
        self.from[1] = (self.from[2].0 - 1, self.from[2].1 - 1);
        self.have[1] = 0;
        for z in 0..4 {
            self.have[1] |= (self.have[2] >> (4 * z) & 15) << (6 * (z + 1) + 1);
        }
        self.from[2] = (self.from[1].0 >> 1, self.from[1].1 >> 1);
        self.scale += 1;
        self.clear(plan, 2, lots);
        for i in 0..36 {
            let (x, z) = (i % 6, i / 6);
            if !(1..5).contains(&x) || !(1..5).contains(&z) {
                self.lack(plan, 1, (x, z), lots);
            }
        }
    }

    fn finer(&mut self, plan: &Plan, lots: &mut [&mut [Lot]; GRIDS]) {
        {
            let [a, b, c] = lots;
            for (row, to) in c.chunks_exact_mut(4 * 16).enumerate() {
                to.copy_from_slice(&b[(16 + row) * 96 + 16..][..64]);
            }
            self.from[2] = (self.from[1].0 + 1, self.from[1].1 + 1);
            self.have[2] = 0;
            for z in 0..4 {
                self.have[2] |= (self.have[1] >> (6 * (z + 1) + 1) & 15) << (4 * z);
            }
            b.copy_from_slice(a);
            (self.from[1], self.have[1]) = (self.from[0], self.have[0]);
        }
        self.scale -= 1;
        self.from[0] = (self.from[1].0 * 2 + 3, self.from[1].1 * 2 + 3);
        self.clear(plan, 0, lots);
    }

    /// Nothing of window `g` is read yet.
    fn clear(&mut self, plan: &Plan, g: usize, lots: &mut [&mut [Lot]; GRIDS]) {
        self.have[g] = 0;
        for z in 0..TILES[g] {
            for x in 0..TILES[g] {
                self.lack(plan, g, (x, z), lots);
            }
        }
    }

    /// Moves window `g`, with what it has.
    fn slide(&mut self, plan: &Plan, g: usize, to: (i32, i32), lots: &mut [&mut [Lot]; GRIDS]) {
        let n = TILES[g];
        let (dx, dz) = (to.0 - self.from[g].0, to.1 - self.from[g].1);
        let was = self.have[g];
        self.from[g] = to;
        self.have[g] = 0;
        let stays = |v: i32| (0..n).contains(&v);
        if dx.abs() < n && dz.abs() < n {
            let wide = (n * TILE) as usize;
            let all = wide * wide;
            // One row after another, all with the same shift.
            let by = dz * TILE * n * TILE + dx * TILE;
            if by >= 0 {
                lots[g].copy_within(by as usize.., 0);
            } else {
                lots[g].copy_within(
                    ..all - by.unsigned_abs() as usize,
                    by.unsigned_abs() as usize,
                );
            }
        }
        for z in 0..n {
            for x in 0..n {
                let (ox, oz) = (x + dx, z + dz);
                if !(stays(ox) && stays(oz)) {
                    self.lack(plan, g, (x, z), lots);
                } else if was & bit(g, ox, oz) != 0 {
                    self.have[g] |= bit(g, x, z);
                }
            }
        }
    }

    /// Fills a tile that is not read yet from the next window, if that has
    /// it; off the world it is water, and there is nothing to read.
    fn lack(&mut self, plan: &Plan, g: usize, (x, z): (i32, i32), lots: &mut [&mut [Lot]; GRIDS]) {
        let (wx, wz) = (self.from[g].0 + x, self.from[g].1 + z);
        let there = plan.tile(self.scale as usize + g, wx, wz).is_some();
        if !there {
            self.have[g] |= bit(g, x, z);
        }
        let wide = (TILES[g] * TILE) as usize;
        let at = (z * TILE) as usize * wide + (x * TILE) as usize;
        if !there || g + 1 == GRIDS {
            for row in 0..16 {
                lots[g][at + row * wide..][..16].fill(Lot::WATER);
            }
            return;
        }
        let (fine, coarse) = lots.split_at_mut(g + 1);
        let (fine, coarse) = (&mut fine[g], &coarse[0]);
        let more = TILES[g + 1] * TILE;
        let cx = wx * TILE / 2 - self.from[g + 1].0 * TILE;
        let cz = wz * TILE / 2 - self.from[g + 1].1 * TILE;
        let has = cx >= 0 && cz >= 0 && cx + 8 <= more && cz + 8 <= more;
        for row in 0..16 {
            let to = &mut fine[at + row as usize * wide..][..16];
            if has {
                let from = &coarse[((cz + row / 2) * more + cx) as usize..][..8];
                for (two, lot) in to.chunks_exact_mut(2).zip(from) {
                    two.fill(*lot);
                }
            } else {
                to.fill(Lot::WATER);
            }
        }
    }

    /// Reads up to as many of the tiles still missing as `buffer` has
    /// sectors: the coarsest first, and of those the nearest. Whether the
    /// card gave them.
    #[inline(never)]
    pub fn read(
        &mut self,
        disk: &mut dyn Disk,
        plan: &Plan,
        lots: &mut [Lot],
        buffer: &mut [u8],
    ) -> bool {
        let mut lots = split(lots);
        let mut room = (buffer.len() / 512) as i32;
        while room > 0 {
            let Some((g, x, z)) = self.missing() else {
                return true;
            };
            // Four next to each other follow each other on the card: those of
            // them still missing, and what is between.
            let level = self.scale as usize + g;
            let (wx, wz) = (self.from[g].0 + x, self.from[g].1 + z);
            let four = [0, 1, 2, 3].map(|k| ((wx & !1) + (k & 1), (wz & !1) + (k >> 1)));
            let mine = (wx & 1) + 2 * (wz & 1);
            let lacks = |k: i32| {
                let (x, z) = four[k as usize];
                let (x, z) = (x - self.from[g].0, z - self.from[g].1);
                let there = (0..TILES[g]).contains(&x) && (0..TILES[g]).contains(&z);
                (there && self.have[g] & bit(g, x, z) == 0).then_some((x, z))
            };
            let (mut from, mut to) = (mine, mine + 1);
            for k in 0..4 {
                if lacks(k).is_some() && to.max(k + 1) - from.min(k) <= room {
                    (from, to) = (from.min(k), to.max(k + 1));
                }
            }
            let n = (to - from) as usize;
            let (fx, fz) = four[from as usize];
            let Some(sector) = plan.tile(level, fx, fz) else {
                return false;
            };
            if !disk.read(sector, &mut buffer[..512 * n]) {
                return false;
            }
            let wide = (TILES[g] * TILE) as usize;
            let read = [0, 1, 2, 3].map(|k| lacks(k).filter(|_| (from..to).contains(&k)));
            for (k, tile) in read.into_iter().enumerate() {
                let Some((x, z)) = tile else {
                    continue;
                };
                let b = &buffer[512 * (k - from as usize)..][..512];
                let at = (z * TILE) as usize * wide + (x * TILE) as usize;
                for (row, b) in b.chunks_exact(32).enumerate() {
                    let to = &mut lots[g][at + row * wide..][..16];
                    for (lot, b) in to.iter_mut().zip(b.chunks_exact(2)) {
                        *lot = Lot::from_bits(u16::from_le_bytes([b[0], b[1]]));
                    }
                }
                self.have[g] |= bit(g, x, z);
                self.fresh |= plan.is_capital(level, four[k]);
                if g > 0 {
                    self.pass(plan, g, (x, z), &mut lots);
                }
            }
            room -= n as i32;
        }
        true
    }

    /// The tile to read next.
    fn missing(&self) -> Option<(usize, i32, i32)> {
        let g = (0..GRIDS).rev().find(|&g| self.have[g] != all(g))?;
        let side = TILE << g;
        let n = TILES[g];
        let far = |x: i32, z: i32| {
            let dx = (self.from[g].0 + x) * side + side / 2 - self.eye.0;
            let dz = (self.from[g].1 + z) * side + side / 2 - self.eye.1;
            dx.abs().max(dz.abs())
        };
        (0..n * n)
            .map(|i| (i % n, i / n))
            .filter(|&(x, z)| self.have[g] & bit(g, x, z) == 0)
            .min_by_key(|&(x, z)| far(x, z))
            .map(|(x, z)| (g, x, z))
    }

    /// A tile of window `g` was read: the finer ones without theirs show it.
    fn pass(&mut self, plan: &Plan, g: usize, (x, z): (i32, i32), lots: &mut [&mut [Lot]; GRIDS]) {
        let f = g - 1;
        for k in 0..4 {
            let fx = (self.from[g].0 + x) * 2 + (k & 1) - self.from[f].0;
            let fz = (self.from[g].1 + z) * 2 + (k >> 1) - self.from[f].1;
            let on = (0..TILES[f]).contains(&fx) && (0..TILES[f]).contains(&fz);
            if on && self.have[f] & bit(f, fx, fz) == 0 {
                self.lack(plan, f, (fx, fz), lots);
                if f > 0 {
                    self.pass(plan, f, (fx, fz), lots);
                }
            }
        }
    }

    /// The city as the windows have it.
    #[inline(always)]
    pub fn city<'a>(&self, plan: &Plan, lots: &'a [Lot], rise: i32) -> City<'a> {
        let (a, rest) = lots.split_at(AREA[0]);
        let (b, c) = rest.split_at(AREA[1]);
        let grid = |g: usize, lots: &'a [Lot]| Grid {
            lots: &lots[..AREA[g]],
            from: (
                (self.from[g].0 * TILE) as i16,
                (self.from[g].1 * TILE) as i16,
            ),
            span: TILES[g] * TILE,
        };
        let top = GRIDS - 1;
        let half = self.scale as usize + top;
        let low = |v: i32| ((v * TILE) << top).max(0);
        let high = |v: i32, most: i32| {
            let most = ((most + (1 << half) - 1) >> half) << top;
            (((v + TILES[top]) * TILE) << top).min(most)
        };
        City {
            scale: self.scale,
            grids: [grid(0, a), grid(1, b), grid(2, c)],
            low: (low(self.from[top].0), low(self.from[top].1)),
            high: (
                high(self.from[top].0, plan.side()),
                high(self.from[top].1, plan.side()),
            ),
            rise,
            most: Lot::MOST,
        }
    }
}

const fn all(g: usize) -> u64 {
    (1 << (TILES[g] * TILES[g])) - 1
}
