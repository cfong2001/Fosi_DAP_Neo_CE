//! Writing FAT16 and FAT32: a file in the root directory written anew
//! through a fresh cluster chain and swapped in by one directory sector,
//! and in-place rewrites of a file's sectors (exFAT too, since those touch
//! no FAT or directory).
//!
//! The order of writes keeps the volume one that fsck accepts at every
//! step (firmware/DESIGN.md, "Card writes"):
//!
//! 1. FSInfo's free count is marked unknown before the first FAT change.
//! 2. The new chain is built in every FAT copy, first copy first, and its
//!    data written; until step 3 it belongs to no file, so a cut leaves
//!    lost clusters and the old file whole.
//! 3. One sector write points the directory entry at the new chain, with
//!    the new size.
//! 4. The old chain is freed in every copy; a cut leaves lost clusters.
//! 5. FSInfo gets the true free count back.
//!
//! A FAT sector is written to every copy before another is read, so each
//! copy on its own describes a consistent volume, and the first copy is
//! never behind the others. The sector being changed has its own cache:
//! files read between two writes never see the new chain, which belongs
//! to no file yet, and never drop its change.

use crate::volume::Walk;
use crate::{BLOCK, BlockDevice, Error, File, Kind, Volume, le32};

/// A device that also takes writes.
pub trait BlockWrite: BlockDevice {
    /// Writes `buf`, a whole number of blocks, from block `lba`.
    fn write(&mut self, lba: u64, buf: &[u8]) -> Result<(), Self::Error>;
}

const UNKNOWN: u32 = u32::MAX;

const NOWHERE: u32 = u32::MAX;
/// No cluster is 0, and FSInfo's hint may be anything.
const NONE_FREE: u32 = 0;

/// Places of its chain a [`NewFile`] keeps.
const MARKS: usize = 32;

/// A root file being written anew: [`Volume::create`], then
/// [`Volume::write_at`] in whole sectors, then [`Volume::commit`] (or
/// [`Volume::discard`]). Only one may be open at a time, since each keeps
/// FSInfo's count for its own commit.
#[derive(Clone, Debug)]
pub struct NewFile {
    name: [u8; 11],
    first: u32,
    last: u32,
    clusters: u32,
    /// The last place a write or a read found, to walk on from: which of
    /// the chain it is, `NOWHERE` before any, and its cluster.
    at: (u32, u32),
    /// Every cluster whose place in the chain is a multiple of `1 << every`,
    /// so that a step back or far ahead walks less than that.
    marks: [u32; MARKS],
    every: u32,
    /// Whether the search for free clusters went back to the card's start:
    /// until then the chain only rises.
    wrapped: bool,
    /// Clusters taken from the free pool, and FSInfo's count before.
    taken: u32,
    free: Option<u32>,
    held: bool,
    /// Where to look for the first free cluster, [`NONE_FREE`] once there is
    /// none: that search reads the whole FAT, so it is not made again.
    hint: u32,
}

impl NewFile {
    /// Bytes its clusters hold now.
    pub fn allocated<D: BlockDevice>(&self, volume: &Volume<D>) -> u64 {
        u64::from(self.clusters) << volume.g.cluster_shift
    }

    /// Marks the cluster taken next, if it is one to mark; when the marks
    /// are full, every second one goes.
    fn mark(&mut self, cluster: u32) {
        if self.clusters >> self.every == MARKS as u32 {
            for i in 0..MARKS / 2 {
                self.marks[i] = self.marks[2 * i];
            }
            self.every += 1;
        }
        let i = self.clusters >> self.every;
        if i << self.every == self.clusters {
            self.marks[i as usize] = cluster;
        }
    }
}

impl<D: BlockWrite> Volume<D> {
    fn writable(&self) -> Result<(), Error<D::Error>> {
        match self.g.kind {
            Kind::Fat16 | Kind::Fat32 if self.g.copies > 0 => Ok(()),
            _ => Err(Error::Unsupported),
        }
    }

    fn eoc(&self) -> u32 {
        if self.g.kind == Kind::Fat32 {
            0x0FFF_FFFF
        } else {
            0xFFFF
        }
    }

    /// Writes the changed FAT sector to every copy, the first one first,
    /// and drops the readers' stale copy of it.
    fn fat_flush(&mut self) -> Result<(), Error<D::Error>> {
        if self.fat_dirty {
            let stride = self.g.stride / BLOCK as u64;
            for copy in 0..u64::from(self.g.copies) {
                let lba = self.fat_write.lba + copy * stride;
                self.dev
                    .write(lba, &self.fat_write.block)
                    .map_err(Error::Device)?;
            }
            self.fat_dirty = false;
            if self.fat_cache.lba == self.fat_write.lba {
                self.fat_cache.lba = u64::MAX;
            }
            self.fat_ahead.count = 0;
        }
        Ok(())
    }

