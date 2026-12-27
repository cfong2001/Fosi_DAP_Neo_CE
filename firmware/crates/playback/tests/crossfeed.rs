//! The crossfeed (`dsp::Crossfeed`, the model of `core1/runtime/eq.c`'s
//! stage): what crosses, how much and how late, that mono and the sum of
//! the channels stay as they were, and that off is bit for bit.

use neo_link::Format;
use neo_playback::dsp::{Cross, Dsp, Limiter};

const RATE: u32 = 48_000;
const FORMAT: Format = Format {
    rate: RATE,
    channels: 2,
    bits: 24,
};

/// `frames` as packed 24-bit stereo.
fn pack(frames: &[[i32; 2]]) -> Vec<u8> {
    frames
        .iter()
        .flatten()
        .flat_map(|v| v.to_le_bytes()[..3].to_vec())
        .collect()
}

fn run(cross: Cross, frames: &[[i32; 2]]) -> Vec<[i32; 2]> {
    let mut dsp = Dsp::new();
    dsp.set_crossfeed(cross.level());
    dsp.reset();
    let mut out = Vec::new();
    dsp.filter(&pack(frames), FORMAT, |y| out.push(y));
    out
}

/// The left channel's sine at `hz`, the right silent.
fn left_only(hz: f64) -> Vec<[i32; 2]> {
    (0..RATE / 2)
        .map(|n| {
            let t = 2.0 * std::f64::consts::PI * hz * f64::from(n) / f64::from(RATE);
            [(4_000_000.0 * t.sin()) as i32, 0]
        })
        .collect()
}

/// The second half's peak on channel `ch`, in dB of 4,000,000.
fn level(out: &[[i32; 2]], ch: usize) -> f64 {
    let peak = out[out.len() / 2..].iter().map(|y| y[ch].abs()).max();
    20.0 * (f64::from(peak.unwrap().max(1)) / 4_000_000.0).log10()
}

#[test]
fn low_frequencies_cross_by_the_step_chosen_and_treble_does_not() {
    for (cross, under) in [
        (Cross::Light, 9.5),
        (Cross::Medium, 6.0),
        (Cross::Strong, 4.5),
    ] {
        let low = run(cross, &left_only(40.0));
        let gap = level(&low, 0) - level(&low, 1);
        assert!((gap - under).abs() < 0.1, "{cross:?}: {gap:.2} dB at 40 Hz");
        let high = run(cross, &left_only(7990.0));
        assert!(
            level(&high, 0) > -0.7,
            "{cross:?}: the ear's own treble stays"
        );
        assert!(level(&high, 1) < -29.0, "{cross:?}: {:.1}", level(&high, 1));
    }
}

#[test]
fn what_crosses_is_late_by_about_the_way_round_a_head() {
    let out = run(Cross::Strong, &left_only(200.0));
    let crossing = |ch: usize, from: usize| {
        (from..)
            .find(|&i| out[i][ch] < 0 && out[i + 1][ch] >= 0)
            .unwrap()
    };
    let own = crossing(0, out.len() / 2);
    let ms = (crossing(1, own) - own) as f64 * 1000.0 / f64::from(RATE);
    assert!((0.2..0.4).contains(&ms), "{ms:.3} ms");
}

#[test]
fn mono_passes_as_given_and_the_sum_of_the_channels_stays() {
    let mut seed = 1u32;
    let mut noise = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed as i32) >> 10
    };
    let mono: Vec<[i32; 2]> = (0..5000).map(|_| [noise(); 2]).collect();
    assert_eq!(run(Cross::Strong, &mono), mono);
    let wide: Vec<[i32; 2]> = (0..5000).map(|_| [noise(), noise()]).collect();
    for (x, y) in wide.iter().zip(run(Cross::Strong, &wide)) {
        assert_eq!(x[0] + x[1], y[0] + y[1]);
    }
}

#[test]
fn off_is_bit_for_bit_and_a_change_moves_a_step_a_frame() {
    let tone = left_only(300.0);
    let pcm = pack(&tone);
    let mut lim = Limiter::new();
    lim.open(RATE, 256);
    let (mut dsp, mut out) = (Dsp::new(), Vec::new());
    lim.run(&mut dsp, &pcm, FORMAT, true, &mut |b| {
        out.extend_from_slice(b)
    });
    assert!(out == pcm);
    // On and off again within a stream: no sample jumps by more than the
    // tone's own steepest frame, on either channel, and it ends as given.
    let mut got: Vec<[i32; 2]> = Vec::new();
    let mut dsp = Dsp::new();
    for (level, part) in [Cross::Off, Cross::Strong, Cross::Off]
        .into_iter()
        .zip(tone.chunks(8000))
    {
        dsp.set_crossfeed(level.level());
        dsp.filter(&pack(part), FORMAT, |y| got.push(y));
    }
    let steepest = |v: &[[i32; 2]]| {
        v.windows(2)
            .map(|w| (w[1][0] - w[0][0]).abs().max((w[1][1] - w[0][1]).abs()))
            .max()
    };
    assert!(steepest(&got).unwrap() <= steepest(&tone).unwrap() + 5_000);
    assert_eq!(got[20_000..], tone[20_000..got.len()]);
    assert!(got[12_000..12_100].iter().any(|y| y[1] != 0));
}
