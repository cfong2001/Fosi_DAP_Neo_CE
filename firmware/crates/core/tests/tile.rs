use neo_core::tile::{BYTES, Colours, ROWS, SIDE, encode, row};

fn tile(pixels: &[u16], w: usize, h: usize) -> Vec<u8> {
    let mut out = [0u8; BYTES];
    for r in 0..ROWS {
        assert!(encode(pixels, (w, h), r, &mut out));
    }
    out.to_vec()
}

fn decoded(tile: &[u8]) -> Vec<u16> {
    let mut out = vec![0; SIDE * SIDE];
    let mut colours = Colours::default();
    for (y, line) in out.chunks_exact_mut(SIDE).enumerate() {
        row(tile, y, 0, &mut colours, line);
    }
    out
}

fn parts(p: u16) -> [i32; 3] {
    [
        i32::from(p >> 11) * 2,
        i32::from(p >> 5 & 63),
        i32::from(p & 31) * 2,
    ]
}

/// The largest difference of a channel, of 63.
fn off(a: &[u16], b: &[u16]) -> i32 {
    let one = |(a, b): (&u16, &u16)| {
        let (a, b) = (parts(*a), parts(*b));
        (0..3).map(|i| (a[i] - b[i]).abs()).max().unwrap()
    };
    a.iter().zip(b).map(one).max().unwrap()
}

#[test]
fn one_colour_and_two_stay_themselves() {
    for p in [0, 0xFFFF, 0xF800, 0x07E0, 0x001F, 0x8410] {
        assert_eq!(
            decoded(&tile(&vec![p; SIDE * SIDE], SIDE, SIDE)),
            vec![p; SIDE * SIDE]
        );
    }
    // Edges on the blocks' own, and across them.
    for at in [36, 37, 38] {
        let picture: Vec<u16> = (0..SIDE * SIDE)
            .map(|i| if i % SIDE < at { 0x1234 } else { 0xE71C })
            .collect();
        assert!(off(&decoded(&tile(&picture, SIDE, SIDE)), &picture) <= 4);
    }
}

#[test]
fn a_gradient_stays_near() {
    let picture: Vec<u16> = (0..SIDE * SIDE)
        .map(|i| {
            let (x, y) = (i % SIDE, i / SIDE);
            ((x * 31 / 71) << 11 | (y * 63 / 71) << 5 | (31 - x * 31 / 71)) as u16
        })
        .collect();
    let got = off(&decoded(&tile(&picture, SIDE, SIDE)), &picture);
    assert!(got <= 6, "{got}");
}

#[test]
fn the_middle_square_of_any_size_fills_it() {
    // Red left and right of a square, or above and below it.
    for (w, h) in [(72, 40), (40, 72), (1, 1), (3, 70), (200, 90)] {
        let side = w.min(h);
        let (l, t) = ((w - side) / 2, (h - side) / 2);
        let picture: Vec<u16> = (0..w * h)
            .map(|i| {
                let (x, y) = (i % w, i / w);
                let inside = (l..l + side).contains(&x) && (t..t + side).contains(&y);
                if inside { 0x07E0 } else { 0xF800 }
            })
            .collect();
        assert_eq!(decoded(&tile(&picture, w, h)), vec![0x07E0; SIDE * SIDE]);
    }
    assert!(!encode(&[0; 10], (4, 4), 0, &mut [0; BYTES]));
    assert!(!encode(&[0; 16], (4, 4), ROWS, &mut [0; BYTES]));
}

#[test]
fn part_of_a_row_is_that_part() {
    let picture: Vec<u16> = (0..SIDE * SIDE).map(|i| (i * 40503) as u16).collect();
    let tile = tile(&picture, SIDE, SIDE);
    let whole = decoded(&tile);
    for (x, n) in [(0, 1), (1, 70), (5, 3), (71, 1), (30, 42)] {
        for y in [0, 3, 41, 71] {
            let mut part = vec![0; n];
            row(&tile, y, x, &mut Colours::default(), &mut part);
            assert_eq!(part, whole[y * SIDE + x..][..n]);
        }
    }
}
