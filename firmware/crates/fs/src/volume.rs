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
    pub(crate) cluster: u32,
    pub(crate) index: u64,
}

/// A directory to list or search.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dir {
    pub(crate) extent: Extent,
    pub(crate) exfat: bool,
}

impl Dir {
    /// Where a subdirectory is, for [`Volume::dir_at`]: its first cluster,
    /// then exFAT's run flag (bit 31) and length (bit 30 and the length in
    /// bytes, at most 256 MiB). `None` for a FAT12/16 root.
    pub fn location(&self) -> Option<[u32; 2]> {
        match self.extent {
            Extent::Chain {
                first,
                contiguous,
                len,
            } => Some([
                first,
                u32::from(contiguous) << 31
                    | len.map_or(0, |l| 1 << 30 | l.min(EXFAT_DIR_MAX) as u32),
            ]),
            Extent::Fixed { .. } => None,
        }
    }
}

/// An open file: a position over its clusters. Reads go through the
/// [`Volume`] it came from.
#[derive(Clone, Debug)]
pub struct File {
    pub(crate) extent: Extent,
    size: u64,
    valid: u64,
    pos: u64,
    pub(crate) walk: Walk,
}

impl File {
    pub fn size(&self) -> u64 {
        self.size
    }

    /// Where the file is, for [`Volume::file_at`]: its first cluster, its
    /// size's low 32 bits, then its high 8 bits with bit 8 set for an
    /// exFAT run the FAT does not describe. `None` for an exFAT file whose
    /// valid length stops short of its size, or a FAT12/16 root extent.
    pub fn location(&self) -> Option<[u32; 3]> {
        match self.extent {
            Extent::Chain {
                first,
                contiguous,
                len: None,
            } if self.valid == self.size && self.size >> 40 == 0 => Some([
                first,
                self.size as u32,
                (self.size >> 32) as u32 | u32::from(contiguous) << 8,
            ]),
            _ => None,
        }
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
pub(crate) struct Cache {
    pub(crate) lba: u64,
    pub(crate) block: [u8; BLOCK],
}

impl Cache {
    const fn new() -> Self {
        Self {
            lba: u64::MAX,
            block: [0; BLOCK],
        }
    }

    pub(crate) fn load<D: BlockDevice>(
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
pub(crate) struct Geometry {
    pub(crate) kind: Kind,
    pub(crate) base: u64,
    pub(crate) cluster_shift: u32,
    pub(crate) fat: u64,
    pub(crate) fat_len: u64,
    pub(crate) heap: u64,
    pub(crate) clusters: u32,
    pub(crate) root: Extent,
    /// The FAT copies a write keeps equal: from `fat`, `copies` of
    /// `stride` bytes (one, the active FAT, when FAT32 mirroring is off).
    /// 0 on exFAT, which this crate never writes.
    pub(crate) copies: u8,
    pub(crate) stride: u64,
    /// The FAT32 FSInfo sector's byte offset, 0 for none.
    pub(crate) fsinfo: u64,
    /// The number formatting gave the volume.
    pub(crate) serial: u32,
}

/// Largest directory: FAT's 65,536 entries, exFAT's 256 MiB.
const FAT_DIR_MAX: u64 = 65536 * 32;
const EXFAT_DIR_MAX: u64 = 256 << 20;

/// Sectors read ahead, in a buffer the owner lends: directory sectors
/// ([`Volume::lend_dir_cache`]) or FAT sectors ([`Volume::lend_fat_cache`]),
/// `count` of them from `lba`.
pub(crate) struct DirCache {
    pub(crate) lba: u64,
    pub(crate) count: u64,
    pub(crate) buf: Option<&'static mut [u8]>,
}

impl DirCache {
    const fn new() -> Self {
        Self {
            lba: 0,
            count: 0,
            buf: None,
        }
    }
}

/// A mounted volume. A clone shares nothing but the device's own state,
/// so each open file can have its own, caches included; a clone has no
/// directory cache until one is lent to it.
pub struct Volume<D> {
    pub(crate) dev: D,
    pub(crate) g: Geometry,
    pub(crate) fat_cache: Cache,
    pub(crate) data_cache: Cache,
    /// The FAT sector the writer changes (crate::write), apart from the
    /// readers' cache so that reading other files between two writes
    /// never drops a change; `fat_dirty` while it is not on the card.
    pub(crate) fat_write: Cache,
    pub(crate) fat_dirty: bool,
    pub(crate) dir_cache: DirCache,
    /// FAT sectors read ahead, in a buffer the owner lends
    /// ([`Volume::lend_fat_cache`]).
    pub(crate) fat_ahead: DirCache,
}

impl<D: Clone> Clone for Volume<D> {
    fn clone(&self) -> Self {
        Self {
            dev: self.dev.clone(),
            g: self.g,
            fat_cache: self.fat_cache.clone(),
            data_cache: self.data_cache.clone(),
            fat_write: self.fat_write.clone(),
            fat_dirty: self.fat_dirty,
            dir_cache: DirCache::new(),
            fat_ahead: DirCache::new(),
        }
    }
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
            fat_write: Cache::new(),
            fat_dirty: false,
            dir_cache: DirCache::new(),
            fat_ahead: DirCache::new(),
        })
    }

    /// Lends a buffer of whole sectors for reading directories ahead:
    /// each miss then reads up to that many sectors of the directory in
    /// one device read (a multiple-block read on a card), as far as its
    /// clusters follow each other. Without one, records come through the
    /// one-sector data cache.
    pub fn lend_dir_cache(&mut self, buf: &'static mut [u8]) {
        self.dir_cache = DirCache {
            lba: 0,
            count: 0,
            buf: Some(buf),
        };
    }

    /// Lends a buffer of whole sectors for reading the FAT ahead: a FAT
    /// sector that misses the one-sector FAT cache then comes with the
    /// FAT's next sectors, up to that many, in one device read. A walk
    /// along a chain then takes one multiple-block read per few thousand
    /// clusters, not one read per sector.
    pub fn lend_fat_cache(&mut self, buf: &'static mut [u8]) {
        self.fat_ahead = DirCache {
            lba: 0,
            count: 0,
            buf: Some(buf),
        };
    }

    /// Drops what the directory cache holds: the writer changed a
    /// directory sector.
    pub(crate) fn forget_dirs(&mut self) {
        self.dir_cache.count = 0;
    }

    /// The 32-byte record at volume byte `at` of a directory with
    /// `extent`, through the directory cache when there is one.
    pub(crate) fn dir_record(
        &mut self,
        extent: &Extent,
        at: u64,
    ) -> Result<[u8; 32], Error<D::Error>> {
        let mut record = [0u8; 32];
        let lba = self.lba(at)?;
        let c = &self.dir_cache;
        let room = c.buf.as_ref().map_or(0, |b| (b.len() / BLOCK) as u64);
        if room > 1 && !(c.lba <= lba && lba < c.lba + c.count) {
            let count = self.dir_run(extent, at, room)?;
            self.dir_cache.count = 0;
            if let Some(buf) = self.dir_cache.buf.as_deref_mut()
                && self
                    .dev
                    .read(lba, &mut buf[..count as usize * BLOCK])
                    .is_ok()
            {
                self.dir_cache.lba = lba;
                self.dir_cache.count = count;
            }
        }
        let c = &self.dir_cache;
        match c.buf.as_deref() {
            Some(buf) if c.lba <= lba && lba < c.lba + c.count => {
                let from = (lba - c.lba) as usize * BLOCK + (at % BLOCK as u64) as usize;
                record.copy_from_slice(&buf[from..from + 32]);
            }
            _ => self.read_bytes(at, &mut record)?,
        }
        Ok(record)
    }

    /// Sectors of a directory from volume byte `at` that lie in one run
    /// on the volume, 1 to `most`: to the end of a fixed root, or through
    /// the clusters of its chain that follow each other.
    fn dir_run(&mut self, extent: &Extent, at: u64, most: u64) -> Result<u64, Error<D::Error>> {
        let sector = BLOCK as u64;
        let end = match *extent {
            Extent::Fixed { offset, len } => offset + len,
            Extent::Chain { contiguous, .. } => {
                let shift = self.g.cluster_shift;
                let mut cluster = ((at - self.g.heap) >> shift) as u32 + 2;
                let mut end = self.g.heap + (u64::from(cluster - 1) << shift);
                // An exFAT run may end inside its last cluster: stay in
                // the one `at` is in.
                while !contiguous && end - at < most * sector {
                    match self.next_cluster(cluster)? {
                        Some(next) if next == cluster + 1 => {
                            cluster = next;
                            end += 1 << shift;
                        }
                        _ => break,
                    }
                }
                end
            }
        };
        Ok((end.saturating_sub(at - at % sector) / sector).clamp(1, most))
    }

    pub fn kind(&self) -> Kind {
        self.g.kind
    }

    pub fn cluster_size(&self) -> u64 {
        1 << self.g.cluster_shift
    }

    /// The number formatting gave the volume: it stays when files change.
    pub fn serial(&self) -> u32 {
        self.g.serial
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
            created: 0,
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

    /// A file again from what [`File::location`] gave, without its
    /// directory: `Corrupt` if the cluster is outside the volume.
    pub fn file_at(&self, location: [u32; 3]) -> Result<File, Error<D::Error>> {
        let [first, low, high] = location;
        let size = u64::from(low) | u64::from(high & 0xFF) << 32;
        let end = u64::from(self.g.clusters) + 2;
        if (first != 0 || size != 0) && (first < 2 || u64::from(first) >= end) {
            return Err(Error::Corrupt);
        }
        Ok(File {
            extent: Extent::Chain {
                first,
                contiguous: high & 0x100 != 0,
                len: None,
            },
            size,
            valid: size,
            pos: 0,
            walk: Walk::default(),
        })
    }

    /// Marks `file` as one run of clusters when its chain is one, so a
    /// read anywhere in it finds its cluster without walking the FAT.
    /// Walks the chain once.
    pub fn straighten(&mut self, file: &mut File) -> Result<(), Error<D::Error>> {
        let Extent::Chain {
            first,
            contiguous: false,
            len,
        } = file.extent
        else {
            return Ok(());
        };
        let count = file.size.div_ceil(self.cluster_size());
        let mut cluster = first;
        for _ in 1..count {
            match self.next_cluster(cluster)? {
                Some(next) if next == cluster + 1 => cluster = next,
                _ => return Ok(()),
            }
        }
        if count > 0 {
            file.extent = Extent::Chain {
                first,
                contiguous: true,
                len,
            };
        }
        Ok(())
    }

    /// A directory again from what [`Dir::location`] gave.
    pub fn dir_at(&self, location: [u32; 2]) -> Result<Dir, Error<D::Error>> {
        let [first, meta] = location;
        if first < 2 || u64::from(first) >= u64::from(self.g.clusters) + 2 {
            return Err(Error::Corrupt);
        }
        Ok(Dir {
            extent: Extent::Chain {
                first,
                contiguous: meta & 1 << 31 != 0,
                len: (meta & 1 << 30 != 0).then_some(u64::from(meta & 0x3FFF_FFFF)),
            },
            exfat: self.g.kind == Kind::ExFat,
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
            let want = room.min(file.valid - pos);
            let mut n = want.min(mask + 1 - (pos & mask));
            let at = self
                .locate(&file.extent, &mut file.walk, pos)?
                .ok_or(Error::Corrupt)?;
            // Clusters that follow each other on the volume go in one
            // device read: one multiple-block read on a card.
            while n < want && self.locate(&file.extent, &mut file.walk, pos + n)? == Some(at + n) {
                n = want.min(n + mask + 1);
            }
            let n = n as usize;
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
    pub(crate) fn next_cluster(&mut self, cluster: u32) -> Result<Option<u32>, Error<D::Error>> {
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
        let end = self.g.fat + self.g.fat_len;
        let at = self.g.fat + at;
        let lba = self.lba(at)?;
        if self.fat_cache.lba != lba {
            self.fat_ahead(lba, self.lba(end - 1)? + 1);
        }
        let block = self.fat_cache.load(&mut self.dev, lba)?;
        let within = (at % BLOCK as u64) as usize;
        let mut out = [0; 4];
        let n = (BLOCK - within).min(4);
        out[..n].copy_from_slice(&block[within..within + n]);
        Ok(out)
    }

    /// Puts FAT sector `lba` in the FAT cache from the FAT read-ahead,
    /// when one is lent: a miss there reads the FAT's sectors from `lba`
    /// up to `end` in one device read, as many as it holds. Leaves the
    /// FAT cache as it was when there is no read-ahead or the read fails.
    fn fat_ahead(&mut self, lba: u64, end: u64) {
        let c = &self.fat_ahead;
        let room = c.buf.as_ref().map_or(0, |b| (b.len() / BLOCK) as u64);
        if room < 2 {
            return;
        }
        if !(c.lba <= lba && lba < c.lba + c.count) {
            let count = room.min(end - lba);
            self.fat_ahead.count = 0;
            if let Some(buf) = self.fat_ahead.buf.as_deref_mut()
                && self
                    .dev
                    .read(lba, &mut buf[..count as usize * BLOCK])
                    .is_ok()
            {
                self.fat_ahead.lba = lba;
                self.fat_ahead.count = count;
            }
        }
        let c = &self.fat_ahead;
        if let Some(buf) = c.buf.as_deref()
            && c.lba <= lba
            && lba < c.lba + c.count
        {
            let from = (lba - c.lba) as usize * BLOCK;
            self.fat_cache
                .block
                .copy_from_slice(&buf[from..from + BLOCK]);
            self.fat_cache.lba = lba;
        }
    }

    pub(crate) fn lba(&self, at: u64) -> Result<u64, Error<D::Error>> {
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
    let mut copies = fats;
    let mut fsinfo = 0;
    let root = if kind == Kind::Fat32 {
        let flags = le16(b, 40);
        if flags & 0x80 != 0 {
            active = u64::from(flags & 0x0F);
            copies = 1;
        }
        let sector = u64::from(le16(b, 48));
        if sector != 0 && sector < reserved {
            fsinfo = sector * bps;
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
        copies: copies.min(4) as u8,
        stride: fat_len,
        fsinfo,
        serial: le32(b, if kind == Kind::Fat32 { 67 } else { 39 }),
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
        copies: 0,
        stride: 0,
        fsinfo: 0,
        serial: le32(b, 100),
    };
    root_ok(&g).then_some(g)
}

fn root_ok(g: &Geometry) -> bool {
    match g.root {
        Extent::Chain { first, .. } => first >= 2 && u64::from(first) < u64::from(g.clusters) + 2,
        Extent::Fixed { .. } => true,
    }
}
