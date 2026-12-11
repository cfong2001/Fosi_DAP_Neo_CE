//! Core 0's side of the core-1 ABI v2 (`core1/ABI.md`).
//!
//! [`abi`] is `include/ce_core1_abi.h` in Rust, generated and checked at
//! build time. [`Link`] loads a program image, runs the READY handshake,
//! posts OPEN, SEEK and CLOSE, serves core 1's input requests from a
//! [`Reader`], and hands out the PCM ring's contents stream by stream, with
//! each stream's end exact to the sample. [`probe`] picks the codec, and so
//! the program, for a file. Everything is non-blocking and takes the time
//! as an argument, so the same code runs on the device and against core 1
//! under emulation.

#![no_std]

pub mod abi;
mod fifo;
pub mod image;
mod link;
pub mod probe;

pub use abi::{Codec, Format, Status};
pub use fifo::Fifo;
pub use image::{ImageError, Program};
pub use link::{
    Chunk, EQ_BANDS, Eq, Event, Flush, INPUT_PER_POLL, Link, LinkError, MAX_STREAMS, READY_TIMEOUT,
    STALL_TIMEOUT, Tag, Violation, Wait,
};

/// Microseconds on a monotonic clock.
pub type Micros = u64;

/// Random-access bytes: a file on storage, or a slice in tests.
pub trait Reader {
    type Error;
    /// The total length in bytes.
    fn size(&self) -> u64;
    /// Reads at `offset`, returning the bytes read (0 only at the end).
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<usize, Self::Error>;
}

impl Reader for &[u8] {
    type Error = core::convert::Infallible;
    fn size(&self) -> u64 {
        <[u8]>::len(self) as u64
    }
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<usize, Self::Error> {
        let start = offset.min(<[u8]>::len(self) as u64) as usize;
        let n = buf.len().min(<[u8]>::len(self) - start);
        buf[..n].copy_from_slice(&self[start..start + n]);
        Ok(n)
    }
}

/// Core 0's view of the shared memory, the mailbox and core 1's reset.
/// Addresses are core 0's: the image goes to `CE_CODE_LOAD`. On the device
/// these are volatile accesses and `dmb`; under emulation, Unicorn.
pub trait Port {
    fn read32(&mut self, addr: u32) -> u32;
    fn write32(&mut self, addr: u32, value: u32);
    fn read_bytes(&mut self, addr: u32, out: &mut [u8]);
    fn write_bytes(&mut self, addr: u32, data: &[u8]);
    /// A data memory barrier between data and the counter that covers it.
    fn barrier(&mut self);
    /// Holds core 1 in reset with its power and clock on.
    fn hold_core1(&mut self);
    /// Releases core 1 from reset at its image's reset vector.
    fn release_core1(&mut self);
}
