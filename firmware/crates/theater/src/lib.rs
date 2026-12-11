//! Theater mode colours, ported from CE.
//!
//! The player ground is the average colour of the top third of the cover
//! (`patches/theater/frame_average.c`), mixed 55% toward black in the dark
//! theme or 75% toward paper in the light theme, then quantised to RGB565
//! (`patches/full/build/theater/build_theater.py`). The progress bar is
//! drawn in the inverse of that ground (`bar_recolor` in
//! `patches/player_ui/artwork.c`).
//!
//! CE's gap-tail build samples at most 64 rows because its dedup bitmask
//! has 64 bits. This port has no such cap: it averages every row of the top
//! third.

#![no_std]

/// Byte order of the RGB565 pixels in a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ByteOrder {
    Little,
    Big,
}

/// Streaming average of the top `ceil(height / 3)` rows of an RGB565 image.
/// Feed those rows in order, then call [`TopAverage::finish`]. Nothing is
/// retained between pictures: build a new one for each.
#[derive(Clone, Debug)]
pub struct TopAverage {
    sum: [u64; 3],
    width: u32,
    rows_needed: u32,
    rows_seen: u32,
    order: ByteOrder,
}

impl TopAverage {
    /// `None` for an empty image, or one whose top third holds more than
    /// `u32::MAX` pixels.
    pub fn new(width: u32, height: u32, order: ByteOrder) -> Option<Self> {
        if width == 0 || height == 0 {
            return None;
        }
        let rows_needed = height.div_ceil(3);
        width.checked_mul(rows_needed)?;
        Some(Self {
            sum: [0; 3],
            width,
            rows_needed,
            rows_seen: 0,
            order,
        })
    }

    pub fn rows_needed(&self) -> u32 {
        self.rows_needed
    }

    pub fn rows_seen(&self) -> u32 {
        self.rows_seen
    }

    /// Adds one row of `width` pixels; bytes past them are ignored. Returns
    /// false, changing nothing, when the row is short or the top third is
    /// already complete.
    pub fn push_row(&mut self, row: &[u8]) -> bool {
        let bytes = self.width as usize * 2;
        if self.rows_seen >= self.rows_needed || row.len() < bytes {
            return false;
        }
        for pixel in row[..bytes].chunks_exact(2) {
            let word = match self.order {
                ByteOrder::Little => u16::from_le_bytes([pixel[0], pixel[1]]),
                ByteOrder::Big => u16::from_be_bytes([pixel[0], pixel[1]]),
            };
            for (sum, value) in self.sum.iter_mut().zip(expand(word)) {
                *sum += u64::from(value);
            }
        }
        self.rows_seen += 1;
        true
    }

    /// The rounded per-channel average once every needed row has been fed.
    pub fn finish(&self) -> Option<[u8; 3]> {
        if self.rows_seen != self.rows_needed {
            return None;
        }
        let count = u64::from(self.width) * u64::from(self.rows_seen);
        Some(self.sum.map(|sum| ((sum + count / 2) / count) as u8))
    }
}

/// RGB565 to 8-bit channels, truncating as CE does.
fn expand(word: u16) -> [u32; 3] {
    let word = u32::from(word);
    [
        ((word >> 11) & 31) * 255 / 31,
        ((word >> 5) & 63) * 255 / 63,
        (word & 31) * 255 / 31,
    ]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Theme {
    Dark,
    Light,
}

/// The light theme's paper colour, which the light mix moves toward.
pub const PAPER: [u8; 3] = [242, 237, 230];

/// The player ground for a cover's top-third average.
pub fn ground(average: [u8; 3], theme: Theme) -> u16 {
    let mut mixed = [0u8; 3];
    for ((out, &a), &paper) in mixed.iter_mut().zip(&average).zip(&PAPER) {
        let a = u32::from(a);
        let value = match theme {
            Theme::Dark => (a * 45 + 50) / 100,
            Theme::Light => (a * 25 + u32::from(paper) * 75 + 50) / 100,
        };
        *out = value as u8;
    }
    rgb565(mixed)
}

/// 8-bit channels to RGB565, rounding to nearest.
pub fn rgb565([r, g, b]: [u8; 3]) -> u16 {
    let scale = |value: u8, max: u32| (u32::from(value) * max + 127) / 255;
    ((scale(r, 31) << 11) | (scale(g, 63) << 5) | scale(b, 31)) as u16
}

/// The two 1x6 columns the progress bar is drawn from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProgressColumns {
    pub played: [u16; 6],
    pub unplayed: [u16; 6],
}

/// Played is the inverse of the ground; unplayed sits 3/8 of the way from
/// the ground to the inverse. Rows 0 and 5 are blended halfway into the
/// ground, like stock's antialiased columns. A mid-grey ground inverts to
/// nearly itself, so the bar has little contrast there.
pub fn progress_columns(ground: u16) -> ProgressColumns {
    let inverse = !ground;
    let mid = half(inverse, ground);
    let track = half(mid, half(mid, ground));
    let edge = half(track, ground);
    ProgressColumns {
        played: [mid, inverse, inverse, inverse, inverse, mid],
        unplayed: [edge, track, track, track, track, edge],
    }
}

/// Per-channel average of two RGB565 words. Each channel's low bit is
/// dropped first, so no carry crosses into the next channel.
fn half(a: u16, b: u16) -> u16 {
    ((a & 0xF7DE) >> 1) + ((b & 0xF7DE) >> 1)
}