    /// The FAT sector holding `cluster`'s entry, loaded, and the entry's
    /// offset in it.
    fn fat_sector(&mut self, cluster: u32) -> Result<usize, Error<D::Error>> {
        let width = if self.g.kind == Kind::Fat32 { 4 } else { 2 };
        let at = u64::from(cluster) * width;
        if cluster < 2 || cluster >= self.g.clusters + 2 || at >= self.g.fat_len {
            return Err(Error::Corrupt);
        }
        let lba = self.lba(self.g.fat + at)?;
        if self.fat_write.lba != lba {
            self.fat_flush()?;
            self.fat_write.load(&mut self.dev, lba)?;
        }
        Ok((at % BLOCK as u64) as usize)
    }

    fn fat_get(&mut self, cluster: u32) -> Result<u32, Error<D::Error>> {
        let i = self.fat_sector(cluster)?;
        let b = &self.fat_write.block;
        Ok(if self.g.kind == Kind::Fat32 {
            le32(b, i) & 0x0FFF_FFFF
        } else {
            u32::from(u16::from_le_bytes([b[i], b[i + 1]]))
        })
    }

    fn fat_set(&mut self, cluster: u32, value: u32) -> Result<(), Error<D::Error>> {
        let i = self.fat_sector(cluster)?;
        let b = &mut self.fat_write.block;
        if self.g.kind == Kind::Fat32 {
            let kept = le32(b, i) & 0xF000_0000;
            b[i..i + 4].copy_from_slice(&(kept | value).to_le_bytes());
        } else {
            b[i..i + 2].copy_from_slice(&(value as u16).to_le_bytes());
        }
        self.fat_dirty = true;
        Ok(())
    }

    /// FSInfo's free count and next-free hint, when the sector is valid.
    fn fsinfo(&mut self) -> Result<Option<[u8; BLOCK]>, Error<D::Error>> {
        if self.g.fsinfo == 0 {
            return Ok(None);
        }
        let mut b = [0u8; BLOCK];
        let lba = self.lba(self.g.fsinfo)?;
        self.dev.read(lba, &mut b).map_err(Error::Device)?;
        let ok = le32(&b, 0) == 0x4161_5252 && le32(&b, 484) == 0x6141_7272;
        Ok(ok.then_some(b))
    }

    fn set_fsinfo(
        &mut self,
        mut b: [u8; BLOCK],
        free: u32,
        next: u32,
    ) -> Result<(), Error<D::Error>> {
        b[488..492].copy_from_slice(&free.to_le_bytes());
        b[492..496].copy_from_slice(&next.to_le_bytes());
        let lba = self.lba(self.g.fsinfo)?;
        self.dev.write(lba, &b).map_err(Error::Device)
    }

    /// The free space FSInfo counts in MiB, 0 where it has no count (FAT16,
    /// or one a cut left unknown). Read through the block cache: a hint.
    pub fn free_mib(&mut self) -> u32 {
        let mut b = [0u8; 4];
        if self.g.fsinfo == 0 || self.read_bytes(self.g.fsinfo + 488, &mut b).is_err() {
            return 0;
        }
        let free = u32::from_le_bytes(b);
        if free > self.g.clusters {
            return 0;
        }
        // A FAT32 cluster is under 1 MiB.
        free >> (20 - self.g.cluster_shift)
    }

    /// Marks FSInfo's count unknown before `file` first changes the FAT.
    fn hold(&mut self, file: &mut NewFile) -> Result<(), Error<D::Error>> {
        if file.held {
            return Ok(());
        }
        file.held = true;
        if let Some(b) = self.fsinfo()? {
            let (free, next) = (le32(&b, 488), le32(&b, 492));
            if free != UNKNOWN && free <= self.g.clusters {
                file.free = Some(free);
                self.set_fsinfo(b, UNKNOWN, next)?;
            }
            if (2..self.g.clusters + 2).contains(&next) {
                file.hint = next;
            }
        }
        Ok(())
    }

    /// A free cluster at or after `from`, wrapping.
    fn find_free(&mut self, from: u32) -> Result<u32, Error<D::Error>> {
        let n = self.g.clusters;
        let from = from.clamp(2, n + 1) - 2;
        for i in 0..n {
            let cluster = 2 + (from + i) % n;
            if self.fat_get(cluster)? == 0 {
                return Ok(cluster);
            }
        }
        Err(Error::Full)
    }

