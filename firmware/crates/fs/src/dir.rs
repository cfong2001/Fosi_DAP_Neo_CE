//! Directory entries: FAT long-name sequences and 8.3 entries, and exFAT
//! entry sets.

use crate::name::Name;
use crate::volume::{Dir, Extent, Walk};
use crate::{BLOCK, BlockDevice, Error, Volume, attr, le16, le32, le64};

/// One file or directory. `.` and `..` are never listed.
#[derive(Clone, Debug)]
pub struct DirEntry {
    pub(crate) name: Name,
    pub(crate) short: Option<[u8; 11]>,
    pub(crate) attributes: u8,
    pub(crate) extent: Extent,
    pub(crate) size: u64,
    pub(crate) valid_size: u64,
    pub(crate) created: u16,
}

impl DirEntry {
    /// The long name, or the 8.3 name as Windows shows it.
    pub fn name(&self) -> &Name {
        &self.name
    }

    /// The raw 8.3 name on FAT (`NAME    EXT`); exFAT has none.
    pub fn short_name(&self) -> Option<&[u8; 11]> {
        self.short.as_ref()
    }

    pub fn attributes(&self) -> u8 {
        self.attributes
    }

    pub fn is_dir(&self) -> bool {
        self.attributes & attr::DIRECTORY != 0
    }

    pub fn is_hidden(&self) -> bool {
        self.attributes & attr::HIDDEN != 0
    }

    /// File size in bytes; 0 for directories.
    pub fn size(&self) -> u64 {
        self.size
    }

    /// The day it was put on the card, as FAT writes dates: its creation
    /// date, or its last change where that is not kept.
    pub fn created(&self) -> u16 {
        self.created
    }

    /// The first cluster, 0 for an empty file. With the directory it sits
    /// in, it identifies the file.
    pub fn first_cluster(&self) -> u32 {
        match self.extent {
            Extent::Chain { first, .. } => first,
            Extent::Fixed { .. } => 0,
        }
    }
}

/// A position in a directory listing.
#[derive(Clone, Debug)]
pub struct DirCursor {
    dir: Dir,
    pos: u64,
    walk: Walk,
    done: bool,
}

impl DirCursor {
    /// Back to the directory's first entry.
    pub fn rewind(&mut self) {
        *self = self.dir.cursor();
    }

    /// The byte position of the next record: a cursor from
    /// [`Dir::cursor_at`] there yields the same entry next.
    pub fn position(&self) -> u64 {
        self.pos
    }
}

impl Dir {
    pub fn cursor(&self) -> DirCursor {
        self.cursor_at(0)
    }

    /// A cursor at byte `pos` of the directory, as
    /// [`DirCursor::position`] gave it.
    pub fn cursor_at(&self, pos: u64) -> DirCursor {
        DirCursor {
            dir: *self,
            pos: pos & !31,
            walk: Walk::default(),
            done: false,
        }
    }
}

/// Where a long-name entry keeps its 13 UTF-16 units.
const LFN_UNITS: [usize; 13] = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];

impl<D: BlockDevice> Volume<D> {
    /// The next entry, or `None` at the end of the directory.
    pub fn next_entry(
        &mut self,
        cursor: &mut DirCursor,
    ) -> Result<Option<DirEntry>, Error<D::Error>> {
        if cursor.dir.exfat {
            self.next_exfat(cursor)
        } else {
            self.next_fat(cursor)
        }
    }

    fn record(&mut self, cursor: &mut DirCursor) -> Result<Option<[u8; 32]>, Error<D::Error>> {
        if cursor.done {
            return Ok(None);
        }
        if cursor.pos >= self.dir_limit() {
            return Err(Error::Corrupt);
        }
        let Some(at) = self.locate(&cursor.dir.extent, &mut cursor.walk, cursor.pos)? else {
            cursor.done = true;
            return Ok(None);
        };
        debug_assert!(at % BLOCK as u64 <= (BLOCK - 32) as u64);
        let record = self.dir_record(&cursor.dir.extent, at)?;
        cursor.pos += 32;
        Ok(Some(record))
    }

