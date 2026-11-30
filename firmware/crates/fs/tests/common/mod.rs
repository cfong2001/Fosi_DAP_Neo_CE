//! The test volumes from tools/gen_images.py: a sparse block device and the
//! planned tree each must show.

#![allow(dead_code)]

use std::collections::HashMap;

use neo_fs::{BlockDevice, BlockWrite};

pub const VOLUMES: [(&str, &[u8], &str); 6] = [
    (
        "fat12",
        include_bytes!("../images/fat12.sparse"),
        include_str!("../images/fat12.txt"),
    ),
    (
        "fat16_mbr",
        include_bytes!("../images/fat16_mbr.sparse"),
        include_str!("../images/fat16_mbr.txt"),
    ),
    (
        "fat32_mbr",
        include_bytes!("../images/fat32_mbr.sparse"),
        include_str!("../images/fat32_mbr.txt"),
    ),
    (
        "fat32_gpt",
        include_bytes!("../images/fat32_gpt.sparse"),
        include_str!("../images/fat32_gpt.txt"),
    ),
    (
        "exfat",
        include_bytes!("../images/exfat.sparse"),
        include_str!("../images/exfat.txt"),
    ),
    (
        "exfat_mbr",
        include_bytes!("../images/exfat_mbr.sparse"),
        include_str!("../images/exfat_mbr.txt"),
    ),
];

fn splitmix(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Block `index` of a file with `seed`; mirrors pattern() in gen_images.py.
pub fn pattern(seed: u64, index: u64) -> [u8; 512] {
    let mut state = seed.wrapping_mul(0x100_0000_01B3).wrapping_add(index);
    let mut out = [0u8; 512];
    for word in out.chunks_exact_mut(8) {
        word.copy_from_slice(&splitmix(&mut state).to_le_bytes());
    }
    out
}

#[derive(Clone)]
enum Block {
    Raw(Box<[u8; 512]>),
    Pattern(u64, u64),
}

#[derive(Clone)]
pub struct Sparse {
    blocks: HashMap<u64, Block>,
    pub total: u64,
    pub reads: u64,
    /// Every block written, in order.
    pub log: Vec<(u64, [u8; 512])>,
}

impl Sparse {
    pub fn new(data: &[u8]) -> Self {
        assert_eq!(&data[..8], b"NEOIMG01");
        let u64_at = |at: usize| u64::from_le_bytes(data[at..at + 8].try_into().unwrap());
        let total = u64_at(8);
        let mut blocks = HashMap::new();
        let mut at = 16;
        while at < data.len() {
            let (kind, lba) = (data[at], u64_at(at + 1));
            at += 9;
            if kind == 0 {
                blocks.insert(
                    lba,
                    Block::Raw(Box::new(data[at..at + 512].try_into().unwrap())),
                );
                at += 512;
            } else {
                let (seed, index) = (u64_at(at), u64_at(at + 8));
                let count = u32::from_le_bytes(data[at + 16..at + 20].try_into().unwrap());
                for i in 0..u64::from(count) {
                    blocks.insert(lba + i, Block::Pattern(seed, index + i));
                }
                at += 20;
            }
        }
        Self {
            blocks,
            total,
            reads: 0,
            log: Vec::new(),
        }
    }

    pub fn block(&self, lba: u64) -> [u8; 512] {
        match self.blocks.get(&lba) {
            Some(Block::Raw(b)) => **b,
            Some(Block::Pattern(seed, index)) => pattern(*seed, *index),
            None => [0; 512],
        }
    }

    /// The first block holding `needle` with the offset in it.
    pub fn find(&self, needle: &[u8]) -> Option<(u64, usize)> {
        let mut raw: Vec<_> = self
            .blocks
            .iter()
            .filter_map(|(&lba, b)| matches!(b, Block::Raw(_)).then_some(lba))
            .collect();
        raw.sort();
        raw.into_iter().find_map(|lba| {
            let block = self.block(lba);
            block
                .windows(needle.len())
                .position(|w| w == needle)
                .map(|at| (lba, at))
        })
    }

    /// The same disk `by` blocks into a larger device, zeros before it.
    pub fn shifted(mut self, by: u64) -> Self {
        self.blocks = self
            .blocks
            .into_iter()
            .map(|(lba, b)| (lba + by, b))
            .collect();
        self.total += by;
        self
    }

    /// Overwrites one block, for corruption tests.
    pub fn set(&mut self, lba: u64, block: [u8; 512]) {
        self.blocks.insert(lba, Block::Raw(Box::new(block)));
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct OutOfRange;

impl BlockDevice for Sparse {
    type Error = OutOfRange;

    fn read(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), OutOfRange> {
        assert_eq!(buf.len() % 512, 0);
        self.reads += 1;
        for (i, chunk) in buf.chunks_exact_mut(512).enumerate() {
            let lba = lba + i as u64;
            if lba >= self.total {
                return Err(OutOfRange);
            }
            chunk.copy_from_slice(&self.block(lba));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Planned {
    Dir,
    File {
        size: u64,
        seed: u64,
        hidden: bool,
        valid: Option<u64>,
    },
}

pub struct Manifest {
    pub kind: String,
    pub entries: Vec<(String, Planned)>,
}

pub fn manifest(text: &str) -> Manifest {
    let mut kind = String::new();
    let mut entries = Vec::new();
    for line in text.lines().filter(|l| !l.starts_with('#')) {
        let f: Vec<&str> = line.split(' ').collect();
        let path = || {
            let bytes: Vec<u8> = (0..f[1].len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&f[1][i..i + 2], 16).unwrap())
                .collect();
            String::from_utf8(bytes).unwrap()
        };
        match f[0] {
            "kind" => kind = f[1].to_string(),
            "D" => entries.push((path(), Planned::Dir)),
            "F" => entries.push((
                path(),
                Planned::File {
                    size: f[2].parse().unwrap(),
                    seed: f[3].parse().unwrap(),
                    hidden: f[4].contains('h'),
                    valid: f[4].strip_prefix('v').map(|v| v.parse().unwrap()),
                },
            )),
            other => panic!("manifest line {other}"),
        }
    }
    Manifest { kind, entries }
}

/// What a planned file must read as.
pub fn expected(size: u64, seed: u64, valid: Option<u64>) -> Vec<u8> {
    let mut out: Vec<u8> = (0..size.div_ceil(512))
        .flat_map(|i| pattern(seed, i))
        .collect();
    out.truncate(size as usize);
    if let Some(valid) = valid {
        out[valid as usize..].fill(0);
    }
    out
}

impl BlockWrite for Sparse {
    fn write(&mut self, lba: u64, buf: &[u8]) -> Result<(), OutOfRange> {
        assert_eq!(buf.len() % 512, 0);
        for (i, chunk) in buf.chunks_exact(512).enumerate() {
            let lba = lba + i as u64;
            if lba >= self.total {
                return Err(OutOfRange);
            }
            let block: [u8; 512] = chunk.try_into().unwrap();
            self.log.push((lba, block));
            self.set(lba, block);
        }
        Ok(())
    }
}
