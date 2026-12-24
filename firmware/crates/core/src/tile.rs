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
fn sample(pixels: &[u16], (w, h): (usize, usize), to: usize, x: usize, y: usize) -> [i32; 3] {
    let side = w.min(h);
    let (left, top) = ((w - side) / 2, (h - side) / 2);
    // 1/256 of a pixel, the middle of the tile's pixel.
    let place = |d: usize| {
        let at = ((2 * d + 1) * side * 128 / to).saturating_sub(128);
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
pub fn encode(pixels: &[u16], size: (usize, usize), row: usize, out: &mut [u8; BYTES]) -> bool {
    encode_square(pixels, size, row, out)
}

/// As [`encode`], a square of `across` blocks, `across * across * 8` bytes.
#[inline(never)]
pub fn encode_square(pixels: &[u16], (w, h): (usize, usize), row: usize, out: &mut [u8]) -> bool {
    let across = (out.len() / 8).isqrt();
    if w == 0 || h == 0 || pixels.len() < w * h || row >= across {
        return false;
    }
    for (bx, block) in out[row * across * 8..][..across * 8]
        .chunks_exact_mut(8)
        .enumerate()
    {
        let px: [[i32; 3]; 16] = core::array::from_fn(|i| {
            sample(pixels, (w, h), 4 * across, 4 * bx + i % 4, 4 * row + i / 4)
        });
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

/// The most blocks a row has: a sleeve's ([`SLEEVE`]).
pub const WIDEST: usize = SLEEVE;

/// The shelf's cover: 144 x 144 pixels, and its spine, the cover's middle
/// 8 columns, 112 rows of them. So a spine that opens to its cover shows
/// more of the same picture, pixel for pixel.
pub const SLEEVE: usize = 36;
pub const SLEEVE_BYTES: usize = SLEEVE * SLEEVE * 8;
pub const SPINE: (usize, usize) = (2, 28);
pub const SPINE_BYTES: usize = SPINE.0 * SPINE.1 * 8;

/// Copies the spine out of a cover's blocks.
pub fn spine(sleeve: &[u8; SLEEVE_BYTES], out: &mut [u8; SPINE_BYTES]) {
    let wide = SPINE.0 * 8;
    let left = (SLEEVE - SPINE.0) / 2 * 8;
    let top = (SLEEVE - SPINE.1) / 2;
    for (row, to) in sleeve
        .chunks_exact(SLEEVE * 8)
        .skip(top)
        .zip(out.chunks_exact_mut(wide))
    {
        to.copy_from_slice(&row[left..left + wide]);
    }
}

/// Rows of blocks.
pub const ROWS: usize = BLOCKS;

/// The colours the blocks of one row choose from, kept for its four rows
/// of pixels: mixing them is most of the work.
pub struct Colours {
    row: usize,
    /// Of 256, how much of its light each colour keeps.
    shade: u16,
    four: [[u16; 4]; WIDEST],
}

impl Default for Colours {
    fn default() -> Self {
        Self::shaded(256)
    }
}

impl Colours {
    /// With `shade` of 256 of the picture's light.
    pub fn shaded(shade: u16) -> Self {
        Colours {
            row: usize::MAX,
            shade,
            four: [[0; 4]; WIDEST],
        }
    }
}

/// Pixels from `x` on of the tile's row `y`, as many as `out` holds.
/// `colours` starts as its default and stays with one tile.
#[inline]
pub fn row(tile: &[u8], y: usize, x: usize, colours: &mut Colours, out: &mut [u16]) {
    row_of(tile, BLOCKS, y, x, colours, out);
}

/// As [`row`], of a picture `across` blocks wide.
#[inline]
pub fn row_of(
    tile: &[u8],
    across: usize,
    y: usize,
    x: usize,
    colours: &mut Colours,
    out: &mut [u16],
) {
    let blocks = tile[y / 4 * across * 8..][..across * 8].chunks_exact(8);
    if colours.row != y / 4 {
        colours.row = y / 4;
        for (four, b) in colours.four.iter_mut().zip(blocks.clone()) {
            let end = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
            *four = choices(end(0), end(2));
            if colours.shade < 256 {
                let s = i32::from(colours.shade);
                *four = four.map(|c| whole(parts(c).map(|v| (v * s) >> 8)));
            }
        }
    }
    let mut blocks = blocks.zip(&colours.four).skip(x / 4);
    let four_of = |(b, four): (&[u8], &[u16; 4])| {
        let bits = usize::from(b[4 + y % 4]);
        [
            four[bits & 3],
            four[bits >> 2 & 3],
            four[bits >> 4 & 3],
            four[bits >> 6 & 3],
        ]
    };
    // The end of a block that `x` is inside of, then whole blocks.
    let mut out = out;
    if !x.is_multiple_of(4)
        && let Some(block) = blocks.next()
    {
        let px = four_of(block);
        let n = (4 - x % 4).min(out.len());
        let (head, rest) = out.split_at_mut(n);
        head.copy_from_slice(&px[x % 4..][..n]);
        out = rest;
    }
    for (to, block) in out.chunks_mut(4).zip(blocks) {
        let px = four_of(block);
        if let Ok(to) = <&mut [u16; 4]>::try_from(&mut *to) {
            *to = px;
        } else {
            to.copy_from_slice(&px[..to.len()]);
        }
    }
}
