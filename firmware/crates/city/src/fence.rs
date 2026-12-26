//! The dots on the ground round the neighborhood one is at.
//!
//! Its songs' lots count for it and other buildings against it on a coarse
//! grid, which is blurred: streets and lawns between them are in it. The
//! line where the blur is as strong as [`EDGE`] goes round it (marching
//! squares), and the dots stand on it, as far from each other everywhere.

use crate::Disk;
use crate::build::place;
use crate::plate::{DOTS, Lot, Spot};
use crate::streets::PLACES;
use crate::town::Town;

/// Where each dot is, in [`PARTS`] of a lot from the middle.
pub type Fence = [[i16; 2]; DOTS];
pub const PARTS: i32 = 32;

/// The sectors of songs that are read at most, evenly over a large one.
const SECTORS: usize = 16;
const SPOTS: usize = SECTORS * PLACES;

/// What the work needs, of any value.
pub struct Room {
    /// The songs' lots, from the middle.
    spots: [Point; SPOTS],
    /// The line's pieces, both ends of each.
    pieces: [[Point; 2]; PIECES],
}

impl Default for Room {
    fn default() -> Room {
        Room {
            spots: [[0; 2]; SPOTS],
            pieces: [[[0; 2]; 2]; PIECES],
        }
    }
}

/// Cells along a neighborhood, and those of the grid, with room round it.
const ALONG: i32 = 20;
const CELLS: usize = ALONG as usize + 5;
/// How much more of what is round a point is the neighborhood's, of 32. It is
/// odd, as the blur is even: no point of the grid is on the line. One of a few
/// songs has less, or its houses would get no dots, as those far off in a
/// large one do not.
const EDGE: i32 = 9;
const LOW_EDGE: i32 = 1;
const FEW: usize = 40;
/// The pieces of the line at most.
const PIECES: usize = 400;

type Point = [i16; 2];

/// About how far apart two points are.
fn far(a: Point, b: Point) -> i32 {
    let [x, z] = [0, 1].map(|i| i32::from(a[i].abs_diff(b[i])));
    x.max(z) + x.min(z) * 3 / 8
}

/// `t` of `of` of the way from `a` to `b`.
fn on(a: Point, b: Point, t: i32, of: i32) -> Point {
    [0, 1].map(|i| {
        let (a, b) = (i32::from(a[i]), i32::from(b[i]));
        (a + (b - a) * t / of.max(1)) as i16
    })
}

/// The dots round `spots`, in lots; how many there are. `counts` is what a
/// building at a lot counts for the neighborhood, or against it.
pub fn round(
    spots: &[Point],
    pieces: &mut [[Point; 2]; PIECES],
    counts: impl Fn(i32, i32) -> i32,
    out: &mut Fence,
) -> usize {
    let Some(&first) = spots.first() else {
        return 0;
    };
    let (mut low, mut high) = (first, first);
    for s in spots {
        for i in 0..2 {
            low[i] = low[i].min(s[i]);
            high[i] = high[i].max(s[i]);
        }
    }
    let [w, h] = [0, 1].map(|i| i32::from(high[i]) - i32::from(low[i]) + 1);
    let cell = (w.max(h) + ALONG - 1).div_euclid(ALONG).max(2);
    let mut own = [[0_i8; CELLS]; CELLS];
    // What more of a cell is: its own, or others.
    for s in spots {
        let [x, z] = [0, 1].map(|i| ((i32::from(s[i]) - i32::from(low[i])) / cell + 2) as usize);
        own[z][x] = own[z][x].saturating_add(1);
    }
    for (z, row) in own.iter_mut().enumerate() {
        for (x, v) in row.iter_mut().enumerate() {
            let [x, z] = [(x, 0), (z, 1)].map(|(n, i)| i32::from(low[i]) + (n as i32 - 2) * cell);
            let all = (0..cell * cell).map(|i| counts(x + i % cell, z + i / cell));
            *v = (2 * i32::from(*v) + all.sum::<i32>()).signum() as i8;
        }
    }
    let field = |x: usize, z: usize| -> i32 {
        let mut sum = 0;
        for (dz, row) in (0..3).zip(own.iter().skip(z.wrapping_sub(1).min(CELLS))) {
            for (dx, &v) in (0..3).zip(row.iter().skip(x.wrapping_sub(1).min(CELLS))) {
                sum += i32::from(v) * [1, 2, 1][dx] * [1, 2, 1][dz];
            }
        }
        sum
    };
    // A cell's middle.
    let mid = |x: usize, z: usize| -> Point {
        let of = |i: usize, n: usize| {
            ((i32::from(low[i]) + (n as i32 - 2) * cell) * PARTS + cell * PARTS / 2) as i16
        };
        [of(0, x), of(1, z)]
    };
    let edge = if spots.len() < FEW { LOW_EDGE } else { EDGE };
    let mut n = 0;
    for z in 0..CELLS - 1 {
        for x in 0..CELLS - 1 {
            let at = [(x, z), (x + 1, z), (x + 1, z + 1), (x, z + 1)];
            let v = at.map(|(x, z)| 2 * field(x, z) - edge);
            let mut from = None;
            for i in 0..4 {
                let j = (i + 1) % 4;
                if (v[i] >= 0) == (v[j] >= 0) {
                    continue;
                }
                // From the same end always, so that two squares have the
                // same point.
                let (i, j) = if v[i] >= 0 { (i, j) } else { (j, i) };
                let p = on(
                    mid(at[i].0, at[i].1),
                    mid(at[j].0, at[j].1),
                    v[i],
                    v[i] - v[j],
                );
                match from.take() {
                    None => from = Some(p),
                    Some(a) if n < PIECES => {
                        pieces[n] = [a, p];
                        n += 1;
                    }
                    Some(_) => {}
                }
            }
        }
    }
    let all: i32 = pieces[..n].iter().map(|p| far(p[0], p[1])).sum();
    // Each line may end in one more, and there are a few.
    let step = (all / (DOTS as i32 - 14) + 1).max(PARTS / 2);
    let mut done = 0;
    while n > 0 {
        n -= 1;
        let mut piece = pieces[n];
        let mut left = 0;
        loop {
            let [mut a, b] = piece;
            while far(a, b) > left {
                a = on(a, b, left, far(a, b));
                left = step;
                if let Some(to) = out.get_mut(done) {
                    *to = a;
                    done += 1;
                }
            }
            left -= far(a, b);
            // The piece that goes on from here.
            let Some(next) = pieces[..n].iter().position(|p| p.contains(&b)) else {
                break;
            };
            let [c, d] = pieces[next];
            piece = if c == b { [c, d] } else { [d, c] };
            n -= 1;
            pieces[next] = pieces[n];
        }
    }
    done
}