    /// Starts a new version of the root file `name` (8.3, `NAME    EXT`).
    /// Nothing is written until the first [`Volume::write_at`].
    pub fn create(&mut self, name: &[u8; 11]) -> Result<NewFile, Error<D::Error>> {
        self.writable()?;
        Ok(NewFile {
            name: *name,
            first: 0,
            last: 0,
            clusters: 0,
            at: (NOWHERE, 0),
            marks: [0; MARKS],
            every: 0,
            wrapped: false,
            taken: 0,
            free: None,
            held: false,
            hint: 2,
        })
    }

    /// The cluster at `index` of `file`'s chain, allocating up to it.
    fn chain_at(&mut self, file: &mut NewFile, index: u32) -> Result<u32, Error<D::Error>> {
        while file.clusters <= index {
            self.hold(file)?;
            let hint = match file.hint {
                NONE_FREE => return Err(Error::Full),
                hint if file.last == 0 => hint,
                _ => file.last + 1,
            };
            let cluster = match self.find_free(hint) {
                Err(Error::Full) => {
                    file.hint = NONE_FREE;
                    return Err(Error::Full);
                }
                found => found?,
            };
            self.fat_set(cluster, self.eoc())?;
            if file.last == 0 {
                file.first = cluster;
            } else {
                self.fat_set(file.last, cluster)?;
            }
            file.wrapped |= cluster < file.last;
            file.last = cluster;
            file.mark(cluster);
            file.clusters += 1;
            file.taken += 1;
        }
        if index == file.clusters - 1 {
            return Ok(file.last);
        }
        let near = index >> file.every;
        let (mut at, mut cluster) = (near << file.every, file.marks[near as usize]);
        // As many clusters on as places on, in a chain that only rises: all
        // between them are in a row, and the FAT need not say so.
        let next = near + 1;
        let (end, last) = match next << file.every {
            end if end < file.clusters => (end, file.marks[next as usize]),
            _ => (file.clusters - 1, file.last),
        };
        if !file.wrapped && last.wrapping_sub(cluster) == end - at {
            return Ok(cluster + index - at);
        }
        if (at..=index).contains(&file.at.0) {
            (at, cluster) = file.at;
        }
        while at < index {
            cluster = self.fat_get(cluster)?;
            at += 1;
        }
        file.at = (at, cluster);
        Ok(cluster)
    }

    /// Takes at most `most` free clusters towards a `file` of `bytes`, so a
    /// caller can let the card go between steps; the clusters' contents are
    /// what the card held. Whether it has room for `bytes` now.
    pub fn grow(
        &mut self,
        file: &mut NewFile,
        bytes: u64,
        most: u32,
    ) -> Result<bool, Error<D::Error>> {
        self.writable()?;
        let want =
            u32::try_from(bytes.div_ceil(1 << self.g.cluster_shift)).map_err(|_| Error::Full)?;
        let to = want.min(file.clusters.saturating_add(most));
        if to > file.clusters {
            self.chain_at(file, to - 1)?;
        }
        Ok(file.clusters >= want)
    }

    /// Writes whole sectors of `file` from byte `offset`, a multiple of
    /// 512, taking free clusters as the file grows.
    pub fn write_at(
        &mut self,
        file: &mut NewFile,
        offset: u64,
        data: &[u8],
    ) -> Result<(), Error<D::Error>> {
        let shift = self.g.cluster_shift;
        for (i, sector) in data.chunks_exact(BLOCK).enumerate() {
            let at = offset + (i * BLOCK) as u64;
            let index = u32::try_from(at >> shift).map_err(|_| Error::Full)?;
            let cluster = self.chain_at(file, index)?;
            let byte = self.g.heap + (u64::from(cluster - 2) << shift) + (at & ((1 << shift) - 1));
            let lba = self.lba(byte)?;
            self.dev.write(lba, sector).map_err(Error::Device)?;
        }
        Ok(())
    }

