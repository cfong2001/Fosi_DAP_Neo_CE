//! The cover cache: covers kept decoded, at the size Now Playing draws
//! them, in a region of `/NEOCE.IDX` with about two slots for each album.
//! A cover's is one of [`WAYS`] slots in a row, the first of them by a hash
//! of whose cover it is ([`crate::thumb::place`]).
//!
//! ```text
//! slot (62,464 bytes, 122 sectors)
//!   sector 0       the head
//!   sectors 1..    the pixels as the screen takes them: RGB565,
//!                  little-endian, row by row, w * h of them
//!
//! head (512 bytes, zero where not said)
//!   0   "NCS1"
//!   4   whose cover it is, 4 words
//!   20  CRC-32 of the pixels, w * h * 2 bytes
//!   24  serial number, more than those of the set when it was stored
//!   28  w, 30 h
//!   32  flags: 1 fitted to the box, 2 frame colour present
//!   33  the frame colour, 3 bytes
//!   36  the box the pixels were made for, width << 16 | height
//!   40  CRC-32 of bytes 0 to 39
//! ```
//!
//! A store writes the pixels first and the head last. The card writes a
//! sector whole or not at all, so a cut leaves the old head or the new one,
//! and an old head over half new pixels fails its CRC when the pixels are
//! read. A head that is damaged in any other way is an empty slot, and what
//! another index left in the region is either right or a miss. Nothing is
//! drawn before it is checked.
//!
//! A store takes the slot of the same identity, else one that is empty or
//! holds a cover that is not looked for there, else the oldest of its set.
//! Hits do not change a serial.
//!
//! Everything here is plain functions over bytes, so the device runs them
//! from the `cover` overlay and the host tests run them as they are.

pub use crate::thumb::{WAYS, place};

/// Bytes of a sector.
pub const SECTOR: usize = 512;
/// Now Playing's box, which the pixels fit: `neo_ui::screens::ART`.
pub const BOX: (u16, u16) = (176, 176);
/// The most pixels a slot holds.
pub const MAX_PIXELS: usize = BOX.0 as usize * BOX.1 as usize;
/// Sectors of a slot: its head and the pixels.
pub const SLOT_SECTORS: usize = 1 + MAX_PIXELS * 2 / SECTOR;
pub const SLOT: usize = SLOT_SECTORS * SECTOR;
/// Slots a region has at least and at most: 750 KB and 61 MB.
pub const MANY: (usize, usize) = (12, 1024);
const _: () = assert!((MAX_PIXELS * 2).is_multiple_of(SECTOR));

/// Also says how the pixels were made: change it when the decoder draws
/// them another way, so that they are made again.
const MAGIC: &[u8; 4] = b"NCS1";
const GEOMETRY: u32 = (BOX.0 as u32) << 16 | BOX.1 as u32;
const FITTED: u8 = 1;
const FRAME: u8 = 2;
/// Bytes of the head its CRC covers.
const HEAD: usize = 40;

/// Bytes the region takes for `albums` on a card with `free` MiB free: a
/// power of two of slots for two an album, within [`MANY`]. At most one
/// slot for each 2 MiB free, under a twentieth of it, unless that is less
/// than the least.
pub fn region(albums: usize, free: u32) -> u64 {
    let slots = (2 * albums).min(free as usize / 4).next_power_of_two();
    (slots.clamp(MANY.0, MANY.1) * SLOT) as u64
}

/// Whose cover: the track file's first cluster, size and where it is, and
/// the hash of its directory records (name, size, times;
/// `neo_playback::library::Entry::key`). Another cluster, size or time is
/// another identity, so a replaced file misses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Identity(pub [u32; 4]);

/// What a slot's head says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Entry {
    pub id: Identity,
    /// CRC-32 of the pixels' `bytes()` bytes.
    pub crc: u32,
    pub seq: u32,
    pub w: u16,
    pub h: u16,
    /// The pixels have the box's size and contrast.
    pub fitted: bool,
    /// The theater frame's colour, sampled from the picture as decoded.
    pub frame: Option<[u8; 3]>,
}

