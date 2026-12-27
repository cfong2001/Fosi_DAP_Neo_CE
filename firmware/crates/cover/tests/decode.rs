//! Decodes Pillow's JPEGs (tests/gen.py) and compares each with Pillow's
//! own decode, box-filtered to the same size; and decodes them in slices.

use neo_cover::{Decoder, Error, Host, Scratch, WORK, decode};

struct Bytes<'a>(&'a [u8]);

impl Host for Bytes<'_> {
    fn read(&mut self, buf: &mut [u8]) -> usize {
        let n = buf.len().min(self.0.len());
        buf[..n].copy_from_slice(&self.0[..n]);
        self.0 = &self.0[n..];
        n
    }
}

/// A host that ends a slice after every `every` units of work.
struct Sliced<'a> {
    bytes: Bytes<'a>,
    every: u32,
    n: u32,
}

impl Host for Sliced<'_> {
    fn read(&mut self, buf: &mut [u8]) -> usize {
        self.bytes.read(buf)
    }

    fn more(&mut self) -> bool {
        self.n += 1;
        !self.n.is_multiple_of(self.every)
    }
}

fn data(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/data/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// Pixels of the JPEG's frame, from its SOF0 header.
fn jpeg_pixels(jpeg: &[u8]) -> usize {
    let at = jpeg.windows(2).position(|w| w == [0xFF, 0xC0]).unwrap();
    let h = usize::from(u16::from_be_bytes([jpeg[at + 5], jpeg[at + 6]]));
    let w = usize::from(u16::from_be_bytes([jpeg[at + 7], jpeg[at + 8]]));
    w * h
}

fn rgb(p: u16) -> [i32; 3] {
    let c = |v: u16, max: i32| i32::from(v) * 255 / max;
    [c(p >> 11, 31), c(p >> 5 & 63, 63), c(p & 31, 31)]
}

#[test]
fn baseline_jpegs_match_pillow() {
    let mut scratch = Box::new(Scratch::new());
    for name in ["q420_restart", "q444_small", "q422_wide", "gray", "large"] {
        let jpeg = data(&format!("{name}.jpg"));
        let reference = data(&format!("{name}.ref"));
        let mut out = vec![0u16; 96 * 96];
        let size = decode(&mut Bytes(&jpeg), &mut scratch, &mut out, 96).unwrap();
        let (mean, worst) = compare(name, &out, size);
        println!("{name}: {size:?}, mean {mean:.2}, worst {worst}");
        // Decoded whole, within a few levels everywhere. Reduced in the
        // DCT's blocks first, the box falls on block edges rather than
        // Pillow's, and chroma at the synthetic hard edges differs more.
        let (mean_max, worst_max) = if reference.len() == 4 + jpeg_pixels(&jpeg) * 3 {
            (2.5, 16)
        } else {
            (9.0, 255)
        };
        assert!(
            mean < mean_max && worst <= worst_max,
            "{name}: mean {mean:.2}, worst {worst}"
        );
    }
}

/// Mean and worst channel difference from a reference (`.ref`), after
/// checking the size.
fn compare(name: &str, out: &[u16], (w, h): (u16, u16)) -> (f64, i32) {
    let reference = data(&format!("{name}.ref"));
    let (rw, rh) = (
        u16::from_le_bytes([reference[0], reference[1]]),
        u16::from_le_bytes([reference[2], reference[3]]),
    );
    assert_eq!((w, h), (rw, rh), "{name}");
    let (mut total, mut worst) = (0i64, 0);
    for (i, p) in out[..usize::from(w) * usize::from(h)].iter().enumerate() {
        let want = &reference[4 + 3 * i..4 + 3 * i + 3];
        for (got, want) in rgb(*p).iter().zip(want) {
            let d = (got - i32::from(*want)).abs();
            total += i64::from(d);
            worst = worst.max(d);
        }
    }
    (total as f64 / (f64::from(w) * f64::from(h) * 3.0), worst)
}

/// Pillow's progressive files in focus mode's box, with a cover's buffer:
/// each at the scale tests/gen.py names, near Pillow's own decode.
#[test]
fn progressive_jpegs_match_pillow() {
    let mut scratch = Box::new(Scratch::new());
    for (name, side, streamed) in [
        ("p420_100", 8, false),
        ("p420_300", 4, false),
        ("p444_200", 4, false),
        ("pgray_120", 8, false),
        ("p420_1000", 1, true),
    ] {
        let jpeg = data(&format!("{name}.jpg"));
        let mut out = vec![0u16; 190 * 190];
        let size = decode(&mut Bytes(&jpeg), &mut scratch, &mut out, 190).unwrap();
        assert_eq!(
            (scratch.decoder.block_side(), scratch.decoder.streamed()),
            (side, streamed),
            "{name}"
        );
        let (mean, worst) = compare(name, &out, size);
        println!("{name}: {size:?}, mean {mean:.2}, worst {worst}");
        // AC keeps its first scan's precision, Pillow refines it; at an
        // eighth, 4:2:0 chroma is one sample a 16 x 16 square.
        assert!(
            mean < 9.0 && worst <= 128,
            "{name}: mean {mean:.2}, worst {worst}"
        );
    }
}

/// Each 8 x 8 block goes straight to the smallest side that leaves the
/// output size: a picture 8 times the box never runs a full IDCT.
#[test]
fn blocks_reduce_to_the_output() {
    let mut scratch = Box::new(Scratch::new());
    for (name, max, side) in [
        ("large", 96, 1),
        ("large", 190, 2),
        ("q420_restart", 96, 4),
        ("q420_restart", 190, 8),
        ("q422_wide", 96, 2),
    ] {
        let jpeg = data(&format!("{name}.jpg"));
        let mut out = vec![0u16; usize::from(max) * usize::from(max)];
        decode(&mut Bytes(&jpeg), &mut scratch, &mut out, max).unwrap();
        assert_eq!(scratch.decoder.block_side(), side, "{name} in {max}");
    }
}

/// A decode in slices gives the same pixels as one in a single call,
/// though the words past `work_used` are overwritten between slices.
#[test]
fn slices_give_the_same_pixels() {
    let mut scratch = Box::new(Scratch::new());
    let mut decoder = Box::new(Decoder::new());
    let mut work = vec![0u32; WORK];
    for name in [
        "q420_restart",
        "q444_small",
        "q422_wide",
        "gray",
        "large",
        "p420_100",
        "p420_300",
        "p444_200",
        "pgray_120",
        "p420_1000",
    ] {
        let jpeg = data(&format!("{name}.jpg"));
        let mut whole = vec![0u16; 190 * 190];
        let want = decode(&mut Bytes(&jpeg), &mut scratch, &mut whole, 190).unwrap();
        for every in [1, 3, 7] {
            let mut host = Sliced {
                bytes: Bytes(&jpeg),
                every,
                n: 0,
            };
            let mut out = vec![0u16; 190 * 190];
            decoder.start(190);
            // The caller may use every work word until the first step.
            work.fill(0xDEAD_BEEF);
            let (mut steps, mut used) = (0u32, 0);
            let got = loop {
                let free = decoder.work_used();
                used = used.max(free);
                work[free..].fill(0xA5A5_5A5A ^ steps);
                steps += 1;
                if let Some(size) = decoder.step(&mut host, &mut work, &mut out).unwrap() {
                    break size;
                }
            };
            assert!(!decoder.busy() && decoder.work_used() == 0);
            assert_eq!(got, want, "{name} every {every}");
            let n = usize::from(got.0) * usize::from(got.1);
            assert!(
                out[..n] == whole[..n],
                "{name} every {every}: the pixels differ"
            );
            assert!(
                steps > 2 && used <= WORK,
                "{name}: {steps} steps, {used} words"
            );
        }
    }
}

#[test]
fn progressive_and_damaged_files() {
    let mut scratch = Box::new(Scratch::new());
    let mut out = vec![0u16; 96 * 96];
    let progressive = data("progressive.jpg");
    assert_eq!(
        decode(&mut Bytes(&progressive), &mut scratch, &mut out, 96),
        Ok((64, 64))
    );
    let jpeg = data("q420_restart.jpg");
    assert!(
        decode(
            &mut Bytes(&jpeg[..jpeg.len() / 2]),
            &mut scratch,
            &mut out,
            96
        )
        .is_err()
    );
    assert_eq!(
        decode(&mut Bytes(b"\x89PNG\r\n"), &mut scratch, &mut out, 96),
        Err(Error::Unsupported)
    );
}

/// Found by the cover fuzz target: a 30,920 by 41,070 frame whose scan
/// stops after a few bytes. Without a bound on the zero fill past the
/// marker it decoded zeros for minutes; now it is corrupt at once.
#[test]
fn tall_frame_with_an_empty_scan_is_corrupt() {
    let mut scratch = Box::new(Scratch::new());
    let mut out = vec![0u16; 120 * 120];
    let start = std::time::Instant::now();
    let got = decode(
        &mut Bytes(&data("tall-empty-scan.jpg")),
        &mut scratch,
        &mut out,
        120,
    );
    assert_eq!(got, Err(Error::Corrupt));
    assert!(start.elapsed().as_secs() < 2);
}

/// Decodes a hand-built file of gen.py at full size and compares with the
/// pixels the decoder gave at commit 823c0ed.
fn matches_old_decoder(name: &str) {
    let mut scratch = Box::new(Scratch::new());
    let jpeg = data(&format!("{name}.jpg"));
    let reference = data(&format!("{name}.old"));
    let mut out = vec![0u16; 96 * 96];
    let (w, h) = decode(&mut Bytes(&jpeg), &mut scratch, &mut out, 96).unwrap();
    let mut got = [w, h].to_vec();
    got.extend_from_slice(&out[..usize::from(w) * usize::from(h)]);
    let want: Vec<u16> = reference
        .chunks_exact(2)
        .take(got.len())
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect();
    assert_eq!(got, want, "{name}");
}

/// The player's cover keeps its light through RGB565: over every 4 x 4
/// pixels the average is within a level of 8 bits of the picture's own
/// with the interface's contrast, where plain rounding is off by up to 4.
#[test]
fn a_shown_cover_is_dithered() {
    let mut scratch = Box::new(Scratch::new());
    let jpeg = data("q420_restart.jpg");
    let mut out = vec![0u16; 176 * 176];
    let got = neo_cover::decode_shown(&mut Bytes(&jpeg), &mut scratch, &mut out, 176);
    assert_eq!(got, Ok((176, 176)));
    assert!(scratch.decoder.toned());
    // The fixture's red goes from 0 to 255 across, its green down.
    let mut worst = 0f64;
    for y in (32..144).step_by(4) {
        for x in (32..144).step_by(4) {
            let mut sum = 0f64;
            for (dy, dx) in (0..16).map(|i| (i / 4, i % 4)) {
                sum += f64::from(out[(y + dy) * 176 + x + dx] >> 5 & 63) * 255.0 / 63.0;
            }
            let green = (y as f64 + 2.0) / 176.0 * 255.0;
            worst = worst.max((sum / 16.0 - ((green - 127.5) * 1.2 + 127.5)).abs());
        }
    }
    assert!(worst < 2.5, "{worst}");
    // A picture smaller than the box is left for the interface to fit.
    let jpeg = data("q444_small.jpg");
    let got = neo_cover::decode_shown(&mut Bytes(&jpeg), &mut scratch, &mut out, 176);
    assert_eq!(got, Ok((64, 40)));
    assert!(!scratch.decoder.toned());
}

#[test]
fn luma_sampled_less_than_chroma() {
    matches_old_decoder("luma_h1v1");
    matches_old_decoder("luma_h1v2");
}

#[test]
fn a_table_may_use_the_code_of_all_ones() {
    matches_old_decoder("all_ones");
}

/// The output holds the last cover, which a progressive file's
/// coefficients take the place of.
#[test]
fn a_used_buffer_gives_the_same_pixels() {
    let mut scratch = Box::new(Scratch::new());
    for name in [
        "p420_100",
        "p420_300",
        "p444_200",
        "pgray_120",
        "q444_small",
    ] {
        let jpeg = data(&format!("{name}.jpg"));
        for max in [72u16, 190] {
            let mut run = |before: u16| {
                let mut out = vec![before; 190 * 190];
                let (w, h) = decode(&mut Bytes(&jpeg), &mut scratch, &mut out, max).unwrap();
                out.truncate(usize::from(w) * usize::from(h));
                out
            };
            assert!(run(0) == run(0xAAAA), "{name} in {max}");
        }
    }
}