    /// Reads whole sectors of `file` from byte `offset`, a multiple of 512,
    /// back from the clusters it has: what is past them is not there. The
    /// sectors of a cluster go in one read.
    pub fn read_back(
        &mut self,
        file: &mut NewFile,
        offset: u64,
        sectors: &mut [u8],
    ) -> Result<(), Error<D::Error>> {
        if offset + sectors.len() as u64 > file.allocated(self) {
            return Err(Error::NotFound);
        }
        let shift = self.g.cluster_shift;
        let mut done = 0;
        while done < sectors.len() {
            let at = offset + done as u64;
            let within = at & ((1 << shift) - 1);
            let cluster = self.chain_at(file, (at >> shift) as u32)?;
            let lba = self.lba(self.g.heap + (u64::from(cluster - 2) << shift) + within)?;
            let n = (sectors.len() - done).min((1 << shift) - within as usize);
            let to = &mut sectors[done..done + n];
            self.dev.read(lba, to).map_err(Error::Device)?;
            done += n;
        }
        Ok(())
    }

    /// The root's records: calls `f` with each one's byte position and
    /// bytes until it answers true. The position past the last record, and
    /// the last cluster of a FAT32 root, when none did.
    fn root_scan(
        &mut self,
        mut f: impl FnMut(&[u8; 32]) -> bool,
    ) -> Result<Result<u64, u32>, Error<D::Error>> {
        self.fat_flush()?;
        let root = self.g.root;
        let mut walk = Walk::default();
        let mut pos = 0;
        let mut last = 0;
        while pos < self.dir_limit() {
            let Some(at) = self.locate(&root, &mut walk, pos)? else {
                break;
            };
            last = walk.cluster;
            let mut record = [0u8; 32];
            self.read_bytes(at, &mut record)?;
            if f(&record) {
                return Ok(Ok(at));
            }
            pos += 32;
        }
        Ok(Err(last))
    }

    /// The live 8.3 entry named `name` in the root: its byte position and
    /// first cluster.
    fn root_entry_of(&mut self, name: &[u8; 11]) -> Result<Option<(u64, u32)>, Error<D::Error>> {
        let mut first = 0;
        let mut ended = false;
        let found = self.root_scan(|r| {
            ended |= r[0] == 0;
            let live = !ended && r[0] != 0xE5 && r[11] & 0x3F != 0x0F && r[11] & 0x18 == 0;
            if live && r[..11] == name[..] {
                first = u32::from(u16::from_le_bytes([r[20], r[21]])) << 16
                    | u32::from(u16::from_le_bytes([r[26], r[27]]));
                return true;
            }
            ended
        })?;
        Ok(match found {
            Ok(at) if !ended => Some((at, first)),
            _ => None,
        })
    }

    /// A free record in the root for a new entry, growing a FAT32 root by
    /// a zeroed cluster when it is full.
    fn free_record(&mut self, file: &mut NewFile) -> Result<u64, Error<D::Error>> {
        match self.root_scan(|r| r[0] == 0 || r[0] == 0xE5)? {
            Ok(at) => Ok(at),
            Err(last) if self.g.kind == Kind::Fat32 && last >= 2 => {
                self.hold(file)?;
                let cluster = self.find_free(last + 1)?;
                // Zeroed first: the cluster joins the root only once it
                // holds nothing but free records.
                let start = self.g.heap + (u64::from(cluster - 2) << self.g.cluster_shift);
                self.data_cache.lba = u64::MAX;
                self.forget_dirs();
                self.data_cache.block.fill(0);
                for i in 0..self.cluster_size() / BLOCK as u64 {
                    let lba = self.lba(start + i * BLOCK as u64)?;
                    self.dev
                        .write(lba, &self.data_cache.block)
                        .map_err(Error::Device)?;
                }
                self.fat_set(cluster, self.eoc())?;
                self.fat_flush()?;
                self.fat_set(last, cluster)?;
                self.fat_flush()?;
                file.taken += 1;
                Ok(start)
            }
            Err(_) => Err(Error::Full),
        }
    }

    /// Frees the chain from `first`, returning how many clusters it held.
    fn free_chain(&mut self, mut cluster: u32) -> Result<u32, Error<D::Error>> {
        let eoc = self.eoc() & !7;
        let mut freed = 0;
        while (2..self.g.clusters + 2).contains(&cluster) && freed < self.g.clusters {
            let next = self.fat_get(cluster)?;
            self.fat_set(cluster, 0)?;
            freed += 1;
            if next >= eoc {
                break;
            }
            cluster = next;
        }
        Ok(freed)
    }

