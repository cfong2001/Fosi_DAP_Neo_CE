//! Root files written anew on FAT16 and FAT32: created, grown and shrunk
//! through a fresh chain, the root grown by a cluster when full, and
//! rewritten in place. After a power cut at every write, each FAT copy on
//! its own must describe a volume fsck accepts: no cluster in two chains,
//! every file's chain as long as its size, FSInfo's count true or unknown,
//! and the file either its old or its new self.

mod common;

use common::{Sparse, VOLUMES};
use neo_fs::{BlockDevice, BlockWrite, DirEntry, Error, Volume};

fn volume(name: &str) -> Sparse {
    Sparse::new(VOLUMES.iter().find(|v| v.0 == name).unwrap().1)
}

const NAME: &[u8; 11] = b"NEOCE   IDX";

fn le16(b: &[u8], at: usize) -> u32 {
    u32::from(u16::from_le_bytes([b[at], b[at + 1]]))
}

fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

/// The layout fsck reads, from the boot sector at `base`.
struct Geo {
    base: u64,
    fat32: bool,
    fat: u64,
    fat_sectors: u64,
    fats: u64,
    clusters: u32,
    cluster: u64,
    fsinfo: Option<u64>,
}

fn geo(dev: &Sparse, base: u64) -> Geo {
    let b = dev.block(base);
    let bps = u64::from(le16(&b, 11));
    let spc = u64::from(b[13]);
    let reserved = u64::from(le16(&b, 14));
    let fats = u64::from(b[16]);
    let root_entries = u64::from(le16(&b, 17));
    let total = match le16(&b, 19) {
        0 => u64::from(le32(&b, 32)),
        n => u64::from(n),
    };
    let fat_size = match le16(&b, 22) {
        0 => u64::from(le32(&b, 36)),
        n => u64::from(n),
    };
    let meta = reserved + fats * fat_size + (root_entries * 32).div_ceil(bps);
    let clusters = ((total - meta) / spc) as u32;
    let fat32 = clusters >= 65525;
    let k = bps / 512;
    Geo {
        base,
        fat32,
        fat: base + reserved * k,
        fat_sectors: fat_size * k,
        fats,
        clusters,
        cluster: bps * spc,
        fsinfo: fat32.then(|| base + u64::from(le16(&b, 48)) * k),
    }
}

impl Geo {
    fn entry(&self, dev: &Sparse, copy: u64, c: u32) -> u32 {
        let w = if self.fat32 { 4 } else { 2 };
        let at = u64::from(c) * w;
        let b = dev.block(self.fat + copy * self.fat_sectors + at / 512);
        let i = (at % 512) as usize;
        if self.fat32 {
            le32(&b, i) & 0x0FFF_FFFF
        } else {
            le16(&b, i)
        }
    }

    fn chain(&self, dev: &Sparse, copy: u64, first: u32) -> Result<Vec<u32>, String> {
        let end = if self.fat32 { 0x0FFF_FFF8 } else { 0xFFF8 };
        let mut out = Vec::new();
        let mut c = first;
        loop {
            if c < 2 || c >= self.clusters + 2 {
                return Err(format!("chain from {first} reaches {c}"));
            }
            out.push(c);
            if out.len() > self.clusters as usize {
                return Err(format!("chain from {first} loops"));
            }
            match self.entry(dev, copy, c) {
                0 => return Err(format!("chain from {first} reaches free cluster {c}")),
                v if v >= end => return Ok(out),
                v => c = v,
            }
        }
    }

    fn free(&self, dev: &Sparse, copy: u64) -> u32 {
        (2..self.clusters + 2)
            .filter(|&c| self.entry(dev, copy, c) == 0)
            .count() as u32
    }
}

fn walk(vol: &mut Volume<Sparse>, dir: &DirEntry, out: &mut Vec<DirEntry>) {
    let dir = vol.open_dir(dir).unwrap();
    let mut cursor = dir.cursor();
    while let Some(entry) = vol.next_entry(&mut cursor).unwrap() {
        if entry.is_dir() {
            walk(vol, &entry, out);
        }
        out.push(entry);
    }
}

