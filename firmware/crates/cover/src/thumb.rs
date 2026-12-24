//! The album grid's covers kept in `/NEOCE.IDX`: at least two slots for
//! each album. An album's is one of [`WAYS`] slots in a row, the first of
//! them by a hash of whose cover it is, so a new index takes the old one's
//! slots over without asking which albums there are.
//!
//! ```text
//! slot (3,072 bytes, 6 sectors)
//!   0   "NTH1"
//!   4   whose cover it is, 4 words (`crate::cache::Identity`)
//!   20  1 with a cover, 2 for an album known to have none. Before covers
//!       in Ogg files showed, theirs were kept as none, by a 0 here: that
//!       says nothing now, so those albums are looked at again.
//!   24  CRC-32 of the pixels
//!   28  CRC-32 of bytes 0 to 27
//!   32  the pixels (`neo_core::tile`), 2,592 bytes
//! ```
//!
//! A new index says nothing of the slots it reserves: what they hold is
//! checked against the album when it is read, so a slot another index left
//! there is either right or a miss, and so is one a power cut tore.

use neo_core::tile;

use crate::cache::{Identity, SECTOR, crc32};

pub const SECTORS: usize = 6;
pub const SLOT: usize = SECTORS * SECTOR;
/// Where the pixels start.
pub const PIXELS: usize = 32;
const MAGIC: &[u8; 4] = b"NTH1";
/// The word at 20.
const COVER: u32 = 1;
const NONE: u32 = 2;

const _: () = assert!(PIXELS + tile::BYTES <= SLOT);

/// Slots an album's cover may be in.
pub const WAYS: usize = 4;
/// Slots a region has at least and at most: 192 KB and 12 MB.
const MANY: (usize, usize) = (64, 4096);

/// Bytes the region takes for `albums`, a power of two of slots.
pub fn region(albums: usize) -> u64 {
    if albums == 0 {
        return 0;
    }
    let slots = (2 * albums).next_power_of_two().clamp(MANY.0, MANY.1);
    (slots * SLOT) as u64
}

/// Slot `way` of the ones `id`'s cover may be in, of a region of `slots`.
pub fn place(id: &Identity, slots: usize, way: usize) -> usize {
    let hash =
        id.0.iter()
            .fold(0u32, |h, &w| (h ^ w).wrapping_mul(0x9E37_79B1));
    ((hash >> 16) as usize + way) % slots.max(1)
}

/// What a slot says of an album.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kept {
    /// Its cover, from [`PIXELS`] on.
    Cover,
    /// It has none.
    None,
    /// Nothing: the slot is another album's, or not whole.
    Nothing,
}

fn word(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// Whose cover a slot's first sector says it holds.
pub fn whose(sector: &[u8]) -> Option<Identity> {
    let sound = &sector[..4] == MAGIC && word(sector, 28) == crc32(0, &sector[..28]);
    sound.then(|| Identity([4, 8, 12, 16].map(|at| word(sector, at))))
}

/// What the slot in `slot` keeps of `id`.
#[inline(never)]
pub fn check(slot: &[u8], id: &Identity) -> Kept {
    if whose(slot) != Some(*id) {
        return Kept::Nothing;
    }
    match word(slot, 20) {
        NONE => Kept::None,
        COVER if word(slot, 24) == crc32(0, &slot[PIXELS..PIXELS + tile::BYTES]) => Kept::Cover,
        _ => Kept::Nothing,
    }
}

/// Makes `slot` keep the pixels already in it as `id`'s, or that it has
/// none.
#[inline(never)]
pub fn keep(slot: &mut [u8], id: &Identity, cover: bool) {
    slot[..4].copy_from_slice(MAGIC);
    for (to, w) in slot[4..20].chunks_exact_mut(4).zip(id.0) {
        to.copy_from_slice(&w.to_le_bytes());
    }
    let crc = if cover {
        crc32(0, &slot[PIXELS..PIXELS + tile::BYTES])
    } else {
        0
    };
    let kept = if cover { COVER } else { NONE };
    slot[20..24].copy_from_slice(&kept.to_le_bytes());
    slot[24..28].copy_from_slice(&crc.to_le_bytes());
    let head = crc32(0, &slot[..28]);
    slot[28..32].copy_from_slice(&head.to_le_bytes());
}
