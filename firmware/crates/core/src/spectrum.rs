//! The spectrum the player draws: 1,024 frames of sound to [`BANDS`] bar
//! heights, in fixed point.
//!
//! [`analyse`] runs a 512-point real FFT (a 256-point complex one and the
//! split that follows it) over samples at 22 to 24 kHz, so a bin is about
//! 45 Hz and the bars reach 11 kHz. [`Levels`] gives the bars their
//! motion: up in two or three frames, down as if they fell.

/// The bars.
pub const BANDS: usize = 24;
/// Samples [`analyse`] takes.
pub const SAMPLES: usize = 512;

const HALF: usize = SAMPLES / 2;
/// Bar `b` sums the bins `EDGES[b]..EDGES[b + 1]`: one bin each in the
/// bass, then about a third of an octave.
const EDGES: [u16; BANDS + 1] = [
    1, 2, 3, 4, 5, 6, 7, 8, 10, 12, 15, 19, 24, 30, 37, 46, 57, 71, 88, 109, 135, 165, 195, 225,
    256,
];
/// The sine of the first quarter of a turn of [`SAMPLES`] steps, Q15.
const QUARTER: [i16; SAMPLES / 4 + 1] = quarter();

const fn quarter() -> [i16; SAMPLES / 4 + 1] {
    let mut out = [0; SAMPLES / 4 + 1];
    let mut i = 0;
    while i < out.len() {
        let x = i as f64 * core::f64::consts::TAU / SAMPLES as f64;
        let (mut term, mut sum, mut n) = (x, x, 1);
        while n < 8 {
            term = -term * x * x / ((2 * n) as f64 * (2 * n + 1) as f64);
            sum += term;
            n += 1;
        }
        out[i] = (sum * 32767.0 + 0.5) as i16;
        i += 1;
    }
    out
}

/// The sine of `k` steps of [`SAMPLES`] a turn, Q15.
fn sin(k: usize) -> i32 {
    const Q: usize = SAMPLES / 4;
    let k = k % SAMPLES;
    let at = |i: usize| i32::from(QUARTER[i]);
    match k / Q {
        0 => at(k),
        1 => at(2 * Q - k),
        2 => -at(k - 2 * Q),
        _ => -at(4 * Q - k),
    }
}

fn cos(k: usize) -> i32 {
    sin(k + SAMPLES / 4)
}

/// `a` turned back by the angle of cosine and sine (`c`, `s`).
#[inline(always)]
fn turn((re, im): (i32, i32), (c, s): (i32, i32)) -> (i32, i32) {
    let (c, s) = (i64::from(c), i64::from(s));
    let (re, im) = (i64::from(re), i64::from(im));
    (
        ((re * c + im * s) >> 15) as i32,
        ((im * c - re * s) >> 15) as i32,
    )
}

/// The bars' heights, 0 to 255, for the sound in `samples`; about 0.25 dB
/// a step with a full-scale tone near the top. `samples` is scratch after.
pub fn analyse(samples: &mut [i32; SAMPLES]) -> [u8; BANDS] {
    // Hann's window, and 5 bits of headroom used against rounding.
    for (n, s) in samples.iter_mut().enumerate() {
        *s = ((i64::from(*s) * i64::from(32767 - cos(n))) >> 11) as i32;
    }
    // Even samples are the real parts and odd ones the imaginary, in
    // bit-reversed order for the decimation in time.
    let (z, _) = samples.as_chunks_mut::<2>();
    for i in 0..HALF {
        let j = (i as u8).reverse_bits() as usize;
        if i < j {
            z.swap(i, j);
        }
    }
    let mut len = 1;
    while len < HALF {
        let step = SAMPLES / (2 * len);
        for k in 0..len {
            let angle = (cos(k * step), sin(k * step));
            let mut i = k;
            while i < HALF {
                let (a, b) = (z[i], z[i + len]);
                let (re, im) = turn((b[0], b[1]), angle);
                z[i] = [(a[0] + re) >> 1, (a[1] + im) >> 1];
                z[i + len] = [(a[0] - re) >> 1, (a[1] - im) >> 1];
                i += 2 * len;
            }
        }
        len *= 2;
    }
    let power = |k: usize| {
        let (a, b) = (z[k % HALF], z[(HALF - k) % HALF]);
        let even = ((a[0] + b[0]) >> 1, (a[1] - b[1]) >> 1);
        let angle = (cos(k), sin(k));
        let odd = turn(((a[1] + b[1]) >> 1, (b[0] - a[0]) >> 1), angle);
        let (re, im) = (i64::from(even.0 + odd.0), i64::from(even.1 + odd.1));
        (re * re + im * im) as u64
    };
    core::array::from_fn(|b| {
        let sum: u64 = (usize::from(EDGES[b])..usize::from(EDGES[b + 1]))
            .map(power)
            .sum();
        // Music falls as it rises: 0.6 dB a bar back, about 1.8 an octave.
        (log2_16(sum) * 3 / 4 + 2 * b as i32 - FLOOR).clamp(0, 255) as u8
    })
}

