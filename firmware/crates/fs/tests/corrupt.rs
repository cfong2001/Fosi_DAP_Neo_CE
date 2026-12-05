//! Damaged volumes fail softly: a long name whose checksum does not match
//! its 8.3 entry falls back to the 8.3 name, an exFAT entry set with a bad
//! checksum is skipped, and a looping cluster chain ends instead of hanging.

mod common;

use common::{Sparse, VOLUMES};
use neo_fs::{Error, Volume};

fn volume(name: &str) -> Sparse {
    Sparse::new(VOLUMES.iter().find(|v| v.0 == name).unwrap().1)
}

fn utf16(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

#[test]
fn bad_long_name_checksum_shows_the_short_name() {
    let mut dev = volume("fat32_mbr");
    // "MiXeD" sits at offset 1 of its long-name entry; byte 13 is the checksum.
    let (lba, at) = dev.find(&utf16("MiXeD")).unwrap();
    let mut block = dev.block(lba);
    block[at - 1 + 13] ^= 0xFF;
    dev.set(lba, block);
    let mut vol = Volume::mount(dev).unwrap();
    let entry = vol.stat("/MIXED.TXT").unwrap();
    assert_eq!(entry.name().to_string(), "MIXED.TXT");
    assert_eq!(entry.size(), 513);
    assert!(matches!(vol.stat("/MiXeD.Txt"), Ok(e) if e.name().to_string() == "MIXED.TXT"));
}

#[test]
fn bad_exfat_set_checksum_skips_the_entry() {
    let mut dev = volume("exfat");
    let (lba, at) = dev.find(&utf16("UPPER.TXT")).unwrap();
    let mut block = dev.block(lba);
    block[at] ^= 0x01;
    dev.set(lba, block);
    let mut vol = Volume::mount(dev).unwrap();
    assert!(matches!(vol.stat("/UPPER.TXT"), Err(Error::NotFound)));
    assert!(
        vol.stat("/readme.txt").is_ok(),
        "the rest of the directory still lists"
    );
}

/// The block and offset of cluster `c`'s entry in FAT32's first FAT.
fn fat_slot(dev: &Sparse, base: u64, c: u32) -> (u64, usize) {
    let boot = dev.block(base);
    let reserved = u64::from(u16::from_le_bytes([boot[14], boot[15]]));
    (
        base + reserved + u64::from(c) * 4 / 512,
        (u64::from(c) * 4 % 512) as usize,
    )
}

fn next(dev: &Sparse, base: u64, c: u32) -> u32 {
    let (lba, at) = fat_slot(dev, base, c);
    u32::from_le_bytes(dev.block(lba)[at..at + 4].try_into().unwrap())
}

/// Points the `nth` cluster of the chain at `first` back at `first`.
fn loop_back(dev: &mut Sparse, base: u64, first: u32, nth: usize) {
    let mut c = first;
    for _ in 0..nth {
        c = next(dev, base, c);
    }
    let (lba, at) = fat_slot(dev, base, c);
    let mut fat = dev.block(lba);
    fat[at..at + 4].copy_from_slice(&first.to_le_bytes());
    dev.set(lba, fat);
}

#[test]
fn looping_chains_end() {
    let mut vol = Volume::mount(volume("fat32_mbr")).unwrap();
    let file = vol.stat("/big.bin").unwrap();
    let many = vol.stat("/many").unwrap();
    let base = vol.start_block();
    let mut dev = vol.into_device();
    loop_back(&mut dev, base, file.first_cluster(), 2);
    loop_back(&mut dev, base, many.first_cluster(), 1);
    let mut vol = Volume::mount(dev).unwrap();
    // A file stops at its size whatever its chain does.
    let mut f = vol.open_file(&file).unwrap();
    let mut buf = vec![0u8; 1 << 16];
    let mut total = 0;
    loop {
        match vol.read(&mut f, &mut buf).unwrap() {
            0 => break,
            n => total += n as u64,
        }
    }
    assert_eq!(total, file.size());
    // A directory that loops runs into FAT's 65,536-entry limit.
    let dir = vol.open_dir(&many).unwrap();
    let mut cursor = dir.cursor();
    let result = loop {
        match vol.next_entry(&mut cursor) {
            Ok(Some(_)) => {}
            Ok(None) => break Ok(()),
            Err(e) => break Err(e),
        }
    };
    assert_eq!(result, Err(Error::Corrupt));
}

#[test]
fn no_filesystem_and_device_errors() {
    let blank = Sparse::new(&[b"NEOIMG01".as_slice(), &64u64.to_le_bytes()].concat());
    assert!(matches!(Volume::mount(blank), Err(Error::NoFilesystem)));
    let empty = Sparse::new(&[b"NEOIMG01".as_slice(), &0u64.to_le_bytes()].concat());
    assert!(matches!(Volume::mount(empty), Err(Error::Device(_))));
}
