//! The player over the real link and the real core-1 programs under
//! Unicorn: a queue of mixed formats and programs plays end to end, and
//! the sink receives every good track's PCM exactly as emu.py decodes it,
//! with joins exact to the sample wherever the format stays the same.
//! Needs `make check` in firmware/core1 first (see neo-core1-emu's docs).

use neo_core1_emu::scenarios::File;
use neo_core1_emu::{Build, Emu, build_dir};
use neo_link::probe::probe;
use neo_link::{Codec, Format, Link, Micros};
use neo_playback::dsp::{Cross, Design, Dsp, EqSettings, LIM_ONE, Limiter, Preamp, UNITY, to_q28};
use neo_playback::{Clock, Engine, Error, Images, Notice, Player, Queue, Sink, Transport};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

#[derive(Clone, Default)]
struct Time(Rc<Cell<Micros>>);

impl Clock for Time {
    fn now(&self) -> Micros {
        self.0.get()
    }
}

#[derive(Debug, PartialEq)]
enum Op {
    Configure(Format),
    Data(Vec<u8>),
    Flush,
}

/// A sink that plays its buffer in emulated real time.
struct TimedSink {
    time: Time,
    capacity: usize,
    state: RefCell<Played>,
    log: Vec<Op>,
}

#[derive(Default)]
struct Played {
    format: Option<Format>,
    pending: usize,
    paused: bool,
    since: Micros,
    underruns: u32,
}

impl TimedSink {
    fn new(time: Time, capacity: usize) -> TimedSink {
        TimedSink {
            time,
            capacity,
            state: RefCell::default(),
            log: Vec::new(),
        }
    }

    /// Plays out what the time since the last call allows.
    fn update(&self) -> std::cell::RefMut<'_, Played> {
        let mut s = self.state.borrow_mut();
        let now = self.time.now();
        if let (Some(f), false) = (s.format, s.paused) {
            let bytes =
                (now - s.since) * u64::from(f.rate) / 1_000_000 * u64::from(f.frame_bytes());
            if bytes > 0 {
                if s.pending > 0 && bytes as usize >= s.pending {
                    s.underruns += 1;
                }
                s.pending = s.pending.saturating_sub(bytes as usize);
                s.since = now;
            }
        } else {
            s.since = now;
        }
        s
    }

    /// Every byte written and not flushed, and the formats around it.
    fn played(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for op in &self.log {
            if let Op::Data(d) = op {
                out.extend_from_slice(d);
            }
        }
        out
    }
}

impl Sink for TimedSink {
    fn configure(&mut self, format: Format) {
        let mut s = self.update();
        assert_eq!(s.pending, 0, "configure with PCM pending");
        s.format = Some(format);
        drop(s);
        self.log.push(Op::Configure(format));
    }
    fn space(&self) -> usize {
        self.capacity - self.update().pending
    }
    fn write(&mut self, pcm: &[u8]) {
        let mut s = self.update();
        assert!(s.pending + pcm.len() <= self.capacity);
        s.pending += pcm.len();
        drop(s);
        match self.log.last_mut() {
            Some(Op::Data(d)) => d.extend_from_slice(pcm),
            _ => self.log.push(Op::Data(pcm.to_vec())),
        }
    }
    fn pending(&self) -> usize {
        self.update().pending
    }
    fn pause(&mut self, paused: bool) {
        self.update().paused = paused;
    }
    fn flush(&mut self) {
        self.update().pending = 0;
        self.log.push(Op::Flush);
    }
    fn set_volume(&mut self, _: u8) {}
}

struct Files(Vec<PathBuf>);

impl Queue for Files {
    type Input = File;
    fn tracks(&self) -> usize {
        self.0.len()
    }
    fn open(&mut self, track: usize) -> Option<(Codec, File)> {
        let data: Rc<[u8]> = std::fs::read(&self.0[track]).ok()?.into();
        let codec = probe(&mut &data[..]).ok()?;
        Some((codec, File { data, bad_at: None }))
    }
}

struct Programs(Build);

impl Images for Programs {
    type Image = File;
    fn image(&mut self, codec: Codec) -> Option<File> {
        let data = self.0.image_for(codec)?.into();
        Some(File { data, bad_at: None })
    }
}