    /// Makes `file` the root file of its name, `size` bytes long: its
    /// chain goes to disk, one directory sector points at it, then the old
    /// chain is freed and FSInfo's count put back.
    pub fn commit(&mut self, mut file: NewFile, size: u64) -> Result<(), Error<D::Error>> {
        if size > file.allocated(self) || size > u64::from(u32::MAX) {
            return Err(Error::Full);
        }
        // Freeing the old chain changes the FAT too.
        self.hold(&mut file)?;
        self.fat_flush()?;
        let (at, old) = match self.root_entry_of(&file.name)? {
            Some(found) => found,
            None => (self.free_record(&mut file)?, 0),
        };
        let mut record = [0u8; 32];
        record[..11].copy_from_slice(&file.name);
        record[11] = crate::attr::ARCHIVE;
        // 2026-01-01 00:00, written and created: the image keeps no clock.
        for date in [16, 18, 24] {
            record[date..date + 2].copy_from_slice(&0x5C21u16.to_le_bytes());
        }
        record[20..22].copy_from_slice(&((file.first >> 16) as u16).to_le_bytes());
        record[26..28].copy_from_slice(&(file.first as u16).to_le_bytes());
        record[28..32].copy_from_slice(&(size as u32).to_le_bytes());
        let lba = self.lba(at)?;
        let mut block = [0u8; BLOCK];
        self.dev.read(lba, &mut block).map_err(Error::Device)?;
        let within = (at % BLOCK as u64) as usize;
        block[within..within + 32].copy_from_slice(&record);
        self.dev.write(lba, &block).map_err(Error::Device)?;
        self.data_cache.lba = u64::MAX;
        self.forget_dirs();
        let freed = if old != file.first {
            self.free_chain(old)?
        } else {
            0
        };
        self.fat_flush()?;
        self.release(&file, freed)
    }

    /// Gives back the clusters of `file` past its first `keep` bytes (one
    /// cluster at least stays). Nothing points at the chain before
    /// [`Volume::commit`], so a power cut leaves lost clusters at worst.
    pub fn truncate(&mut self, file: &mut NewFile, keep: u64) -> Result<(), Error<D::Error>> {
        let want = u32::try_from(keep.div_ceil(1 << self.g.cluster_shift))
            .unwrap_or(u32::MAX)
            .max(1);
        if file.first == 0 || want >= file.clusters {
            return Ok(());
        }
        let tail = self.chain_at(file, want - 1)?;
        let next = self.fat_get(tail)?;
        // The new end first: the rest is then in no chain, and goes free.
        self.fat_set(tail, self.eoc())?;
        self.fat_flush()?;
        let freed = self.free_chain(next)?;
        self.fat_flush()?;
        file.last = tail;
        file.hint = tail;
        file.clusters = want;
        file.taken = file.taken.saturating_sub(freed);
        file.at = (NOWHERE, 0);
        Ok(())
    }

    /// Gives back `file`'s clusters: the old file stays as it was.
    pub fn discard(&mut self, file: NewFile) -> Result<(), Error<D::Error>> {
        let freed = if file.first != 0 {
            self.free_chain(file.first)?
        } else {
            0
        };
        self.fat_flush()?;
        self.release(&file, freed)
    }

    fn release(&mut self, file: &NewFile, freed: u32) -> Result<(), Error<D::Error>> {
        if let (Some(free), Some(b)) = (file.free, self.fsinfo()?) {
            let free = (free + freed)
                .saturating_sub(file.taken)
                .min(self.g.clusters);
            self.set_fsinfo(b, free, file.last.max(2))?;
        }
        Ok(())
    }

    /// Rewrites whole sectors of `file` from its position (a multiple of
    /// 512) on, all inside its size, and moves past them. No FAT or
    /// directory changes.
    pub fn rewrite(&mut self, file: &mut File, mut data: &[u8]) -> Result<(), Error<D::Error>> {
        const SECTOR: u64 = BLOCK as u64;
        let mut pos = file.position();
        let end = pos + data.len() as u64;
        if !pos.is_multiple_of(SECTOR)
            || !end.is_multiple_of(SECTOR)
            || end > file.size().next_multiple_of(SECTOR)
        {
            return Err(Error::Full);
        }
        self.data_cache.lba = u64::MAX;
        while !data.is_empty() {
            let mut locate = |this: &mut Self, pos| {
                this.locate(&file.extent, &mut file.walk, pos)?
                    .ok_or(Error::Corrupt)
            };
            let at = locate(self, pos)?;
            // One write goes on over clusters that follow each other.
            let cluster = 1 << self.g.cluster_shift;
            let mut n = cluster - pos % cluster;
            while pos + n < end && locate(self, pos + n)? == at + n {
                n += cluster;
            }
            let (now, rest) = data.split_at(n.min(end - pos) as usize);
            let lba = self.lba(at)?;
            self.dev.write(lba, now).map_err(Error::Device)?;
            pos += now.len() as u64;
            data = rest;
        }
        file.seek(end);
        Ok(())
    }
}
