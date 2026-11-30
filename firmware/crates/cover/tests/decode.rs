//! Decodes Pillow's JPEGs (tests/gen.py) and compares each with Pillow's
//! own decode, box-filtered to the same size.

use neo_cover::{Error, Host, Scratch, decode};

struct Bytes<'a>(&'a [u8]);

impl Host for Bytes<'_> {
    fn read(&mut self, buf: &mut [u8]) -> usize {
        let n = buf.len().min(self.0.len());
        buf[..n].copy_from_slice(&self.0[..n]);
        self.0 = &self.0[n..];
        n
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
        let (rw, rh) = (
            u16::from_le_bytes([reference[0], reference[1]]),
            u16::from_le_bytes([reference[2], reference[3]]),
        );
        let mut out = vec![0u16; 96 * 96];
        let (w, h) = decode(&mut Bytes(&jpeg), &mut scratch, &mut out, 96).unwrap();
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
        let mean = total as f64 / (f64::from(w) * f64::from(h) * 3.0);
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

#[test]
fn progressive_and_damaged_files_are_refused() {
    let mut scratch = Box::new(Scratch::new());
    let mut out = vec![0u16; 96 * 96];
    let progressive = data("progressive.jpg");
    assert_eq!(
        decode(&mut Bytes(&progressive), &mut scratch, &mut out, 96),
        Err(Error::Unsupported)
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