/// What fsck checks, against FAT copy `copy`; `Err` names the fault.
fn check(dev: &Sparse) -> Result<(), String> {
    let mut vol = Volume::mount(dev.clone()).map_err(|e| format!("{e:?}"))?;
    let g = geo(dev, vol.start_block());
    let root = vol.stat("/").unwrap();
    let mut entries = Vec::new();
    walk(&mut vol, &root, &mut entries);
    for copy in 0..g.fats {
        let mut owner = vec![false; g.clusters as usize + 2];
        let mut claim = |chain: &[u32]| -> Result<(), String> {
            for &c in chain {
                if std::mem::replace(&mut owner[c as usize], true) {
                    return Err(format!("FAT {copy}: cluster {c} cross-linked"));
                }
            }
            Ok(())
        };
        if g.fat32 {
            let b = dev.block(g.base);
            claim(&g.chain(dev, copy, le32(&b, 44))?)?;
        }
        for e in &entries {
            let first = e.first_cluster();
            if e.is_dir() {
                claim(&g.chain(dev, copy, first)?)?;
                continue;
            }
            let want = e.size().div_ceil(g.cluster) as usize;
            let got = if first == 0 {
                Vec::new()
            } else {
                g.chain(dev, copy, first)?
            };
            if got.len() != want {
                return Err(format!(
                    "FAT {copy}: {} has {} clusters for {} bytes",
                    e.name(),
                    got.len(),
                    e.size()
                ));
            }
            claim(&got)?;
        }
    }
    if let Some(at) = g.fsinfo {
        let b = dev.block(at);
        let count = le32(&b, 488);
        let free = g.free(dev, 0);
        if count != u32::MAX && count != free {
            return Err(format!("FSInfo says {count} free, FAT 0 has {free}"));
        }
    }
    Ok(())
}

fn content(n: usize, seed: u8) -> Vec<u8> {
    (0..n * 512)
        .map(|i| (i as u8).wrapping_mul(31) ^ seed)
        .collect()
}

/// Writes `data` as the root file NAME, in one go.
fn put(vol: &mut Volume<Sparse>, data: &[u8]) -> Result<(), Error<common::OutOfRange>> {
    let mut file = vol.create(NAME)?;
    vol.write_at(&mut file, 0, data)?;
    vol.commit(file, data.len() as u64)
}

fn read(dev: &Sparse) -> Option<Vec<u8>> {
    let mut vol = Volume::mount(dev.clone()).unwrap();
    let entry = vol.stat("/NEOCE.IDX").ok()?;
    let mut file = vol.open_file(&entry).unwrap();
    let mut out = vec![0; entry.size() as usize];
    assert_eq!(vol.read(&mut file, &mut out).unwrap(), out.len());
    Some(out)
}

#[test]
fn creates_grows_and_shrinks() {
    for name in ["fat16_mbr", "fat32_mbr", "fat32_gpt"] {
        let dev = volume(name);
        check(&dev).unwrap_or_else(|e| panic!("{name} before: {e}"));
        let mut vol = Volume::mount(dev).unwrap();
        for (len, seed) in [(3, 1), (40, 2), (2, 3), (0, 4)] {
            let data = content(len, seed);
            put(&mut vol, &data).unwrap();
            let dev = vol.clone().into_device();
            assert_eq!(read(&dev).as_deref(), Some(&data[..]), "{name} {len}");
            check(&dev).unwrap_or_else(|e| panic!("{name} after {len} sectors: {e}"));
        }
    }
}

