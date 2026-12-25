//! The library as a city, in three dimensions: a song is a building, a
//! genre or a letter a neighborhood, and a playlist a village on the coast.
//! The houses around the song playing are the bars of its spectrum.
//!
//! - [`curve`]: a way through every lot, so that songs next to each other in
//!   an order stand next to each other in its city;
//! - [`plan`]: where everything stands, and where it is in `/NEOCE.MAP`;
//! - [`build`]: writes that file, a slice at a time, and changes it;
//! - [`maps`]: the parts of it near the eye, read as it moves;
//! - [`plate`]: draws them, a strip at a time;
//! - [`fly`]: moves the eye;
//! - [`town`]: what the keys do.
//!
//! Whole numbers only.

#![no_std]

pub mod build;
pub mod curve;
pub mod fly;
pub mod maps;
pub mod plan;
pub mod plate;
pub mod town;

/// Pixels across the panel and down.
pub const WIDTH: usize = 240;
pub const HEIGHT: i32 = 320;
/// The most rows a strip has.
pub const STRIP: usize = 40;
/// Pixels to a unit of the view's depth: 65 degrees across.
const FOCAL: i32 = 190;

/// The card, by sectors of the map's file. Both say whether they could.
pub trait Disk {
    /// Fills `out`, whole sectors, from `sector` on.
    fn read(&mut self, sector: u32, out: &mut [u8]) -> bool;
    fn write(&mut self, sector: u32, data: &[u8; 512]) -> bool;
}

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

fn hash(mut x: u32) -> u32 {
    x = (x ^ x >> 15).wrapping_mul(0x2C1B_3C6D);
    x = (x ^ x >> 12).wrapping_mul(0x297A_2D39);
    x ^ x >> 15
}

/// A colour of 8 bits a part.
pub type Rgb = [u8; 3];

/// `a` with `t` of 256 of the way to `b`.
fn mix(a: Rgb, b: Rgb, t: i32) -> Rgb {
    core::array::from_fn(|i| {
        let (a, b) = (i32::from(a[i]), i32::from(b[i]));
        (a + ((b - a) * t >> 8)) as u8
    })
}

fn pack([r, g, b]: Rgb) -> u16 {
    u16::from(r >> 3) << 11 | u16::from(g >> 2) << 5 | u16::from(b >> 3)
}

/// A colour's parts with room between them: green at 21, red at 11, blue at 0.
const SPREAD: u32 = 0x07E0_F81F;

/// `c` with `a` of 32 of its light, and `add`, spread, on top.
#[inline(always)]
fn lit(c: u16, a: u32, add: u32) -> u16 {
    let s = (u32::from(c) | u32::from(c) << 16) & SPREAD;
    let v = ((s * a) >> 5 & SPREAD) + add;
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
