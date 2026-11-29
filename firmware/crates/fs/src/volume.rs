//! Mounting, cluster chains, and file reads.

use crate::dir::DirEntry;
use crate::name::{Name, short_matches};
use crate::{BLOCK, BlockDevice, Error, attr, le16, le32, part};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Fat12,
    Fat16,
    Fat32,
    ExFat,
}

/// Where a file's or directory's bytes live.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Extent {
    /// The FAT12 and FAT16 root: a fixed byte range of the volume.
    Fixed { offset: u64, len: u64 },
    /// A cluster chain, or with `contiguous` a run of clusters that the
    /// FAT does not describe (exFAT's NoFatChain). `len` bounds it when
    /// the directory entry gives one.
    Chain {
        first: u32,
        contiguous: bool,
        len: Option<u64>,
    },
}

/// A remembered chain position, so sequential access never rewalks.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Walk {
    cluster: u32,
    index: u64,
}

/// A directory to list or search.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dir {
    pub(crate) extent: Extent,
    pub(crate) exfat: bool,
}

/// An open file: a position over its clusters. Reads go through the
/// [`Volume`] it came from.
#[derive(Clone, Debug)]
pub struct File {
    extent: Extent,
    size: u64,
    valid: u64,
    pos: u64,
    walk: Walk,
}

impl File {
    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn position(&self) -> u64 {
        self.pos
    }

    /// Moves to `pos`, clamped to the end. Reading after a backward seek
    /// rewalks a fragmented chain from its start.
    pub fn seek(&mut self, pos: u64) {
        self.pos = pos.min(self.size);
    }
}

#[derive(Clone)]
struct Cache {
    lba: u64,
    block: [u8; BLOCK],
}

impl Cache {
    const fn new() -> Self {
        Self {
            lba: u64::MAX,
            block: [0; BLOCK],
        }
    }

    fn load<D: BlockDevice>(
        &mut self,
        dev: &mut D,
        lba: u64,
    ) -> Result<&[u8; BLOCK], Error<D::Error>> {
        if self.lba != lba {
            self.lba = u64::MAX;
            dev.read(lba, &mut self.block).map_err(Error::Device)?;
            self.lba = lba;
        }
        Ok(&self.block)
    }
}

/// The layout a boot sector describes, in bytes from the volume start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Geometry {
    kind: Kind,
    base: u64,
    cluster_shift: u32,
    fat: u64,
    fat_len: u64,
    heap: u64,
    clusters: u32,
    root: Extent,
}

/// Largest directory: FAT's 65,536 entries, exFAT's 256 MiB.
const FAT_DIR_MAX: u64 = 65536 * 32;
const EXFAT_DIR_MAX: u64 = 256 << 20;

/// A mounted volume. A clone shares nothing but the device's own state,
/// so each open file can have its own, caches included.
#[derive(Clone)]
pub struct Volume<D> {
    dev: D,
    g: Geometry,
    fat_cache: Cache,
    data_cache: Cache,
}

impl<D: BlockDevice> Volume<D> {
    pub fn mount(dev: D) -> Result<Self, Error<D::Error>> {
        Self::mount_at(dev, 0)
    }

    /// Mounts the disk that starts at block `first` of `dev`: its block 0
    /// is a boot sector or an MBR or GPT whose entries count from there.
    /// Block numbers elsewhere stay the device's.
    pub fn mount_at(mut dev: D, first: u64) -> Result<Self, Error<D::Error>> {
        let g = part::find(&mut dev, first, |block, base| {
            parse_fat(block, base).or_else(|| parse_exfat(block, base))
        })
        .map_err(Error::Device)?
        .ok_or(Error::NoFilesystem)?;
        Ok(Self {
            dev,
            g,
            fat_cache: Cache::new(),
            data_cache: Cache::new(),
        })
    }

    pub fn kind(&self) -> Kind {
        self.g.kind
    }

    pub fn cluster_size(&self) -> u64 {
        1 << self.g.cluster_shift
    }

    /// The block the volume starts at.
    pub fn start_block(&self) -> u64 {
        self.g.base
    }

    pub fn into_device(self) -> D {
        self.dev
    }