type TestPlayer = Player<Engine<Emu, File, Programs>, TimedSink, Files, Time>;

fn player(names: &[&str], sink_bytes: usize) -> (TestPlayer, Time) {
    let dir = build_dir();
    let build = Build::open(&dir);
    let files = names.iter().map(|n| vector(n)).collect();
    let time = Time::default();
    let engine = Engine::new(Link::new(Emu::new(build.clone())), Programs(build));
    let sink = TimedSink::new(time.clone(), sink_bytes);
    (Player::new(engine, sink, Files(files), time.clone()), time)
}

/// The vector's file, by the manifest's name for it.
fn vector(name: &str) -> PathBuf {
    let dir = build_dir().join("vectors");
    std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.file_stem().unwrap() == name && p.extension().unwrap() != "ref")
        .unwrap_or_else(|| dir.join(name))
}

/// emu.py's PCM for the vector played alone.
fn emu_pcm(name: &str) -> Vec<u8> {
    std::fs::read(build_dir().join("out/emu").join(format!("{name}.raw"))).unwrap()
}

/// Polls the player and runs core 1 until `until` holds or the queue ends.
fn run(
    p: &mut TestPlayer,
    time: &Time,
    notices: &mut Vec<Notice>,
    mut until: impl FnMut(&TestPlayer) -> bool,
) {
    for _ in 0..50_000_000u64 {
        p.poll();
        while let Some(n) = p.event() {
            notices.push(n);
        }
        if until(p) || notices.last() == Some(&Notice::QueueEnded) {
            return;
        }
        let emu = p.core1_mut().link.port_mut();
        emu.run().expect("core 1");
        time.0.set(emu.now());
    }
    panic!("the player never got there");
}

#[test]
#[ignore = "needs firmware/core1/build from `make check`"]
fn a_mixed_queue_plays_with_exact_joins() {
    // (vector, plays): the bad ones are skipped.
    let queue: [(&str, bool); 16] = [
        ("sine_44k1_s16_2ch", true),
        ("flac_44k1_s16_2ch", true),
        ("alac_sine_44k1_s16_2ch", true),
        ("aac_sine_44k1_2ch", true),
        ("aac_noise_44k1_2ch", true),
        ("bad_u8", false),
        ("vorbis_tones_q5_44k1_2ch", true),
        ("bad_not_riff", false),
        ("sweep_48k_s16_2ch", true),
        ("ape_sweep_48k_s16_2ch_c2000", true),
        ("l3_cbr128_44k1_js", true),
        ("l3_cbr320_44k1_st", true),
        ("wma2_tones_44k1_2ch_128k", true),
        ("dsd64_dsf_2ch", true),
        ("opus_tones_128k_2ch", true),
        ("noise_96k_s24_2ch", true),
    ];
    let names: Vec<&str> = queue.iter().map(|q| q.0).collect();
    let (mut p, time) = player(&names, 32 * 1024);
    // A flat EQ is on: the PCM must still equal the decoders' bit for bit.
    p.set_eq(EqSettings {
        enabled: true,
        ..EqSettings::FLAT
    });
    p.play();
    let mut notices = Vec::new();
    run(&mut p, &time, &mut notices, |_| false);
    assert_eq!(p.transport(), Transport::Stopped);

    let mut want = Vec::new();
    for &(name, plays) in &queue {
        if plays {
            want.extend(emu_pcm(name));
        }
    }
    let boots = p.core1_mut().link.port().boots;
    let sink = p.sink();
    let got = sink.played();
    assert_eq!(got.len(), want.len(), "bytes played");
    assert!(
        got == want,
        "PCM differs at byte {:?}",
        got.iter().zip(&want).position(|(a, b)| a != b)
    );

    // One configure per run of one format, each at a track boundary.
    let formats: Vec<Format> = sink
        .log
        .iter()
        .filter_map(|op| match op {
            Op::Configure(f) => Some(*f),
            _ => None,
        })
        .collect();
    let f = |rate, channels, bits| Format {
        rate,
        channels,
        bits,
    };
    assert_eq!(
        formats,
        [
            f(44100, 2, 16),
            f(48000, 2, 16),
            f(44100, 2, 24),
            f(88200, 2, 24),
            f(48000, 2, 16),
            f(96000, 2, 24)
        ]
    );
    assert_eq!(
        p.eq_in_use(),
        (UNITY, 0),
        "a flat EQ hands core 1 nothing to do"
    );

    let started: Vec<usize> = notices
        .iter()
        .filter_map(|n| match n {
            Notice::TrackStarted(t) => Some(*t),
            _ => None,
        })
        .collect();
    let good: Vec<usize> = (0..queue.len()).filter(|&i| queue[i].1).collect();
    assert_eq!(started, good);
    assert!(notices.contains(&Notice::TrackFailed(
        5,
        Error::Decode(neo_link::Status::Unsupported)
    )));
    assert!(notices.contains(&Notice::TrackFailed(7, Error::Unreadable)));
    eprintln!(
        "{} tracks, {} bytes, {boots} program loads, {} times the sink ran dry, {:.1} s emulated",
        good.len(),
        got.len(),
        sink.state.borrow().underruns,
        time.now() as f64 / 1e6
    );
    // wav flac alac mp4 wav (bad_u8) vorbis wav ape mp3 wma dsd opus wav.
    assert_eq!(boots, 13);
}

