//! The cover cache: covers kept decoded, at the size Now Playing draws
//! them, in a region of `/NEOCE.IDX`.
//!
//! The region is a directory sector and [`SLOTS`] slots. A slot holds one
//! cover's pixels as the screen takes them (RGB565, little-endian, row by
//! row, `w * h` of them, at most [`MAX_PIXELS`]), in whole sectors. The
//! directory says, for each slot, whose cover it holds, how it is drawn
//! and the CRC-32 of its pixels.
//!
//! ```text
//! sector 0                the directory, below
//! sector 1 + 121 * s      slot s, s < SLOTS, SLOT_SECTORS sectors
//!
//! directory (512 bytes)
//!   0   "NCV3"
//!   4   the box the pixels were made for, width << 16 | height
//!   8   SLOTS
//!   12  the sequence number the next store takes
//!   16  16 reserved bytes, zero
//!   32  SLOTS entries of 32 bytes
//!   508 CRC-32 of bytes 0 to 507
//!
//! entry (32 bytes)
//!   0   the cover's identity, 4 words
//!   16  CRC-32 of the pixels, `w * h * 2` bytes
//!   20  sequence number; 0 is an empty slot
//!   24  w, 26 h
//!   28  flags: 1 used, 2 fitted to the box, 4 frame colour present
//!   29  the frame colour, 3 bytes
//! ```
//!
//! A store writes the pixels into the slot first and the directory sector
//! last. The directory is one sector, which the card writes whole or not
//! at all, so a power cut leaves the old directory or the new one. A cut
//! during the pixels leaves the slot's old entry in the directory with a
//! slot that no longer matches its CRC; a reader that checks the CRC while
//! it reads treats that as a miss, and so is any entry or directory that
//! is damaged in any other way. Nothing here is drawn before it is checked.
//!
//! Eviction is a ring: a store takes the slot of the same identity, else an
//! empty one, else the oldest. Hits do not move an entry.
//!
//! Everything here is plain functions over bytes, so the device runs them
//! from the `cover` overlay and the host tests run them as they are.

/// Bytes of a sector.
pub const SECTOR: usize = 512;
/// Covers kept.
pub const SLOTS: usize = 12;
/// Now Playing's box, which the pixels fit: `neo_ui::screens::ART`.
pub const BOX: (u16, u16) = (176, 176);
/// The most pixels a slot holds.
pub const MAX_PIXELS: usize = BOX.0 as usize * BOX.1 as usize;
/// Sectors of a slot.
pub const SLOT_SECTORS: usize = MAX_PIXELS * 2 / SECTOR;
/// Sectors of the region: the directory and the slots.
pub const REGION_SECTORS: usize = 1 + SLOTS * SLOT_SECTORS;
/// Bytes of the region in the index file.
pub const REGION_BYTES: u64 = (REGION_SECTORS * SECTOR) as u64;

const _: () = assert!((MAX_PIXELS * 2).is_multiple_of(SECTOR));
const _: () = assert!(32 + SLOTS * 32 <= SECTOR - 4);

/// Also says how the pixels were made: covers from before the decoder
/// shrank them in 8-bit colour and dithered them (`NCV2`) are made again.
const MAGIC: &[u8; 4] = b"NCV3";
const USED: u8 = 1;
const FITTED: u8 = 2;
const FRAME: u8 = 4;

/// Whose cover an entry holds: the track file's first cluster, size and
/// where it is, and the hash of its directory records (name, size, times;
/// `neo_playback::library::Entry::key`). Another cluster, size or time is
/// another identity, so a replaced file misses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Identity(pub [u32; 4]);

/// What the directory says of a slot.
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

impl Entry {
    /// Bytes of pixels.
    pub fn bytes(&self) -> usize {
        usize::from(self.w) * usize::from(self.h) * 2
    }

    /// Sectors the pixels take.
    pub fn sectors(&self) -> usize {
        self.bytes().div_ceil(SECTOR)
    }

    fn sound(&self) -> bool {
        let pixels = usize::from(self.w) * usize::from(self.h);
        pixels > 0 && pixels <= MAX_PIXELS && self.seq != 0
    }
}

/// The region's sector for slot `slot`'s `k`th sector of pixels.
pub fn sector_of(slot: usize, k: usize) -> usize {
    1 + slot * SLOT_SECTORS + k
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

/// The directory as the sector holds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Directory {
    next: u32,
    entries: [Option<Entry>; SLOTS],
}

