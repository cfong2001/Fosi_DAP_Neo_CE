use std::collections::BTreeMap;
use std::vec::Vec;

use super::*;
use crate::dap_sys;

/// DP3_V137's module 8 code, read through its module table.
fn module8() -> [u8; CODE_LEN] {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../DP3_V137.img");
    let image = std::fs::read(path).expect("DP3_V137.img at the repository root");
    let word = |at: usize| u32::from_le_bytes(image[at..at + 4].try_into().unwrap());
    let record = 0x208 + 32 * MODULE as usize;
    assert_eq!(word(record + 4), CODE_AT);
    assert_eq!(word(record + 8) as usize, CODE_LEN);
    assert_eq!((word(record + 24), word(record + 28)), (BSS_AT, BSS_LEN));
    let start = 0x200 + (word(record) - word(0x200)) as usize;
    image[start..start + CODE_LEN].try_into().unwrap()
}

#[test]
fn bl_round_trips_both_ways() {
    for (pc, target) in [
        (0x0307_E556, 0x0306_7AD2),
        (0x0307_E5C8, 0x0307_E880),
        (0x0100_0000, 0x0200_0000 - 2),
    ] {
        let (a, b) = bl(pc, target).unwrap();
        assert_eq!(bl_target(pc, a, b), Some(target));
    }
    // 0x0307e556: e9 f7 bc fa, bl 0x3067ad2.
    assert_eq!(bl_target(0x0307_E556, 0xF7E9, 0xFABC), Some(0x0306_7AD2));
    assert_eq!(bl(0, 0x0100_0004), None);
}

#[test]
fn links_v137s_31_calls_into_module_0_and_nothing_else() {
    let stock = module8();
    let mut code = stock;
    let to = |import: Import| {
        0x0306_0001 + 0x40 * IMPORTS.iter().position(|(_, i)| *i == import).unwrap() as u32
    };
    assert_eq!(link(&mut code, to), Ok(31));
    let mut changed = 0;
    for at in (0..INSTRUCTIONS).step_by(2) {
        let pc = CODE_AT + at as u32;
        let old = bl_target(pc, le16(&stock, at), le16(&stock, at + 2));
        let new = bl_target(pc, le16(&code, at), le16(&code, at + 2));
        if old != new {
            let (address, import) = IMPORTS.iter().find(|(a, _)| Some(*a) == old).unwrap();
            assert_eq!(
                new,
                Some(to(*import) & !1),
                "call at {pc:#x} to {address:#x}"
            );
            changed += 1;
        }
    }
    assert_eq!(changed, 31);
    assert_eq!(
        code[INSTRUCTIONS..],
        stock[INSTRUCTIONS..],
        "the literal pool stays"
    );
    let mut other = stock;
    other[0x100] ^= 1;
    assert_eq!(link(&mut other, to), Err(LinkError::Code));
}

// A FAT16 volume built here: 512-byte clusters, files contiguous.

const ROOT_AT: u64 = 18;
const DATA_AT: u64 = ROOT_AT + 32;
const CLUSTERS: usize = 4200;

struct Disk(BTreeMap<u64, Vec<u8>>);

impl BlockDevice for Disk {
    type Error = ();
    fn read(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), ()> {
        for (i, out) in buf.chunks_mut(SECTOR).enumerate() {
            match self.0.get(&(lba + i as u64)) {
                Some(b) => out.copy_from_slice(b),
                None => out.fill(0),
            }
        }
        Ok(())
    }
}

