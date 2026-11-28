//! A register file that records every access, for host tests and for
//! comparing driver sequences with stock firmware recorded under emulation.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::string::String;
use std::vec::Vec;

use crate::{Bus, Reg};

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
