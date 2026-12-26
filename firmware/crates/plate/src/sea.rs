//! The sea's waves: a field of 32 by 32 heights that runs on without a seam
//! and moves as deep water does, long waves faster than short ones.
//!
//! It is a sum of some 200 waves, each with its own phase, which an inverse
//! Fourier transform adds up in the time of a few of them. The transform's
//! imaginary half would be empty; it carries the slope to the west, so one
//! gives both the height and the light (Tessendorf, "Simulating Ocean
//! Water").

use crate::{cos, hash, sin};

/// Heights along the field, and its binary logarithm.
const SIDE: usize = 32;
const BITS: u32 = 5;
/// The shortest wave has so many crests along the field.
const MOST: i32 = 9;

/// How light each place is, 0 to 63: 24 is the sea at rest.
pub(crate) type Waves = [[u8; SIDE]; SIDE];
pub(crate) const FLAT: Waves = [[24; SIDE]; SIDE];

/// How high waves are by the square of their crests along the field, and how
/// far their phase goes on in 16 ms.
static KINDS: [(i16, u16); 82] = kinds();

const fn kinds() -> [(i16, u16); 82] {
    let mut all = [(0, 0); 82];
    let mut k2 = 1;
    while k2 < 82 {
        // The root's root: deep water's speed.
        let mut root = 0;
        while (root + 1) * (root + 1) <= (k2 << 16) {
            root += 1;
        }
        let mut speed = 0;
        while (speed + 1) * (speed + 1) <= (root << 8) {
            speed += 1;
        }
        // Few of the longest: the wind has had no room for them.
        let high = 1_460 * k2 / (k2 * k2 / 4 + 3 * k2 + 26);
        all[k2 as usize] = (high as i16, (speed * 3 / 4) as u16);
        k2 += 1;
    }
    all
}

/// 16,384ths of the cosine and the sine of `i` of 32 of a turn.
static TURNS: [[i16; 2]; SIDE / 2] = [
    [16_384, 0],
    [16_069, 3_196],
    [15_137, 6_270],
    [13_623, 9_102],
    [11_585, 11_585],
    [9_102, 13_623],
    [6_270, 15_137],
    [3_196, 16_069],
    [0, 16_384],
    [-3_196, 16_069],
    [-6_270, 15_137],
    [-9_102, 13_623],
    [-11_585, 11_585],
    [-13_623, 9_102],
    [-15_137, 6_270],
    [-16_069, 3_196],
];

type Line = [[i16; 2]; SIDE];

/// The inverse transform of a line: real and imaginary part.
#[inline(never)]
fn turn_back(all: &mut Line) {
    for i in 0..SIDE {
        let j = i.reverse_bits() >> (usize::BITS - BITS);
        if i < j {
            all.swap(i, j);
        }
    }
    let mut half = 1;
    while half < SIDE {
        for k in 0..half {
            let [c, s] = TURNS[k * (SIDE / 2 / half)].map(i32::from);
            let mut i = k;
            while i < SIDE {
                let (p, q) = (i, i + half);
                let [a, b] = all[p].map(i32::from);
                let [x, y] = all[q].map(i32::from);
                let (x, y) = ((x * c - y * s) >> 14, (x * s + y * c) >> 14);
                all[p] = [(a + x) as i16, (b + y) as i16];
                all[q] = [(a - x) as i16, (b - y) as i16];
                i += 2 * half;
            }
        }
        half *= 2;
    }
}

/// The waves as they are worked out, a third in each of three frames. Any
/// bytes are one, and begin anew.
pub struct Swell {
    /// The rows that are not empty.
    rows: [Line; ROWS],
    next: u32,
}

/// The rows with waves: none, and some to the south and the north.
const ROWS: usize = 2 * MOST as usize + 1;
/// The third that is next, over this.
const NEXT: u32 = 0x5EA0;

impl Swell {
    pub const fn calm() -> Swell {
        Swell {
            rows: [[[0; 2]; SIDE]; ROWS],
            next: 0,
        }
    }

