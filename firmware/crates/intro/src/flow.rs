//! What stirs the gas and makes the bubbles shake: a field of 32 by 32
//! speeds that swirls and never piles up, and runs on without a seam.
//!
//! It is a sum of some 100 eddies, small ones weaker and faster, as in real
//! turbulence. An inverse Fourier transform adds them up: the real half is
//! the speed across, the imaginary one the speed down.

use super::{cos, hash, sin};

const SIDE: usize = 32;
const BITS: u32 = 5;
/// The smallest eddies have so many turns along the field.
const MOST: i32 = 6;

pub(crate) type Flow = [[[i8; 2]; SIDE]; SIDE];
pub(crate) type Work = [[i16; 2]; SIDE * SIDE];

/// 4,096ths of the cosine and the sine of `i` of 32 of a turn.
static TURNS: [[i16; 2]; SIDE / 2] = {
    let mut to = [[0; 2]; SIDE / 2];
    let mut i = 0;
    while i < SIDE / 2 {
        let a = (i * 0x10000 / SIDE) as i32;
        to[i] = [cos(a) as i16, sin(a) as i16];
        i += 1;
    }
    to
};

/// By the square of an eddy's turns along the field: how strong it is for
/// each of them, and how fast it changes.
static KINDS: [(i16, i16); (MOST * MOST) as usize + 1] = {
    let mut to = [(0, 0); (MOST * MOST) as usize + 1];
    let mut k2 = 1;
    while k2 < to.len() as i32 {
        let k = super::root(k2 << 8);
        // The -5/3 of a turbulent stream's strength, or near it.
        to[k2 as usize] = ((2_600 * 256 / (k2 * (k + 128))) as i16, (k * 3 / 8) as i16);
        k2 += 1;
    }
    to
};

/// The inverse transform of the 32 numbers from `at` on, `step` apart: real
/// and imaginary part.
#[inline(never)]
#[cfg_attr(all(target_os = "none", not(clippy)), optimize(size))]
fn turn_back(all: &mut Work, at: usize, step: usize) {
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
                let (x, y) = ((x * c - y * s) >> 12, (x * s + y * c) >> 12);
                all[p] = [(a + x) as i16, (b + y) as i16];
                all[q] = [(a - x) as i16, (b - y) as i16];
                i += 2 * half;
            }
        }
        half *= 2;
    }
}

/// The field at `time`, in ms.
#[cfg_attr(all(target_os = "none", not(clippy)), optimize(size))]
#[inline(never)]
pub(crate) fn stir(time: i32, all: &mut Work, to: &mut Flow) {
    all.fill([0; 2]);
    for y in 0..=MOST {
        for x in -MOST..=MOST {
            if y == 0 && x <= 0 {
                continue;
            }
            let Some(&(high, speed)) = KINDS.get((x * x + y * y) as usize) else {
                continue;
            };
            let h = hash((x + 64) as u32 * 128 + y as u32);
            let speed = i32::from(speed) * if h >> 31 == 0 { 1 } else { -1 };
            let phase = (h & 0xFFFF) as i32 + time.wrapping_mul(speed) / 8;
            let high = i32::from(high);
            let (c, s) = ((high * cos(phase)) >> 12, (high * sin(phase)) >> 12);
            // Across its own way: such a field only turns.
            for sign in [1, -1] {
                let at = |v: i32| (v * sign) as usize % SIDE;
                let (x, y, s) = (x * sign, y * sign, s * sign);
                all[at(y * sign) * SIDE + at(x * sign)] =
                    [(x * c - y * s) as i16, (x * s + y * c) as i16];
            }
        }
    }
    // The rows between are empty.
    for y in (0..=MOST as usize).chain(SIDE - MOST as usize..SIDE) {
        turn_back(all, y * SIDE, 1);
    }
    for x in 0..SIDE {
        turn_back(all, x, SIDE);
    }
    for (to, all) in to.as_flattened_mut().iter_mut().zip(all) {
        *to = all.map(|v| (v >> 7).clamp(-127, 127) as i8);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_turns_and_neither_breaks_nor_piles_up() {
        let (mut work, mut flow) = ([[0; 2]; SIDE * SIDE], [[[0; 2]; SIDE]; SIDE]);
        for time in (0..12_000).step_by(370) {
            stir(time, &mut work, &mut flow);
            let at = |x: usize, y: usize| flow[y % SIDE][x % SIDE].map(i32::from);
            let (mut most, mut sum, mut piles) = (0, 0, 0);
            for (x, y) in (0..SIDE * SIDE).map(|i| (i % SIDE + SIDE, i / SIDE + SIDE)) {
                let [u, v] = at(x, y);
                most = most.max(u.abs()).max(v.abs());
                sum += u.abs() + v.abs();
                let out = at(x + 1, y)[0] - at(x - 1, y)[0] + at(x, y + 1)[1] - at(x, y - 1)[1];
                piles += out.abs();
            }
            assert!((60..=127).contains(&most), "{time}: {most}");
            assert!(piles * 4 < sum, "{time}: {piles} of {sum}");
        }
    }
}
