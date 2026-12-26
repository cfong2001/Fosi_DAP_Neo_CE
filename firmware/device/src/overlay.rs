//! Overlays: code that module 0 loads from the firmware package into RAM
//! and runs there, so that module 0's code length does not bound the
//! firmware (DESIGN.md, "Overlays").
//!
//! An overlay is ordinary Rust in this crate or any crate it uses. Its
//! entry points are a table of function pointers that [`overlay!`] puts in
//! a section of its own, `.overlay.<name>`. The build links the image
//! twice (tools/build-device.sh): tools/overlay_link.py reads the call
//! graph of the first link and gives each overlay every function and
//! constant that only its table reaches; the second link places them in
//! the window, `OVERLAY_WINDOW` in neo.ld, and the rest in module 0. Both
//! sides are one link, so every call between them goes to the address the
//! linker gave it. The same tool then refuses the image if module 0 refers
//! to an overlay other than through its table, if an overlay refers to
//! another, or if an overlay or an interrupt handler can reach [`load`].
//!
//! tools/pack.py writes the overlays into stock module 39's code bytes
//! (tools/overlays.py) behind a directory,
//! which [`open`] reads at boot. [`Overlay::call`] loads an overlay the
//! first time it is called after another one, checks its CRC-32, and runs
//! it. Only the thread calls overlays, one at a time; nothing an overlay
//! returns may point into the window. The eMMC is read inside the engine
//! lock, a piece at a time, since the engine reads core-1 programs from it.

use core::cell::UnsafeCell;

use neo_hal::package::{Device3, Package, Segment};
use neo_link::image::Crc32;

use crate::board::Slot;
use crate::programs::Emmc;

unsafe extern "C" {
    static __overlay_window: u8;
    static __overlay_window_end: u8;
}

/// The stock module that carries the overlays (tools/overlays.py).
const MODULE: u32 = 39;
/// The end of stock's decoders from module 39's first code byte: an overlay
/// that does not fit in module 39 is after module 61's assets or after the
/// core-1 programs (tools/overlays.py).
const REACH: u32 = 0x16_FB20 - 0x5_B16C;
const MAGIC: &[u8; 8] = b"NEOOVL01";
const VERSION: u32 = 2;
const HEADER: usize = 32;
const ENTRY: usize = 28;
/// Overlays the directory may list.
const MAX: usize = 24;
const NAME: usize = 16;
/// Four sectors: what the loader reads from the eMMC per engine lock.
const PIECE: usize = 2_048;

/// An overlay's entry table, `T`, which lives in the window.
pub struct Overlay<T: 'static> {
    name: &'static str,
    table: &'static T,
}

impl<T> Overlay<T> {
    pub const fn new(name: &'static str, table: &'static T) -> Self {
        Self { name, table }
    }

