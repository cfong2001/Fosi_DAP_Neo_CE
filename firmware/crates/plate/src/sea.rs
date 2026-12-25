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

/// The inverse transform of the 32 numbers from `at` on, `step` apart: real
/// and imaginary part.
#[inline(never)]
fn turn_back(all: &mut [[i16; 2]; SIDE * SIDE], at: usize, step: usize) {
    for i in 0..SIDE {
        let j = i.reverse_bits() >> (usize::BITS - BITS);
        if i < j {
            all.swap(at + i * step, at + j * step);
        }
    }
    let mut half = 1;
    while half < SIDE {
        for k in 0..half {
            let [c, s] = TURNS[k * (SIDE / 2 / half)].map(i32::from);
            let mut i = k;
            while i < SIDE {
                let (p, q) = (at + i * step, at + (i + half) * step);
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

/// The waves at `time`, in ms.
pub(crate) fn roll(time: u32, to: &mut Waves) {
    let mut all = [[0_i16; 2]; SIDE * SIDE];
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
            let high = i32::from(high) * with * with / (13 * k2) * (96 + (h >> 24) as i32) >> 8;
            let phase =
                (h & 0xFFFF) as i32 - (time.wrapping_mul(speed.into()) >> 4 & 0xFFFF) as i32;
            // A wave and its mirror are one real wave; times 1 less the slope,
            // which is i times its crests, twice i.
            let (c, s) = ((high * cos(phase)) >> 14, (high * sin(phase)) >> 14);
            for (sign, s) in [(1, s), (-1, -s)] {
                let side = 4 - 3 * x * sign;
                let at = |v: i32| (v * sign) as usize % SIDE;
                all[at(z) * SIDE + at(x)] = [(c * side >> 3) as i16, (s * side >> 3) as i16];
            }
        }
    }
    // The rows between are empty.
    for z in (0..=MOST as usize).chain(SIDE - MOST as usize..SIDE) {
        turn_back(&mut all, z * SIDE, 1);
    }
    for x in 0..SIDE {
        turn_back(&mut all, x, SIDE);
    }
    for (to, all) in to.as_flattened_mut().iter_mut().zip(&all) {
        *to = (24 + ((i32::from(all[0]) + i32::from(all[1])) >> 7)).clamp(0, 63) as u8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sum itself, to check the transform's.
    #[test]
    fn it_is_the_sum_of_its_waves() {
        let mut all = [[0_i16; 2]; SIDE * SIDE];
        let waves = [
            (3_usize, 1_usize, 900.0_f64),
            (30, 5, 500.0),
            (0, 31, 700.0),
        ];
        for (x, z, high) in waves {
            all[z * SIDE + x] = [high as i16, 0];
        }
        for z in 0..SIDE {
            turn_back(&mut all, z * SIDE, 1);
        }
        for x in 0..SIDE {
            turn_back(&mut all, x, SIDE);
        }
        for (i, got) in all.iter().enumerate() {
            let (x, z) = (i % SIDE, i / SIDE);
            let sum = |f: fn(f64) -> f64| -> f64 {
                let at = |&(a, b, high): &(usize, usize, f64)| {
                    high * f(core::f64::consts::TAU * (a * x + b * z) as f64 / SIDE as f64)
                };
                waves.iter().map(at).sum()
            };
            assert!((f64::from(got[0]) - sum(f64::cos)).abs() < 12.0);
            assert!((f64::from(got[1]) - sum(f64::sin)).abs() < 12.0);
        }
    }

    #[test]
    fn it_rolls_and_neither_breaks_nor_sleeps() {
        let mut was = FLAT;
        for time in 0..400 {
            let mut waves = FLAT;
            roll(time * 70, &mut waves);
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
}