    /// The next 32-byte record as stored, deleted ones included, or `None`
    /// at the end of the directory (its extent, or a record whose first
    /// byte is 0). For a walk that only fingerprints a directory.
    pub fn next_record(
        &mut self,
        cursor: &mut DirCursor,
    ) -> Result<Option<[u8; 32]>, Error<D::Error>> {
        let record = self.record(cursor)?;
        if record.is_some_and(|r| r[0] == 0) {
            cursor.done = true;
            return Ok(None);
        }
        Ok(record)
    }

    /// The subdirectory a raw record names: on FAT a live 8.3 record with
    /// the directory attribute (not `.` or `..`), on exFAT the stream
    /// extension record (0xC0) of a directory's entry set.
    pub fn dir_of(&self, record: &[u8; 32]) -> Option<Dir> {
        let exfat = self.g.kind == crate::Kind::ExFat;
        let extent = if exfat {
            (record[0] == 0xC0).then(|| Extent::Chain {
                first: le32(record, 20),
                contiguous: record[1] & 2 != 0,
                len: Some(le64(record, 24)),
            })?
        } else {
            let high = if self.is_fat32() {
                u32::from(le16(record, 20)) << 16
            } else {
                0
            };
            (record[11] & (attr::DIRECTORY | attr::VOLUME) == attr::DIRECTORY
                && record[0] != b'.'
                && record[0] != 0xE5)
                .then(|| Extent::Chain {
                    first: high | u32::from(le16(record, 26)),
                    contiguous: false,
                    len: None,
                })?
        };
        let Extent::Chain { first, .. } = extent else {
            return None;
        };
        (first >= 2 && first < self.g.clusters + 2).then_some(Dir { extent, exfat })
    }

    fn next_fat(&mut self, cursor: &mut DirCursor) -> Result<Option<DirEntry>, Error<D::Error>> {
        let mut long = [0u16; 20 * 13];
        // The ordinal the next long-name entry must carry; 0 when none.
        let mut expect = 0u8;
        let mut checksum = 0u8;
        let mut complete = false;
        while let Some(r) = self.record(cursor)? {
            match r[0] {
                0x00 => {
                    cursor.done = true;
                    return Ok(None);
                }
                0xE5 => {
                    (expect, complete) = (0, false);
                    continue;
                }
                _ => {}
            }
            let attributes = r[11];
            if attributes & 0x3F == 0x0F {
                let ord = r[0] & 0x1F;
                let starts = r[0] & 0x40 != 0 && (1..=20).contains(&ord);
                if starts || (expect != 0 && ord == expect && r[13] == checksum) {
                    if starts {
                        long.fill(0xFFFF);
                        checksum = r[13];
                    }
                    let base = usize::from(ord - 1) * 13;
                    for (i, &at) in LFN_UNITS.iter().enumerate() {
                        long[base + i] = le16(&r, at);
                    }
                    expect = ord - 1;
                    complete = expect == 0;
                } else {
                    (expect, complete) = (0, false);
                }
                continue;
            }
            let short: [u8; 11] = r[..11].try_into().unwrap_or([b' '; 11]);
            let use_long = complete && short_checksum(&short) == checksum;
            (expect, complete) = (0, false);
            if attributes & attr::VOLUME != 0
                || short == *b".          "
                || short == *b"..         "
            {
                continue;
            }
            let long_len = long
                .iter()
                .position(|&u| u == 0 || u == 0xFFFF)
                .unwrap_or(long.len());
            // Built in place: a name is 512 bytes, which each move copies.
            let mut name = Name::empty();
            if !(use_long && long_len > 0 && name.set_units(&long[..long_len])) {
                name.set_short(&short, r[12] & 0x08 != 0, r[12] & 0x10 != 0);
            }
            let high = if self.is_fat32() {
                u32::from(le16(&r, 20)) << 16
            } else {
                0
            };
            let is_dir = attributes & attr::DIRECTORY != 0;
            let size = if is_dir { 0 } else { u64::from(le32(&r, 28)) };
            return Ok(Some(DirEntry {
                name,
                short: Some(short),
                attributes,
                extent: Extent::Chain {
                    first: high | u32::from(le16(&r, 26)),
                    contiguous: false,
                    len: None,
                },
                size,
                valid_size: size,
                created: match le16(&r, 16) {
                    0 => le16(&r, 24),
                    day => day,
                },
            }));
        }
        Ok(None)
    }

