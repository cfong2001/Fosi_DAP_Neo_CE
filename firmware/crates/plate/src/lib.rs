//! Draws a city from above its streets, a few columns of the panel at
//! a time: the windows on its map ([`City`]), the eye over it ([`Eye`]) and
//! its lights ([`Shine`]) go in, and pixels come out ([`Plate`]).
//!
//! In its own crate, as it is built for speed and what makes the city
//! (`neo_city`) for size. What runs once a frame is for size here too: only
//! the device's own compiler is new enough to be told. Whole numbers only.

#![no_std]

#[cfg(test)]
extern crate std;

mod column;
pub mod hand;
mod plate;
mod sea;
mod sky;

pub use plate::*;
pub use sea::Swell;

/// Pixels across the panel and down.
pub const WIDTH: usize = 240;
pub const HEIGHT: i32 = 320;
/// The columns of a tile. Two tiles fit where covers are decoded, and it is
/// a multiple of the dither's four.
pub const COLS: usize = 12;
/// Pixels to a unit of the view's depth: 65 degrees across.
pub const FOCAL: i32 = 190;

/// Whole turns are 65,536.
pub type Angle = i32;

/// The sine, 16,384ths, within 30 of it (Bhaskara's fraction).
pub fn sin(a: Angle) -> i32 {
    let half = a & 0x7FFF;
    let q = (half * (0x8000 - half)) >> 18;
    let v = (q << 18) / (5 * 4096 - 4 * q);
    if a & 0x8000 == 0 { v } else { -v }
}

pub fn cos(a: Angle) -> i32 {
    sin(a + 0x4000)
}

/// The directions streets and buildings have, 11.25 degrees apart: 256 times
/// their cosine and sine. The one 8 further is square to it.
pub const WAYS: [[i32; 2]; 16] = [
    [256, 0],
    [251, 50],
    [237, 98],
    [213, 142],
    [181, 181],
    [142, 213],
    [98, 237],
    [50, 251],
    [0, 256],
    [-50, 251],
    [-98, 237],
    [-142, 213],
    [-181, 181],
    [-213, 142],
    [-237, 98],
    [-251, 50],
];

pub const fn hash(mut x: u32) -> u32 {
    x = (x ^ x >> 15).wrapping_mul(0x2C1B_3C6D);
    x = (x ^ x >> 12).wrapping_mul(0x297A_2D39);
    x ^ x >> 15
}

/// A colour of 8 bits a part.
pub type Rgb = [u8; 3];

/// `a` with `t` of 256 of the way to `b`.
#[inline(always)]
pub fn mix(a: Rgb, b: Rgb, t: i32) -> Rgb {
    let part = |a: u8, b: u8| {
        let (a, b) = (i32::from(a), i32::from(b));
        (a + (((b - a) * t) >> 8)) as u8
    };
    [part(a[0], b[0]), part(a[1], b[1]), part(a[2], b[2])]
}

#[inline(always)]
pub fn pack([r, g, b]: Rgb) -> u16 {
    u16::from(r >> 3) << 11 | u16::from(g >> 2) << 5 | u16::from(b >> 3)
}

/// A colour with 8 bits a part and room over each: red and blue, green.
#[derive(Clone, Copy)]
struct Wide {
    rb: u32,
    g: u32,
}

impl Wide {
    const fn new([r, g, b]: Rgb) -> Wide {
        Wide {
            rb: (r as u32) << 16 | b as u32,
            g: g as u32,
        }
    }

    /// With `t` of 256 of the way to `b`.
    #[inline(always)]
    const fn to(self, b: Wide, t: u32) -> Wide {
        Wide {
            rb: (self.rb * (256 - t) + b.rb * t) >> 8 & 0x00FF_00FF,
            g: (self.g * (256 - t) + b.g * t) >> 8,
        }
    }

    /// `t` of 256 of its light.
    #[inline(always)]
    const fn dim(self, t: u32) -> Wide {
        Wide {
            rb: (self.rb * t) >> 8 & 0x00FF_00FF,
            g: (self.g * t) >> 8,
        }
    }

    #[inline(always)]
    const fn pack(self) -> u16 {
        (self.rb >> 8 & 0xF800 | self.g << 3 & 0x07E0 | self.rb >> 3 & 0x1F) as u16
    }
}

/// A colour's parts with room between them: green at 21, red at 11, blue at 0.
const SPREAD: u32 = 0x07E0_F81F;

/// A colour with that room.
#[inline(always)]
const fn spread(c: u16) -> u32 {
    (c as u32 | (c as u32) << 16) & SPREAD
}

/// The spread colour `s` with `a` of 32 of its light.
#[inline(always)]
const fn faint(s: u32, a: u32) -> u16 {
    let v = (s * a) >> 5 & SPREAD;
    (v | v >> 16) as u16
}

/// `c` with `a` of 32 of its light.
#[inline(always)]
const fn lit(c: u16, a: u32) -> u16 {
    faint(spread(c), a)
}

/// `a` plus the spread colour `s`, each part held at its most.
#[inline(always)]
const fn add_two(a: u16, s: u32) -> u16 {
    let v = spread(a) + s;
    // What each part carried over becomes its five highest bits.
    let over = v & 0x0801_0020;
    let v = (v | (over - (over >> 5))) & SPREAD;
    (v | v >> 16) as u16
}

/// `a` plus `b`, each part held at its most.
#[inline(always)]
pub fn add(a: u16, b: u16) -> u16 {
    let part = |shift: u32, most: u16| {
        let v = (a >> shift & most) + (b >> shift & most);
        (if v > most { most } else { v }) << shift
    };
    part(11, 31) | part(5, 63) | part(0, 31)
}
