//! What a file must pass before module 8 is allowed to write anything.
//!
//! Module 8 refuses a file whose header lacks `RKnanoFW` at +0x1F8 or whose
//! mirror (the 512 bytes at the offset in +0x1F4) differs from it; both
//! tests come before its first write (0x0307e70a..0x0307e744). Three more
//! are made here because module 8 lacks them and each would cost a slot:
//!
//! - The mirror must sit on a sector: the boot validator reads it by
//!   sector (module 1 0x0307e26c), so an unaligned one installs an image
//!   no slot will boot.
//! - The file must hold the whole transfer: module 8 erases fw2's header
//!   first and fails on the first empty read, leaving fw2 blank.
//! - fw2 must end inside the firmware area, so no write reaches DAP Sys.

use neo_fs::{BlockDevice, DirEntry, Error, Volume};

use crate::layout::Layout;
use crate::stock::Slots;
use crate::{SECTOR, le32};

const MAGIC: &[u8; 8] = b"RKnanoFW";
const MAGIC_AT: usize = 0x1F8;
const MIRROR_AT: usize = 0x1F4;

/// Why a file is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reject {
    /// No `RKnanoFW` at +0x1F8 (module 8 refuses it too).
    Magic,
    /// The mirror differs from the header (module 8 refuses it too).
    Mirror,
    /// The mirror is not on a sector boundary.
    Unaligned,
    /// The file is shorter than the transfer.
    Short,
    /// fw2 would run past the firmware area.
    TooLarge,
}

/// What module 8 will write for a file that passed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Install {
    /// Bytes per slot: `(mirror + 0x104000) & !0xFFFFF` (0x0307e71c).
    pub len: u32,
    /// fw2's sector: the fw2 base, or `len >> 9` when the image is larger
    /// (0x0307e764).
    pub fw2: u32,
}

/// The mirror offset in a header, for reading the mirror copy.
pub fn mirror_at(header: &[u8; SECTOR]) -> u32 {
    le32(header, MIRROR_AT)
}

/// Checks a file of `size` bytes whose first sector is `header` and whose
/// 512 bytes at [`mirror_at`] are `mirror` (zeros past the end).
pub fn check(
    header: &[u8; SECTOR],
    mirror: &[u8; SECTOR],
    size: u64,
    layout: &Layout,
) -> Result<Install, Reject> {
    if &header[MAGIC_AT..MAGIC_AT + 8] != MAGIC {
        return Err(Reject::Magic);
    }
    let at = mirror_at(header);
    if u64::from(at) + SECTOR as u64 > size || mirror != header {
        return Err(Reject::Mirror);
    }
    if !(at as usize).is_multiple_of(SECTOR) {
        return Err(Reject::Unaligned);
    }
    let len = at.wrapping_add(0x10_4000) & !0xF_FFFF;
    if u64::from(len) > size {
        return Err(Reject::Short);
    }
    let fw2 = if len > layout.fw2 << 9 {
        len >> 9
    } else {
        layout.fw2
    };
    // len is whole MiB, so fw2 >= len >> 9 keeps fw1 and fw2 apart.
    if u64::from(fw2) + u64::from(len >> 9) > u64::from(layout.firmware) {
        return Err(Reject::TooLarge);
    }
    Ok(Install { len, fw2 })
}

/// Bytes compared at a time by [`installed`].
const CHUNK: usize = 2 * SECTOR;

/// Whether fw1 already holds what module 8 would write: the file's first
/// `install.len` bytes from device-3 sector 0. Stock has no such test and
/// installs the same file again at every boot while it stays on DAP Sys
/// (ref/analysis/boot_slots.md); this reads both and writes nothing. The file's
/// trailing CRC is not used: it follows the transfer, so no slot holds it,
/// and a grown image (DP3_V137_CE.img) is longer than its transfer.
/// A read error counts as not installed.
pub fn installed<D: BlockDevice, W: Slots>(
    volume: &mut Volume<D>,
    entry: &DirEntry,
    slots: &mut W,
    install: &Install,
) -> Result<bool, Error<D::Error>> {
    let mut file = volume.open_file(entry)?;
    let (mut theirs, mut ours) = ([0u8; CHUNK], [0u8; CHUNK]);
    for at in (0..install.len).step_by(CHUNK) {
        let n = CHUNK.min((install.len - at) as usize);
        let mut done = 0;
        while done < n {
            match volume.read(&mut file, &mut theirs[done..n])? {
                0 => return Ok(false),
                read => done += read,
            }
        }
        if !slots.read(at / SECTOR as u32, &mut ours[..n]) || theirs[..n] != ours[..n] {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAYOUT: Layout = Layout {
        firmware: 0x3_0000,
        fw2: 0x1_8000,
        sectors: 0x7_6000,
    };

    fn header(mirror: u32) -> [u8; SECTOR] {
        let mut h = [0x5Au8; SECTOR];
        h[MAGIC_AT..MAGIC_AT + 8].copy_from_slice(MAGIC);
        h[MIRROR_AT..MIRROR_AT + 4].copy_from_slice(&mirror.to_le_bytes());
        h
    }

    #[test]
    fn v137_writes_13_mib_at_the_fw2_base() {
        let h = header(0xC9_4000);
        assert_eq!(
            check(&h, &h, 0xD0_0004, &LAYOUT),
            Ok(Install {
                len: 0xD0_0000,
                fw2: 0x1_8000
            })
        );
    }

    #[test]
    fn refuses_what_module_8_refuses_and_more() {
        let h = header(0xC9_4000);
        let mut bad = h;
        bad[MAGIC_AT] = b'r';
        assert_eq!(check(&bad, &bad, 0xD0_0004, &LAYOUT), Err(Reject::Magic));
        let mut other = h;
        other[0] ^= 1;
        assert_eq!(check(&h, &other, 0xD0_0004, &LAYOUT), Err(Reject::Mirror));
        assert_eq!(check(&h, &h, 0xC9_4200, &LAYOUT), Err(Reject::Short));
        assert_eq!(check(&h, &h, 0xC9_4000, &LAYOUT), Err(Reject::Mirror));
        let odd = header(0xC9_4010);
        assert_eq!(
            check(&odd, &odd, 0xD0_0004, &LAYOUT),
            Err(Reject::Unaligned)
        );
        // 40 MiB: fw2 moves to 0x14000 but would end past the area.
        let big = header(0x270_0000);
        let small = Layout {
            firmware: 0x2_0000,
            fw2: 0x1_0000,
            ..LAYOUT
        };
        assert_eq!(check(&big, &big, 0x300_0000, &small), Err(Reject::TooLarge));
    }

    #[test]
    fn a_larger_image_moves_fw2_up_as_module_8_does() {
        let small = Layout {
            firmware: 0x6_0000,
            fw2: 0x6000,
            ..LAYOUT
        };
        let h = header(0xC9_4000);
        assert_eq!(
            check(&h, &h, 0xD0_0004, &small),
            Ok(Install {
                len: 0xD0_0000,
                fw2: 0x6800
            })
        );
    }
}