#[test]
fn reads_between_writes_keep_the_new_chain() {
    // Another file's chain crosses many FAT sectors: reading it between
    // two writes must not drop the new chain's links.
    let mut vol = Volume::mount(volume("fat32_mbr")).unwrap();
    // The FAT read-ahead must not keep the old links either.
    vol.lend_fat_cache(Box::leak(Box::new([0u8; 4 * 512])));
    let big = vol.stat("/big.bin").unwrap();
    let data = content(64, 3);
    let mut file = vol.create(NAME).unwrap();
    for (i, sector) in data.chunks(512).enumerate() {
        vol.write_at(&mut file, i as u64 * 512, sector).unwrap();
        let mut f = vol.open_file(&big).unwrap();
        f.seek((i as u64 * 47_000) % big.size());
        vol.read(&mut f, &mut [0u8; 600]).unwrap();
    }
    vol.commit(file, data.len() as u64).unwrap();
    // Laid out as one run, it reads back the same marked as one.
    let entry = vol.stat("/NEOCE.IDX").unwrap();
    let mut f = vol.open_file(&entry).unwrap();
    vol.straighten(&mut f).unwrap();
    let location = f.location().unwrap();
    assert_ne!(location[2] & 0x100, 0, "the new file is one run");
    let mut back = vec![0u8; data.len()];
    f.seek(0);
    vol.read(&mut f, &mut back).unwrap();
    assert_eq!(back, data);
    let dev = vol.into_device();
    assert_eq!(read(&dev).as_deref(), Some(&data[..]));
    check(&dev).unwrap();
}

#[test]
fn rewrites_in_place() {
    let mut dev = volume("fat32_mbr");
    {
        let mut vol = Volume::mount(dev.clone()).unwrap();
        put(&mut vol, &content(4, 9)).unwrap();
        dev = vol.into_device();
    }
    dev.log.clear();
    let mut vol = Volume::mount(dev).unwrap();
    let entry = vol.stat("/NEOCE.IDX").unwrap();
    let mut file = vol.open_file(&entry).unwrap();
    file.seek(1024);
    vol.rewrite(&mut file, &[0xAB; 512]).unwrap();
    let dev = vol.into_device();
    assert_eq!(dev.log.len(), 1, "one sector, no FAT or directory");
    let got = read(&dev).unwrap();
    let mut want = content(4, 9);
    want[1024..1536].fill(0xAB);
    assert_eq!(got, want);

    // Many at once, over clusters.
    let mut vol = Volume::mount(dev).unwrap();
    let mut file = vol.open_file(&entry).unwrap();
    let sectors = want.len() / 512;
    file.seek(512);
    vol.rewrite(&mut file, &want[..512 * (sectors - 1)])
        .unwrap();
    want.copy_within(..512 * (sectors - 1), 512);
    let dev = vol.into_device();
    assert_eq!(read(&dev).unwrap(), want);
}

/// A file reserved by writing only its last sector gets its clusters
/// without writing their data; cut back, it commits at its true size, holds
/// the clusters a plain write of the same data holds, and the volume stays
/// sound.
#[test]
fn reserves_a_tail_and_gives_it_back() {
    for name in ["fat16_mbr", "fat32_mbr", "fat32_gpt"] {
        let data = content(9, 6);
        let mut plain = Volume::mount(volume(name)).unwrap();
        put(&mut plain, &data).unwrap();
        let plain = plain.into_device();
        let start = Volume::mount(plain.clone()).unwrap().start_block();
        let g = geo(&plain, start);
        let want = g.free(&plain, 0);

        let mut vol = Volume::mount(volume(name)).unwrap();
        let mut file = vol.create(NAME).unwrap();
        vol.write_at(&mut file, 0, &data).unwrap();
        // The tail comes a few clusters a step, as the library takes it.
        let mut steps = 1;
        while !vol.grow(&mut file, 601 * 512, 64).unwrap() {
            steps += 1;
        }
        assert!(file.allocated(&vol) >= 601 * 512, "{name}");
        let clusters = file.allocated(&vol) / vol.cluster_size();
        assert_eq!(steps, clusters.div_ceil(64), "{name}: at most 64 a step");
        vol.write_at(&mut file, 600 * 512, &[0u8; 512]).unwrap();
        vol.truncate(&mut file, data.len() as u64).unwrap();
        vol.commit(file, data.len() as u64).unwrap();
        let dev = vol.into_device();
        assert_eq!(read(&dev).as_deref(), Some(&data[..]), "{name}");
        check(&dev).unwrap_or_else(|e| panic!("{name} after the cut back: {e}"));
        assert_eq!(g.free(&dev, 0), want, "{name}: the tail went back");
    }
}