#[test]
#[ignore = "needs firmware/core1/build from `make check`"]
fn seek_pause_and_next_on_the_real_link() {
    let names = [
        "flac_44k1_s16_2ch",
        "sine_44k1_s16_2ch",
        "flac_48k_s16_1ch_fixed",
    ];
    let (mut p, time) = player(&names, 16 * 1024);
    let mut notices = Vec::new();
    p.play();
    run(&mut p, &time, &mut notices, |p| p.position().1 >= 10_000);
    p.pause();
    let paused_at = p.position();
    let until = time.now() + 200_000;
    run(&mut p, &time, &mut notices, |_| time.now() > until);
    assert_eq!(p.position(), paused_at, "nothing moves while paused");
    p.play();
    p.seek(30_000);
    run(&mut p, &time, &mut notices, |p| {
        p.position().0 == 1 && p.position().1 >= 5_000
    });
    p.next();
    run(&mut p, &time, &mut notices, |_| false);

    // After the last flush before each track: the seek's flush, then next's.
    let sink = p.sink();
    let flushes: Vec<usize> = sink
        .log
        .iter()
        .enumerate()
        .filter(|(_, op)| **op == Op::Flush)
        .map(|(i, _)| i)
        .collect();
    let data_after = |from: usize, to: usize| -> Vec<u8> {
        sink.log[from..to]
            .iter()
            .filter_map(|op| match op {
                Op::Data(d) => Some(d.clone()),
                _ => None,
            })
            .flatten()
            .collect()
    };
    let seek_flush = flushes[flushes.len() - 2];
    let next_flush = flushes[flushes.len() - 1];
    let flac = emu_pcm("flac_44k1_s16_2ch");
    let sine = emu_pcm("sine_44k1_s16_2ch");
    let after_seek = data_after(seek_flush, next_flush);
    let want: Vec<u8> = flac[30_000 * 4..]
        .iter()
        .chain(&sine[..])
        .copied()
        .collect();
    assert!(after_seek.len() >= flac.len() - 30_000 * 4 + 5_000 * 4);
    assert!(
        want.starts_with(&after_seek),
        "after the seek: the flac from frame 30000, then the sine"
    );
    assert_eq!(
        data_after(next_flush, sink.log.len()),
        emu_pcm("flac_48k_s16_1ch_fixed")
    );
    assert_eq!(notices.last(), Some(&Notice::QueueEnded));
}

