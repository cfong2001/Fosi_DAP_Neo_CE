//! The firmware area and the fw2 base, from the eMMC's ID block.
//!
//! Stock's device-3 init (0x0305ebe4) reads two sectors at raw eMMC block
//! `(i << 10) + 0x40` for i = 0..4 and takes the first that holds the
//! Rockchip ID block magic at +0 and `NANO` at +0x20A. The halfword at
//! +0x202 is the firmware area in MiB; the fw2 base is half of it. Module
//! 0's reset zeroes these globals and module 1's validator is not run
//! again, so this is the fw2 base stock's installer gets
//! (ref/analysis/boot_slots.md).

use neo_fs::BlockDevice;

use crate::{SECTOR, le16, le32};

pub const MAGIC: u32 = 0xFCDC_8C3B;
pub const NANO: u32 = 0x4F4E_414E;
/// Device 3 starts this many blocks into the eMMC.
pub const DEVICE3: u32 = 0x2000;
const COPIES: u64 = 5;

/// Device 3's partitioning, in device-3 sectors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    /// Subdevice 0, the firmware slots: sectors `0..firmware`.
    pub firmware: u32,
    /// Where stock's installer writes fw2 (`[0x03024340]`).
    pub fw2: u32,
    /// Device 3's size: the eMMC less its first 0x2000 blocks.
    pub sectors: u32,
}

impl Layout {
    /// DAP Sys's first block on the raw eMMC: device 3's subdevice 2, right
    /// after the firmware area (0x0305e020 with subdevice 1 empty).
    pub fn dap_sys(&self) -> u64 {
        u64::from(DEVICE3) + u64::from(self.firmware)
    }

    /// Reads the ID block from the raw eMMC of `blocks` blocks. `None`
    /// when no copy is found or the firmware area does not fit, where
    /// stock's init fails and nothing is mounted.
    pub fn scan<D: BlockDevice>(emmc: &mut D, blocks: u32) -> Result<Option<Self>, D::Error> {
        let mut id = [0u8; 2 * SECTOR];
        for i in 0..COPIES {
            emmc.read((i << 10) + 0x40, &mut id)?;
            if le32(&id, 0) != MAGIC || le32(&id, 0x20A) != NANO {
                continue;
            }
            let firmware = u32::from(le16(&id, 0x202)) << 11;
            let sectors = blocks.saturating_sub(DEVICE3);
            return Ok((sectors >= firmware).then_some(Self {
                firmware,
                fw2: firmware >> 1,
                sectors,
            }));
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::vec::Vec;

    pub struct Blocks(pub BTreeMap<u64, Vec<u8>>);

    impl BlockDevice for Blocks {
        type Error = ();
        fn read(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), ()> {
            for (i, out) in buf.chunks_mut(SECTOR).enumerate() {
                match self.0.get(&(lba + i as u64)) {
                    Some(b) => out.copy_from_slice(b),
                    None => out.fill(0),
                }
            }
            Ok(())
        }
    }

    fn id_block(mib: u16) -> [Vec<u8>; 2] {
        let mut b = std::vec![0u8; 1024];
        b[..4].copy_from_slice(&MAGIC.to_le_bytes());
        b[0x20A..0x20E].copy_from_slice(b"NANO");
        b[0x202..0x204].copy_from_slice(&mib.to_le_bytes());
        [b[..512].to_vec(), b[512..].to_vec()]
    }

    #[test]
    fn third_copy_gives_area_and_half_for_fw2() {
        let [a, b] = id_block(96);
        let mut emmc = Blocks(BTreeMap::from([(0x840, a), (0x841, b)]));
        let layout = Layout::scan(&mut emmc, 0x7_8000).unwrap().unwrap();
        assert_eq!(
            layout,
            Layout {
                firmware: 0x3_0000,
                fw2: 0x1_8000,
                sectors: 0x7_6000
            }
        );
    }

    #[test]
    fn no_copy_or_an_area_past_the_end_is_none() {
        let mut empty = Blocks(BTreeMap::new());
        assert_eq!(Layout::scan(&mut empty, 0x7_8000).unwrap(), None);
        let [a, b] = id_block(96);
        let mut small = Blocks(BTreeMap::from([(0x40, a), (0x41, b)]));
        assert_eq!(Layout::scan(&mut small, 0x3_1000).unwrap(), None);
    }
}