#[test]
fn grows_a_full_root() {
    let mut vol = Volume::mount(volume("fat32_mbr")).unwrap();
    let records = vol.cluster_size() / 32;
    for i in 0..records + 2 {
        let name: [u8; 11] = format!("F{i:07}BIN").as_bytes().try_into().unwrap();
        let mut file = vol.create(&name).unwrap();
        vol.write_at(&mut file, 0, &content(1, i as u8)).unwrap();
        vol.commit(file, 300).unwrap();
    }
    let dev = vol.into_device();
    check(&dev).unwrap();
    let mut vol = Volume::mount(dev).unwrap();
    let last = format!("/F{:07}.BIN", records + 1);
    assert_eq!(vol.stat(&last).unwrap().size(), 300);
}

#[test]
fn exfat_is_not_written() {
    let mut vol = Volume::mount(volume("exfat")).unwrap();
    assert_eq!(vol.create(NAME).err(), Some(Error::Unsupported));
}

/// Every prefix of a replacement's writes, and of a root growth's.
#[test]
fn a_power_cut_at_any_write_leaves_a_sound_volume() {
    for name in ["fat16_mbr", "fat32_mbr"] {
        let mut base = volume(name);
        let old = content(6, 5);
        {
            let mut vol = Volume::mount(base.clone()).unwrap();
            put(&mut vol, &old).unwrap();
            base = vol.into_device();
        }
        base.log.clear();
        let new = content(30, 6);
        let mut vol = Volume::mount(base.clone()).unwrap();
        put(&mut vol, &new).unwrap();
        let log = vol.into_device().log;
        assert!(log.len() > 30);
        for cut in 0..=log.len() {
            let mut dev = base.clone();
            for (lba, block) in &log[..cut] {
                dev.set(*lba, *block);
            }
            check(&dev).unwrap_or_else(|e| panic!("{name}, cut after {cut} writes: {e}"));
            let got = read(&dev).unwrap();
            assert!(
                got == old || got == new,
                "{name}, cut after {cut}: torn file"
            );
            if cut == log.len() {
                assert_eq!(got, new);
            }
        }
    }
    // Creating a file in a full FAT32 root.
    let mut vol = Volume::mount(volume("fat32_mbr")).unwrap();
    let records = vol.cluster_size() / 32;
    for i in 0..records {
        let name: [u8; 11] = format!("F{i:07}BIN").as_bytes().try_into().unwrap();
        let file = vol.create(&name).unwrap();
        vol.commit(file, 0).unwrap();
    }
    let mut base = vol.into_device();
    base.log.clear();
    let mut vol = Volume::mount(base.clone()).unwrap();
    put(&mut vol, &content(3, 7)).unwrap();
    let log = vol.into_device().log;
    for cut in 0..=log.len() {
        let mut dev = base.clone();
        for (lba, block) in &log[..cut] {
            dev.set(*lba, *block);
        }
        check(&dev).unwrap_or_else(|e| panic!("full root, cut after {cut}: {e}"));
    }
}

#[test]
fn device_reads_count() {
    // The writer reads FSInfo and the directory through the device too.
    let mut dev = volume("fat32_mbr");
    let mut b = [0u8; 512];
    dev.read(0, &mut b).unwrap();
    assert_eq!(&b[510..], &[0x55, 0xAA]);
}

/// Counts the reads that go to the device.
struct Counted(Sparse, std::rc::Rc<std::cell::Cell<usize>>);

