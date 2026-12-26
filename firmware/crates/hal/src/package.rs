//! The firmware package core 0 booted from, and the core-1 programs in it.
//!
//! Stock reads every overlay from the booted package through its module
//! table (module 0's segment loader 0x0306777a and its byte reader
//! 0x0306771e): word `0x200` of the package is the load base, module `i`'s
//! 32-byte record sits at `0x208 + 32 i`, and a segment's bytes start at
//! `package + 0x200 + load - base`. All of it goes through device 3, whose
//! subdevice 0 starts [`DEVICE3_SECTORS`] into the internal eMMC (device-3
//! read 0x0305e07a; ref/analysis/slot_reclamation/report.md).
//!
//! Stock learns which package booted from module 1, which leaves its
//! address at `0x0302327c`. This firmware does not run module 1, so it finds
//! the package itself ([`find_booted`]): the first of fw1 and the fw2
//! candidates whose header the boot validator accepts (module 1 0x0307e26c:
//! `RKnanoFW` at `0x1F8`, and the 512 bytes at the mirror offset in `0x1F4`
//! equal to the header) and whose module 0 code is the code running now.
//! The core-1 programs are then read from that package's modules 71 to 80
//! ([`Programs`]), wherever `tools/pack.py` put them.

use neo_fs::{BLOCK, BlockDevice};
use neo_link::image::HEADER_END;
use neo_link::{Codec, Program, Reader};

/// Where device 3's subdevice 0 starts on the eMMC, in sectors.
pub const DEVICE3_SECTORS: u64 = 0x2000;
/// fw1's sector, then the first fw2 candidate and the validator's step, in
/// device-3 sectors. The first candidate is V137's
/// `((mirror + 0x104000) >> 9) & !0x7FF` for the stock mirror offset.
pub const FW1_SECTOR: u32 = 0;
pub const FW2_FIRST: u32 = 0x6800;
pub const FW2_STEP: u32 = 0x800;
/// fw2 candidates tried. The fourth is 15 MiB, where Rockusb writes slot 2
/// on the measured unit (ref/analysis/slot_reclamation/report.md).
pub const FW2_CANDIDATES: u32 = 8;
const MAGIC: &[u8; 8] = b"RKnanoFW";
const MAGIC_AT: usize = 0x1F8;
const MIRROR_AT: usize = 0x1F4;
const LOAD_BASE_AT: u64 = 0x200;
const COUNT_AT: u64 = 0x204;
const RECORDS_AT: u64 = 0x208;
const RECORD_BYTES: u64 = 32;
/// Stock's core-1 decoder modules, which hold CE's programs.
pub const CORE1_MODULES: core::ops::RangeInclusive<u32> = 71..=80;
/// The most sectors one read moves, so a read stays short.
const SECTORS_PER_READ: usize = 32;
/// Sectors of module 0 compared at a time.
const COMPARE_SECTORS: usize = 4;

/// Device 3 over the internal eMMC: sector `n` is eMMC block `n + 0x2000`.
#[derive(Clone, Debug)]
pub struct Device3<D>(pub D);

impl<D: BlockDevice> Device3<D> {
    /// Reads `out.len()` bytes from device-3 byte address `at`, in whole
    /// sectors as stock's byte reader does.
    pub fn read(&mut self, mut at: u64, mut out: &mut [u8]) -> Result<(), D::Error> {
        let mut block = [0u8; BLOCK];
        while !out.is_empty() {
            let lba = at / BLOCK as u64 + DEVICE3_SECTORS;
            let skip = (at % BLOCK as u64) as usize;
            if skip == 0 && out.len() >= BLOCK {
                let n = (out.len() / BLOCK).min(SECTORS_PER_READ) * BLOCK;
                self.0.read(lba, &mut out[..n])?;
                (at, out) = (at + n as u64, &mut out[n..]);
            } else {
                self.0.read(lba, &mut block)?;
                let n = (BLOCK - skip).min(out.len());
                out[..n].copy_from_slice(&block[skip..skip + n]);
                (at, out) = (at + n as u64, &mut out[n..]);
            }
        }
        Ok(())
    }

    fn word(&mut self, at: u64) -> Result<u32, D::Error> {
        let mut b = [0u8; 4];
        self.read(at, &mut b)?;
        Ok(u32::from_le_bytes(b))
    }
}

/// One module record, as stock's table holds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Module {
    pub code_load: u32,
    pub code_exec: u32,
    pub code_len: u32,
    pub data_load: u32,
    pub data_exec: u32,
    pub data_len: u32,
    pub bss_exec: u32,
    pub bss_len: u32,
}

/// A package the boot validator accepts, at a device-3 sector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Package {
    pub sector: u32,
    load_base: u32,
    modules: u32,
}

/// Why the package or a program could not be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error<E> {
    Device(E),
    /// No candidate holds the running module 0.
    NotFound,
    /// A record points outside the package's address space.
    Record,
}

impl<E> From<E> for Error<E> {
    fn from(e: E) -> Self {
        Error::Device(e)
    }
}

impl Package {
    /// The package at `sector` if the boot validator would accept its
    /// header: the magic, then the mirror equal to the header.
    pub fn at<D: BlockDevice>(dev: &mut Device3<D>, sector: u32) -> Result<Option<Self>, D::Error> {
        let base = u64::from(sector) * BLOCK as u64;
        let mut header = [0u8; BLOCK];
        dev.read(base, &mut header)?;
        if &header[MAGIC_AT..MAGIC_AT + 8] != MAGIC {
            return Ok(None);
        }
        let mirror = u32::from_le_bytes(header[MIRROR_AT..MIRROR_AT + 4].try_into().unwrap());
        // The validator reads the mirror by sector: an unaligned one fails.
        if mirror == 0 || !mirror.is_multiple_of(BLOCK as u32) {
            return Ok(None);
        }
        let mut copy = [0u8; BLOCK];
        dev.read(base + u64::from(mirror), &mut copy)?;
        if copy != header {
            return Ok(None);
        }
        Ok(Some(Self {
            sector,
            load_base: dev.word(base + LOAD_BASE_AT)?,
            modules: dev.word(base + COUNT_AT)?,
        }))
    }