    pub fn root(&self) -> Dir {
        Dir {
            extent: self.g.root,
            exfat: self.g.kind == Kind::ExFat,
        }
    }

    pub(crate) fn root_entry(&self) -> DirEntry {
        DirEntry {
            name: Name::empty(),
            short: None,
            attributes: attr::DIRECTORY,
            extent: self.g.root,
            size: 0,
            valid_size: 0,
        }
    }

    pub fn open_dir(&self, entry: &DirEntry) -> Result<Dir, Error<D::Error>> {
        if !entry.is_dir() {
            return Err(Error::NotADirectory);
        }
        Ok(Dir {
            extent: entry.extent,
            exfat: self.g.kind == Kind::ExFat,
        })
    }

    pub fn open_file(&self, entry: &DirEntry) -> Result<File, Error<D::Error>> {
        if entry.is_dir() {
            return Err(Error::NotAFile);
        }
        Ok(File {
            extent: entry.extent,
            size: entry.size,
            valid: entry.valid_size.min(entry.size),
            pos: 0,
            walk: Walk::default(),
        })
    }

    /// The entry named `name` in `dir`, by long or 8.3 name, ignoring case.
    pub fn find(&mut self, dir: &Dir, name: &str) -> Result<DirEntry, Error<D::Error>> {
        let mut cursor = dir.cursor();
        while let Some(entry) = self.next_entry(&mut cursor)? {
            if entry.name.eq_ignore_case(name)
                || entry.short.is_some_and(|s| short_matches(&s, name))
            {
                return Ok(entry);
            }
        }
        Err(Error::NotFound)
    }

    /// The entry at a `/`-separated path from the root, ignoring case.
    /// The root itself is a directory entry with an empty name.
    pub fn stat(&mut self, path: &str) -> Result<DirEntry, Error<D::Error>> {
        let mut entry = self.root_entry();
        for part in path.split('/').filter(|part| !part.is_empty()) {
            let dir = self.open_dir(&entry)?;
            entry = self.find(&dir, part)?;
        }
        Ok(entry)
    }

    /// Reads from the file's position, returning the bytes read: fewer
    /// than `buf` holds only at the end of the file.
    pub fn read(&mut self, file: &mut File, buf: &mut [u8]) -> Result<usize, Error<D::Error>> {
        let len = (file.size - file.pos).min(buf.len() as u64) as usize;
        let mask = self.cluster_size() - 1;
        let mut done = 0;
        while done < len {
            let pos = file.pos;
            let room = (len - done) as u64;
            if pos >= file.valid {
                // exFAT: past the valid data length the file reads as zeros.
                buf[done..len].fill(0);
                file.pos += room;
                break;
            }
            let n = room.min(mask + 1 - (pos & mask)).min(file.valid - pos) as usize;
            let at = self
                .locate(&file.extent, &mut file.walk, pos)?
                .ok_or(Error::Corrupt)?;
            self.read_bytes(at, &mut buf[done..done + n])?;
            done += n;
            file.pos += n as u64;
        }
        Ok(len)
    }

    /// The volume byte offset of `offset` within an extent, or `None`
    /// past its end.
    pub(crate) fn locate(
        &mut self,
        extent: &Extent,
        walk: &mut Walk,
        offset: u64,
    ) -> Result<Option<u64>, Error<D::Error>> {
        match *extent {
            Extent::Fixed { offset: start, len } => Ok((offset < len).then(|| start + offset)),
            Extent::Chain {
                first,
                contiguous,
                len,
            } => {
                if len.is_some_and(|len| offset >= len) {
                    return Ok(None);
                }
                let shift = self.g.cluster_shift;
                let Some(cluster) = self.cluster_at(first, contiguous, walk, offset >> shift)?
                else {
                    return Ok(None);
                };
                let within = offset & ((1 << shift) - 1);
                Ok(Some(
                    self.g.heap + (u64::from(cluster - 2) << shift) + within,
                ))
            }
        }
    }

