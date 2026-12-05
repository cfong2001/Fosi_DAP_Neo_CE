//! Stock module 8, the installer, run the way module 21 runs it.
//!
//! Module 21 (0x0307d2c4) sets four SAVEINFO bytes, loads module 8 with the
//! segment loader (0x03067870(8, 7): code to its execution address, BSS
//! cleared) and calls 0x0307e64c, which takes no arguments and returns 0
//! once both slots hold the new image (ref/analysis/boot_slots.md). Module 8
//! also reads module 1's version halfword at SAVEINFO +0x2DB, the name
//! template in module 0's data and the fw2 base global, and it calls
//! eleven routines of stock module 0, which this firmware replaces.
//!
//! So the code is DP3_V137's own module 8, byte for byte as read from the
//! booted package ([`CODE_FNV`] refuses anything else), with each of its
//! calls into module 0 relinked to this firmware's version of that routine
//! ([`link`], [`Imports`]), and the RAM it reads set as stock leaves it
//! ([`install`]).

use neo_fs::{BlockDevice, File, Volume};

use crate::dap_sys;
use crate::{SECTOR, le16};

pub const MODULE: u32 = 8;
/// Module 8's record in DP3_V137: code, no data, a 16 KiB BSS.
pub const CODE_AT: u32 = 0x0307_E53C;
pub const CODE_LEN: usize = 0x418;
pub const BSS_AT: u32 = 0x0302_49D0;
pub const BSS_LEN: u32 = 0x4000;
/// The installer.
pub const ENTRY: u32 = 0x0307_E64C;
/// FNV-1a (64-bit) of DP3_V137's module 8 code.
pub const CODE_FNV: u64 = 0x8D4E_38D7_BC22_DDDA;
/// The literal pool starts here (0x0307e920); everything before is code.
const INSTRUCTIONS: usize = 0x3E4;

/// The update names in stock module 0's data (0x030041a6), which module 8
/// reads and rewrites.
pub const TEMPLATE_AT: u32 = 0x0300_41A6;
pub const TEMPLATE: &[u8; 24] = b"DP3_V100IMG\0RKNANOFWIMG\0";
pub const SAVEINFO: u32 = 0x0302_32A0;
/// Module 1's version halfword (0xFFFF for RKNANOFW.IMG).
pub const VERSION: u32 = 0x2DB;
/// Bytes module 1 (+0x0E) and module 21 (the rest) set before the call.
pub const SETTINGS: [(u32, &[u8]); 4] = [(0x0E, &[2]), (0x0F, &[2]), (0x29, &[2]), (0x3E, &[1, 0])];
/// The fw2 base and the booted-slot byte (0 after module 0's reset).
pub const FW2_AT: u32 = 0x0302_4340;
pub const BOOTED_AT: u32 = 0x0302_4354;
/// Two words after module 8's code that point the imports at this side.
pub const CONTEXT_AT: u32 = CODE_AT + CODE_LEN as u32;
/// Device 3, subdevice 0, as module 8 names it.
pub const DEVICE3: u32 = 0x0003_0000;
/// The medium type that lets device 3 write the firmware area (0x0305fc46).
pub const NAND: u32 = 0x444E_414E;

/// The module 0 routines module 8 calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Import {
    /// (dst, n, byte)
    Memset,
    /// (a, b, n): 0 when equal
    Memcmp,
    /// (path, 8.3 name, mode): handle or -1
    Open,
    /// (buf, n, handle): bytes read, fewer only at the end
    Read,
    /// (offset, whence, handle)
    Seek,
    /// (handle)
    Close,
    /// (format, ...): the debug log
    Log,
    /// (): restarts the watchdog
    Kick,
    /// (selector, sector, count, buf): 0 or -1
    DeviceRead,
    /// (selector, sector, count, buf): 0 or -1
    DeviceWrite,
    /// (selector, type): sets device 3's medium type
    Medium,
}

/// Each import's address in stock module 0.
pub const IMPORTS: [(u32, Import); 11] = [
    (0x0305_4E58, Import::Memset),
    (0x0305_4EBE, Import::Memcmp),
    (0x0305_8CC6, Import::Open),
    (0x0305_8FA8, Import::Read),
    (0x0305_94A0, Import::Seek),
    (0x0305_8E8E, Import::Close),
    (0x0305_C86A, Import::Log),
    (0x0306_11E0, Import::Kick),
    (0x0306_78CA, Import::DeviceRead),
    (0x0306_7912, Import::DeviceWrite),
    (0x0306_7AD2, Import::Medium),
];

