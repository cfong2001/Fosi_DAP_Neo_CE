//! Core 1's port against stock DP3_V137's reset-and-start routine
//! (0x0306cb2c) and its mailbox primitives, recorded under Unicorn by
//! `firmware/tests/stock_core1.py` into `tests/stock/`.
//!
//! The real link loads a program through [`Core1`] on a recording bus and a
//! fake HIGHRAM whose core 1 rings READY once its reset is released. The
//! clock and reset writes and the waits around the load must be stock's,
//! access for access. Between them the link copies the image and zeroes
//! the control blocks where stock writes its parameter page; the mailbox
//! accesses of the READY handshake must use stock's registers and values.

use std::cell::RefCell;
use std::fs;
use std::rc::Rc;

use neo_hal::clock::MicroDelay;
use neo_hal::core1::Core1;
use neo_hal::{Bus, Reg, SharedMemory};
use neo_hal_regs::fake::Memory;
use neo_hal_regs::{cru, mbox};
use neo_link::abi::{
    CE_ABI_VERSION, CE_CODE_LOAD, CE_DSP_BLOCK, CE_DSP_MAGIC, CE_IMAGE_HEADER_OFFSET,
    CE_IMAGE_MAGIC, CE_MB_READY, CE_STATE_IDLE,
};
use neo_link::image::{CRC_FIELD, Crc32};
use neo_link::{Codec, Event, Link, Port};

fn fixture(name: &str) -> Vec<String> {
    let path = format!("{}/tests/stock/{name}.txt", env!("CARGO_MANIFEST_DIR"));
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    text.lines()
        .filter(|line| !line.starts_with('#') && !line.starts_with("set "))
        .map(|line| {
            let cols: Vec<&str> = line.split_whitespace().collect();
            let keep = if matches!(cols[0], "r" | "w") {
                3
            } else {
                cols.len()
            };
            cols[..keep].join(" ")
        })
        .collect()
}

type Ram = Rc<RefCell<Memory>>;

/// A recording bus whose registers hold their last value, with core 1's
/// side of the mailbox: releasing its reset makes it boot and ring READY.
struct Rig {
    lines: Vec<String>,
    regs: std::collections::HashMap<u32, u32>,
    ram: Ram,
}

impl Bus for Rig {
    fn read(&mut self, reg: Reg) -> u32 {
        let value = self.regs.get(&reg.address()).copied().unwrap_or(0);
        self.lines
            .push(format!("r {:#010x} {value:#010x}", reg.address()));
        value
    }

    fn write(&mut self, reg: Reg, value: u32) {
        self.lines
            .push(format!("w {:#010x} {value:#010x}", reg.address()));
        if reg == mbox::B2A_STATUS {
            self.regs.insert(reg.address(), 0);
            return;
        }
        self.regs.insert(reg.address(), value);
        if reg == cru::SOFTRST[3] && value == 0x0004_0000 {
            let ram = self.ram.clone();
            boot(&mut ram.borrow_mut(), self);
        }
    }

    fn delay_ms(&mut self, ms: u32) {
        self.lines.push(format!("d {ms}"));
    }
}

impl MicroDelay for Rig {
    fn delay_us(&mut self, us: u32) {
        self.lines.push(format!("u {us}"));
    }
}

/// What core 1's runtime does at reset: fill its block, then ring READY.
fn boot(ram: &mut Memory, rig: &mut Rig) {
    let block = |field: u32| CE_DSP_BLOCK + 4 * field;
    ram.write32(block(1), CE_ABI_VERSION);
    ram.write32(block(2), Codec::Flac.bit());
    ram.write32(block(3), CE_STATE_IDLE);
    ram.write32(block(0), CE_DSP_MAGIC);
    rig.regs.insert(mbox::B2A_CMD0.address(), CE_MB_READY);
    rig.regs.insert(mbox::B2A_DAT0.address(), CE_DSP_BLOCK);
    rig.regs.insert(mbox::B2A_STATUS.address(), 1);
}

struct SharedRam(Ram);

impl SharedMemory for SharedRam {
    fn read32(&mut self, addr: u32) -> u32 {
        self.0.borrow_mut().read32(addr)
    }
    fn write32(&mut self, addr: u32, value: u32) {
        self.0.borrow_mut().write32(addr, value)
    }
    fn read_bytes(&mut self, addr: u32, out: &mut [u8]) {
        self.0.borrow_mut().read_bytes(addr, out)
    }
    fn write_bytes(&mut self, addr: u32, data: &[u8]) {
        self.0.borrow_mut().write_bytes(addr, data)
    }
    fn barrier(&mut self) {}
}

