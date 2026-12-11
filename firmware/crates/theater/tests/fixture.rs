//! The theater colours must equal CE's references on every fixture record.
//! `tools/gen_fixture.py --check` keeps the fixture current.

use neo_theater::{ByteOrder, Theme, TopAverage, ground, progress_columns};

const FIXTURE: &str = include_str!("fixture.txt");

struct SplitMix(u64);

impl SplitMix {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

/// Mirrors case() in tools/gen_fixture.py.
fn pixels(seed: u64) -> (u32, u32, ByteOrder, Vec<Vec<u8>>) {
    let mut rng = SplitMix(seed);
    let width = 1 + (rng.next() % 48) as u32;
    let height = 1 + (rng.next() % 64) as u32;
    let order = if rng.next() & 1 == 1 {
        ByteOrder::Big
    } else {
        ByteOrder::Little
    };
    let palette = rng.next() % 4;
    let pick = [rng.next() as u16, rng.next() as u16];
    let rows = (0..height.div_ceil(3))
        .map(|_| {
            (0..width)
                .flat_map(|_| {
                    let mut word = rng.next() as u16;
                    match palette {
                        1 => word &= 0x39E7,
                        2 => word |= 0xC618,
                        3 => word = pick[usize::from(word & 1)],
                        _ => {}
                    }
                    match order {
                        ByteOrder::Big => word.to_be_bytes(),
                        ByteOrder::Little => word.to_le_bytes(),
                    }
                })
                .collect()
        })
        .collect();
    (width, height, order, rows)
}

fn hex(field: &str) -> u16 {
    u16::from_str_radix(field, 16).unwrap()
}

#[test]
fn averages_and_grounds_match_ce() {
    let mut checked = 0;
    for line in FIXTURE.lines().filter(|line| line.starts_with("avg ")) {
        let f: Vec<&str> = line.split(' ').collect();
        let (width, height, order, rows) = pixels(f[1].parse().unwrap());
        assert_eq!(
            (width, height),
            (f[2].parse().unwrap(), f[3].parse().unwrap())
        );
        assert_eq!(order == ByteOrder::Big, f[4] == "be");
        let mut average = TopAverage::new(width, height, order).unwrap();
        for row in &rows {
            assert!(average.push_row(row));
        }
        assert!(
            !average.push_row(&rows[0]),
            "{line}: a row past the top third"
        );
        let rgb = average.finish().unwrap();
        let want: Vec<u8> = f[5..8].iter().map(|v| v.parse().unwrap()).collect();
        assert_eq!(rgb.to_vec(), want, "{line}");
        assert_eq!(ground(rgb, Theme::Dark), hex(f[8]), "{line}");
        assert_eq!(ground(rgb, Theme::Light), hex(f[9]), "{line}");
        checked += 1;
    }
    assert_eq!(checked, 300);
}

#[test]
fn progress_columns_match_ce() {
    let mut checked = 0;
    for line in FIXTURE.lines().filter(|line| line.starts_with("bar ")) {
        let f: Vec<u16> = line.split(' ').skip(1).map(hex).collect();
        let columns = progress_columns(f[0]);
        assert_eq!(columns.played.as_slice(), &f[1..7], "{line}");
        assert_eq!(columns.unplayed.as_slice(), &f[7..13], "{line}");
        checked += 1;
    }
    assert_eq!(checked, 207);
}

/// test_frame_average.c, case by case.
#[test]
fn ce_frame_average_cases() {
    let red = [0x00, 0xf8, 0x00, 0xf8, 0x00, 0xf8];
    let blue = [0x1f, 0x00, 0x1f, 0x00, 0x1f, 0x00];
    let be = [0xf8, 0x00, 0x00, 0x1f];
    // For height 4, two rows are needed; lower rows must never be fed.
    let mut state = TopAverage::new(3, 4, ByteOrder::Little).unwrap();
    assert!(state.push_row(&red));
    assert_eq!(state.finish(), None);
    assert!(!state.push_row(&blue[..blue.len() - 1]));
    assert_eq!(state.rows_seen(), 1);
    assert!(state.push_row(&blue));
    assert!(!state.push_row(&red));
    assert_eq!(state.finish(), Some([128, 0, 128]));
    let mut state = TopAverage::new(2, 1, ByteOrder::Big).unwrap();
    assert!(state.push_row(&be));
    assert_eq!(state.finish(), Some([128, 0, 128]));
    assert!(TopAverage::new(0, 1, ByteOrder::Little).is_none());
    assert!(TopAverage::new(1, 0, ByteOrder::Little).is_none());
    // C's big_endian == 2 rejection has no Rust form: ByteOrder has two values.
}

#[test]
fn no_row_cap_and_no_overflow() {
    // CE's gap tail stops at 64 rows; a 600-tall cover needs all 200.
    let mut state = TopAverage::new(600, 600, ByteOrder::Little).unwrap();
    assert_eq!(state.rows_needed(), 200);
    let white = [0xff; 1200];
    for _ in 0..200 {
        assert!(state.push_row(&white));
    }
    assert_eq!(state.finish(), Some([255, 255, 255]));
    assert!(TopAverage::new(u32::MAX, u32::MAX, ByteOrder::Little).is_none());
    assert!(TopAverage::new(u32::MAX, 3, ByteOrder::Little).is_some());
}