/// Core 1 runs the EQ (core1/runtime/eq.c and eq_band.S) and the limiter
/// (limit.c): what reaches the sink must equal the Rust model, `Dsp` then
/// `Limiter`, on emu.py's PCM, word for word. Every band at +12 or -12 dB
/// and a +6 dB preamp drive the cascade into its saturation and the
/// limiter far past its ceiling, and no sample reaches full scale; the
/// state runs on across a program reload of one format (WAV to FLAC) and
/// starts afresh at a change of format; each stream ends with the frames
/// the limiter held.
#[test]
#[ignore = "needs firmware/core1/build from `make check`"]
fn core_1_filters_as_the_model_does() {
    let mut gains = [0i16; 31];
    for (i, g) in gains.iter_mut().enumerate() {
        *g = if i % 3 == 2 { -120 } else { 120 };
    }
    let eq = EqSettings {
        enabled: true,
        gains,
        preamp: Preamp::Fixed(60),
    };
    let lowest = filters_as_the_model(eq, Cross::Off);
    assert!(lowest < LIM_ONE / 2, "the limiter never worked hard");
    // The crossfeed after the EQ, driven as hard.
    filters_as_the_model(eq, Cross::Strong);
}

/// The crossfeed with the EQ off, over the same queue: the stereo tracks
/// cross as the model does, and the mono one passes as given.
#[test]
#[ignore = "needs firmware/core1/build from `make check`"]
fn core_1_crosses_as_the_model_does() {
    filters_as_the_model(EqSettings::FLAT, Cross::Medium);
}

/// Plays a queue through core 1 with `eq` and `cross` and checks every
/// word against the model; the limiter's lowest gain.
fn filters_as_the_model(eq: EqSettings, cross: Cross) -> i32 {
    let f = |rate, channels, bits| Format {
        rate,
        channels,
        bits,
    };
    let queue = [
        ("noise_96k_s24_2ch", f(96000, 2, 24)),
        ("sine_44k1_s16_2ch", f(44100, 2, 16)),
        ("flac_44k1_s16_2ch", f(44100, 2, 16)),
        // Raised to 44.1 kHz on core 1, before the EQ: emu.py's raised PCM.
        ("aac_mono_22k05_1ch", f(44100, 1, 16)),
    ];
    let names: Vec<&str> = queue.iter().map(|q| q.0).collect();
    let (mut p, time) = player(&names, 32 * 1024);
    p.set_eq(eq);
    p.set_crossfeed(cross);
    p.play();
    let mut notices = Vec::new();
    run(&mut p, &time, &mut notices, |_| false);
    assert!(!notices.iter().any(|n| matches!(n, Notice::TrackFailed(..))));

    let mut want = Vec::new();
    let mut dsp = Dsp::new();
    dsp.set_crossfeed(cross.level());
    let mut lim = Limiter::new();
    let mut last = None;
    let mut full_scale = 0;
    for &(name, format) in &queue {
        if last != Some(format) {
            dsp.reset();
            lim.reset();
            last = Some(format);
        }
        let design = Design::new(&eq, format.rate);
        dsp.set_bands(&design);
        dsp.set_gain(to_q28(design.preamp));
        // The mp4 program's line holds 128 frames.
        lim.open(format.rate, if name.starts_with("aac") { 128 } else { 256 });
        let mut pcm = Vec::new();
        let source = if name.starts_with("aac") {
            emu_pcm(&format!("raise_{name}"))
        } else {
            emu_pcm(name)
        };
        lim.run(&mut dsp, &source, format, true, &mut |b| {
            pcm.extend_from_slice(b)
        });
        let bytes = usize::from(format.bits / 8);
        full_scale += pcm
            .chunks_exact(bytes)
            .filter(|s| s[bytes - 1] == 0x80 && s[..bytes - 1].iter().all(|&b| b == 0))
            .count();
        want.extend(pcm);
    }
    let got = p.sink().played();
    assert_eq!(got.len(), want.len(), "bytes played");
    assert!(
        got == want,
        "PCM differs from the model at byte {:?}",
        got.iter().zip(&want).position(|(a, b)| a != b)
    );
    // -1 - max is full scale; the dither may reach max itself.
    assert_eq!(full_scale, 0, "samples at full scale");
    assert_eq!(lim.clamped, 0, "the final saturation acted");
    eprintln!(
        "{} bytes through the EQ, the crossfeed ({cross:?}) and the limiter on core 1 equal the model; none at full \
         scale, the gain down to {:.1} dB",
        got.len(),
        20.0 * (f64::from(lim.lowest) / f64::from(LIM_ONE)).log10()
    );
    lim.lowest
}
