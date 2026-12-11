//! Core 1's last stage (`dsp::Limiter`, the model of
//! `core1/runtime/limit.c`): the look-ahead limiter keeps a boosted signal
//! under full scale without clipping and recovers to unity, a signal under
//! the ceiling and the bypass stay bit for bit, and the dither has the
//! statistics of TPDF dither and repeats from its seed.

use neo_link::Format;
use neo_playback::dsp::{Design, Dsp, EqSettings, LIM_ONE, Limiter, Preamp, to_q28};

fn format(rate: u32, bits: u8) -> Format {
    Format {
        rate,
        channels: 2,
        bits,
    }
}

/// A 1 kHz sine at `peak` (of the 24-bit scale), `ms` long, packed.
fn sine(rate: u32, bits: u8, peak: f64, ms: u32) -> Vec<u8> {
    let frames = rate * ms / 1000;
    let size = usize::from(bits / 8);
    let mut pcm = Vec::new();
    for n in 0..frames {
        let x = peak * (2.0 * std::f64::consts::PI * 1000.0 * f64::from(n) / f64::from(rate)).sin();
        let v = if bits == 16 {
            (x / 256.0).round() as i32
        } else {
            x.round() as i32
        };
        for _ in 0..2 {
            pcm.extend_from_slice(&v.to_le_bytes()[..size]);
        }
    }
    pcm
}

const FULL: f64 = 8_388_607.0;

/// The chain at a fixed preamp of `tenths` dB and nothing else.
fn boosted(tenths: i16) -> Dsp {
    let design = Design::new(
        &EqSettings {
            enabled: true,
            gains: [0; 31],
            preamp: Preamp::Fixed(tenths),
        },
        48000,
    );
    let mut dsp = Dsp::new();
    dsp.set_bands(&design);
    dsp.set_gain(to_q28(design.preamp));
    dsp
}

fn samples(pcm: &[u8], bits: u8) -> Vec<i32> {
    let size = usize::from(bits / 8);
    pcm.chunks_exact(size)
        .map(|s| {
            if size == 2 {
                i32::from(i16::from_le_bytes([s[0], s[1]]))
            } else {
                i32::from_le_bytes([0, s[0], s[1], s[2]]) >> 8
            }
        })
        .collect()
}

/// Core 1's output for one stream.
fn core1(dsp: &mut Dsp, lim: &mut Limiter, pcm: &[u8], f: Format) -> Vec<u8> {
    let mut out = Vec::new();
    lim.open(f.rate, 256);
    lim.run(dsp, pcm, f, true, &mut |b| out.extend_from_slice(b));
    out
}

#[test]
fn a_boosted_full_scale_sine_stays_under_full_scale() {
    for (rate, bits) in [(48000, 24), (44100, 16), (192000, 24), (96000, 16)] {
        let f = format(rate, bits);
        let pcm = sine(rate, bits, FULL, 300);
        let (mut dsp, mut lim) = (boosted(120), Limiter::new());
        let out = core1(&mut dsp, &mut lim, &pcm, f);
        assert_eq!(out.len(), pcm.len(), "{rate} Hz: as many frames out as in");
        let full = if bits == 16 { 32767 } else { 8_388_607 };
        let got = samples(&out, bits);
        // Full scale is -full - 1; the dither may reach +full at most.
        let peak = got.iter().map(|v| v.abs()).max().unwrap();
        assert!(
            peak <= full,
            "{rate} Hz {bits}-bit: a sample reached full scale ({peak})"
        );
        assert_eq!(lim.clamped, 0, "{rate} Hz: the final saturation acted");
        // The limiter, not a clip: about -12 dB of gain, and the tone
        // comes out near the ceiling once the gain has settled.
        let db = 20.0 * (f64::from(lim.lowest) / f64::from(LIM_ONE)).log10();
        assert!(
            (-12.2..-11.8).contains(&db),
            "{rate} Hz: lowest gain {db:.2} dB"
        );
        let settled = &got[got.len() / 2..];
        let top = *settled.iter().max().unwrap();
        assert!(top > full * 99 / 100, "{rate} Hz: settled peak {top}");
        eprintln!(
            "{rate} Hz {bits}-bit: +12 dB on a full-scale sine, peak {peak} of {full}, \
             lowest gain {db:.2} dB, look-ahead {} frames",
            lim.look()
        );
    }
}

