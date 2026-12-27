//! The library as a city, in three dimensions: a song is a building, a
//! genre or a letter a neighborhood, and a playlist a village on the coast.
//! The houses around the song playing are the bars of its spectrum.
//!
//! - [`curve`]: a way through every lot, so that songs next to each other in
//!   an order stand next to each other in its city;
//! - [`streets`]: lays out a city's streets, and the lots along them;
//! - [`plan`]: where everything stands, and where it is in the map's file;
//! - [`land`]: hills, rivers and roads, and [`biomes`]: what grows there;
//! - [`marks`]: the landmarks, whose rooms are the player's features;
//! - [`capital`]: the one whose rooms are the settings, which shows them;
//! - [`build`]: writes that file, a slice at a time, and changes it;
//! - [`maps`]: the parts of it near the eye, read as it moves;
//! - [`fly`]: moves the eye, and [`plate`] draws what it sees;
//! - [`town`]: what the keys do.
//!
//! Whole numbers only.

#![no_std]

pub mod biomes;
pub mod build;
pub mod capital;
pub mod curve;
pub mod fence;
pub mod fly;
pub mod land;
pub mod maps;
pub mod marks;
pub mod plan;
pub mod streets;
pub mod town;

pub use neo_plate as plate;
pub use neo_plate::{Angle, COLS, HEIGHT, Rgb, WIDTH, add};
use neo_plate::{WAYS, cos, hash, sin};

/// The card, by sectors of the map's file. Both say whether they could.
pub trait Disk {
    /// Fills `out`, whole sectors, from `sector` on.
    fn read(&mut self, sector: u32, out: &mut [u8]) -> bool;
    fn write(&mut self, sector: u32, data: &[u8; 512]) -> bool;
    /// Writes whole sectors in one go, two bytes a word, the lower one first.
    fn put(&mut self, sector: u32, words: &[u16]) -> bool {
        let mut b = [0; 512];
        words
            .chunks_exact(256)
            .zip(sector..)
            .all(|(words, sector)| {
                for (to, w) in b.chunks_exact_mut(2).zip(words) {
                    to.copy_from_slice(&w.to_le_bytes());
                }
                self.write(sector, &b)
            })
    }
}