/// What [`analyse`] takes off, which puts about -62 dB at zero.
const FLOOR: i32 = 218;

/// 16 times the base-2 logarithm, to a 16th.
fn log2_16(v: u64) -> i32 {
    if v < 16 {
        return 0;
    }
    let top = 63 - v.leading_zeros() as i32;
    let part = (v >> (top - 4) & 15) as i32;
    top * 16 + part
}

/// The bars as they move, a step a frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Levels {
    pub now: [u8; BANDS],
    /// Where they go, from the last [`analyse`].
    pub to: [u8; BANDS],
    speed: [u8; BANDS],
    /// This frame needs no new `to`: two frames hear nearly the same
    /// sound, so every other one is enough and the bars move on between.
    pub skip: bool,
}

impl Levels {
    /// All zero, for a static.
    pub const REST: Self = Levels {
        now: [0; BANDS],
        to: [0; BANDS],
        speed: [0; BANDS],
        skip: false,
    };

    /// A frame on.
    pub fn step(&mut self) {
        self.skip = !self.skip;
        for ((now, speed), to) in self.now.iter_mut().zip(&mut self.speed).zip(self.to) {
            if to >= *now {
                *now += (to - *now).div_ceil(2);
                *speed = 0;
            } else {
                *speed = (*speed + 1).min(24);
                *now = now.saturating_sub(*speed).max(to);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    extern crate std;

    fn tone(cycles: f64, peak: f64) -> [u8; BANDS] {
        let mut s = core::array::from_fn(|n| {
            (peak * (n as f64 * cycles * core::f64::consts::TAU / SAMPLES as f64).sin()) as i32
        });
        analyse(&mut s)
    }

    fn loudest(bars: &[u8; BANDS]) -> usize {
        (0..BANDS).max_by_key(|&b| bars[b]).unwrap()
    }

    #[test]
    fn a_tone_stands_in_its_own_bar() {
        for b in 0..BANDS {
            let middle = f64::from(EDGES[b] + EDGES[b + 1] - 1) / 2.0;
            let bars = tone(middle, 32767.0);
            assert_eq!(loudest(&bars), b, "bin {middle}: {bars:?}");
            assert!((195..=255).contains(&bars[b]), "bar {b}: {bars:?}");
        }
    }

    #[test]
    fn a_tone_does_not_reach_far_bars() {
        let bars = tone(80.0, 32767.0);
        assert!(bars[..12].iter().all(|&v| v < 40), "{bars:?}");
    }

    #[test]
    fn each_6_db_is_24_steps() {
        let (a, b) = (tone(50.0, 16000.0), tone(50.0, 2000.0));
        let bar = loudest(&a);
        assert!((i32::from(a[bar]) - i32::from(b[bar]) - 72).abs() <= 2);
    }

    #[test]
    fn silence_and_full_scale_noise_stay_in_range() {
        assert_eq!(analyse(&mut [0; SAMPLES]), [0; BANDS]);
        assert_eq!(analyse(&mut [1; SAMPLES])[3..], [0; BANDS][3..]);
        // The loudest square wave: no sum may overflow.
        let mut s = core::array::from_fn(|n| if n / 16 % 2 == 0 { 32767 } else { -32768 });
        assert!(analyse(&mut s).iter().any(|&v| v > 200));
    }

    #[test]
    fn matches_a_direct_transform() {
        let mut seed = 1u32;
        let noise: [i32; SAMPLES] = core::array::from_fn(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed as i32) >> 17
        });
        let bars = analyse(&mut noise.clone());
        for b in 0..BANDS {
            let mut sum = 0.0;
            for k in EDGES[b]..EDGES[b + 1] {
                let (mut re, mut im) = (0.0, 0.0);
                for (n, &x) in noise.iter().enumerate() {
                    let w = core::f64::consts::TAU / SAMPLES as f64;
                    let x = f64::from(x) * 16.0 * (1.0 - (w * n as f64).cos()) / HALF as f64;
                    let t = w * f64::from(k) * n as f64;
                    re += x * t.cos();
                    im -= x * t.sin();
                }
                sum += re * re + im * im;
            }
            let want = sum.log2() * 12.0 + 2.0 * b as f64 - f64::from(FLOOR);
            assert!(
                (want - f64::from(bars[b])).abs() < 3.0,
                "bar {b}: {want} {}",
                bars[b]
            );
        }
    }

    #[test]
    fn bars_rise_fast_and_fall_to_rest() {
        let mut l = Levels::REST;
        l.to = [200; BANDS];
        for _ in 0..3 {
            l.step();
        }
        assert!(l.now[0] >= 170);
        let mut frames = 0;
        l.to = [0; BANDS];
        while l.now != [0; BANDS] {
            l.step();
            frames += 1;
        }
        assert!((12..40).contains(&frames), "{frames}");
    }
}
