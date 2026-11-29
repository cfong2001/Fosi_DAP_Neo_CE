//! The fixed-point EQ and gain stage against an f64 model of the same
//! filters, and the identities the player relies on.

use neo_eq::{BANDS, design};
use neo_link::Format;
use neo_playback::dsp::{
    Design, Dsp, EqSettings, ONE, Preamp, ReplayGain, RgMode, RgSettings, UNITY, replay_gain,
    times, to_q28,
};

const S24: Format = Format {
    rate: 48000,
    channels: 2,
    bits: 24,
};
const S16: Format = Format {
    rate: 44100,
    channels: 2,
    bits: 16,
};

/// An AutoEQ-like curve over all 31 bands, in tenths of a dB.
const CURVE: [i16; 31] = [
    60, 55, 48, 40, 30, 20, 10, 0, -10, -15, -20, -18, -12, -5, 0, 5, 12, 20, 30, 25, 15, 0, -20,
    -35, -50, -30, 10, 40, 60, 80, -40,
];

fn eq(gains: [i16; 31], preamp: Preamp) -> EqSettings {
    EqSettings {
        enabled: true,
        gains,
        preamp,
    }
}

/// Deterministic test signal: two tones and some noise, 24-bit scale.
fn signal(frames: usize, amplitude: f64) -> Vec<[i32; 2]> {
    let mut seed = 0x1234_5678u32;
    (0..frames)
        .map(|n| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let noise = f64::from(seed as i32) / f64::from(i32::MAX) * 0.05;
            let t = n as f64 / 48000.0;
            let v = 0.6 * (2.0 * std::f64::consts::PI * 97.0 * t).sin()
                + 0.35 * (2.0 * std::f64::consts::PI * 5003.0 * t).sin()
                + noise;
            let s = (v * amplitude * 8_388_607.0).round() as i32;
            [s, -s / 2]
        })
        .collect()
}

fn pack24(frames: &[[i32; 2]]) -> Vec<u8> {
    frames
        .iter()
        .flat_map(|f| f.iter().flat_map(|s| s.to_le_bytes()[..3].to_vec()))
        .collect()
}

fn unpack24(pcm: &[u8]) -> Vec<i32> {
    pcm.chunks_exact(3)
        .map(|b| i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8)
        .collect()
}

/// The cascade in f64, Direct Form I, sample by sample.
fn model(design: &Design, gain: f64, input: &[i32], channels: usize) -> Vec<f64> {
    let mut state = vec![[0f64; 4]; design.active * channels];
    input
        .iter()
        .enumerate()
        .map(|(i, &s)| {
            let ch = i % channels;
            let mut x = f64::from(s) * gain;
            for (k, band) in design.bands[..design.active].iter().enumerate() {
                let [b0, b1, b2, a1, a2] = band.to_f64();
                let st = &mut state[k * channels + ch];
                let y = b0 * x + b1 * st[0] + b2 * st[1] + a1 * st[2] + a2 * st[3];
                *st = [x, st[0], y, st[2]];
                x = y;
            }
            x
        })
        .collect()
}

#[test]
fn a_flat_eq_is_bypass_bit_for_bit() {
    let flat = Design::new(&eq([0; 31], Preamp::Auto), 44100);
    assert_eq!(flat.active, 0);
    assert_eq!(
        to_q28(times(
            flat.preamp,
            replay_gain(RgSettings::OFF, ReplayGain::default())
        )),
        UNITY
    );
    let mut dsp = Dsp::new();
    dsp.set_bands(&flat);
    dsp.set_gain(UNITY);
    assert!(dsp.is_identity());
    let pcm: Vec<u8> = (0..4096u32).map(|i| ((i * 7919) >> 3) as u8).collect();
    let mut out = pcm.clone();
    dsp.process(&mut out, S16);
    assert_eq!(out, pcm);
    // Bands at or above Nyquist pass audio through too.
    let mut high = [0; 31];
    high[30] = 60;
    assert_eq!(Design::new(&eq(high, Preamp::Auto), 32000).active, 0);
}

#[test]
fn fixed_point_follows_the_f64_filters() {
    let design = Design::new(&eq(CURVE, Preamp::Fixed(-60)), S24.rate);
    assert_eq!(design.active, 28, "every band but the three flat ones");
    let mut dsp = Dsp::new();
    dsp.set_bands(&design);
    dsp.set_gain(to_q28(design.preamp));
    let input = signal(20_000, 0.5);
    let mut pcm = pack24(&input);
    let flat: Vec<i32> = input.iter().flatten().copied().collect();
    dsp.process(&mut pcm, S24);
    let got = unpack24(&pcm);
    let gain = f64::from(dsp.gain()) / f64::from(UNITY);
    let want = model(&design, gain, &flat, 2);
    let errors: Vec<f64> = got
        .iter()
        .zip(&want)
        .map(|(&g, &w)| f64::from(g) - w)
        .collect();
    let worst = errors.iter().map(|e| e.abs()).fold(0.0, f64::max);
    let rms = (errors.iter().map(|e| e * e).sum::<f64>() / errors.len() as f64).sqrt();
    // 28 bands of rounding noise: under -120 dBFS RMS at 24 bits.
    println!("error against f64: rms {rms:.2} LSB, worst {worst:.1} LSB at 24 bits");
    assert!(
        rms <= 8.0 && worst <= 64.0,
        "rms {rms}, worst {worst} LSB at 24 bits"
    );
}