pub fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xCBF2_9CE4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01B3)
    })
}

/// The target of a Thumb-2 BL at `pc`, if the halfwords are one.
pub fn bl_target(pc: u32, first: u16, second: u16) -> Option<u32> {
    if first & 0xF800 != 0xF000 || second & 0xD000 != 0xD000 {
        return None;
    }
    let s = u32::from(first >> 10 & 1);
    let i1 = !(u32::from(second >> 13 & 1) ^ s) & 1;
    let i2 = !(u32::from(second >> 11 & 1) ^ s) & 1;
    let imm = s << 24
        | i1 << 23
        | i2 << 22
        | u32::from(first & 0x3FF) << 12
        | u32::from(second & 0x7FF) << 1;
    let offset = ((imm << 7) as i32) >> 7;
    Some(pc.wrapping_add(4).wrapping_add(offset as u32))
}

/// A BL at `pc` to `target`, or `None` out of its ±16 MiB reach.
pub fn bl(pc: u32, target: u32) -> Option<(u16, u16)> {
    let offset = target.wrapping_sub(pc.wrapping_add(4)) as i32;
    if offset & 1 != 0 || !(-(1 << 24)..1 << 24).contains(&offset) {
        return None;
    }
    let v = offset as u32;
    let s = v >> 24 & 1;
    let j1 = !(v >> 23 & 1 ^ s) & 1;
    let j2 = !(v >> 22 & 1 ^ s) & 1;
    let first = 0xF000 | s << 10 | v >> 12 & 0x3FF;
    let second = 0xD000 | j1 << 13 | j2 << 11 | v >> 1 & 0x7FF;
    Some((first as u16, second as u16))
}

/// Why module 8 cannot be run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkError {
    /// The code is not DP3_V137's module 8.
    Code,
    /// A call to a module 0 address no import names.
    Unknown(u32),
    /// An import out of a BL's reach.
    Reach(Import),
}

/// Points every call module 8 makes into module 0 at `to(import)`, a Thumb
/// function address; calls inside module 8 stay. Returns the calls
/// relinked.
pub fn link(code: &mut [u8; CODE_LEN], to: impl Fn(Import) -> u32) -> Result<usize, LinkError> {
    if fnv(code) != CODE_FNV {
        return Err(LinkError::Code);
    }
    let own = CODE_AT..CODE_AT + CODE_LEN as u32;
    let mut at = 0;
    let mut sites = 0;
    while at + 4 <= INSTRUCTIONS {
        let first = le16(code, at);
        // Only 0b11101, 0b11110 and 0b11111 start a 32-bit instruction.
        if first >> 11 < 0b11101 {
            at += 2;
            continue;
        }
        let pc = CODE_AT + at as u32;
        if let Some(target) = bl_target(pc, first, le16(code, at + 2))
            && !own.contains(&target)
        {
            let import = IMPORTS
                .iter()
                .find(|(address, _)| *address == target)
                .ok_or(LinkError::Unknown(target))?
                .1;
            let (a, b) = bl(pc, to(import) & !1).ok_or(LinkError::Reach(import))?;
            code[at..at + 2].copy_from_slice(&a.to_le_bytes());
            code[at + 2..at + 4].copy_from_slice(&b.to_le_bytes());
            sites += 1;
        }
        at += 4;
    }
    Ok(sites)
}

/// The firmware slots, in device-3 sectors.
pub trait Slots {
    fn read(&mut self, sector: u32, buf: &mut [u8]) -> bool;
    fn write(&mut self, sector: u32, data: &[u8]) -> bool;
}

impl<B: neo_hal::Bus> Slots for neo_hal::card::FirmwareArea<B> {
    fn read(&mut self, sector: u32, buf: &mut [u8]) -> bool {
        neo_hal::card::FirmwareArea::read(self, sector, buf).is_ok()
    }

    fn write(&mut self, sector: u32, data: &[u8]) -> bool {
        neo_hal::card::FirmwareArea::write(self, sector, data).is_ok()
    }
}

/// This firmware's side of the eleven imports, in stock's terms: one file
/// open at a time on DAP Sys, and device 3's firmware area, writable only
/// while the medium type is `NAND` as stock's device-3 write requires.
/// `progress` hears the sectors written so far.
pub struct Imports<D, W, P> {
    pub volume: Volume<D>,
    pub slots: W,
    pub progress: P,
    file: Option<File>,
    medium: u32,
    written: u32,
}

