//! What the interface reads from the firmware package it booted from:
//! its asset blob (fonts and icon masks, in stock module 61's code bytes,
//! tools/ui_assets.py) and stock's Font B, for every script the Barlow
//! faces lack, straight from the package's resources.
//!
//! The blob is read once at boot into HIGH_RAM and checked (header,
//! CRC-32, layout) before the interface uses it; without it the interface
//! still draws, every character from Font B. Font B is 2.1 MB, so its
//! 33-byte records are read on demand into a small cache.

use core::cell::UnsafeCell;
use core::mem::MaybeUninit;

use neo_hal::package::{Device3, Package};
use neo_link::image::Crc32;
use neo_ui::Assets;
use neo_ui::text::{GlyphImage, GlyphSource, STOCK_BASELINE, StockFont};

use crate::programs::Emmc;

/// Room for the blob, in whole sectors.
#[cfg(not(feature = "city"))]
const BLOB_MAX: usize = neo_ui::BLOB_LEN.next_multiple_of(512);
/// Or no more than it takes, as the city has little memory left.
#[cfg(feature = "city")]
const BLOB_MAX: usize = neo_ui::CITY_BLOB_LEN;
/// The stock module that carries it.
const MODULE: u32 = 61;
/// Header words of the package: Font B's file offset and length.
const FONT_B_AT: u64 = 0x80;
/// Font B records kept, by code point modulo this.
const CACHE: usize = 64;

struct HighRam<T>(UnsafeCell<MaybeUninit<T>>);

// SAFETY: one thread, no interrupt handlers (crate::board); `load` hands
// out the only reference, once.
unsafe impl<T> Sync for HighRam<T> {}

/// In HIGH_RAM, which nothing loads: stale until `load` writes it.
#[unsafe(link_section = ".high_ram")]
static BLOB: HighRam<[u8; BLOB_MAX]> = HighRam(UnsafeCell::new(MaybeUninit::uninit()));

/// Reads and checks the blob. Call once.
#[inline(never)]
pub fn load(package: Option<&(Device3<Emmc>, Package)>) -> Option<Assets<'static>> {
    let (dev, package) = package?;
    let mut dev = dev.clone();
    let module = package.module(&mut dev, MODULE).ok()??;
    let segment = package.code(&module)?;
    // SAFETY: called once, so this is the only reference to BLOB; it is
    // zeroed before it is read as bytes.
    let buf = unsafe {
        let p = (*BLOB.0.get()).as_mut_ptr();
        p.write_bytes(0, 1);
        &mut *p
    };
    let mut header = [0u8; 16];
    dev.read(segment.start, &mut header).ok()?;
    let len = u32::from_le_bytes([header[12], header[13], header[14], header[15]]) as usize;
    if len > BLOB_MAX || len as u64 > u64::from(segment.len) {
        return None;
    }
    let blob = &mut buf[..len];
    dev.read(segment.start, blob).ok()?;
    let stored = u32::from_le_bytes(blob[16..20].try_into().ok()?);
    let mut crc = Crc32::default();
    crc.update(&blob[..16]);
    crc.update(&[0; 4]);
    crc.update(&blob[20..]);
    if crc.finish() != stored {
        return None;
    }
    Assets::parse(blob).ok()
}

/// Stock's Font B, read record by record from the package's resources.
pub struct FontB {
    dev: UnsafeCell<Device3<Emmc>>,
    /// Device-3 byte address of code point 0's record.
    table: u64,
    cache: UnsafeCell<[(u32, [u8; StockFont::RECORD]); CACHE]>,
}

impl FontB {
    /// Finds Font B through the package header, as stock does.
    pub fn open(package: Option<&(Device3<Emmc>, Package)>) -> Option<Self> {
        let (dev, package) = package?;
        let mut dev = dev.clone();
        let base = u64::from(package.sector) * 512;
        let mut words = [0u8; 8];
        dev.read(base + FONT_B_AT, &mut words).ok()?;
        let at = u32::from_le_bytes([words[0], words[1], words[2], words[3]]);
        let len = u32::from_le_bytes([words[4], words[5], words[6], words[7]]);
        if (len as usize) < StockFont::LEN {
            return None;
        }
        Some(Self {
            dev: UnsafeCell::new(dev),
            table: base + u64::from(at),
            cache: UnsafeCell::new([(u32::MAX, [0; StockFont::RECORD]); CACHE]),
        })
    }
}

impl GlyphSource for FontB {
    fn glyph(&self, ch: char) -> Option<GlyphImage<'_>> {
        let code = ch as u32;
        if code > 0xFFFF {
            return None;
        }
        // SAFETY: one thread; neither reference outlives this call, and
        // nothing this call reaches comes back here.
        let (cache, dev) = unsafe { (&mut *self.cache.get(), &mut *self.dev.get()) };
        let slot = &mut cache[code as usize % CACHE];
        if slot.0 != code {
            let at = self.table + u64::from(code) * StockFont::RECORD as u64;
            // Inside the engine lock: the engine reads core-1 programs
            // from the same eMMC.
            if neo_rt::engine(|| dev.read(at, &mut slot.1)).is_err() {
                return None;
            }
            slot.0 = code;
        }
        StockFont::decode(&slot.1)
    }

    fn baseline(&self) -> i8 {
        STOCK_BASELINE
    }
}
