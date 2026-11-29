//! The booted package and its core-1 programs, read from a modelled eMMC
//! that holds stock DP3_V137 in its two firmware slots.

use std::cell::Cell;

use neo_fs::{BLOCK, BlockDevice};
use neo_hal::package::{
    DEVICE3_SECTORS, Device3, Error, FW2_FIRST, FW2_STEP, Image, Package, Programs, find_booted,
};
use neo_link::abi::{CE_ABI_VERSION, CE_CODE_LOAD, CE_IMAGE_HEADER_OFFSET, CE_IMAGE_MAGIC};
use neo_link::image::{CRC_FIELD, Crc32};
use neo_link::{Codec, Reader};

const FW2_MEASURED: u32 = FW2_FIRST + 2 * FW2_STEP;

fn stock() -> Vec<u8> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../DP3_V137.img");
    std::fs::read(path).expect("DP3_V137.img at the repository root")
}

fn u32_at(raw: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(raw[at..at + 4].try_into().unwrap())
}

fn region(raw: &[u8], index: usize) -> (usize, usize) {
    let record = 0x208 + 32 * index;
    let offset = u32_at(raw, record) - u32_at(raw, 0x200) + 0x200;
    (offset as usize, u32_at(raw, record + 8) as usize)
}

/// A FLAC program image as tools/stamp_image.py writes one.
fn program() -> Vec<u8> {
    let mut image: Vec<u8> = (0..0x600u32).map(|i| (i * 7) as u8).collect();
    let at = CE_IMAGE_HEADER_OFFSET as usize;
    let words = [
        CE_IMAGE_MAGIC,
        CE_ABI_VERSION,
        image.len() as u32,
        0,
        Codec::Flac.bit(),
        120 << 10,
        64 << 10,
        64 << 10,
    ];
    for (i, word) in words.iter().enumerate() {
        image[at + 4 * i..at + 4 * i + 4].copy_from_slice(&word.to_le_bytes());
    }
    image[at + 32..at + 44].copy_from_slice(b"flac\0\0\0\0\0\0\0\0");
    let mut crc = Crc32::default();
    crc.update(&image);
    image[CRC_FIELD..CRC_FIELD + 4].copy_from_slice(&crc.finish().to_le_bytes());
    image
}

/// Stock with the program in module 76's place, as pack.py packs one.
fn packed() -> Vec<u8> {
    let mut raw = stock();
    let (offset, _) = region(&raw, 71);
    let blob = program();
    raw[offset..offset + blob.len()].copy_from_slice(&blob);
    let load = u32_at(&raw, 0x208 + 32 * 71);
    let record = 0x208 + 32 * 76;
    for (i, word) in [
        load,
        CE_CODE_LOAD,
        blob.len() as u32,
        load,
        0x0102_0000,
        0,
        0x0102_0000,
        0,
    ]
    .iter()
    .enumerate()
    {
        raw[record + 4 * i..record + 4 * i + 4].copy_from_slice(&word.to_le_bytes());
    }
    raw
}

/// The eMMC: zeros, with images at device-3 sectors. Counts block reads.
struct Emmc {
    slots: Vec<(u32, Vec<u8>)>,
    reads: Cell<usize>,
}

impl BlockDevice for &Emmc {
    type Error = ();

    fn read(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), ()> {
        self.reads.set(self.reads.get() + 1);
        for (index, block) in buf.chunks_mut(BLOCK).enumerate() {
            let sector = lba + index as u64;
            block.fill(0);
            let Some(device3) = sector.checked_sub(DEVICE3_SECTORS) else {
                continue;
            };
            for (base, raw) in &self.slots {
                let Some(rel) = device3.checked_sub(u64::from(*base)) else {
                    continue;
                };
                let at = rel as usize * BLOCK;
                if at < raw.len() {
                    let n = BLOCK.min(raw.len() - at);
                    block[..n].copy_from_slice(&raw[at..at + n]);
                }
            }
        }
        Ok(())
    }
}