fn word(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn half(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

impl Entry {
    /// Bytes of pixels.
    pub fn bytes(&self) -> usize {
        usize::from(self.w) * usize::from(self.h) * 2
    }

    /// Sectors the pixels take.
    pub fn sectors(&self) -> usize {
        self.bytes().div_ceil(SECTOR)
    }

    /// The head in `sector`, or `None` when it is not one (never written,
    /// damaged, or made for other pixels) or cannot be right.
    #[inline(never)]
    pub fn read(sector: &[u8; SECTOR]) -> Option<Entry> {
        if &sector[..4] != MAGIC
            || word(sector, 36) != GEOMETRY
            || word(sector, HEAD) != crc32(0, &sector[..HEAD])
        {
            return None;
        }
        let flags = sector[32];
        let entry = Entry {
            id: Identity([4, 8, 12, 16].map(|at| word(sector, at))),
            crc: word(sector, 20),
            seq: word(sector, 24),
            w: half(sector, 28),
            h: half(sector, 30),
            fitted: flags & FITTED != 0,
            frame: (flags & FRAME != 0).then(|| [sector[33], sector[34], sector[35]]),
        };
        let pixels = usize::from(entry.w) * usize::from(entry.h);
        (pixels > 0 && pixels <= MAX_PIXELS).then_some(entry)
    }

    /// Makes `sector` the head.
    #[inline(never)]
    pub fn write(&self, sector: &mut [u8; SECTOR]) {
        sector.fill(0);
        sector[..4].copy_from_slice(MAGIC);
        for (to, w) in sector[4..20].chunks_exact_mut(4).zip(self.id.0) {
            to.copy_from_slice(&w.to_le_bytes());
        }
        sector[20..24].copy_from_slice(&self.crc.to_le_bytes());
        sector[24..28].copy_from_slice(&self.seq.to_le_bytes());
        sector[28..30].copy_from_slice(&self.w.to_le_bytes());
        sector[30..32].copy_from_slice(&self.h.to_le_bytes());
        sector[32] =
            if self.fitted { FITTED } else { 0 } | if self.frame.is_some() { FRAME } else { 0 };
        sector[33..36].copy_from_slice(&self.frame.unwrap_or([0; 3]));
        sector[36..HEAD].copy_from_slice(&GEOMETRY.to_le_bytes());
        let crc = crc32(0, &sector[..HEAD]);
        sector[HEAD..HEAD + 4].copy_from_slice(&crc.to_le_bytes());
    }
}

/// The slot a store takes, as the heads of its set are seen one by one.
#[derive(Clone, Copy, Debug)]
pub struct Choice {
    id: Identity,
    slots: usize,
    /// The slot chosen so far.
    pub slot: usize,
    /// What it holds: 0 the cover stored, 1 nothing, else 2 and its serial.
    rank: u64,
    /// More than every serial seen.
    pub seq: u32,
}

impl Choice {
    /// Of a region of `slots`, for `id`.
    pub fn new(id: Identity, slots: usize) -> Self {
        Choice {
            id,
            slots,
            slot: place(&id, slots, 0),
            rank: u64::MAX,
            seq: 1,
        }
    }

    /// Takes account of `head`, what `slot`, one of the set's, holds.
    #[inline(never)]
    pub fn see(&mut self, slot: usize, head: Option<Entry>) {
        // A cover that is looked for elsewhere is never found here.
        let head = head.filter(|e| (0..WAYS).any(|w| place(&e.id, self.slots, w) == slot));
        let rank = match head {
            Some(e) => {
                self.seq = self.seq.max(e.seq.saturating_add(1));
                if e.id == self.id {
                    0
                } else {
                    2 + u64::from(e.seq)
                }
            }
            None => 1,
        };
        if rank < self.rank {
            (self.slot, self.rank) = (slot, rank);
        }
    }
}

/// The CRC-32 (IEEE, reflected) of `data` after `crc`, which is 0 to
/// start: `crc32(crc32(0, a), b) == crc32(0, a ++ b)`.
pub fn crc32(crc: u32, data: &[u8]) -> u32 {
    const NIBBLES: [u32; 16] = {
        let mut t = [0u32; 16];
        let mut i = 0;
        while i < 16 {
            let mut c = i as u32;
            let mut k = 0;
            while k < 4 {
                c = if c & 1 != 0 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
                k += 1;
            }
            t[i] = c;
            i += 1;
        }
        t
    };
    let mut c = !crc;
    for &b in data {
        c ^= u32::from(b);
        c = (c >> 4) ^ NIBBLES[(c & 15) as usize];
        c = (c >> 4) ^ NIBBLES[(c & 15) as usize];
    }
    !c
}