#[test]
fn the_gain_recovers_and_the_quiet_part_passes_as_the_chain_gives_it() {
    let (rate, bits) = (48000, 24);
    let f = format(rate, bits);
    let mut pcm = sine(rate, bits, FULL, 200);
    let quiet = sine(rate, bits, FULL / 10.0, 600);
    pcm.extend_from_slice(&quiet);
    let (mut dsp, mut lim) = (boosted(120), Limiter::new());
    lim.open(rate, 256);
    let mut chain = Vec::new();
    let mut probe = boosted(120);
    probe.filter(&pcm, f, |y| chain.push(y));
    let mut out = Vec::new();
    let mut gains = Vec::new();
    dsp.filter(&pcm, f, |x| {
        if let Some(y) = lim.push(x, f) {
            out.push(y);
        }
        gains.push(lim.gain());
    });
    let loud = (rate / 5) as usize;
    // Back at unity within 400 ms of the loud part's end, and for good.
    let back = gains[loud..].iter().position(|&g| g == LIM_ONE).unwrap() + loud;
    assert!(
        back - loud < rate as usize,
        "unity {} ms after",
        (back - loud) * 1000 / rate as usize
    );
    // Within 0.1 dB much sooner.
    let near = gains[loud..]
        .iter()
        .position(|&g| g > LIM_ONE / 1000 * 988)
        .unwrap();
    assert!(
        near < rate as usize / 5,
        "within 0.1 dB {} ms after",
        near * 1000 / rate as usize
    );
    assert!(gains[back..].iter().all(|&g| g == LIM_ONE));
    // From then on each sample is the chain's, dithered: within one LSB.
    let look = lim.look() as usize;
    for (i, y) in out.iter().enumerate().skip(back + 1) {
        for ch in 0..2 {
            let x = chain[i - look][ch];
            assert!((y[ch] - x).abs() <= 1, "frame {i}: {} against {x}", y[ch]);
        }
    }
    eprintln!(
        "gain within 0.1 dB {} ms and back to unity {} ms after the loud part, every later \
         sample within one LSB of the chain",
        near * 1000 / rate as usize,
        (back - loud) * 1000 / rate as usize
    );
}

#[test]
fn under_the_ceiling_the_limiter_changes_nothing_but_the_dither() {
    // -6 dB of preamp on a full-scale tone: processing runs, no peak passes.
    let f = format(44100, 24);
    let pcm = sine(44100, 24, FULL, 200);
    let (mut dsp, mut lim) = (boosted(-60), Limiter::new());
    let out = samples(&core1(&mut dsp, &mut lim, &pcm, f), 24);
    let mut chain = Vec::new();
    boosted(-60).filter(&pcm, f, |y| chain.extend(y));
    assert_eq!(lim.lowest, LIM_ONE);
    // The same dither on the chain's own output: equal bit for bit.
    let mut seed = 0x2545_F491u32;
    let dithered: Vec<i32> = chain
        .iter()
        .map(|&x| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let d = (seed >> 24) as i32 + (seed >> 16 & 0xFF) as i32 - 0xFF;
            (x * 256 + d + 0x80) >> 8
        })
        .collect();
    assert_eq!(out, dithered);
}

#[test]
fn the_bypass_is_bit_for_bit() {
    for f in [format(44100, 16), format(96000, 24)] {
        let pcm = sine(f.rate, f.bits, FULL, 100);
        let (mut dsp, mut lim) = (Dsp::new(), Limiter::new());
        assert!(dsp.is_identity());
        assert_eq!(core1(&mut dsp, &mut lim, &pcm, f), pcm);
    }
}