    /// Goes on with the waves, which are those of a moment ago once they are
    /// in `to`: the first time at once.
    #[inline(always)]
    pub(crate) fn roll(&mut self, time: u32, to: &mut Waves) {
        let first = !(NEXT..NEXT + 3).contains(&self.next);
        let next = if first { NEXT } else { self.next };
        if first || next == NEXT {
            begin(time, &mut self.rows);
        }
        for x in 0..SIDE {
            if first || next == NEXT + 1 + (x / (SIDE / 2)) as u32 {
                let mut line = [[0; 2]; SIDE];
                for (row, z) in self.rows.iter().zip(filled()) {
                    line[z] = row[x];
                }
                turn_back(&mut line);
                for (to, [high, slope]) in to.iter_mut().zip(line) {
                    let light = 24 + ((i32::from(high) + i32::from(slope)) >> 7);
                    to[x] = light.clamp(0, 63) as u8;
                }
            }
        }
        self.next = if first || next == NEXT + 2 {
            NEXT
        } else {
            next + 1
        };
    }
}

/// Where the rows with waves are in the field.
fn filled() -> impl Iterator<Item = usize> {
    (0..=MOST as usize).chain(SIDE - MOST as usize..SIDE)
}

/// The waves at `time`, in ms, their rows turned back.
#[inline(never)]
fn begin(time: u32, rows: &mut [Line; ROWS]) {
    rows.as_flattened_mut().fill([0; 2]);
    for z in -MOST..=MOST {
        for x in -MOST..=MOST {
            let k2 = x * x + z * z;
            let Some(&(high, speed)) = KINDS.get(k2 as usize) else {
                continue;
            };
            // Most of them run with the wind, to the south and the east.
            let with = 2 * x + 3 * z;
            if with <= 0 {
                continue;
            }
            let h = hash((x as u32) << 16 ^ z as u32 & 0xFFFF);
            let high = (i32::from(high) * with * with / (13 * k2) * (96 + (h >> 24) as i32)) >> 8;
            let phase =
                (h & 0xFFFF) as i32 - (time.wrapping_mul(speed.into()) >> 4 & 0xFFFF) as i32;
            // A wave and its mirror are one real wave; times 1 less the slope,
            // which is i times its crests, twice i.
            let (c, s) = ((high * cos(phase)) >> 14, (high * sin(phase)) >> 14);
            for (sign, s) in [(1, s), (-1, -s)] {
                let side = 4 - 3 * x * sign;
                let at = |v: i32, side: usize| (v * sign).rem_euclid(side as i32) as usize;
                rows[at(z, ROWS)][at(x, SIDE)] =
                    [((c * side) >> 3) as i16, ((s * side) >> 3) as i16];
            }
        }
    }
    for row in rows {
        turn_back(row);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sum itself, to check the transform's.
    #[test]
    fn it_is_the_sum_of_its_waves() {
        let waves = [(3_usize, 900.0_f64), (30, 500.0), (0, 700.0)];
        let mut line = [[0_i16; 2]; SIDE];
        for (x, high) in waves {
            line[x] = [high as i16, 0];
        }
        turn_back(&mut line);
        for (i, got) in line.iter().enumerate() {
            let sum = |f: fn(f64) -> f64| -> f64 {
                let at = |&(x, high): &(usize, f64)| {
                    high * f(core::f64::consts::TAU * (i * x) as f64 / SIDE as f64)
                };
                waves.iter().map(at).sum()
            };
            assert!((f64::from(got[0]) - sum(f64::cos)).abs() < 8.0);
            assert!((f64::from(got[1]) - sum(f64::sin)).abs() < 8.0);
        }
    }

    #[test]
    fn it_rolls_and_neither_breaks_nor_sleeps() {
        let mut was = FLAT;
        for time in 0..400 {
            let mut waves = FLAT;
            Swell::calm().roll(time * 70, &mut waves);
            let flat = waves.as_flattened();
            let (low, high) = (flat.iter().min().unwrap(), flat.iter().max().unwrap());
            assert!(*high - *low > 20, "{time}: {low} to {high}");
            // Few places at the ends: it is not cut off.
            let cut = flat.iter().filter(|&&v| v == 0 || v == 63).count();
            assert!(cut < SIDE * SIDE / 12, "{time}: {cut}");
            assert_ne!(waves, was);
            was = waves;
        }
    }

    #[test]
    fn a_third_a_frame_is_as_good_as_all_at_once() {
        let (mut swell, mut waves, mut whole) = (Swell::calm(), FLAT, FLAT);
        swell.roll(0, &mut waves);
        for time in 1..50 {
            swell.roll(time * 48, &mut waves);
            swell.roll(time * 48 + 16, &mut waves);
            swell.roll(time * 48 + 32, &mut waves);
            Swell::calm().roll(time * 48, &mut whole);
            assert_eq!(waves, whole, "{time}");
        }
    }
}
