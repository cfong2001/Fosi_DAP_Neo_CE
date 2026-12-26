//! Program images: the header check core 0 makes before it loads one.

use crate::abi::{
    CE_ABI_VERSION, CE_CODE_SIZE, CE_IMAGE_HEADER_OFFSET, CE_IMAGE_MAGIC, CE_IMG_BYTES,
    CE_IMG_NAME_BYTES, CE_IMG_OFS_IMAGE_CRC32, CE_PROGRAM_RAM, Codec, ImageHeader, split_ok,
};
use core::mem::offset_of;

/// The bytes from the start of an image to the end of its header.
pub const HEADER_END: usize = (CE_IMAGE_HEADER_OFFSET + CE_IMG_BYTES) as usize;

/// Why an image was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageError {
    /// Reading the image failed or ended early.
    Io,
    /// The magic or the ABI version is wrong.
    NotAnImage,
    /// `image_bytes` is not the file's length or exceeds the code region.
    Size,
    /// The CRC-32 does not match.
    Crc,
    /// The split of program space breaks `CE_SPLIT_OK`.
    Split,
}

/// A checked image header: what core 0 needs to load and drive the program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Program {
    name: [u8; CE_IMG_NAME_BYTES as usize],
    pub codec_mask: u32,
    pub image_bytes: u32,
    pub crc32: u32,
    pub ram_bytes: u32,
    /// Core-0 address and size of the input ring.
    pub in_ring: u32,
    pub in_ring_bytes: u32,
    /// Core-0 address and size of the PCM ring.
    pub out_ring: u32,
    pub out_ring_bytes: u32,
}

impl Program {
    /// Parses and checks the header at the front of an image of
    /// `file_bytes` bytes. The CRC is checked separately, over the image.
    pub fn parse(front: &[u8; HEADER_END], file_bytes: u64) -> Result<Program, ImageError> {
        let at = CE_IMAGE_HEADER_OFFSET as usize;
        let word = |offset: usize| {
            let b = &front[at + offset..at + offset + 4];
            u32::from_le_bytes([b[0], b[1], b[2], b[3]])
        };
        if word(offset_of!(ImageHeader, magic)) != CE_IMAGE_MAGIC
            || word(offset_of!(ImageHeader, abi_version)) != CE_ABI_VERSION
        {
            return Err(ImageError::NotAnImage);
        }
        let image_bytes = word(offset_of!(ImageHeader, image_bytes));
        if u64::from(image_bytes) != file_bytes
            || image_bytes > CE_CODE_SIZE
            || (image_bytes as usize) < HEADER_END
        {
            return Err(ImageError::Size);
        }
        let ram_bytes = word(offset_of!(ImageHeader, ram_bytes));
        let in_ring_bytes = word(offset_of!(ImageHeader, in_ring_bytes));
        let out_ring_bytes = word(offset_of!(ImageHeader, out_ring_bytes));
        if !split_ok(ram_bytes, in_ring_bytes, out_ring_bytes) {
            return Err(ImageError::Split);
        }
        let name_at = at + offset_of!(ImageHeader, name);
        let mut name = [0; CE_IMG_NAME_BYTES as usize];
        name.copy_from_slice(&front[name_at..name_at + CE_IMG_NAME_BYTES as usize]);
        let in_ring = CE_PROGRAM_RAM + ram_bytes;
        Ok(Program {
            name,
            codec_mask: word(offset_of!(ImageHeader, codec_mask)),
            image_bytes,
            crc32: word(offset_of!(ImageHeader, image_crc32)),
            ram_bytes,
            in_ring,
            in_ring_bytes,
            out_ring: in_ring + in_ring_bytes,
            out_ring_bytes,
        })
    }

    /// The program's name, up to its first NUL.
    pub fn name(&self) -> &str {
        let len = self
            .name
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(self.name.len());
        core::str::from_utf8(&self.name[..len]).unwrap_or("?")
    }

    pub fn carries(&self, codec: Codec) -> bool {
        self.codec_mask & codec.bit() != 0
    }
}

/// The image offset of the CRC field, which the CRC covers as zero.
pub const CRC_FIELD: usize = (CE_IMAGE_HEADER_OFFSET + CE_IMG_OFS_IMAGE_CRC32) as usize;

/// zlib's CRC-32 (reflected 0xEDB88320), fed in pieces.
#[derive(Clone, Copy, Debug)]
pub struct Crc32(pub(crate) u32);

const CRC_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
};

impl Default for Crc32 {
    fn default() -> Self {
        Crc32(!0)
    }
}

impl Crc32 {
    pub fn update(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = CRC_TABLE[((self.0 ^ u32::from(b)) & 0xFF) as usize] ^ (self.0 >> 8);
        }
    }

    pub fn finish(self) -> u32 {
        !self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_matches_zlib() {
        let mut crc = Crc32::default();
        crc.update(b"123456789");
        assert_eq!(crc.finish(), 0xCBF4_3926);
    }
}