/// A minimal valid FLAC program image: vectors, header, padding.
fn image() -> Vec<u8> {
    let mut image = vec![0u8; 0x400];
    let at = CE_IMAGE_HEADER_OFFSET as usize;
    let words = [
        CE_IMAGE_MAGIC,
        CE_ABI_VERSION,
        image.len() as u32,
        0,
        Codec::Flac.bit(),
        120 << 10,
        64 << 10,
        64 << 10,
    ];
    for (i, word) in words.iter().enumerate() {
        image[at + 4 * i..at + 4 * i + 4].copy_from_slice(&word.to_le_bytes());
    }
    image[at + 32..at + 36].copy_from_slice(b"flac");
    image[0x100..0x104].copy_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
    let mut crc = Crc32::default();
    crc.update(&image);
    image[CRC_FIELD..CRC_FIELD + 4].copy_from_slice(&crc.finish().to_le_bytes());
    image
}

#[test]
fn load_and_start_follow_stock() {
    let stock = fixture("core1_start");
    let load = stock
        .iter()
        .position(|l| l == "load 76 7")
        .expect("stock loads module 76");
    let ack = stock
        .iter()
        .position(|l| l.starts_with("w 0x4011002c"))
        .expect("stock acks");
    let (stock_hold, stock_release) = (&stock[..load], &stock[load + 1..ack]);

    let ram: Ram = Rc::new(RefCell::new(Memory::default()));
    let rig = Rig {
        lines: Vec::new(),
        regs: Default::default(),
        ram: ram.clone(),
    };
    let mut link: Link<_, &[u8]> = Link::new(Core1::new(rig, SharedRam(ram.clone())));
    assert_eq!(
        link.port().bus.lines,
        stock_hold,
        "Link::new must hold core 1 as stock does"
    );
    link.port_mut().bus.lines.clear();

    let program = image();
    link.load(&mut program.as_slice(), 0).expect("image loads");
    let lines = std::mem::take(&mut link.port_mut().bus.lines);
    // Hold, then our one mailbox write (stock clears a RAM ready word
    // instead), then stock's release.
    let hold = &lines[..stock_hold.len()];
    assert_eq!(hold, stock_hold, "hold differs from stock");
    assert_eq!(lines[stock_hold.len()], "w 0x4011002c 0x00000001");
    assert_eq!(
        &lines[stock_hold.len() + 1..],
        stock_release,
        "release differs from stock"
    );
    let mut placed = vec![0u8; program.len()];
    ram.borrow_mut().read_bytes(CE_CODE_LOAD, &mut placed);
    assert_eq!(placed, program, "the image is not at CE_CODE_LOAD");

    link.poll(1).expect("READY accepted");
    assert_eq!(link.event(), Some(Event::Ready));
    let handshake = std::mem::take(&mut link.port_mut().bus.lines);
    let stock_ack = &stock[ack];
    assert!(
        handshake.contains(stock_ack),
        "READY not acked as stock acks: {handshake:?}"
    );
    let stock_read = stock[ack + 1]
        .split_whitespace()
        .nth(1)
        .unwrap()
        .to_string();
    assert!(
        handshake
            .iter()
            .any(|l| l.starts_with(&format!("r {stock_read} "))),
        "READY's command not read from stock's register"
    );
}

#[test]
fn mailbox_accesses_are_stocks() {
    let stock = fixture("core1_mailbox");
    let ram: Ram = Rc::new(RefCell::new(Memory::default()));
    let mut rig = Rig {
        lines: Vec::new(),
        regs: Default::default(),
        ram: ram.clone(),
    };
    rig.regs.insert(mbox::B2A_CMD0.address(), 2);
    rig.regs.insert(mbox::B2A_DAT0.address(), 0x0102_1000);
    let mut port = Core1::new(rig, SharedRam(ram));
    let mut ours = vec!["case send 1 7".to_string()];
    port.write32(mbox::A2B_CMD0.address(), 1);
    port.write32(mbox::A2B_DAT0.address(), 7);
    ours.append(&mut port.bus.lines);
    ours.push("case ack".into());
    port.write32(mbox::B2A_STATUS.address(), 1);
    ours.append(&mut port.bus.lines);
    ours.push("case read".into());
    port.read32(mbox::B2A_CMD0.address());
    port.read32(mbox::B2A_DAT0.address());
    ours.append(&mut port.bus.lines);
    assert_eq!(ours, stock);
}