#[test]
fn a_stream_shorter_than_the_line_comes_out_whole() {
    let f = format(48000, 16);
    let pcm = sine(48000, 16, FULL, 1);
    let (mut dsp, mut lim) = (boosted(60), Limiter::new());
    let out = core1(&mut dsp, &mut lim, &pcm, f);
    assert_eq!(out.len(), pcm.len());
    assert_eq!(lim.held(), 0);
}

/// Errors of `y` against `x` (24-bit scale) in LSBs of the output depth.
fn errors(bits: u8, x: i32, n: usize) -> Vec<f64> {
    let f = format(48000, bits);
    let mut lim = Limiter::new();
    lim.open(48000, 256);
    let lsb = if bits == 16 { 256.0 } else { 1.0 };
    let mut e = Vec::new();
    for _ in 0..n {
        if let Some(y) = lim.push([x, -x], f) {
            e.push(f64::from(y[0]) - f64::from(x) / lsb);
            e.push(f64::from(y[1]) + f64::from(x) / lsb);
        }
    }
    e
}

fn moments(e: &[f64]) -> (f64, f64) {
    let n = e.len() as f64;
    let mean = e.iter().sum::<f64>() / n;
    (
        mean,
        e.iter().map(|v| (v - mean) * (v - mean)).sum::<f64>() / n,
    )
}

#[test]
fn the_dither_is_tpdf_of_one_lsb() {
    // 16-bit output: the 8 bits below the LSB take every fraction. TPDF
    // dither of one LSB makes the error's mean zero and its variance a
    // quarter of an LSB squared (1/6 dither, 1/12 rounding) whatever the
    // fraction, and keeps it within 1.5 LSB.
    for frac in [0, 32, 64, 128, 192, 255] {
        let e = errors(16, 1000 * 256 + frac, 200_000);
        let (mean, var) = moments(&e);
        assert!(mean.abs() < 0.005, "fraction {frac}/256: mean {mean}");
        assert!(
            (var - 0.25).abs() < 0.005,
            "fraction {frac}/256: variance {var}"
        );
        assert!(e.iter().all(|v| v.abs() <= 1.5));
        eprintln!(
            "16-bit, fraction {frac}/256: error mean {mean:+.4} LSB, variance {var:.4} LSB^2"
        );
    }
    // 24-bit output of an integer: -1, 0 or +1, an eighth of the time
    // each way (P(d >= 1/2) for the sum of two uniforms).
    let e = errors(24, 12345, 200_000);
    let up = e.iter().filter(|&&v| v == 1.0).count() as f64 / e.len() as f64;
    let down = e.iter().filter(|&&v| v == -1.0).count() as f64 / e.len() as f64;
    assert!(e.iter().all(|v| v.abs() <= 1.0));
    assert!(
        (up - 0.125).abs() < 0.005 && (down - 0.125).abs() < 0.005,
        "{up} {down}"
    );
    let (mean, var) = moments(&e);
    eprintln!(
        "24-bit, integer: +1 {up:.4}, -1 {down:.4}, mean {mean:+.4}, variance {var:.4} LSB^2"
    );
    // Left and right take independent values: their errors do not correlate.
    let pairs: Vec<(f64, f64)> = e.chunks_exact(2).map(|p| (p[0], p[1])).collect();
    let n = pairs.len() as f64;
    let corr = pairs.iter().map(|(a, b)| a * b).sum::<f64>() / n / var;
    assert!(corr.abs() < 0.02, "correlation {corr}");
}

#[test]
fn the_dither_repeats_from_its_seed() {
    let f = format(48000, 16);
    let pcm = sine(48000, 16, FULL, 50);
    let run = |lim: &mut Limiter| core1(&mut boosted(-30), lim, &pcm, f);
    let mut lim = Limiter::new();
    let first = run(&mut lim);
    let second = run(&mut lim);
    assert_ne!(first, second, "the generator runs on across streams");
    lim.reset();
    assert_eq!(run(&mut lim), first, "a reset starts it again");
}