/// The imports as module 8's calls see them, for the shims.
pub trait Module0 {
    fn open(&mut self, name: &[u8; 11]) -> i32;
    fn read(&mut self, handle: i32, buf: &mut [u8]) -> u32;
    fn seek(&mut self, handle: i32, offset: u32, whence: u32) -> u32;
    fn close(&mut self, handle: i32) -> u32;
    fn device_read(&mut self, selector: u32, sector: u32, buf: &mut [u8]) -> i32;
    fn device_write(&mut self, selector: u32, sector: u32, data: &[u8]) -> i32;
    fn set_medium(&mut self, selector: u32, value: u32) -> i32;
}

impl<D, W, P> Imports<D, W, P> {
    pub fn new(volume: Volume<D>, slots: W, progress: P) -> Self {
        Self {
            volume,
            slots,
            progress,
            file: None,
            medium: 0,
            written: 0,
        }
    }
}

const HANDLE: i32 = 0;
/// Stock's answer to a bad handle or mode (0x030594f6).
const BAD: u32 = 0xFF;

impl<D: BlockDevice, W: Slots, P: FnMut(u32)> Module0 for Imports<D, W, P> {
    fn open(&mut self, name: &[u8; 11]) -> i32 {
        if self.file.is_some() {
            return -1;
        }
        let file = dap_sys::lookup(&mut self.volume, name)
            .ok()
            .flatten()
            .and_then(|entry| self.volume.open_file(&entry).ok());
        self.file = file;
        if self.file.is_some() { HANDLE } else { -1 }
    }

    fn read(&mut self, handle: i32, buf: &mut [u8]) -> u32 {
        let (HANDLE, Some(file)) = (handle, self.file.as_mut()) else {
            return 0;
        };
        let mut done = 0;
        while done < buf.len() {
            match self.volume.read(file, &mut buf[done..]) {
                Ok(0) | Err(_) => break,
                Ok(n) => done += n,
            }
        }
        done as u32
    }

    fn seek(&mut self, handle: i32, offset: u32, whence: u32) -> u32 {
        match (handle, self.file.as_mut(), whence) {
            (HANDLE, Some(file), 0) => {
                file.seek(u64::from(offset));
                0
            }
            _ => BAD,
        }
    }

    fn close(&mut self, handle: i32) -> u32 {
        if handle == HANDLE {
            self.file = None;
        }
        0
    }

    fn device_read(&mut self, selector: u32, sector: u32, buf: &mut [u8]) -> i32 {
        if selector == DEVICE3 && self.slots.read(sector, buf) {
            0
        } else {
            -1
        }
    }

    fn device_write(&mut self, selector: u32, sector: u32, data: &[u8]) -> i32 {
        if selector != DEVICE3 || self.medium != NAND || !self.slots.write(sector, data) {
            return -1;
        }
        self.written += (data.len() / SECTOR) as u32;
        (self.progress)(self.written);
        0
    }

    fn set_medium(&mut self, selector: u32, value: u32) -> i32 {
        if selector >> 16 != DEVICE3 >> 16 {
            return -1;
        }
        self.medium = value;
        0
    }
}

#[cfg(target_os = "none")]
mod shims {
    //! The eleven imports with stock's calling convention. Module 8 calls
    //! them with interrupts off and one installer running, so the context
    //! words are the only state.
    use core::slice;

    use super::{CONTEXT_AT, Import, Module0, SECTOR};

