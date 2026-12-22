//! The album grid's small covers: 72 x 72 pixels in 2,592 bytes, a quarter
//! of their RGB565, so the ones on screen fit in RAM and one is a short
//! read of the card.
//!
//! The picture is 18 x 18 blocks of 4 x 4 pixels, row by row, 8 bytes each:
//! two RGB565 colours, then 2 bits a pixel, row by row from the lowest,
//! that take the first colour (0), the second (1), or a third (2) or two
//! thirds (3) of the way from the first to the second.

/// Pixels on a side.
pub const SIDE: usize = 72;
const BLOCKS: usize = SIDE / 4;
pub const BYTES: usize = BLOCKS * BLOCKS * 8;

fn parts(p: u16) -> [i32; 3] {
    [p >> 11, p >> 5 & 63, p & 31].map(i32::from)
}

fn whole([r, g, b]: [i32; 3]) -> u16 {
    (r << 11 | g << 5 | b) as u16
}

/// The four colours a block's pixels choose from.
#[inline(always)]
fn choices(a: u16, b: u16) -> [u16; 4] {
    let (x, y) = (parts(a), parts(b));
    let mix = |i: usize, j: i32| (x[i] * (3 - j) + y[i] * j + 1) / 3;
    let at = |j: i32| whole([mix(0, j), mix(1, j), mix(2, j)]);
    [a, b, at(1), at(2)]
}

/// Pixel (x, y) of the tile a `w` x `h` picture makes: its middle square,
/// scaled between the four pixels around each point.
fn sample(pixels: &[u16], (w, h): (usize, usize), x: usize, y: usize) -> [i32; 3] {
    let side = w.min(h);
    let (left, top) = ((w - side) / 2, (h - side) / 2);
    // 1/256 of a pixel, the middle of the tile's pixel.
    let place = |d: usize| {
        let at = ((2 * d + 1) * side * 128 / SIDE).saturating_sub(128);
        let near = (at / 256).min(side - 1);
        (near, (near + 1).min(side - 1), (at % 256) as i32)
    };
    let ((x0, x1, fx), (y0, y1, fy)) = (place(x), place(y));
    let of = |x: usize, y: usize| parts(pixels[(top + y) * w + left + x]);
    let (a, b, c, d) = (of(x0, y0), of(x1, y0), of(x0, y1), of(x1, y1));
    core::array::from_fn(|i| {
        let up = a[i] * (256 - fx) + b[i] * fx;
        let down = c[i] * (256 - fx) + d[i] * fx;
        (up * (256 - fy) + down * fy + 0x8000) >> 16
    })
}

/// Makes the tile of a `w` x `h` RGB565 picture, a row of blocks at a time:
/// `row` counts to [`ROWS`]. False for a picture without its pixels.
#[inline(never)]
pub fn encode(pixels: &[u16], (w, h): (usize, usize), row: usize, out: &mut [u8; BYTES]) -> bool {
    if w == 0 || h == 0 || pixels.len() < w * h || row >= ROWS {
        return false;
    }
    for (bx, block) in out[row * BLOCKS * 8..][..BLOCKS * 8]
        .chunks_exact_mut(8)
        .enumerate()
    {
        let px: [[i32; 3]; 16] =
            core::array::from_fn(|i| sample(pixels, (w, h), 4 * bx + i % 4, 4 * row + i / 4));
        // The ends of the line the block's colours lie along, near enough:
        // the pixels furthest each way along how each part moves with green.
        let mid: [i32; 3] = core::array::from_fn(|c| px.iter().map(|p| p[c]).sum::<i32>());
        let mut lean = [0i32; 3];
        for p in &px {
            let d: [i32; 3] = core::array::from_fn(|c| 16 * p[c] - mid[c]);
            let sign = if d[1] + d[0] + d[2] < 0 { -1 } else { 1 };
            for c in 0..3 {
                lean[c] += sign * d[c];
            }
        }
        let far = |p: &[i32; 3]| {
            // Green has a bit more than the others.
            2 * lean[0] * p[0] + lean[1] * p[1] / 2 + 2 * lean[2] * p[2]
        };
        let (mut lo, mut hi) = (px[0], px[0]);
        for p in &px {
            if far(p) < far(&lo) {
                lo = *p;
            }
            if far(p) > far(&hi) {
                hi = *p;
            }
        }
        // A sixteenth in from each end, where most pixels are nearer.
        let inset: [i32; 3] = core::array::from_fn(|c| (hi[c] - lo[c]) / 16);
        let (a, b) = (
            whole(core::array::from_fn(|c| lo[c] + inset[c])),
            whole(core::array::from_fn(|c| hi[c] - inset[c])),
        );
        let four = choices(a, b).map(parts);
        let mut bits = 0u32;
        for (i, p) in px.iter().enumerate() {
            let off = |q: &[i32; 3]| {
                let d: [i32; 3] = core::array::from_fn(|c| p[c] - q[c]);
                4 * d[0] * d[0] + d[1] * d[1] + 4 * d[2] * d[2]
            };
            let best = (0..4).min_by_key(|&k| off(&four[k])).unwrap_or(0);
            bits |= (best as u32) << (2 * i);
        }
        block[..2].copy_from_slice(&a.to_le_bytes());
        block[2..4].copy_from_slice(&b.to_le_bytes());
        block[4..].copy_from_slice(&bits.to_le_bytes());
    }
    true
}

/// Rows of blocks.
pub const ROWS: usize = BLOCKS;

/// Pixels from `x` on of the tile's row `y`, as many as `out` holds.
#[inline]
pub fn row(tile: &[u8], y: usize, x: usize, out: &mut [u16]) {
    let blocks = &tile[y / 4 * BLOCKS * 8..][..BLOCKS * 8];
    let (mut x, mut done) = (x, 0);
    while done < out.len() && x < SIDE {
        let b = &blocks[x / 4 * 8..][..8];
        let four = choices(
            u16::from_le_bytes([b[0], b[1]]),
            u16::from_le_bytes([b[2], b[3]]),
        );
        let bits = b[4 + y % 4] >> (2 * (x % 4));
        let n = (4 - x % 4).min(out.len() - done);
        for (i, p) in out[done..done + n].iter_mut().enumerate() {
            *p = four[usize::from(bits >> (2 * i) & 3)];
        }
        (x, done) = (x + n, done + n);
    }
}