fn fat16(files: &[(&[u8; 11], u8, Vec<u8>)]) -> Volume<Disk> {
    let mut blocks = BTreeMap::new();
    let mut boot = std::vec![0u8; SECTOR];
    boot[..3].copy_from_slice(&[0xEB, 0x3C, 0x90]);
    boot[11..13].copy_from_slice(&512u16.to_le_bytes());
    boot[13] = 1;
    boot[14..16].copy_from_slice(&1u16.to_le_bytes());
    boot[16] = 1;
    boot[17..19].copy_from_slice(&512u16.to_le_bytes());
    boot[19..21].copy_from_slice(&((DATA_AT as usize + CLUSTERS) as u16).to_le_bytes());
    boot[21] = 0xF8;
    boot[22..24].copy_from_slice(&17u16.to_le_bytes());
    boot[54..62].copy_from_slice(b"FAT16   ");
    boot[510..].copy_from_slice(&[0x55, 0xAA]);
    blocks.insert(0, boot);
    let mut fat = std::vec![0u8; 17 * SECTOR];
    fat[..4].copy_from_slice(&[0xF8, 0xFF, 0xFF, 0xFF]);
    let mut root = std::vec![0u8; 32 * SECTOR];
    let mut cluster = 2usize;
    for (n, (name, attributes, data)) in files.iter().enumerate() {
        let count = data.len().div_ceil(SECTOR).max(1);
        for i in 0..count {
            let next = if i + 1 < count {
                cluster + i + 1
            } else {
                0xFFFF
            };
            fat[2 * (cluster + i)..2 * (cluster + i) + 2]
                .copy_from_slice(&(next as u16).to_le_bytes());
            let mut block =
                data[(i * SECTOR).min(data.len())..((i + 1) * SECTOR).min(data.len())].to_vec();
            block.resize(SECTOR, 0);
            blocks.insert(DATA_AT + (cluster + i - 2) as u64, block);
        }
        let entry = &mut root[32 * n..32 * n + 32];
        entry[..11].copy_from_slice(*name);
        entry[11] = *attributes;
        entry[26..28].copy_from_slice(&(cluster as u16).to_le_bytes());
        entry[28..32].copy_from_slice(&(data.len() as u32).to_le_bytes());
        cluster += count;
    }
    for (i, chunk) in fat.chunks(SECTOR).enumerate() {
        blocks.insert(1 + i as u64, chunk.to_vec());
    }
    for (i, chunk) in root.chunks(SECTOR).enumerate() {
        blocks.insert(ROOT_AT + i as u64, chunk.to_vec());
    }
    Volume::mount(Disk(blocks)).unwrap()
}

fn bytes(n: usize, seed: u8) -> Vec<u8> {
    (0..n)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed))
        .collect()
}

#[test]
fn module_1_prefers_rknanofw_then_the_highest_version() {
    let files = [
        (b"DP3_V137IMG", 0x20, bytes(10, 1)),
        (b"DP3_V598IMG", 0x10, Vec::new()),
        (b"DP3_V162IMG", 0x20, bytes(10, 2)),
        (b"RKNANOFWIMG", 0x20, bytes(10, 3)),
    ];
    let found = dap_sys::find(&mut fat16(&files)).unwrap().unwrap();
    assert_eq!((&found.name, found.version), (b"RKNANOFWIMG", 0xFFFF));
    let found = dap_sys::find(&mut fat16(&files[..3])).unwrap().unwrap();
    assert_eq!(
        (&found.name, found.version),
        (b"DP3_V162IMG", 162),
        "a directory is no file"
    );
    assert!(dap_sys::find(&mut fat16(&files[1..2])).unwrap().is_none());
}

#[derive(Default)]
struct Memory {
    sectors: BTreeMap<u32, Vec<u8>>,
}

impl Slots for Memory {
    fn read(&mut self, sector: u32, buf: &mut [u8]) -> bool {
        for (i, out) in buf.chunks_mut(SECTOR).enumerate() {
            out.copy_from_slice(
                self.sectors
                    .get(&(sector + i as u32))
                    .map_or(&[0; SECTOR][..], |b| b),
            );
        }
        true
    }

