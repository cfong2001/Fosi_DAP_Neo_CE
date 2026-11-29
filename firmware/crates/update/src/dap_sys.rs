//! DAP Sys and the update file on it.
//!
//! Module 1's detection (0x0307d5cc) mounts volume 2, device 3's subdevice
//! 2 (0x0305791a: selector 0x00030002), which starts right after the
//! firmware area because subdevice 1 is empty. In its root it opens
//! `RKNANOFWIMG` first; only without it does it try `DP3_Vnnn IMG` for
//! nnn = 000..598, keeping the last hit, so the highest version wins.
//! Names are compared as the raw 11 bytes of the 8.3 entry (0x0305822e).

use neo_fs::{BlockDevice, DirEntry, Error, Volume};

use crate::SECTOR;
use crate::layout::{DEVICE3, Layout};

pub const GENERIC: &[u8; 11] = b"RKNANOFWIMG";
/// SAVEINFO +0x2DB for the generic name.
pub const GENERIC_VERSION: u16 = 0xFFFF;
/// Module 1 tries versions below this (loop bound 0x257).
pub const VERSIONS: u16 = 599;

/// DAP Sys: device-3 sectors from the end of the firmware area to the end
/// of device 3, on the raw eMMC.
#[derive(Clone, Debug)]
pub struct DapSys<D> {
    emmc: D,
    start: u64,
    blocks: u64,
}

impl<D> DapSys<D> {
    pub fn new(emmc: D, layout: &Layout) -> Self {
        Self {
            emmc,
            start: u64::from(DEVICE3) + u64::from(layout.firmware),
            blocks: u64::from(layout.sectors - layout.firmware),
        }
    }
}

/// A read past the end of DAP Sys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault<E> {
    Device(E),
    Range,
}

impl<D: BlockDevice> BlockDevice for DapSys<D> {
    type Error = Fault<D::Error>;

    fn read(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), Self::Error> {
        if lba + (buf.len() / SECTOR) as u64 > self.blocks {
            return Err(Fault::Range);
        }
        self.emmc.read(self.start + lba, buf).map_err(Fault::Device)
    }
}

/// The update file module 1 would pick.
#[derive(Clone, Debug)]
pub struct Found {
    /// The 8.3 name module 8 opens.
    pub name: [u8; 11],
    /// What module 1 stores at SAVEINFO +0x2DB.
    pub version: u16,
    pub entry: DirEntry,
}

/// The version in `DP3_Vnnn IMG`, if `name` is one module 1 tries.
pub fn version_of(name: &[u8; 11]) -> Option<u16> {
    let (head, rest) = name.split_at(5);
    let (digits, tail) = rest.split_at(3);
    if head != b"DP3_V" || tail != b"IMG" || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let n = digits
        .iter()
        .fold(0u16, |n, d| n * 10 + u16::from(d - b'0'));
    (n < VERSIONS).then_some(n)
}

/// The name module 8 builds for `version` (0x0307e694..0x0307e6e4).
pub fn name_of(version: u16) -> [u8; 11] {
    if version == GENERIC_VERSION {
        return *GENERIC;
    }
    let mut name = *b"DP3_V100IMG";
    name[5] = b'0' + (version / 100 % 10) as u8;
    name[6] = b'0' + (version / 10 % 10) as u8;
    name[7] = b'0' + (version % 10) as u8;
    name
}

/// The root entry named exactly `name`, if it is a file.
pub fn lookup<D: BlockDevice>(
    volume: &mut Volume<D>,
    name: &[u8; 11],
) -> Result<Option<DirEntry>, Error<D::Error>> {
    let mut cursor = volume.root().cursor();
    while let Some(entry) = volume.next_entry(&mut cursor)? {
        if !entry.is_dir() && entry.short_name() == Some(name) {
            return Ok(Some(entry));
        }
    }
    Ok(None)
}

/// The file module 1 would choose: RKNANOFW.IMG, else the highest
/// DP3_Vnnn.IMG below 599.
pub fn find<D: BlockDevice>(volume: &mut Volume<D>) -> Result<Option<Found>, Error<D::Error>> {
    let mut best: Option<Found> = None;
    let mut cursor = volume.root().cursor();
    while let Some(entry) = volume.next_entry(&mut cursor)? {
        let Some(&name) = entry.short_name().filter(|_| !entry.is_dir()) else {
            continue;
        };
        let version = if &name == GENERIC {
            GENERIC_VERSION
        } else if let Some(v) = version_of(&name) {
            if best.as_ref().is_some_and(|b| b.version >= v) {
                continue;
            }
            v
        } else {
            continue;
        };
        best = Some(Found {
            name,
            version,
            entry,
        });
        if version == GENERIC_VERSION {
            break;
        }
    }
    Ok(best)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_follow_module_1_and_8() {
        assert_eq!(version_of(b"DP3_V137IMG"), Some(137));
        assert_eq!(version_of(b"DP3_V000IMG"), Some(0));
        assert_eq!(version_of(b"DP3_V599IMG"), None);
        assert_eq!(version_of(b"DP3_V13AIMG"), None);
        assert_eq!(version_of(b"DP3_V137BIN"), None);
        assert_eq!(&name_of(137), b"DP3_V137IMG");
        assert_eq!(&name_of(7), b"DP3_V007IMG");
        assert_eq!(&name_of(GENERIC_VERSION), GENERIC);
    }
}