#[test]
fn auto_preamp_keeps_a_boosted_full_scale_tone_from_clipping() {
    let mut gains = [0; 31];
    gains[7..12].fill(120);
    let design = Design::new(&eq(gains, Preamp::Auto), 48000);
    assert!(
        design.preamp < ONE / 5,
        "five +12 dB bands need more than 14 dB"
    );
    let mut dsp = Dsp::new();
    dsp.set_bands(&design);
    dsp.set_gain(to_q28(design.preamp));
    let mut worst = 0;
    for freq in [50.0, 63.0, 80.0, 100.0, 125.0, 160.0, 200.0] {
        dsp.reset();
        let tone: Vec<[i32; 2]> = (0..48_000)
            .map(|n| {
                let s = ((2.0 * std::f64::consts::PI * freq * n as f64 / 48000.0).sin()
                    * 8_388_607.0)
                    .round() as i32;
                [s, s]
            })
            .collect();
        let mut pcm = pack24(&tone);
        dsp.process(&mut pcm, S24);
        let steady = &unpack24(&pcm)[2 * 24_000..];
        worst = worst.max(steady.iter().map(|s| s.abs()).max().unwrap());
    }
    assert!(
        worst < (1 << 23) - 1,
        "a steady tone reached full scale: {worst}"
    );
    assert!(
        worst > (1 << 23) * 9 / 10,
        "the preamp took too much: {worst}"
    );
}

#[test]
fn extreme_settings_saturate_instead_of_wrapping() {
    // Every band at +12 dB and a +12 dB preamp: peaking bands pass DC at
    // unity, so full-scale DC comes out four times too large and must sit
    // on the rail of its own sign.
    let design = Design::new(&eq([120; 31], Preamp::Fixed(120)), 44100);
    let mut dsp = Dsp::new();
    dsp.set_bands(&design);
    dsp.set_gain(to_q28(design.preamp));
    for level in [i16::MAX, i16::MIN] {
        dsp.reset();
        let mut pcm = [level.to_le_bytes(); 2 * 30_000].concat();
        dsp.process(&mut pcm, S16);
        let tail: Vec<i16> = pcm[pcm.len() - 4000..]
            .chunks_exact(2)
            .map(|b| i16::from_le_bytes([b[0], b[1]]))
            .collect();
        assert!(
            tail.iter().all(|&s| s == level),
            "DC {level} did not saturate"
        );
    }
    // Full-scale noise through the same chain runs without overflow (the
    // test build checks every add and multiply) and keeps to the rails.
    let mut seed = 1u32;
    let mut noise: Vec<u8> = (0..60_000)
        .flat_map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            [(seed >> 16) as u8, (seed >> 24) as u8]
        })
        .collect();
    dsp.process(&mut noise, S16);
}

#[test]
fn replay_gain_picks_its_value_and_protects_the_peak() {
    let tags = ReplayGain {
        track_gain: Some(-6_500),
        track_peak: Some(900_000),
        album_gain: Some(3_000),
        album_peak: Some(950_000),
    };
    let close = |a: i128, b: f64| (a as f64 / ONE as f64 - b).abs() < 1e-12;
    let rg = |mode, preamp, clip_protect| RgSettings {
        mode,
        preamp,
        clip_protect,
    };
    assert!(close(
        replay_gain(rg(RgMode::Track, 0, true), tags),
        10f64.powf(-6.5 / 20.0)
    ));
    // Album: +3 dB would take a 0.95 peak past full scale.
    assert!(close(
        replay_gain(rg(RgMode::Album, 0, true), tags),
        1.0 / 0.95
    ));
    assert!(close(
        replay_gain(rg(RgMode::Album, 0, false), tags),
        10f64.powf(0.15)
    ));
    // The preamp is in tenths of a dB.
    assert!(close(
        replay_gain(rg(RgMode::Track, 25, true), tags),
        10f64.powf(-4.0 / 20.0)
    ));
    // A missing value falls back to the other kind, then to 0 dB.
    let album_only = ReplayGain {
        track_gain: None,
        track_peak: None,
        ..tags
    };
    assert!(close(
        replay_gain(rg(RgMode::Track, 0, true), album_only),
        1.0 / 0.95
    ));
    assert_eq!(
        replay_gain(rg(RgMode::Album, 0, true), ReplayGain::default()),
        ONE
    );
    assert_eq!(replay_gain(RgSettings::OFF, tags), ONE);
}

#[test]
fn a_band_matches_its_design() {
    // The design the DSP runs is neo-eq's, band for band, in order.
    let mut gains = [0; 31];
    gains[3] = 45;
    gains[20] = -70;
    let d = Design::new(&eq(gains, Preamp::Fixed(0)), 96000);
    assert_eq!(d.active, 2);
    assert_eq!(d.bands[0], design(&BANDS[3], 45, 96000));
    assert_eq!(d.bands[1], design(&BANDS[20], -70, 96000));
    assert_eq!(d.preamp, ONE);
}