impl BlockDevice for Counted {
    type Error = <Sparse as BlockDevice>::Error;
    fn read(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), Self::Error> {
        self.1.set(self.1.get() + 1);
        self.0.read(lba, buf)
    }
}

impl BlockWrite for Counted {
    fn write(&mut self, lba: u64, buf: &[u8]) -> Result<(), Self::Error> {
        self.0.write(lba, buf)
    }
}

/// A sort of the index reads near the file's start and writes near its end
/// by turns: neither walks the chain between them.
#[test]
fn a_step_to_and_fro_in_a_long_chain_costs_a_few_reads() {
    let reads = std::rc::Rc::new(std::cell::Cell::new(0));
    let mut vol = Volume::mount(Counted(volume("fat32_mbr"), reads.clone())).unwrap();
    let mut file = vol.create(NAME).unwrap();
    let stamp = |i: u64| [(i * 7 % 251) as u8; 512];
    const SECTORS: u64 = 5_000;
    for i in 0..SECTORS {
        vol.write_at(&mut file, i * 512, &stamp(i)).unwrap();
    }
    let before = reads.get();
    let mut back = [0u8; 512];
    for i in 0..500 {
        for at in [i * 3, SECTORS - 1 - i, i * 2_654_435_761 % SECTORS] {
            vol.read_back(&mut file, at * 512, &mut back).unwrap();
            assert_eq!(back, stamp(at), "sector {at}");
        }
    }
    let each = (reads.get() - before) as f32 / 1_500.0;
    assert!(each < 1.1, "{each} reads for a sector");
}

/// The same where the free clusters lie in holes, and the last of them
/// before the first.
#[test]
fn a_chain_through_holes_reads_back_what_was_written() {
    let mut vol = Volume::mount(volume("fat16_mbr")).unwrap();
    let block = |n: u64, i: u64| [(n * 31 + i * 7 % 251) as u8; 512];
    let name = |n: u64| -> [u8; 11] { format!("HOLE{n:03} BIN").into_bytes().try_into().unwrap() };
    let put = |vol: &mut Volume<_>, n: u64, sectors: u64| {
        let mut file = vol.create(&name(n)).unwrap();
        for i in 0..sectors {
            vol.write_at(&mut file, i * 512, &block(n, i)).unwrap();
        }
        let mut back = [0u8; 512];
        for i in 0..2 * sectors {
            let at = i * 2_654_435_761 % sectors;
            vol.read_back(&mut file, at * 512, &mut back).unwrap();
            assert_eq!(back, block(n, at), "file {n}, sector {at}");
        }
        vol.commit(file, sectors * 512).unwrap();
    };
    for n in 0..40 {
        put(&mut vol, n, 1 + n % 23);
    }
    // Each written again leaves a hole where it was.
    for n in (0..40).step_by(3) {
        put(&mut vol, n, 1);
    }
    for n in 100..110 {
        put(&mut vol, n, 700);
    }
}

/// A card found full once is not searched again, until clusters go back.
#[test]
fn a_full_card_is_searched_once() {
    let reads = std::rc::Rc::new(std::cell::Cell::new(0));
    let mut vol = Volume::mount(Counted(volume("fat16_mbr"), reads.clone())).unwrap();
    let mut file = vol.create(NAME).unwrap();
    while let Ok(whole) = vol.grow(&mut file, u64::from(u32::MAX), 64) {
        assert!(!whole);
    }
    let full = file.allocated(&vol);
    let before = reads.get();
    for _ in 0..100 {
        assert!(vol.grow(&mut file, u64::from(u32::MAX), 64).is_err());
    }
    assert_eq!(reads.get(), before);
    vol.truncate(&mut file, full / 2).unwrap();
    assert!(vol.grow(&mut file, full, u32::MAX).unwrap());
    vol.discard(file).unwrap();
    check(&vol.into_device().0).unwrap();
}