fn module0_code(raw: &[u8]) -> Vec<u8> {
    let (offset, len) = region(raw, 0);
    raw[offset..offset + len].to_vec()
}

#[test]
fn fw1_is_found_and_its_program_read() {
    let fw1 = packed();
    let emmc = Emmc {
        slots: vec![(0, fw1.clone()), (FW2_MEASURED, stock())],
        reads: Cell::new(0),
    };
    let mut dev = Device3(&emmc);
    let package = find_booted(&mut dev, &module0_code(&fw1)).expect("fw1 boots");
    assert_eq!(package.sector, 0);

    let programs = Programs::scan(&mut dev, &package).unwrap();
    let found = programs.carrying(Codec::Flac).expect("the FLAC program");
    assert_eq!(found.module, 76);
    assert_eq!(found.program.name(), "flac");
    assert!(
        programs.carrying(Codec::Mp3).is_none(),
        "stock's decoders are not CE programs"
    );
    let mut image = Image {
        dev: Device3(&emmc),
        segment: found.segment,
    };
    let mut bytes = vec![0u8; image.size() as usize];
    let mut at = 0;
    while at < bytes.len() {
        let end = bytes.len().min(at + 77);
        at += image.read_at(at as u64, &mut bytes[at..end]).unwrap();
    }
    assert_eq!(bytes, program());
    assert_eq!(image.read_at(bytes.len() as u64, &mut [0; 4]), Ok(0));
}

#[test]
fn a_broken_fw1_falls_back_to_fw2() {
    let mut fw1 = packed();
    let mirror = u32_at(&fw1, 0x1F4) as usize;
    fw1[mirror + 0x10] ^= 1;
    let fw2 = packed();
    let emmc = Emmc {
        slots: vec![(0, fw1), (FW2_MEASURED, fw2.clone())],
        reads: Cell::new(0),
    };
    let mut dev = Device3(&emmc);
    assert_eq!(
        Package::at(&mut dev, 0),
        Ok(None),
        "the validator refuses a bad mirror"
    );
    let package = find_booted(&mut dev, &module0_code(&fw2)).unwrap();
    assert_eq!(package.sector, FW2_MEASURED);
}

#[test]
fn the_running_code_picks_the_slot() {
    // Both slots validate; only fw2 holds the module 0 that is running.
    let fw1 = stock();
    let mut fw2 = packed();
    let (code, _) = region(&fw2, 0);
    fw2[code + 0x100] ^= 0xFF;
    let emmc = Emmc {
        slots: vec![(0, fw1), (FW2_MEASURED, fw2.clone())],
        reads: Cell::new(0),
    };
    let mut dev = Device3(&emmc);
    let package = find_booted(&mut dev, &module0_code(&fw2)).unwrap();
    assert_eq!(package.sector, FW2_MEASURED);
    let found = Programs::scan(&mut dev, &package)
        .unwrap()
        .carrying(Codec::Flac)
        .unwrap();
    assert_eq!(
        found.segment.start,
        u64::from(FW2_MEASURED) * 512 + region(&fw2, 71).0 as u64
    );

    let mut other = module0_code(&fw2);
    other[0] ^= 1;
    assert_eq!(find_booted(&mut dev, &other), Err(Error::NotFound));
}

#[test]
fn byte_reads_cross_sectors_as_stocks_reader_does() {
    let raw = stock();
    let emmc = Emmc {
        slots: vec![(0, raw.clone())],
        reads: Cell::new(0),
    };
    let mut dev = Device3(&emmc);
    for (at, len) in [(0x1FF, 2), (0x7, 0x1000), (0x400, 0x200), (0xd6128, 70_001)] {
        let mut out = vec![0u8; len];
        dev.read(at as u64, &mut out).unwrap();
        assert_eq!(out, raw[at..at + len], "{at:#x}+{len}");
    }
    // Whole sectors go in multi-block reads of up to 32.
    emmc.reads.set(0);
    let mut out = vec![0u8; 64 * 512];
    dev.read(0x400, &mut out).unwrap();
    assert_eq!(emmc.reads.get(), 2);
}