    /// The `index`th cluster of a chain, or `None` past the chain's end.
    fn cluster_at(
        &mut self,
        first: u32,
        contiguous: bool,
        walk: &mut Walk,
        index: u64,
    ) -> Result<Option<u32>, Error<D::Error>> {
        let end = u64::from(self.g.clusters) + 2;
        // No chain can be longer than the volume; a longer one loops.
        if first < 2 || u64::from(first) >= end || index >= u64::from(self.g.clusters) {
            return Err(Error::Corrupt);
        }
        if contiguous {
            let cluster = u64::from(first) + index;
            return if cluster < end {
                Ok(Some(cluster as u32))
            } else {
                Err(Error::Corrupt)
            };
        }
        if walk.cluster == 0 || walk.index > index {
            *walk = Walk {
                cluster: first,
                index: 0,
            };
        }
        while walk.index < index {
            match self.next_cluster(walk.cluster)? {
                Some(next) => {
                    *walk = Walk {
                        cluster: next,
                        index: walk.index + 1,
                    }
                }
                None => return Ok(None),
            }
        }
        Ok(Some(walk.cluster))
    }

    /// The FAT's successor of `cluster`; `None` at the end of the chain.
    fn next_cluster(&mut self, cluster: u32) -> Result<Option<u32>, Error<D::Error>> {
        let c = u64::from(cluster);
        let (value, end) = match self.g.kind {
            Kind::Fat12 => {
                let at = c + c / 2;
                let pair = u16::from_le_bytes([self.fat_byte(at)?, self.fat_byte(at + 1)?]);
                let value = if cluster & 1 == 1 {
                    pair >> 4
                } else {
                    pair & 0xFFF
                };
                (u32::from(value), 0xFF8)
            }
            Kind::Fat16 => (u32::from(le16(&self.fat_entry(c * 2)?, 0)), 0xFFF8),
            Kind::Fat32 => (le32(&self.fat_entry(c * 4)?, 0) & 0x0FFF_FFFF, 0x0FFF_FFF8),
            Kind::ExFat => (le32(&self.fat_entry(c * 4)?, 0), 0xFFFF_FFF8),
        };
        if value >= end {
            return Ok(None);
        }
        if value < 2 || value >= self.g.clusters + 2 {
            return Err(Error::Corrupt);
        }
        Ok(Some(value))
    }

    fn fat_byte(&mut self, at: u64) -> Result<u8, Error<D::Error>> {
        Ok(self.fat_entry(at)?[0])
    }

    /// Four bytes of the FAT at `at`; entries never straddle a block.
    fn fat_entry(&mut self, at: u64) -> Result<[u8; 4], Error<D::Error>> {
        if at >= self.g.fat_len {
            return Err(Error::Corrupt);
        }
        let at = self.g.fat + at;
        let lba = self.lba(at)?;
        let block = self.fat_cache.load(&mut self.dev, lba)?;
        let within = (at % BLOCK as u64) as usize;
        let mut out = [0; 4];
        let n = (BLOCK - within).min(4);
        out[..n].copy_from_slice(&block[within..within + n]);
        Ok(out)
    }

    fn lba(&self, at: u64) -> Result<u64, Error<D::Error>> {
        self.g
            .base
            .checked_add(at / BLOCK as u64)
            .ok_or(Error::Corrupt)
    }

    /// Reads volume bytes, whole blocks straight into `buf`.
    pub(crate) fn read_bytes(
        &mut self,
        mut at: u64,
        buf: &mut [u8],
    ) -> Result<(), Error<D::Error>> {
        let mut done = 0;
        while done < buf.len() {
            let lba = self.lba(at)?;
            let within = (at % BLOCK as u64) as usize;
            let left = buf.len() - done;
            let n = if within == 0 && left >= BLOCK {
                let n = left - left % BLOCK;
                self.dev
                    .read(lba, &mut buf[done..done + n])
                    .map_err(Error::Device)?;
                n
            } else {
                let block = self.data_cache.load(&mut self.dev, lba)?;
                let n = (BLOCK - within).min(left);
                buf[done..done + n].copy_from_slice(&block[within..within + n]);
                n
            };
            done += n;
            at += n as u64;
        }
        Ok(())
    }

    pub(crate) fn dir_limit(&self) -> u64 {
        if self.g.kind == Kind::ExFat {
            EXFAT_DIR_MAX
        } else {
            FAT_DIR_MAX
        }
    }