    fn host() -> &'static mut dyn Module0 {
        // SAFETY: `install` stores a live pointer here before it calls
        // module 8 and clears it after; only module 8 calls these.
        unsafe { &mut **(CONTEXT_AT as *const *mut dyn Module0) }
    }

    extern "C" fn memset(dst: *mut u8, n: u32, byte: u32) {
        // SAFETY: module 8 passes its own scratch buffer and length.
        unsafe { core::ptr::write_bytes(dst, byte as u8, n as usize) }
    }

    extern "C" fn memcmp(a: *const u8, b: *const u8, n: u32) -> i32 {
        // SAFETY: module 8 passes two buffers of at least `n` bytes.
        let (a, b) = unsafe {
            (
                slice::from_raw_parts(a, n as usize),
                slice::from_raw_parts(b, n as usize),
            )
        };
        a.iter()
            .zip(b)
            .map(|(&x, &y)| i32::from(x) - i32::from(y))
            .find(|&d| d != 0)
            .unwrap_or(0)
    }

    extern "C" fn open(_path: *const u8, name: *const [u8; 11], _mode: *const u8) -> i32 {
        // SAFETY: module 8 passes the 11-byte template name; the path is
        // always the root, "\".
        host().open(unsafe { &*name })
    }

    extern "C" fn read(buf: *mut u8, n: u32, handle: i32) -> u32 {
        // SAFETY: module 8 passes a buffer of `n` bytes.
        host().read(handle, unsafe {
            slice::from_raw_parts_mut(buf, n as usize)
        })
    }

    extern "C" fn seek(offset: u32, whence: u32, handle: i32) -> u32 {
        host().seek(handle, offset, whence)
    }

    extern "C" fn close(handle: i32) -> u32 {
        host().close(handle)
    }

    /// The log and the watchdog restart do nothing here: there is no log,
    /// and the watchdog is not running during the install.
    extern "C" fn nothing() -> u32 {
        0
    }

    extern "C" fn device_read(selector: u32, sector: u32, count: u32, buf: *mut u8) -> i32 {
        // SAFETY: module 8 passes a buffer of `count` sectors.
        let buf = unsafe { slice::from_raw_parts_mut(buf, count as usize * SECTOR) };
        host().device_read(selector, sector, buf)
    }

    extern "C" fn device_write(selector: u32, sector: u32, count: u32, data: *const u8) -> i32 {
        // SAFETY: as above.
        let data = unsafe { slice::from_raw_parts(data, count as usize * SECTOR) };
        host().device_write(selector, sector, data)
    }

    extern "C" fn medium(selector: u32, value: u32) -> i32 {
        host().set_medium(selector, value)
    }

    pub fn address(import: Import) -> u32 {
        let f: usize = match import {
            Import::Memset => memset as *const () as usize,
            Import::Memcmp => memcmp as *const () as usize,
            Import::Open => open as *const () as usize,
            Import::Read => read as *const () as usize,
            Import::Seek => seek as *const () as usize,
            Import::Close => close as *const () as usize,
            Import::Log | Import::Kick => nothing as *const () as usize,
            Import::DeviceRead => device_read as *const () as usize,
            Import::DeviceWrite => device_write as *const () as usize,
            Import::Medium => medium as *const () as usize,
        };
        f as u32
    }
}

#[cfg(target_os = "none")]
pub use shims::address;

/// Loads `code` (module 8 as read from the package, then [`link`]ed with
/// [`address`]) and runs it as module 21 does, for the file module 1
/// found as `version`, with fw2 at `fw2`. Returns module 8's result: 0
/// when both slots hold the file's image.
///
/// # Safety
///
/// Module 8 and this setup write stock's RAM: the name template, SAVEINFO,
/// the fw2 and booted-slot globals, module 8's BSS and the overlay window
/// at [`CODE_AT`]. Nothing the caller still needs may live there, and
/// interrupts must be off.
#[cfg(target_os = "none")]
pub unsafe fn install(
    code: &[u8; CODE_LEN],
    version: u16,
    fw2: u32,
    host: &mut dyn Module0,
) -> i32 {
    use core::ptr::{copy_nonoverlapping, write_bytes, write_volatile};
    let put = |at: u32, bytes: &[u8]| {
        // SAFETY: the caller hands this RAM to module 8 (see above).
        unsafe { copy_nonoverlapping(bytes.as_ptr(), at as *mut u8, bytes.len()) }
    };
    put(CODE_AT, code);
    put(TEMPLATE_AT, TEMPLATE);
    put(SAVEINFO + VERSION, &version.to_le_bytes());
    for (offset, bytes) in SETTINGS {
        put(SAVEINFO + offset, bytes);
    }
    put(FW2_AT, &fw2.to_le_bytes());
    put(BOOTED_AT, &[0]);
    let context = CONTEXT_AT as *mut *mut (dyn Module0 + '_);
    // SAFETY: as above; the context words are part of the overlay window.
    unsafe {
        write_bytes(BSS_AT as *mut u8, 0, BSS_LEN as usize);
        write_volatile(context, host as *mut (dyn Module0 + '_));
        core::arch::asm!("dsb", "isb", options(nostack, preserves_flags));
        let entry: extern "C" fn() -> i32 = core::mem::transmute((ENTRY | 1) as usize);
        let result = entry();
        write_bytes(context as *mut u8, 0, 8);
        result
    }
}

#[cfg(test)]
mod tests;
