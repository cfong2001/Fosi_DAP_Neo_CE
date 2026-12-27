//! Where the volume starts: the disk's block 0 itself, or MBR and GPT
//! partitions. The disk starts at block `first` of the device.

use crate::{BLOCK, BlockDevice, le32, le64};

/// The first of the disk's block 0, the four MBR entries (or the GPT
/// entries when the MBR is protective) whose boot block `parse` accepts.
/// `parse` gets device block numbers.
pub fn find<D: BlockDevice, T>(
    dev: &mut D,
    first: u64,
    parse: impl Fn(&[u8; BLOCK], u64) -> Option<T>,
) -> Result<Option<T>, D::Error> {
    let mut block0 = [0u8; BLOCK];
    dev.read(first, &mut block0)?;
    if let Some(found) = parse(&block0, first) {
        return Ok(Some(found));
    }
    if block0[510..512] != [0x55, 0xAA] {
        return Ok(None);
    }
    let mut block = [0u8; BLOCK];
    let mut try_at = |dev: &mut D, start: u64| -> Result<Option<T>, D::Error> {
        let Some(at) = start.checked_add(first).filter(|_| start != 0) else {
            return Ok(None);
        };
        dev.read(at, &mut block)?;
        Ok(parse(&block, at))
    };
    let mut gpt = false;
    for i in 0..4 {
        let entry = &block0[446 + 16 * i..462 + 16 * i];
        match entry[4] {
            0x00 | 0x05 | 0x0F | 0x85 => {}
            0xEE => gpt = true,
            _ => {
                if let Some(found) = try_at(dev, u64::from(le32(entry, 8)))? {
                    return Ok(Some(found));
                }
            }
        }
    }
    if !gpt {
        return Ok(None);
    }
    let mut header = [0u8; BLOCK];
    dev.read(first + 1, &mut header)?;
    if &header[0..8] != b"EFI PART" {
        return Ok(None);
    }
    let table = le64(&header, 72);
    let count = le32(&header, 80).min(256) as usize;
    let size = le32(&header, 84) as usize;
    if !(128..=BLOCK).contains(&size) || !BLOCK.is_multiple_of(size) {
        return Ok(None);
    }
    let per_block = BLOCK / size;
    let mut entries = [0u8; BLOCK];
    for n in 0..count {
        if n % per_block == 0 {
            let Some(lba) = table
                .checked_add(first)
                .and_then(|lba| lba.checked_add((n / per_block) as u64))
            else {
                return Ok(None);
            };
            dev.read(lba, &mut entries)?;
        }
        let entry = &entries[(n % per_block) * size..][..size];
        if entry[..16].iter().any(|&b| b != 0)
            && let Some(found) = try_at(dev, le64(entry, 32))?
        {
            return Ok(Some(found));
        }
    }
    Ok(None)
}
