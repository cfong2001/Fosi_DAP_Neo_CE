//! Damaged volumes: the input picks a test volume and overwrites bytes in
//! its metadata blocks (or, with selector 255, is the whole device). Mount,
//! a walk of the tree and reads of every file must not panic or hang.

#![no_main]

use std::collections::HashMap;
use std::sync::OnceLock;

use libfuzzer_sys::fuzz_target;
use neo_fs::{BlockDevice, DirEntry, Volume};

const IMAGES: [&[u8]; 6] = [
    include_bytes!("../../tests/images/fat12.sparse"),
    include_bytes!("../../tests/images/fat16_mbr.sparse"),
    include_bytes!("../../tests/images/fat32_mbr.sparse"),
    include_bytes!("../../tests/images/fat32_gpt.sparse"),
    include_bytes!("../../tests/images/exfat.sparse"),
    include_bytes!("../../tests/images/exfat_mbr.sparse"),
];

/// Raw blocks only: file data reads as zeros, which is fine for fuzzing.
struct Image {
    total: u64,
    raw: Vec<(u64, [u8; 512])>,
}

fn images() -> &'static [Image] {
    static CELL: OnceLock<Vec<Image>> = OnceLock::new();
    CELL.get_or_init(|| {
        IMAGES
            .iter()
            .map(|data| {
                let at64 = |at: usize| u64::from_le_bytes(data[at..at + 8].try_into().unwrap());
                let mut raw = Vec::new();
                let mut at = 16;
                while at < data.len() {
                    let lba = at64(at + 1);
                    if data[at] == 0 {
                        raw.push((lba, data[at + 9..at + 521].try_into().unwrap()));
                        at += 521;
                    } else {
                        at += 29;
                    }
                }
                Image { total: at64(8), raw }
            })
            .collect()
    })
}

struct Dev {
    total: u64,
    blocks: HashMap<u64, [u8; 512]>,
    reads: u32,
}

impl BlockDevice for Dev {
    type Error = ();
    fn read(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), ()> {
        self.reads += 1;
        if self.reads > 200_000 {
            return Err(());
        }
        for (i, chunk) in buf.chunks_exact_mut(512).enumerate() {
            let lba = lba.checked_add(i as u64).ok_or(())?;
            if lba >= self.total {
                return Err(());
            }
            chunk.copy_from_slice(self.blocks.get(&lba).unwrap_or(&[0; 512]));
        }
        Ok(())
    }
}

fn walk(vol: &mut Volume<Dev>, dir: &DirEntry, depth: u32, budget: &mut u32) {
    let Ok(dir) = vol.open_dir(dir) else { return };
    let mut cursor = dir.cursor();
    while *budget > 0 {
        *budget -= 1;
        let Ok(Some(entry)) = vol.next_entry(&mut cursor) else { return };
        let mut buf = [0u8; 2048];
        let _ = entry.name().to_utf8(&mut buf);
        if entry.is_dir() {
            if depth < 12 {
                walk(vol, &entry, depth + 1, budget);
            }
        } else if let Ok(mut file) = vol.open_file(&entry) {
            file.seek(entry.size() / 2);
            let _ = vol.read(&mut file, &mut buf);
            file.seek(0);
            if let Ok(n) = vol.read(&mut file, &mut buf) {
                assert!(n as u64 <= entry.size());
            }
        }
    }
}

fuzz_target!(|data: &[u8]| {
    let Some((&pick, patches)) = data.split_first() else { return };
    let dev = if pick == 255 {
        let mut blocks = HashMap::new();
        for (i, chunk) in patches.chunks(512).enumerate() {
            let mut block = [0u8; 512];
            block[..chunk.len()].copy_from_slice(chunk);
            blocks.insert(i as u64, block);
        }
        Dev { total: 1 << 20, blocks, reads: 0 }
    } else {
        let image = &images()[usize::from(pick) % IMAGES.len()];
        let mut blocks: HashMap<u64, [u8; 512]> = image.raw.iter().copied().collect();
        for patch in patches.chunks_exact(5) {
            let index = usize::from(u16::from_le_bytes([patch[0], patch[1]])) % image.raw.len();
            let lba = image.raw[index].0;
            let at = usize::from(u16::from_le_bytes([patch[2], patch[3]])) % 512;
            blocks.get_mut(&lba).unwrap()[at] = patch[4];
        }
        Dev { total: image.total, blocks, reads: 0 }
    };
    let Ok(mut vol) = Volume::mount(dev) else { return };
    let mut budget = 3000;
    if let Ok(root) = vol.stat("/") {
        walk(&mut vol, &root, 0, &mut budget);
    }
    let _ = vol.stat("/Music/Artist Ä/Album 日本語/01 - Track one.flac");
});
