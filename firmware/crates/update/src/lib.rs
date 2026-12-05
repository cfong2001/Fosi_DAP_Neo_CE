//! The stock update path, kept for this firmware.
//!
//! Stock looks for an update file on DAP Sys at every boot and installs it
//! with module 8 (ref/analysis/boot_slots.md, "The update path at boot"). This
//! firmware replaces module 0, which started that chain, so it does the
//! same steps itself:
//!
//! 1. [`layout`]: the ID block gives the firmware area and the fw2 base,
//!    as stock's device-3 init (0x0305ebe4) derives them.
//! 2. [`dap_sys`]: DAP Sys is device 3's subdevice 2, right after the
//!    firmware area; the file is chosen by module 1's rules (0x0307d5cc).
//! 3. [`check`]: the header and mirror tests module 8 makes before its
//!    first write, plus three it lacks, so a file is refused before any
//!    write rather than after one; and a file fw1 already holds is left
//!    alone, where stock installs it again at every boot.
//! 4. [`stock`]: module 8 itself, read from the booted package, linked to
//!    this firmware's versions of the eleven module 0 routines it calls,
//!    and run with the RAM state module 21 leaves for it.

#![no_std]

pub mod check;
pub mod dap_sys;
pub mod layout;
pub mod stock;

#[cfg(test)]
extern crate std;

/// Bytes per sector.
pub const SECTOR: usize = 512;

fn le16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}