    fn base(&self) -> u64 {
        u64::from(self.sector) * BLOCK as u64
    }

    /// Module `index`'s record, or `None` past the table.
    pub fn module<D: BlockDevice>(
        &self,
        dev: &mut Device3<D>,
        index: u32,
    ) -> Result<Option<Module>, D::Error> {
        if index >= self.modules {
            return Ok(None);
        }
        let mut raw = [0u8; RECORD_BYTES as usize];
        dev.read(
            self.base() + RECORDS_AT + RECORD_BYTES * u64::from(index),
            &mut raw,
        )?;
        let w = |i: usize| u32::from_le_bytes(raw[4 * i..4 * i + 4].try_into().unwrap());
        Ok(Some(Module {
            code_load: w(0),
            code_exec: w(1),
            code_len: w(2),
            data_load: w(3),
            data_exec: w(4),
            data_len: w(5),
            bss_exec: w(6),
            bss_len: w(7),
        }))
    }

    /// The device-3 byte address of a segment loaded from `load`, as stock's
    /// loader computes it: `package + 0x200 + load - base`.
    pub fn source(&self, load: u32) -> Option<u64> {
        let offset = load.checked_sub(self.load_base)?;
        Some(self.base() + LOAD_BASE_AT + u64::from(offset))
    }

    /// The code segment of `module`.
    pub fn code(&self, module: &Module) -> Option<Segment> {
        Some(Segment {
            start: self.source(module.code_load)?,
            len: module.code_len,
        })
    }
}

/// Bytes of a module segment on device 3.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segment {
    pub start: u64,
    pub len: u32,
}

/// The first of fw1 and the fw2 candidates that the validator accepts and
/// whose module 0 code is `running`, the code at `0x03050000`.
pub fn find_booted<D: BlockDevice>(
    dev: &mut Device3<D>,
    running: &[u8],
) -> Result<Package, Error<D::Error>> {
    let candidates =
        core::iter::once(FW1_SECTOR).chain((0..FW2_CANDIDATES).map(|k| FW2_FIRST + k * FW2_STEP));
    for sector in candidates {
        let Some(package) = Package::at(dev, sector)? else {
            continue;
        };
        if holds_code(dev, &package, running)? {
            return Ok(package);
        }
    }
    Err(Error::NotFound)
}

fn holds_code<D: BlockDevice>(
    dev: &mut Device3<D>,
    package: &Package,
    running: &[u8],
) -> Result<bool, D::Error> {
    let Some(module) = package.module(dev, 0)? else {
        return Ok(false);
    };
    let Some(code) = package.code(&module) else {
        return Ok(false);
    };
    if code.len as usize != running.len() {
        return Ok(false);
    }
    // Small enough for the stack; whole sectors, so reads stay multi-block.
    let mut chunk = [0u8; COMPARE_SECTORS * BLOCK];
    for (index, expected) in running.chunks(chunk.len()).enumerate() {
        let got = &mut chunk[..expected.len()];
        dev.read(code.start + (index * COMPARE_SECTORS * BLOCK) as u64, got)?;
        if got != expected {
            return Ok(false);
        }
    }
    Ok(true)
}

/// One core-1 program found in the package: its header and its bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Found {
    pub module: u32,
    pub program: Program,
    pub segment: Segment,
}

/// The core-1 programs of a package, read once from modules 71 to 80. A
/// record whose code is not a CE image (stock's own decoders, say) is
/// skipped; [`neo_link::Link::load`] checks the CRC when it loads one.
#[derive(Clone, Copy, Debug)]
pub struct Programs {
    pub found: [Option<Found>; 10],
}

impl Programs {
    pub fn scan<D: BlockDevice>(
        dev: &mut Device3<D>,
        package: &Package,
    ) -> Result<Self, Error<D::Error>> {
        let mut found = [None; 10];
        for (slot, index) in found.iter_mut().zip(CORE1_MODULES) {
            let Some(module) = package.module(dev, index)? else {
                continue;
            };
            let Some(segment) = package.code(&module) else {
                continue;
            };
            if (segment.len as usize) < HEADER_END {
                continue;
            }
            let mut front = [0u8; HEADER_END];
            dev.read(segment.start, &mut front)?;
            if let Ok(program) = Program::parse(&front, u64::from(segment.len)) {
                *slot = Some(Found {
                    module: index,
                    program,
                    segment,
                });
            }
        }
        Ok(Self { found })
    }

    /// The first program that carries `codec`.
    pub fn carrying(&self, codec: Codec) -> Option<Found> {
        self.found
            .iter()
            .flatten()
            .find(|f| f.program.carries(codec))
            .copied()
    }
}

/// A program's bytes on device 3, as a [`Reader`] for the link to load.
#[derive(Clone, Debug)]
pub struct Image<D> {
    pub dev: Device3<D>,
    pub segment: Segment,
}

impl<D: BlockDevice> Reader for Image<D> {
    type Error = D::Error;

    fn size(&self) -> u64 {
        u64::from(self.segment.len)
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<usize, D::Error> {
        let n = buf
            .len()
            .min(u64::from(self.segment.len).saturating_sub(offset) as usize);
        self.dev.read(self.segment.start + offset, &mut buf[..n])?;
        Ok(n)
    }
}
