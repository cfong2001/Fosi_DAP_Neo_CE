//! A FAT12, FAT16, FAT32 and exFAT reader over 512-byte blocks, with a
//! writer for root files on FAT16 and FAT32 ([`NewFile`], `write.rs`).
//!
//! [`Volume::mount`] finds the file system: a boot sector at block 0, or
//! the first MBR or GPT partition that holds one. Directories are read with
//! a [`DirCursor`] and yield long names (UTF-16, with 8.3 names shown the
//! way Windows and Linux show them), files with [`File`], which reads and
//! seeks through fragmented cluster chains and exFAT's contiguous
//! (NoFatChain) extents. Lookups by path ignore letter case and match
//! either the long or the 8.3 name.
//!
//! Every on-disk value is checked before use: a corrupt volume gives
//! [`Error::Corrupt`], never a panic or an endless chain walk. No heap is
//! used; a volume carries two 512-byte block caches.

#![no_std]

mod dir;
mod name;
mod part;
mod volume;
mod write;

pub use dir::{DirCursor, DirEntry};
pub use name::Name;
pub use volume::{Dir, File, Kind, Volume};
pub use write::{BlockWrite, NewFile};

/// Bytes per device block.
pub const BLOCK: usize = 512;

/// A device of 512-byte blocks.
pub trait BlockDevice {
    type Error;
    /// Fills `buf`, a whole number of blocks, starting at block `lba`.
    fn read(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), Self::Error>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error<E> {
    Device(E),
    /// No FAT or exFAT boot sector at block 0 or in any partition.
    NoFilesystem,
    /// An on-disk structure is inconsistent.
    Corrupt,
    NotFound,
    NotADirectory,
    NotAFile,
    /// No free cluster or directory record is left, or a write falls
    /// outside the file.
    Full,
    /// Writes need FAT16 or FAT32.
    Unsupported,
}

/// Attribute bits of a directory entry.
pub mod attr {
    pub const READ_ONLY: u8 = 0x01;
    pub const HIDDEN: u8 = 0x02;
    pub const SYSTEM: u8 = 0x04;
    pub const VOLUME: u8 = 0x08;
    pub const DIRECTORY: u8 = 0x10;
    pub const ARCHIVE: u8 = 0x20;
}

fn le16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn le64(b: &[u8], at: usize) -> u64 {
    u64::from(le32(b, at)) | (u64::from(le32(b, at + 4)) << 32)
}