    fn write(&mut self, sector: u32, data: &[u8]) -> bool {
        for (i, chunk) in data.chunks(SECTOR).enumerate() {
            self.sectors.insert(sector + i as u32, chunk.to_vec());
        }
        true
    }
}

#[test]
fn imports_answer_as_stock_module_0_does() {
    let file = bytes(1300, 7);
    let mut written = Vec::new();
    let mut imports = Imports::new(
        fat16(&[(b"RKNANOFWIMG", 0x20, file.clone())]),
        Memory::default(),
        |n| written.push(n),
    );
    assert_eq!(imports.open(b"DP3_V137IMG"), -1);
    assert_eq!(imports.open(b"RKNANOFWIMG"), 0);
    assert_eq!(imports.open(b"RKNANOFWIMG"), -1, "one file at a time");
    let mut buf = std::vec![0xEEu8; 0x400];
    assert_eq!(imports.read(0, &mut buf), 0x400);
    assert_eq!(buf, file[..0x400]);
    // Past the end, FileRead returns what is left and leaves the rest.
    assert_eq!(imports.read(0, &mut buf), 1300 - 0x400);
    assert_eq!(buf[..1300 - 0x400], file[0x400..]);
    assert_eq!(imports.read(0, &mut buf), 0);
    assert_eq!(imports.seek(0, 0x10, 0), 0);
    assert_eq!(imports.read(0, &mut buf[..4]), 4);
    assert_eq!(buf[..4], file[0x10..0x14]);
    assert_eq!(imports.seek(0, 0, 2), 0xFF);
    assert_eq!(imports.read(1, &mut buf), 0);
    assert_eq!(imports.close(0), 0);
    assert_eq!(imports.read(0, &mut buf), 0);

    let chunk = bytes(2 * SECTOR, 9);
    assert_eq!(
        imports.device_write(DEVICE3, 0x18000, &chunk),
        -1,
        "device 3 is locked"
    );
    assert_eq!(imports.set_medium(DEVICE3, NAND), 0);
    assert_eq!(
        imports.device_write(0x0004_0000, 0, &chunk),
        -1,
        "only device 3"
    );
    assert_eq!(imports.device_write(DEVICE3, 0x18000, &chunk), 0);
    let mut back = std::vec![0u8; 2 * SECTOR];
    assert_eq!(imports.device_read(DEVICE3, 0x18000, &mut back), 0);
    assert_eq!(back, chunk);
    assert_eq!(imports.set_medium(DEVICE3, 0), 0);
    assert_eq!(imports.device_write(DEVICE3, 0, &chunk), -1);
    drop(imports);
    assert_eq!(written, [2]);
}

#[test]
fn installed_needs_fw1_to_hold_the_whole_transfer() {
    use crate::check::{Install, installed};
    let file = bytes(5000, 4);
    let mut volume = fat16(&[(b"RKNANOFWIMG", 0x20, file.clone())]);
    let entry = dap_sys::lookup(&mut volume, b"RKNANOFWIMG")
        .unwrap()
        .unwrap();
    let install = Install {
        len: 4096,
        fw2: 0x18000,
    };
    let mut fw1 = Memory::default();
    assert!(!installed(&mut volume, &entry, &mut fw1, &install).unwrap());
    fw1.write(0, &file[..4096]);
    assert!(installed(&mut volume, &entry, &mut fw1, &install).unwrap());
    // Bytes past the transfer, like the trailing CRC, are not compared.
    fw1.write(8, &[0xAA; SECTOR]);
    assert!(installed(&mut volume, &entry, &mut fw1, &install).unwrap());
    let mut tail = file[3584..4096].to_vec();
    tail[511] ^= 1;
    fw1.write(7, &tail);
    assert!(!installed(&mut volume, &entry, &mut fw1, &install).unwrap());
    let longer = Install {
        len: 8192,
        ..install
    };
    assert!(
        !installed(&mut volume, &entry, &mut fw1, &longer).unwrap(),
        "past the file's end"
    );
}