    /// Loads the overlay unless it is the one in the window, then runs `f`
    /// on its table. `None` if it could not be loaded. Thread only.
    pub fn call<R>(&self, f: impl FnOnce(&'static T) -> R) -> Option<R> {
        if !load(self.name) {
            return None;
        }
        // Read through a volatile load, so the compiler cannot see the
        // table's contents and call an overlay function directly.
        // SAFETY: a valid reference, read as a pointer.
        let table = unsafe { core::ptr::read_volatile(&raw const self.table) };
        Some(f(table))
    }
}

/// Declares an overlay: its name, the type of its entry table and the
/// table. The name is the section `.overlay.<name>` and the overlay's
/// name in the package.
#[macro_export]
macro_rules! overlay {
    ($(#[$meta:meta])* $vis:vis static $id:ident: $ty:ty = $name:literal, $table:expr;) => {
        $(#[$meta])*
        $vis static $id: $crate::overlay::Overlay<$ty> = {
            #[unsafe(link_section = concat!(".overlay.", $name))]
            static TABLE: $ty = $table;
            $crate::overlay::Overlay::new($name, &TABLE)
        };
    };
}

#[derive(Clone, Copy)]
struct Entry {
    name: [u8; NAME],
    segment: Segment,
    /// None once the overlay has matched it.
    crc: Option<u32>,
}

struct Directory {
    dev: UnsafeCell<Device3<Emmc>>,
    entries: [Option<Entry>; MAX],
    /// The overlay in the window, by index.
    loaded: Option<usize>,
}

static DIRECTORY: Slot<Option<Directory>> = Slot::new();

/// Reads the overlay directory from the package this image booted from.
/// Call once, before any overlay; without it no overlay loads.
#[inline(never)]
pub fn open(package: Option<&(Device3<Emmc>, Package)>) {
    DIRECTORY.put_with(|| read_directory(package));
}

fn read_directory(package: Option<&(Device3<Emmc>, Package)>) -> Option<Directory> {
    let (dev, package) = package?;
    let mut dev = dev.clone();
    let module = package.module(&mut dev, MODULE).ok()??;
    let segment = package.code(&module)?;
    let mut header = [0u8; HEADER];
    dev.read(segment.start, &mut header).ok()?;
    let word = |at: usize| {
        u32::from_le_bytes([header[at], header[at + 1], header[at + 2], header[at + 3]])
    };
    let (count, window) = (word(20) as usize, word(24));
    if &header[..8] != MAGIC
        || word(8) != VERSION
        || count > MAX
        || window != window_start() as u32
        || word(12) > segment.len
    {
        return None;
    }
    let mut entries = [None; MAX];
    for (index, slot) in entries.iter_mut().enumerate().take(count) {
        let mut raw = [0u8; ENTRY];
        dev.read(segment.start + (HEADER + index * ENTRY) as u64, &mut raw)
            .ok()?;
        let word = |at: usize| u32::from_le_bytes([raw[at], raw[at + 1], raw[at + 2], raw[at + 3]]);
        let (offset, len) = (word(NAME), word(NAME + 4));
        if offset.checked_add(len)? > REACH || len as usize > window_len() {
            return None;
        }
        let mut name = [0u8; NAME];
        name.copy_from_slice(&raw[..NAME]);
        *slot = Some(Entry {
            name,
            segment: Segment {
                start: segment.start + u64::from(offset),
                len,
            },
            crc: Some(word(NAME + 8)),
        });
    }
    Some(Directory {
        dev: UnsafeCell::new(dev),
        entries,
        loaded: None,
    })
}

fn window_start() -> usize {
    &raw const __overlay_window as usize
}

fn window_len() -> usize {
    &raw const __overlay_window_end as usize - window_start()
}

fn named(entry: &Entry, name: &str) -> bool {
    let n = entry.name.iter().position(|&b| b == 0).unwrap_or(NAME);
    &entry.name[..n] == name.as_bytes()
}

/// Puts overlay `name` in the window unless it is there. Its own section,
/// so that tools/overlay_link.py can prove that no overlay and no
/// interrupt handler reaches it: the code it replaces may not be running.
#[inline(never)]
#[unsafe(link_section = ".text.neo_overlay_load")]
fn load(name: &str) -> bool {
    // SAFETY: the thread alone calls overlays (checked at build time), so
    // this is the only reference.
    let Some(directory) = (unsafe { DIRECTORY.get() }) else {
        return false;
    };
    let Some(index) = directory
        .entries
        .iter()
        .position(|e| e.is_some_and(|e| named(&e, name)))
    else {
        return false;
    };
    if directory.loaded == Some(index) {
        return true;
    }
    let Some(entry) = directory.entries[index] else {
        return false;
    };
    directory.loaded = None;
    // SAFETY: the window is RAM that only overlays use, none of whose code
    // is running (above), and the entry's length fits it (`open`).
    let window = unsafe {
        core::slice::from_raw_parts_mut(window_start() as *mut u8, entry.segment.len as usize)
    };
    // The engine loads core-1 programs from the same eMMC in its own
    // context: each piece, up to four sectors, is read inside its lock, so
    // the two never share the host, and the engine waits a tenth of a
    // millisecond at most.
    let dev = directory.dev.get_mut();
    let mut done = 0;
    while done < window.len() {
        let at = entry.segment.start + done as u64;
        let n = (PIECE - (at % PIECE as u64) as usize).min(window.len() - done);
        let piece = &mut window[done..done + n];
        if neo_rt::engine(|| dev.read(at, piece)).is_err() {
            return false;
        }
        done += n;
    }
    // The first time shows that the package is whole. After that the eMMC's
    // own check of each sector it sends does.
    if let Some(wanted) = entry.crc {
        let mut crc = Crc32::default();
        crc.update(window);
        if crc.finish() != wanted {
            return false;
        }
        directory.entries[index] = Some(Entry { crc: None, ..entry });
    }
    // The core has no cache: the barriers order the copy before the
    // first instruction fetched from it.
    core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
    neo_hal_regs::mmio::barrier();
    directory.loaded = Some(index);
    true
}
