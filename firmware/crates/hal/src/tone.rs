//! A test tone written into a DMA ring as I2S FIFO words: 441 Hz in the
//! 44.1 kHz family, 480 Hz in the 48 kHz family and 400 Hz at 32 kHz, so
//! one period is 80, 100, 200 or 400 frames and the ring repeats it with
//! no seam.

use crate::i2s::{Rate, Width};

/// Peak level, 12 dB below full scale.
pub const AMPLITUDE_16: i32 = 1 << 13;
pub const AMPLITUDE_24: i32 = 1 << 21;
const ONE: i64 = 1 << 30;
/// pi in Q30.
const PI: i64 = 3_373_259_426;

/// Frames per period at `rate`.
pub const fn period_frames(rate: Rate) -> u32 {
    let hz = rate.hz();
    if hz.is_multiple_of(44_100) {
        hz / 441
    } else if hz == 32_000 {
        hz / 400
    } else {
        hz / 480
    }
}

/// `amplitude * sin(2 pi index / period)`, rounded, for a period that is a
/// multiple of 4: folded into the first quadrant, then a Taylor series to
/// x^13 in Q30, accurate to well under one 24-bit step.
pub fn sine(index: u32, period: u32, amplitude: i32) -> i32 {
    assert!(period.is_multiple_of(4) && period > 0);
    let half = period / 2;
    let phase = index % period;
    let (negative, phase) = (phase >= half, phase % half);
    let phase = phase.min(half - phase);
    let x = 2 * PI * phase as i64 / period as i64;
    let x2 = x * x / ONE;
    let (mut term, mut sum) = (x, x);
    for k in (3..=13).step_by(2) {
        term = -term * x2 / ONE / (k * (k - 1));
        sum += term;
    }
    let scaled = sum * amplitude as i64;
    let value = ((scaled + ONE / 2).div_euclid(ONE)) as i32;
    if negative { -value } else { value }
}

/// Fills `ring` with the tone on both channels: one period computed, then
/// copied. The ring must hold a whole number of periods.
pub fn fill(ring: &mut [u32], rate: Rate, width: Width) {
    let period = period_frames(rate);
    let per_frame = width.words_per_frame() as usize;
    let period_words = period as usize * per_frame;
    assert!(ring.len().is_multiple_of(period_words));
    let (first, rest) = ring.split_at_mut(period_words);
    for (frame, words) in (0..).zip(first.chunks_exact_mut(per_frame)) {
        let word = match width {
            Width::Bits16 => {
                let half = sine(frame, period, AMPLITUDE_16) as u16 as u32;
                half | half << 16
            }
            Width::Bits24 => (sine(frame, period, AMPLITUDE_24) << 8) as u32,
        };
        words.fill(word);
    }
    for copy in rest.chunks_exact_mut(period_words) {
        copy.copy_from_slice(first);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sine_is_within_one_step_of_the_float_value() {
        for period in [100, 200, 400] {
            for index in 0..period {
                let exact = (2.0 * core::f64::consts::PI * index as f64 / period as f64).sin();
                let ours = sine(index, period, AMPLITUDE_24) as f64;
                assert!(
                    (ours - exact * AMPLITUDE_24 as f64).abs() <= 1.0,
                    "{period} {index}"
                );
            }
        }
    }

    #[test]
    fn periods_give_441_and_480_hz() {
        for rate in Rate::ALL {
            let hz = rate.hz() / period_frames(rate);
            assert!(matches!(hz, 400 | 441 | 480), "{rate:?}");
            assert!(period_frames(rate).is_multiple_of(4));
        }
    }

    #[test]
    fn ring_words_carry_both_channels() {
        let mut ring = [0u32; 800];
        fill(&mut ring, Rate::Hz48000, Width::Bits24);
        assert_eq!(ring[..200], ring[600..]);
        assert_eq!(ring[0], 0);
        assert_eq!(ring[50], ring[51]);
        assert_eq!(ring[50] as i32 >> 8, AMPLITUDE_24);
        fill(&mut ring, Rate::Hz44100, Width::Bits16);
        assert_eq!(ring[25], (AMPLITUDE_16 as u32) << 16 | AMPLITUDE_16 as u32);
        assert_eq!(ring[75] as u16 as i16 as i32, -AMPLITUDE_16);
    }
}
