//! The shelf's covers kept in `/NEOCE.IDX`, in the place and with the ways
//! of the album grid's ([`crate::thumb`]), whose slots these are not.
//!
//! ```text
//! slot (11,264 bytes, 22 sectors)
//!   0    "SLV1"
//!   4    whose cover it is, 4 words (`crate::cache::Identity`)
//!   20   1 with a cover, 2 for an album known to have none
//!   22   the ground its colours ask for, RGB565
//!   24   CRC-32 of the cover's sectors
//!   28   CRC-32 of bytes 0 to 27, then of the spine
//!   32   the spine (`neo_core::tile::SPINE`), 448 bytes
//!   512  the cover (`neo_core::tile::SLEEVE`), 10,368 bytes and zeros
//! ```
//!
//! So the first sector is all that an album needs to stand on the shelf,
//! and the rest is one read more when it opens.

use neo_core::tile::{SLEEVE_BYTES, SPINE_BYTES};

use crate::cache::{Identity, SECTOR, crc32};
pub use crate::thumb::{WAYS, place};

/// Sectors of a cover, after the slot's first.
pub const COVER_SECTORS: usize = SLEEVE_BYTES.div_ceil(SECTOR);
pub const COVER_BYTES: usize = COVER_SECTORS * SECTOR;
pub const SECTORS: usize = 1 + COVER_SECTORS;
pub const SLOT: usize = SECTORS * SECTOR;
const SPINE_AT: usize = 32;
const MAGIC: &[u8; 4] = b"SLV1";
const COVER: u16 = 1;
const NONE: u16 = 2;

/// Slots a region has at least and at most: 704 KB and 45 MB.
const MANY: (usize, usize) = (64, 4096);

/// Bytes the region takes for `albums`, a power of two of slots.
pub fn region(albums: usize) -> u64 {
    if albums == 0 {
        return 0;
    }
    let slots = (2 * albums).next_power_of_two().clamp(MANY.0, MANY.1);
    (slots * SLOT) as u64
}

fn word(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn sum(sector: &[u8]) -> u32 {
    crc32(
        crc32(0, &sector[..28]),
        &sector[SPINE_AT..SPINE_AT + SPINE_BYTES],
    )
}

/// What a slot's first sector says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Head {
    pub id: Identity,
    /// It has a cover: its ground and its sectors' CRC-32.
    pub cover: Option<(u16, u32)>,
}

pub fn head(sector: &[u8; SECTOR]) -> Option<Head> {
    if &sector[..4] != MAGIC || word(sector, 28) != sum(sector) {
        return None;
    }
    let half = |at: usize| u16::from_le_bytes([sector[at], sector[at + 1]]);
    Some(Head {
        id: Identity([4, 8, 12, 16].map(|at| word(sector, at))),
        cover: match half(20) {
            COVER => Some((half(22), word(sector, 24))),
            NONE => None,
            _ => return None,
        },
    })
}

/// Whose cover a slot's first sector says it holds.
pub fn whose(sector: &[u8; SECTOR]) -> Option<Identity> {
    Some(head(sector)?.id)
}

/// The spine in a slot's first sector.
pub fn spine(sector: &[u8; SECTOR]) -> &[u8] {
    &sector[SPINE_AT..SPINE_AT + SPINE_BYTES]
}

/// The first sector for `id`, with its spine when it has a cover.
pub fn write(to: &Head, spine: &[u8], sector: &mut [u8; SECTOR]) {
    sector.fill(0);
    sector[..4].copy_from_slice(MAGIC);
    for (out, w) in sector[4..20].chunks_exact_mut(4).zip(to.id.0) {
        out.copy_from_slice(&w.to_le_bytes());
    }
    let (kept, ground, crc) = match to.cover {
        Some((ground, crc)) => (COVER, ground, crc),
        None => (NONE, 0, 0),
    };
    sector[20..22].copy_from_slice(&kept.to_le_bytes());
    sector[22..24].copy_from_slice(&ground.to_le_bytes());
    sector[24..28].copy_from_slice(&crc.to_le_bytes());
    if to.cover.is_some() {
        sector[SPINE_AT..SPINE_AT + SPINE_BYTES].copy_from_slice(spine);
    }
    let sum = sum(sector);
    sector[28..32].copy_from_slice(&sum.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_first_sector_says_what_was_written_or_nothing() {
        let id = Identity([1, 2, 3, 0xDEAD_BEEF]);
        let thin: [u8; SPINE_BYTES] = core::array::from_fn(|i| i as u8);
        let mut sector = [0u8; SECTOR];
        for cover in [Some((0x1234, 77)), None] {
            let h = Head { id, cover };
            write(&h, &thin, &mut sector);
            assert_eq!(head(&sector), Some(h));
            assert_eq!(whose(&sector), Some(id));
            // A bit flipped anywhere that counts, and it says nothing.
            for at in (0..SPINE_AT + SPINE_BYTES).step_by(7) {
                sector[at] ^= 4;
                assert_eq!(head(&sector), None, "byte {at}");
                sector[at] ^= 4;
            }
            assert_eq!(spine(&sector) == &thin[..], cover.is_some());
        }
        assert_eq!(head(&[0; SECTOR]), None);
    }

    #[test]
    fn a_region_has_two_slots_an_album() {
        assert_eq!(region(0), 0);
        assert_eq!(region(1), 64 * SLOT as u64);
        assert_eq!(region(300), 1024 * SLOT as u64);
        assert_eq!(region(60_000), 4096 * SLOT as u64);
        assert_eq!(SECTORS, 22);
    }
}