fn word(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn half(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

impl Directory {
    /// No cover kept.
    pub const fn empty() -> Self {
        Directory {
            next: 1,
            entries: [None; SLOTS],
        }
    }

    /// The directory in `sector`, or the empty one when the sector is not
    /// one (never written, damaged, or made for another layout). An entry
    /// that cannot be right is an empty slot.
    pub fn read(sector: &[u8; SECTOR]) -> Self {
        let geometry = u32::from(BOX.0) << 16 | u32::from(BOX.1);
        if &sector[..4] != MAGIC
            || word(sector, 4) != geometry
            || word(sector, 8) != SLOTS as u32
            || word(sector, SECTOR - 4) != crc32(0, &sector[..SECTOR - 4])
        {
            return Self::empty();
        }
        let mut dir = Directory {
            next: word(sector, 12).max(1),
            entries: [None; SLOTS],
        };
        for (i, slot) in dir.entries.iter_mut().enumerate() {
            let e = &sector[32 + 32 * i..64 + 32 * i];
            let flags = e[28];
            let entry = Entry {
                id: Identity([word(e, 0), word(e, 4), word(e, 8), word(e, 12)]),
                crc: word(e, 16),
                seq: word(e, 20),
                w: half(e, 24),
                h: half(e, 26),
                fitted: flags & FITTED != 0,
                frame: (flags & FRAME != 0).then(|| [e[29], e[30], e[31]]),
            };
            *slot = (flags & USED != 0 && entry.sound()).then_some(entry);
        }
        dir
    }

    /// The directory as a sector.
    pub fn write(&self, sector: &mut [u8; SECTOR]) {
        sector.fill(0);
        sector[..4].copy_from_slice(MAGIC);
        let geometry = u32::from(BOX.0) << 16 | u32::from(BOX.1);
        sector[4..8].copy_from_slice(&geometry.to_le_bytes());
        sector[8..12].copy_from_slice(&(SLOTS as u32).to_le_bytes());
        sector[12..16].copy_from_slice(&self.next.to_le_bytes());
        for (i, entry) in self.entries.iter().enumerate() {
            let Some(entry) = entry else { continue };
            let e = &mut sector[32 + 32 * i..64 + 32 * i];
            for (k, w) in entry.id.0.iter().enumerate() {
                e[4 * k..4 * k + 4].copy_from_slice(&w.to_le_bytes());
            }
            e[16..20].copy_from_slice(&entry.crc.to_le_bytes());
            e[20..24].copy_from_slice(&entry.seq.to_le_bytes());
            e[24..26].copy_from_slice(&entry.w.to_le_bytes());
            e[26..28].copy_from_slice(&entry.h.to_le_bytes());
            e[28] = USED
                | if entry.fitted { FITTED } else { 0 }
                | if entry.frame.is_some() { FRAME } else { 0 };
            e[29..32].copy_from_slice(&entry.frame.unwrap_or([0; 3]));
        }
        let crc = crc32(0, &sector[..SECTOR - 4]);
        sector[SECTOR - 4..].copy_from_slice(&crc.to_le_bytes());
    }

    /// The slot that holds `id`, and its entry.
    pub fn find(&self, id: &Identity) -> Option<(usize, Entry)> {
        self.entries
            .iter()
            .enumerate()
            .find_map(|(slot, e)| e.filter(|e| e.id == *id).map(|e| (slot, e)))
    }

    /// The slot a store of `id` takes: its own, else an empty one, else
    /// the oldest.
    pub fn victim(&self, id: &Identity) -> usize {
        if let Some((slot, _)) = self.find(id) {
            return slot;
        }
        if let Some(slot) = self.entries.iter().position(Option::is_none) {
            return slot;
        }
        let mut oldest = 0;
        for (slot, e) in self.entries.iter().enumerate() {
            let age = |s: usize| self.next.wrapping_sub(self.entries[s].map_or(0, |e| e.seq));
            if e.is_some() && age(slot) > age(oldest) {
                oldest = slot;
            }
        }
        oldest
    }

    /// Puts `entry` in `slot` as the newest, and drops any other slot
    /// that held its identity.
    pub fn put(&mut self, slot: usize, mut entry: Entry) {
        for (i, e) in self.entries.iter_mut().enumerate() {
            if i != slot && e.is_some_and(|e| e.id == entry.id) {
                *e = None;
            }
        }
        entry.seq = self.next;
        self.next = self.next.wrapping_add(1).max(1);
        self.entries[slot] = Some(entry);
    }

    /// Entries kept.
    pub fn len(&self) -> usize {
        self.entries.iter().flatten().count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// The entry for `id` in the directory `sector`, and its slot.
#[inline(never)]
pub fn lookup(sector: &[u8; SECTOR], id: &Identity) -> Option<(usize, Entry)> {
    Directory::read(sector).find(id)
}

/// The slot a store of `id` takes, by the directory `sector`.
#[inline(never)]
pub fn slot_for(sector: &[u8; SECTOR], id: &Identity) -> usize {
    Directory::read(sector).victim(id)
}

/// Makes `sector` the directory with `entry` stored in `slot`.
#[inline(never)]
pub fn record(sector: &mut [u8; SECTOR], slot: usize, entry: Entry) {
    let mut dir = Directory::read(sector);
    dir.put(slot, entry);
    dir.write(sector);
}