    pub(crate) fn is_fat32(&self) -> bool {
        self.g.kind == Kind::Fat32
    }
}

fn parse_fat(b: &[u8; BLOCK], base: u64) -> Option<Geometry> {
    if !((b[0] == 0xEB && b[2] == 0x90) || b[0] == 0xE9) {
        return None;
    }
    let bps = u64::from(le16(b, 11));
    let spc = u64::from(b[13]);
    if !matches!(bps, 512 | 1024 | 2048 | 4096) || !spc.is_power_of_two() || bps * spc > 256 << 10 {
        return None;
    }
    let reserved = u64::from(le16(b, 14));
    let fats = u64::from(b[16]);
    let root_entries = u64::from(le16(b, 17));
    let total = match le16(b, 19) {
        0 => u64::from(le32(b, 32)),
        n => u64::from(n),
    };
    let fat_size = match le16(b, 22) {
        0 => u64::from(le32(b, 36)),
        n => u64::from(n),
    };
    if reserved == 0 || fats == 0 || fat_size == 0 {
        return None;
    }
    let root_sectors = (root_entries * 32).div_ceil(bps);
    let meta = reserved + fats * fat_size + root_sectors;
    let clusters = total.checked_sub(meta)? / spc;
    let kind = match clusters {
        0 => return None,
        1..4085 => Kind::Fat12,
        4085..65525 => Kind::Fat16,
        _ => Kind::Fat32,
    };
    let fat_len = fat_size * bps;
    let mut active = 0;
    let root = if kind == Kind::Fat32 {
        let flags = le16(b, 40);
        if flags & 0x80 != 0 {
            active = u64::from(flags & 0x0F);
        }
        Extent::Chain {
            first: le32(b, 44),
            contiguous: false,
            len: None,
        }
    } else {
        if root_entries == 0 {
            return None;
        }
        Extent::Fixed {
            offset: (reserved + fats * fat_size) * bps,
            len: root_entries * 32,
        }
    };
    if active >= fats {
        return None;
    }
    let covered = match kind {
        Kind::Fat12 => fat_len * 2 / 3,
        Kind::Fat16 => fat_len / 2,
        _ => fat_len / 4,
    };
    let clusters = clusters.min(covered.checked_sub(2)?).min(0x0FFF_FFF5) as u32;
    let g = Geometry {
        kind,
        base,
        cluster_shift: (bps * spc).trailing_zeros(),
        fat: (reserved + active * fat_size) * bps,
        fat_len,
        heap: meta * bps,
        clusters,
        root,
    };
    root_ok(&g).then_some(g)
}

fn parse_exfat(b: &[u8; BLOCK], base: u64) -> Option<Geometry> {
    if &b[3..11] != b"EXFAT   " || b[11..64].iter().any(|&x| x != 0) {
        return None;
    }
    let bps_shift = u32::from(b[108]);
    let spc_shift = u32::from(b[109]);
    if !(9..=12).contains(&bps_shift) || bps_shift + spc_shift > 25 {
        return None;
    }
    let fats = u64::from(b[110]);
    let active = u64::from(le16(b, 106) & 1);
    let fat_length = u64::from(le32(b, 84));
    let clusters = le32(b, 92);
    if !(1..=2).contains(&fats)
        || active >= fats
        || clusters == 0
        || clusters > 0xFFFF_FFF5
        || fat_length << bps_shift < (u64::from(clusters) + 2) * 4
    {
        return None;
    }
    let g = Geometry {
        kind: Kind::ExFat,
        base,
        cluster_shift: bps_shift + spc_shift,
        fat: (u64::from(le32(b, 80)) + active * fat_length) << bps_shift,
        fat_len: fat_length << bps_shift,
        heap: u64::from(le32(b, 88)) << bps_shift,
        clusters,
        root: Extent::Chain {
            first: le32(b, 96),
            contiguous: false,
            len: None,
        },
    };
    root_ok(&g).then_some(g)
}

fn root_ok(g: &Geometry) -> bool {
    match g.root {
        Extent::Chain { first, .. } => first >= 2 && u64::from(first) < u64::from(g.clusters) + 2,
        Extent::Fixed { .. } => true,
    }
}