impl Town {
    /// Whether the neighborhood one is at has no dots round it yet, and all
    /// that stands there is read.
    #[inline(always)]
    pub const fn unfenced(&self) -> bool {
        self.ready && !self.fenced
    }

    /// Reads where its songs are, and works out the dots.
    pub fn fence(&mut self, disk: &mut dyn Disk, lots: &[Lot], room: &mut Room) {
        let Room { spots, pieces } = room;
        self.fenced = true;
        self.drawn = self.last;
        self.posts = 0;
        let q = self.quarter;
        let (from, to) = (
            usize::from(q.first),
            usize::from(q.first) + usize::from(q.count),
        );
        let sectors = from / PLACES..to.div_ceil(PLACES);
        let step = sectors.len().div_ceil(SECTORS).max(1);
        let mut n = 0;
        for sector in sectors.step_by(step) {
            let mut b = [0; 512];
            if !disk.read(self.plan.places_at(self.area) + sector as u32, &mut b) {
                return;
            }
            for i in (sector * PLACES).max(from)..((sector + 1) * PLACES).min(to) {
                if let Some(s) = spots.get_mut(n) {
                    let (x, z): Spot = place(&b, i).spot(&self.plan, self.area);
                    *s = [x - q.middle.0, z - q.middle.1];
                    n += 1;
                }
            }
        }
        let city = self.maps.city(&self.plan, lots, self.rise);
        let counts = |x: i32, z: i32| {
            let at = (q.middle.0 + x as i16, q.middle.1 + z as i16);
            match city.hue(at) {
                Some(hue) if hue != usize::from(q.hue) => -1,
                // One of its songs that was not read.
                Some(_) if step > 1 => 1,
                _ => 0,
            }
        };
        self.posts = round(&spots[..n], pieces, counts, &mut self.dots);
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;

    #[test]
    fn it_goes_round_the_block_and_not_round_a_house_far_off() {
        let mut spots: Vec<Point> = (0..100).map(|i| [i % 10 - 5, i / 10 - 5]).collect();
        // A street through it.
        spots.retain(|s| s[0] != 0);
        spots.push([18, 0]);
        let mut room = Room::default();
        let mut out = [[0; 2]; DOTS];
        let n = round(&spots, &mut room.pieces, |_, _| 0, &mut out);
        assert!((40..=DOTS).contains(&n), "{n}");
        for (i, p) in out[..n].iter().enumerate() {
            let most = p.iter().map(|v| i32::from(*v).abs()).max().unwrap();
            assert!((4 * PARTS..9 * PARTS).contains(&most), "{p:?}");
            assert!(i == 0 || far(out[i - 1], *p) <= PARTS, "{p:?}");
        }
        assert!(round(&spots[..1], &mut room.pieces, |_, _| 0, &mut out) > 8);
        assert_eq!(round(&[], &mut room.pieces, |_, _| 0, &mut out), 0);
    }
}
