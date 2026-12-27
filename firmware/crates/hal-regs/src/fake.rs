//! A register file that records every access, for host tests and for
//! comparing driver sequences with stock firmware recorded under emulation.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::string::String;
use std::vec;
use std::vec::Vec;

use crate::{Bus, HIGHRAM, Reg, SharedMemory, in_highram};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Read(Reg, u32),
    Write(Reg, u32),
    Delay(u32),
}

/// Registers hold what was last written (or set by the test) and read back
/// the same value; nothing models a peripheral.
#[derive(Default)]
pub struct Recorder {
    values: BTreeMap<Reg, u32>,
    pub events: Vec<Event>,
}

impl Recorder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets a register without recording it, as hardware state a test
    /// supplies (an input pin, a clock register left by the loader).
    pub fn set(&mut self, reg: Reg, value: u32) {
        self.values.insert(reg, value);
    }

    pub fn get(&self, reg: Reg) -> u32 {
        self.values.get(&reg).copied().unwrap_or(0)
    }

    pub fn take_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }

    /// The events in the text form of the stock fixtures: `r ADDR VALUE`,
    /// `w ADDR VALUE` and `d MS`, one per line.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for event in &self.events {
            match event {
                Event::Read(reg, value) => writeln!(out, "r {:#010x} {value:#010x}", reg.address()),
                Event::Write(reg, value) => {
                    writeln!(out, "w {:#010x} {value:#010x}", reg.address())
                }
                Event::Delay(ms) => writeln!(out, "d {ms}"),
            }
            .unwrap();
        }
        out
    }
}

impl Bus for Recorder {
    fn read(&mut self, reg: Reg) -> u32 {
        let value = self.get(reg);
        self.events.push(Event::Read(reg, value));
        value
    }

    fn write(&mut self, reg: Reg, value: u32) {
        self.values.insert(reg, value);
        self.events.push(Event::Write(reg, value));
    }

    fn delay_ms(&mut self, ms: u32) {
        self.events.push(Event::Delay(ms));
    }
}

/// [`HIGHRAM`] as a byte array, for host tests.
pub struct Memory {
    pub bytes: Vec<u8>,
    pub barriers: usize,
}

impl Default for Memory {
    fn default() -> Self {
        Self {
            bytes: vec![0; (HIGHRAM.end - HIGHRAM.start) as usize],
            barriers: 0,
        }
    }
}

impl Memory {
    fn at(addr: u32, len: usize) -> std::ops::Range<usize> {
        assert!(in_highram(addr, len), "{addr:#x}+{len} is outside HIGHRAM");
        let start = (addr - HIGHRAM.start) as usize;
        start..start + len
    }
}

impl SharedMemory for Memory {
    fn read32(&mut self, addr: u32) -> u32 {
        let b = &self.bytes[Self::at(addr, 4)];
        u32::from_le_bytes([b[0], b[1], b[2], b[3]])
    }

    fn write32(&mut self, addr: u32, value: u32) {
        self.bytes[Self::at(addr, 4)].copy_from_slice(&value.to_le_bytes());
    }

    fn read_bytes(&mut self, addr: u32, out: &mut [u8]) {
        out.copy_from_slice(&self.bytes[Self::at(addr, out.len())]);
    }

    fn write_bytes(&mut self, addr: u32, data: &[u8]) {
        self.bytes[Self::at(addr, data.len())].copy_from_slice(data);
    }

    fn barrier(&mut self) {
        self.barriers += 1;
    }
}