    fn next_exfat(&mut self, cursor: &mut DirCursor) -> Result<Option<DirEntry>, Error<D::Error>> {
        while let Some(file) = self.record(cursor)? {
            match file[0] {
                0x00 => {
                    cursor.done = true;
                    return Ok(None);
                }
                0x85 => {}
                // Unused and deleted entries, the bitmap, up-case table,
                // label, GUID and other sets' secondaries.
                _ => continue,
            }
            let secondaries = usize::from(file[1]);
            if !(2..=18).contains(&secondaries) {
                continue;
            }
            let mut sum = set_checksum(0, &file, true);
            let mut units = [0u16; Name::MAX];
            let (mut collected, mut stream, mut valid) = (0, None, true);
            for i in 0..secondaries {
                let Some(s) = self.record(cursor)? else {
                    return Ok(None);
                };
                if (s[0] & 0xC0 != 0xC0 && s[0] & 0x80 != 0) || s[0] == 0 {
                    // A primary entry or the end: this set is short. Leave
                    // the entry for the next call.
                    cursor.pos -= 32;
                    valid = false;
                    break;
                }
                sum = set_checksum(sum, &s, false);
                match (i, s[0]) {
                    (0, 0xC0) => stream = Some(s),
                    (0, _) => valid = false,
                    (_, 0xC1) => {
                        for unit in (2..32).step_by(2).map(|at| le16(&s, at)) {
                            if collected < units.len() {
                                units[collected] = unit;
                                collected += 1;
                            }
                        }
                    }
                    (_, t) if t & 0x80 == 0 => valid = false,
                    _ => {}
                }
            }
            let Some(s) = stream.filter(|_| valid && sum == le16(&file, 2)) else {
                continue;
            };
            let name_len = usize::from(s[3]);
            if name_len == 0 || name_len > collected {
                continue;
            }
            let Some(name) = Name::from_units(&units[..name_len]) else {
                continue;
            };
            let flags = s[1];
            let attributes = le16(&file, 4) as u8;
            let is_dir = attributes & attr::DIRECTORY != 0;
            let data_len = le64(&s, 24);
            let first = if flags & 1 != 0 { le32(&s, 20) } else { 0 };
            return Ok(Some(DirEntry {
                name,
                short: None,
                attributes,
                extent: Extent::Chain {
                    first,
                    contiguous: flags & 2 != 0,
                    len: is_dir.then_some(data_len),
                },
                size: if is_dir { 0 } else { data_len },
                valid_size: if is_dir { 0 } else { le64(&s, 8).min(data_len) },
                // Its creation and change stamps: the date is the high half.
                created: match le16(&file, 10) {
                    0 => le16(&file, 14),
                    day => day,
                },
            }));
        }
        Ok(None)
    }
}

fn short_checksum(short: &[u8; 11]) -> u8 {
    short
        .iter()
        .fold(0u8, |sum, &b| sum.rotate_right(1).wrapping_add(b))
}

/// exFAT's entry-set checksum; the file entry's own checksum field is
/// skipped.
fn set_checksum(sum: u16, record: &[u8; 32], first: bool) -> u16 {
    record.iter().enumerate().fold(sum, |sum, (i, &b)| {
        if first && (i == 2 || i == 3) {
            sum
        } else {
            sum.rotate_right(1).wrapping_add(u16::from(b))
        }
    })
}
