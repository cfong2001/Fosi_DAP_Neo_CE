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
#[cfg(feature = "city")]
use core::sync::atomic::{AtomicU32, Ordering::Relaxed};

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
/// Their copies in RAM ([`keep`]): where, or 0, and the sum of the words.
#[cfg(feature = "city")]
static KEPT: [[AtomicU32; 2]; MAX] = [const { [const { AtomicU32::new(0) }; 2] }; MAX];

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

#[inline(always)]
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
    // The sum tells a whole copy from one whose RAM another has used since.
    #[cfg(feature = "city")]
    {
        let [from, sum] = &KEPT[index];
        let at = from.swap(0, Relaxed);
        // SAFETY: `keep` put it there, by words, in RAM that stays.
        if at != 0
            && sum.load(Relaxed)
                == unsafe { copy(at as *const u32, window.as_mut_ptr().cast(), window.len()) }
        {
            from.store(at, Relaxed);
            neo_hal_regs::mmio::barrier();
            directory.loaded = Some(index);
            return true;
        }
    }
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

/// Copies `bytes`, rounded up to whole words, and returns the words' sum.
///
/// # Safety
///
/// Both are word-aligned and good for that many bytes.
#[cfg(feature = "city")]
#[inline(always)]
unsafe fn copy(from: *const u32, to: *mut u32, bytes: usize) -> u32 {
    let mut sum = 0;
    // SAFETY: the caller's.
    unsafe {
        core::arch::asm!(
            "b 2f",
            "1:",
            "ldmia {from}!, {{r3, r4, r5, r8, r9, r10, r11, r12}}",
            "stmia {to}!, {{r3, r4, r5, r8, r9, r10, r11, r12}}",
            "add {sum}, r3",
            "add {sum}, r4",
            "add {sum}, r5",
            "add {sum}, r8",
            "add {sum}, r9",
            "add {sum}, r10",
            "add {sum}, r11",
            "add {sum}, r12",
            "2:",
            "subs {n}, #32",
            "bge 1b",
            "adds {n}, #32",
            "b 4f",
            "3:",
            "ldr r3, [{from}], #4",
            "str r3, [{to}], #4",
            "add {sum}, r3",
            "subs {n}, #4",
            "4:",
            "bgt 3b",
            from = inout(reg) from => _,
            to = inout(reg) to => _,
            n = inout(reg) bytes => _,
            sum = inout(reg) sum,
            out("r3") _, out("r4") _, out("r5") _, out("r8") _,
            out("r9") _, out("r10") _, out("r11") _, out("r12") _,
            options(nostack),
        );
    }
    sum
}

/// Reads the first of the overlays `names` that has no copy in `spare` into
/// it, for [`load`] to take from there: a hundredth of the time, and no
/// read of the eMMC. They lie one before the other from its end back, as many
/// as fit. Whoever uses `spare` later need not say so: the sum tells.
#[cfg(feature = "city")]
#[inline(always)]
pub fn keep(names: &[&str], spare: &mut [u16]) {
    // SAFETY: as in `load`. The caller runs in an overlay, not in `load`.
    let Some(directory) = (unsafe { DIRECTORY.get() }) else {
        return;
    };
    let (start, end) = (spare.as_ptr() as usize, spare.as_ptr_range().end as usize);
    let mut at = end & !3;
    for name in names {
        let mut all = directory.entries.iter().flatten().zip(0..);
        let Some((entry, index)) = all.find(|(e, _)| named(e, name)) else {
            continue;
        };
        let len = entry.segment.len as usize;
        at -= len.next_multiple_of(4);
        if at < start {
            return;
        }
        let kept = &KEPT[index];
        if kept[0].load(Relaxed) != 0 || entry.crc.is_some() {
            continue;
        }
        let from = at - start;
        // SAFETY: inside `spare`, as bytes.
        let to = unsafe {
            core::slice::from_raw_parts_mut(spare.as_mut_ptr().cast::<u8>().add(from), len)
        };
        let dev = directory.dev.get_mut();
        for (n, piece) in to.chunks_mut(PIECE).enumerate() {
            let at = entry.segment.start + (n * PIECE) as u64;
            if neo_rt::engine(|| dev.read(at, piece)).is_err() {
                return;
            }
        }
        // SAFETY: those bytes, up to a whole word that `spare` still has.
        let words = unsafe { core::slice::from_raw_parts(at as *const u32, len.div_ceil(4)) };
        let sum = words.iter().fold(0, |sum: u32, w| sum.wrapping_add(*w));
        kept[1].store(sum, Relaxed);
        kept[0].store(at as u32, Relaxed);
        return;
    }
}
