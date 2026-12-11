//! The device core and the mass storage class against a register-level
//! fake of the DesignWare core with a USB host behind it.
//!
//! The fake keeps the core's receive FIFO as a queue of status entries
//! with their data, and each IN endpoint's transmit data as bytes. The
//! host side puts setup and OUT packets in the receive FIFO when the
//! endpoint takes them, and takes IN packets when the endpoint is enabled
//! and the FIFO holds a whole one. Between host steps the test polls the
//! device, as the player's loop does.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use neo_hal_regs::{Bus, Reg, usb};
use neo_usb::device::{Device, State};
use neo_usb::msc::{self, Disk, MassStorage};
use neo_usb::otg::Speed;

const ENABLE: u32 = 1 << 31;
const DISABLE: u32 = 1 << 30;
const STALL: u32 = 1 << 21;
const WRITE_ONLY: u32 = 1 << 30 | 1 << 29 | 1 << 28 | 1 << 27 | 1 << 26;

#[derive(Default)]
struct Core {
    regs: std::collections::BTreeMap<u32, u32>,
    /// Status entry, data words.
    rx: VecDeque<(u32, Vec<u32>)>,
    popped: VecDeque<u32>,
    tx: [VecDeque<u8>; 4],
    events: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Refused {
    Nak,
    Stall,
}

fn base(reg: Reg) -> u32 {
    reg.address()
}

fn ep_reg(reg: Reg, n: usize) -> u32 {
    reg.address() + 0x20 * n as u32
}

impl Core {
    fn get(&self, addr: u32) -> u32 {
        self.regs.get(&addr).copied().unwrap_or(0)
    }

    fn set(&mut self, addr: u32, value: u32) {
        self.regs.insert(addr, value);
    }

    fn or(&mut self, addr: u32, bits: u32) {
        let v = self.get(addr) | bits;
        self.set(addr, v);
    }

    fn daint(&self) -> u32 {
        (0..4).fold(0, |acc, n| {
            let i = u32::from(self.get(ep_reg(usb::DIEPINT0, n)) != 0) << n;
            let o = u32::from(self.get(ep_reg(usb::DOEPINT0, n)) != 0) << (16 + n);
            acc | i | o
        })
    }

    fn read(&mut self, reg: Reg) -> u32 {
        let addr = reg.address();
        if (0x6008_1000..0x6008_5000).contains(&addr) {
            return self.popped.pop_front().expect("FIFO read past the packet");
        }
        match reg {
            usb::GINTSTS => {
                let daint = self.daint();
                self.events
                    | u32::from(!self.rx.is_empty()) << 4
                    | u32::from(daint & 0xFFFF != 0) << 18
                    | u32::from(daint >> 16 != 0) << 19
            }
            usb::DAINT => self.daint(),
            usb::GRSTCTL => {
                let v = self.get(addr);
                if v & 1 << 5 != 0 {
                    self.tx.iter_mut().for_each(VecDeque::clear);
                }
                v & !0x39 | 1 << 31
            }
            usb::GNPTXSTS => {
                let used: usize = self.tx.iter().map(|q| q.len() / 4).sum();
                8 << 16 | (128 - used as u32)
            }
            usb::GRXSTSP => {
                let (status, words) = self.rx.pop_front().expect("GRXSTSP with the FIFO empty");
                self.popped = words.into();
                let n = (status & 0xF) as usize;
                match status >> 17 & 0xF {
                    4 => self.or(ep_reg(usb::DOEPINT0, 0), 1 << 3),
                    3 => {
                        self.or(ep_reg(usb::DOEPINT0, n), 1);
                        let ctl = self.get(ep_reg(usb::DOEPCTL0, n)) & !ENABLE;
                        self.set(ep_reg(usb::DOEPCTL0, n), ctl);
                    }
                    _ => {}
                }
                status
            }
            _ => self.get(addr),
        }
    }

    fn write(&mut self, reg: Reg, value: u32) {
        let addr = reg.address();
        if (0x6008_1000..0x6008_5000).contains(&addr) {
            let n = ((addr - 0x6008_1000) / 0x1000) as usize;
            self.tx[n].extend(value.to_le_bytes());
            return;
        }
        let is_ctl =
            (0..4).any(|n| addr == ep_reg(usb::DIEPCTL0, n) || addr == ep_reg(usb::DOEPCTL0, n));
        let is_int =
            (0..4).any(|n| addr == ep_reg(usb::DIEPINT0, n) || addr == ep_reg(usb::DOEPINT0, n));
        if reg == usb::GINTSTS {
            self.events &= !value;
        } else if is_int {
            let v = self.get(addr) & !value;
            self.set(addr, v);
        } else if is_ctl {
            let mut v = value & !WRITE_ONLY;
            if value & DISABLE != 0 {
                v &= !ENABLE;
            }
            if addr == base(usb::DIEPCTL0) || addr == base(usb::DOEPCTL0) {
                v &= !0x7FF;
            }
            self.set(addr, v);
        } else {
            self.set(addr, value);
        }
    }

    fn in_size(&self, n: usize) -> u32 {
        let ctl = self.get(ep_reg(usb::DIEPCTL0, n));
        if n == 0 { 64 } else { ctl & 0x7FF }
    }

    fn out_size(&self, n: usize) -> u32 {
        let ctl = self.get(ep_reg(usb::DOEPCTL0, n));
        if n == 0 { 64 } else { ctl & 0x7FF }
    }

    // The host's side.

    fn bus_reset(&mut self, speed: Speed) {
        self.events |= 1 << 12 | 1 << 13;
        self.set(
            base(usb::DSTS),
            if speed == Speed::High { 0 } else { 1 << 1 },
        );
    }

    /// A setup packet. The core clears endpoint 0's stall when one
    /// arrives, as the databook says of EP0's Stall bit.
    fn setup(&mut self, bytes: [u8; 8]) {
        for reg in [usb::DIEPCTL0, usb::DOEPCTL0] {
            let ctl = self.get(base(reg)) & !STALL;
            self.set(base(reg), ctl);
        }
        let words = bytes
            .chunks(4)
            .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
            .collect();
        self.rx.push_back((6 << 17 | 8 << 4, words));
        self.rx.push_back((4 << 17, Vec::new()));
    }

    fn out(&mut self, n: usize, data: &[u8]) -> Result<(), Refused> {
        let ctl = self.get(ep_reg(usb::DOEPCTL0, n));
        if ctl & STALL != 0 {
            return Err(Refused::Stall);
        }
        if ctl & ENABLE == 0 {
            return Err(Refused::Nak);
        }
        let size = self.out_size(n) as usize;
        assert!(data.len() <= size);
        let tsiz = self.get(ep_reg(usb::DOEPTSIZ0, n));
        let packets = (tsiz >> 19 & 0x3FF) - 1;
        let bytes = (tsiz & 0x7FFFF).saturating_sub(data.len() as u32);
        self.set(
            ep_reg(usb::DOEPTSIZ0, n),
            tsiz & !(0x3FF << 19 | 0x7FFFF) | packets << 19 | bytes,
        );
        let words = data
            .chunks(4)
            .map(|c| {
                let mut w = [0; 4];
                w[..c.len()].copy_from_slice(c);
                u32::from_le_bytes(w)
            })
            .collect();
        self.rx
            .push_back((2 << 17 | (data.len() as u32) << 4 | n as u32, words));
        if packets == 0 || data.len() < size {
            self.rx.push_back((3 << 17 | n as u32, Vec::new()));
        }
        Ok(())
    }

    fn take_in(&mut self, n: usize) -> Result<Vec<u8>, Refused> {
        let ctl = self.get(ep_reg(usb::DIEPCTL0, n));
        if ctl & STALL != 0 {
            return Err(Refused::Stall);
        }
        if ctl & ENABLE == 0 {
            return Err(Refused::Nak);
        }
        let tsiz = self.get(ep_reg(usb::DIEPTSIZ0, n));
        let left = tsiz & 0x7FFFF;
        let len = left.min(self.in_size(n)) as usize;
        let padded = len.div_ceil(4) * 4;
        if self.tx[n].len() < padded {
            return Err(Refused::Nak);
        }
        let mut packet: Vec<u8> = self.tx[n].drain(..padded).collect();
        packet.truncate(len);
        let packets = (tsiz >> 19 & 0x3FF) - 1;
        self.set(
            ep_reg(usb::DIEPTSIZ0, n),
            packets << 19 | (left - len as u32),
        );
        if packets == 0 {
            self.set(ep_reg(usb::DIEPCTL0, n), ctl & !ENABLE);
            self.or(ep_reg(usb::DIEPINT0, n), 1);
        }
        Ok(packet)
    }
}

#[derive(Clone)]
struct Port(Rc<RefCell<Core>>);

impl Bus for Port {
    fn read(&mut self, reg: Reg) -> u32 {
        self.0.borrow_mut().read(reg)
    }
    fn write(&mut self, reg: Reg, value: u32) {
        self.0.borrow_mut().write(reg, value)
    }
    fn delay_ms(&mut self, _ms: u32) {}
}

struct RamDisk {
    bytes: Vec<u8>,
    writable: bool,
}

impl Disk for RamDisk {
    fn blocks(&self) -> u32 {
        (self.bytes.len() / 512) as u32
    }
    fn writable(&self) -> bool {
        self.writable
    }
    fn read(&mut self, lba: u32, buf: &mut [u8]) -> bool {
        let at = lba as usize * 512;
        buf.copy_from_slice(&self.bytes[at..at + buf.len()]);
        true
    }
    fn write(&mut self, lba: u32, data: &[u8]) -> bool {
        let at = lba as usize * 512;
        self.bytes[at..at + data.len()].copy_from_slice(data);
        true
    }
}

const POLLS: usize = 200;

struct Host<'b> {
    core: Rc<RefCell<Core>>,
    device: Device<Port>,
    msc: MassStorage<'b, RamDisk>,
    tag: u32,
    bulk: usize,
}

impl<'b> Host<'b> {
    fn new(disk: RamDisk, buf: &'b mut [u8], speed: Speed) -> Self {
        let core = Rc::new(RefCell::new(Core::default()));
        let mut device = Device::new(Port(core.clone()));
        neo_usb::otg::init(&mut device.usb.bus, Speed::High).unwrap();
        let mut host = Self {
            core,
            device,
            msc: MassStorage::new(disk, buf),
            tag: 0,
            bulk: speed.bulk().into(),
        };
        host.core.borrow_mut().bus_reset(speed);
        host.poll();
        host
    }

    fn poll(&mut self) {
        self.device.poll(&mut self.msc);
    }

    fn take_in(&mut self, n: usize) -> Result<Vec<u8>, Refused> {
        for _ in 0..POLLS {
            let got = self.core.borrow_mut().take_in(n);
            match got {
                Err(Refused::Nak) => self.poll(),
                other => return other,
            }
        }
        Err(Refused::Nak)
    }

    fn out(&mut self, n: usize, data: &[u8]) -> Result<(), Refused> {
        for _ in 0..POLLS {
            let done = self.core.borrow_mut().out(n, data);
            match done {
                Err(Refused::Nak) => self.poll(),
                other => {
                    self.poll();
                    return other;
                }
            }
        }
        Err(Refused::Nak)
    }

    /// A control transfer: setup, the data stage, the status stage.
    fn control(&mut self, setup: [u8; 8], data_out: &[u8]) -> Result<Vec<u8>, Refused> {
        self.core.borrow_mut().setup(setup);
        self.poll();
        let length = usize::from(u16::from_le_bytes([setup[6], setup[7]]));
        let mut reply = Vec::new();
        if setup[0] & 0x80 != 0 {
            loop {
                let packet = self.take_in(0)?;
                reply.extend_from_slice(&packet);
                if packet.len() < 64 || reply.len() >= length {
                    break;
                }
            }
            self.out(0, &[])?;
        } else {
            for chunk in data_out.chunks(64) {
                self.out(0, chunk)?;
            }
            assert!(self.take_in(0)?.is_empty(), "status stage");
        }
        self.poll();
        Ok(reply)
    }

    fn get_descriptor(&mut self, kind: u8, index: u8, len: u16) -> Result<Vec<u8>, Refused> {
        let [lo, hi] = len.to_le_bytes();
        self.control([0x80, 6, index, kind, 0, 0, lo, hi], &[])
    }

    fn enumerate(&mut self) {
        let device = self.get_descriptor(1, 0, 64).unwrap();
        assert_eq!(device, msc::DEVICE_DESCRIPTOR);
        self.control([0, 5, 7, 0, 0, 0, 0, 0], &[]).unwrap();
        assert_eq!(self.core.borrow().get(base(usb::DCFG)) >> 4 & 0x7F, 7);
        let head = self.get_descriptor(2, 0, 9).unwrap();
        assert_eq!(head.len(), 9);
        let total = u16::from_le_bytes([head[2], head[3]]);
        let config = self.get_descriptor(2, 0, total).unwrap();
        assert_eq!(config.len(), 32);
        self.control([0, 9, 1, 0, 0, 0, 0, 0], &[]).unwrap();
        assert_eq!(self.device.state(), State::Configured);
    }

    fn bulk_out(&mut self, data: &[u8]) -> Result<(), Refused> {
        for chunk in data.chunks(self.bulk) {
            self.out(1, chunk)?;
        }
        if data.len().is_multiple_of(self.bulk) && data.is_empty() {
            self.out(1, &[])?;
        }
        Ok(())
    }

    fn bulk_in(&mut self, len: usize) -> Result<Vec<u8>, Refused> {
        let mut data = Vec::new();
        while data.len() < len {
            let packet = self.take_in(1)?;
            let short = packet.len() < self.bulk;
            data.extend_from_slice(&packet);
            if short {
                break;
            }
        }
        Ok(data)
    }

    fn clear_halt(&mut self, endpoint: u8) {
        self.control([0x02, 1, 0, 0, endpoint, 0, 0, 0], &[])
            .unwrap();
    }

    fn cbw(&mut self, to_host: bool, length: u32, cb: &[u8]) -> u32 {
        self.tag += 1;
        let mut cbw = vec![0u8; 31];
        cbw[..4].copy_from_slice(b"USBC");
        cbw[4..8].copy_from_slice(&self.tag.to_le_bytes());
        cbw[8..12].copy_from_slice(&length.to_le_bytes());
        cbw[12] = if to_host { 0x80 } else { 0 };
        cbw[14] = cb.len() as u8;
        cbw[15..15 + cb.len()].copy_from_slice(cb);
        self.bulk_out(&cbw).unwrap();
        self.tag
    }

    /// The status: (residue, status).
    fn csw(&mut self, tag: u32) -> (u32, u8) {
        let csw = match self.bulk_in(13) {
            Ok(csw) => csw,
            Err(Refused::Stall) => {
                self.clear_halt(0x81);
                self.bulk_in(13).unwrap()
            }
            Err(e) => panic!("CSW: {e:?}"),
        };
        assert_eq!(csw.len(), 13);
        assert_eq!(&csw[..4], b"USBS");
        assert_eq!(u32::from_le_bytes(csw[4..8].try_into().unwrap()), tag);
        (u32::from_le_bytes(csw[8..12].try_into().unwrap()), csw[12])
    }

    /// A command with data to the host: the data and the status.
    fn command_in(&mut self, cb: &[u8], length: u32) -> (Vec<u8>, u32, u8) {
        let tag = self.cbw(true, length, cb);
        let data = match self.bulk_in(length as usize) {
            Ok(d) => d,
            Err(Refused::Stall) => Vec::new(),
            Err(e) => panic!("{e:?}"),
        };
        let (residue, status) = self.csw(tag);
        (data, residue, status)
    }

    fn command(&mut self, cb: &[u8]) -> u8 {
        let tag = self.cbw(false, 0, cb);
        self.csw(tag).1
    }

    fn command_out(&mut self, cb: &[u8], data: &[u8]) -> (u32, u8) {
        let tag = self.cbw(false, data.len() as u32, cb);
        match self.bulk_out(data) {
            Ok(()) => {}
            Err(Refused::Stall) => self.clear_halt(0x01),
            Err(e) => panic!("{e:?}"),
        }
        self.csw(tag)
    }

    fn sense(&mut self) -> (u8, u8, u8) {
        let (data, _, status) = self.command_in(&[0x03, 0, 0, 0, 18, 0], 18);
        assert_eq!(status, 0);
        (data[2], data[12], data[13])
    }
}

fn read10(lba: u32, count: u16) -> [u8; 10] {
    let l = lba.to_be_bytes();
    let c = count.to_be_bytes();
    [0x28, 0, l[0], l[1], l[2], l[3], 0, c[0], c[1], 0]
}

fn write10(lba: u32, count: u16) -> [u8; 10] {
    let mut cb = read10(lba, count);
    cb[0] = 0x2A;
    cb
}

fn disk(blocks: usize, writable: bool) -> RamDisk {
    let bytes = (0..blocks * 512)
        .map(|i| (i / 512) as u8 ^ (i % 251) as u8)
        .collect();
    RamDisk { bytes, writable }
}

#[test]
fn enumerates_at_both_speeds() {
    for (speed, packet) in [(Speed::High, 512u16), (Speed::Full, 64)] {
        let mut buf = [0; 4096];
        let mut host = Host::new(disk(64, true), &mut buf, speed);
        host.enumerate();
        assert_eq!(host.device.usb.speed(), speed);
        let config = host.get_descriptor(2, 0, 255).unwrap();
        assert_eq!(config[2], 32, "wTotalLength");
        assert_eq!(&config[9..18], &[9, 4, 0, 0, 2, 8, 6, 0x50, 0]);
        assert_eq!(u16::from_le_bytes([config[22], config[23]]), packet);
        let core = host.core.borrow();
        assert_eq!(
            core.get(ep_reg(usb::DOEPCTL0, 1)) & 0x7FF,
            u32::from(packet)
        );
        assert_eq!(core.get(ep_reg(usb::DIEPCTL0, 1)) >> 18 & 3, 2, "bulk");
        drop(core);
        let other = host.get_descriptor(7, 0, 255).unwrap();
        assert_eq!(other[1], 7);
        assert_ne!(u16::from_le_bytes([other[22], other[23]]), packet);
        let qualifier = host.get_descriptor(6, 0, 10).unwrap();
        assert_eq!(qualifier, msc::QUALIFIER_DESCRIPTOR);
        assert_eq!(host.control([0x80, 8, 0, 0, 0, 0, 1, 0], &[]).unwrap(), [1]);
        assert_eq!(
            host.control([0x80, 0, 0, 0, 0, 0, 2, 0], &[]).unwrap(),
            [0, 0]
        );
    }
}

#[test]
fn strings_are_stocks() {
    let mut buf = [0; 512];
    let mut host = Host::new(disk(8, true), &mut buf, Speed::High);
    host.enumerate();
    assert_eq!(host.get_descriptor(3, 0, 255).unwrap(), [4, 3, 9, 4]);
    let text = |b: Vec<u8>| -> String {
        assert_eq!(b[0] as usize, b.len());
        b[2..].chunks(2).map(|c| c[0] as char).collect()
    };
    assert_eq!(
        text(host.get_descriptor(3, 1, 255).unwrap()),
        "Fosi Audio DAP Neo DAC"
    );
    assert_eq!(
        text(host.get_descriptor(3, 2, 255).unwrap()),
        "Fosi Audio DAP Neo DAC"
    );
    assert_eq!(text(host.get_descriptor(3, 3, 255).unwrap()), "USBV1.00");
    // Stock stalls Microsoft's OS string, and so does this.
    assert_eq!(host.get_descriptor(3, 0xEE, 255), Err(Refused::Stall));
    // A short request gets the start of the descriptor.
    assert_eq!(host.get_descriptor(3, 1, 2).unwrap(), [46, 3]);
}

#[test]
fn unknown_requests_stall_and_the_next_setup_recovers() {
    let mut buf = [0; 512];
    let mut host = Host::new(disk(8, true), &mut buf, Speed::High);
    host.enumerate();
    assert_eq!(
        host.control([0x80, 0x33, 0, 0, 0, 0, 4, 0], &[]),
        Err(Refused::Stall)
    );
    assert_eq!(
        host.control([0xC0, 1, 0, 0, 0, 0, 4, 0], &[]),
        Err(Refused::Stall)
    );
    assert_eq!(
        host.get_descriptor(1, 0, 18).unwrap(),
        msc::DEVICE_DESCRIPTOR
    );
}

#[test]
fn bot_commands() {
    let mut buf = [0; 2048];
    let mut host = Host::new(disk(100, true), &mut buf, Speed::High);
    host.enumerate();
    assert_eq!(
        host.control([0xA1, 0xFE, 0, 0, 0, 0, 1, 0], &[]).unwrap(),
        [0],
        "GET_MAX_LUN"
    );

    let (inquiry, residue, status) = host.command_in(&[0x12, 0, 0, 0, 36, 0], 36);
    assert_eq!(
        (inquiry.as_slice(), residue, status),
        (&msc::INQUIRY[..], 0, 0)
    );
    assert_eq!(&inquiry[8..16], b"Fosi    ");
    assert_eq!(host.command(&[0, 0, 0, 0, 0, 0]), 0, "TEST UNIT READY");

    let (capacity, _, status) = host.command_in(&[0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0], 8);
    assert_eq!(status, 0);
    assert_eq!(capacity, [0, 0, 0, 99, 0, 0, 2, 0]);

    let (mode, _, status) = host.command_in(&[0x1A, 0, 0x3F, 0, 4, 0], 4);
    assert_eq!((mode, status), (vec![3, 0, 0, 0], 0), "not write protected");

    // Ten blocks: more than the 4-block buffer, so three chunks each way.
    let data: Vec<u8> = (0..10 * 512).map(|i| (i * 7 % 256) as u8).collect();
    assert_eq!(host.command_out(&write10(20, 10), &data), (0, 0));
    assert_eq!(&host.msc.disk.bytes[20 * 512..30 * 512], &data[..]);
    let (back, residue, status) = host.command_in(&read10(20, 10), 10 * 512);
    assert_eq!((residue, status), (0, 0));
    assert_eq!(back, data);
    assert_eq!(host.msc.counters.read_blocks, 10);
    assert_eq!(host.msc.counters.written_blocks, 10);

    // Past the end.
    let (_, _, status) = host.command_in(&read10(95, 10), 10 * 512);
    assert_eq!(status, 1);
    assert_eq!(host.sense(), (0x05, 0x21, 0x00));

    // An unknown command with data in: the pipe stalls, the status
    // follows the clear, and the sense says why.
    let (data, residue, status) = host.command_in(&[0x5A, 0, 0x3F, 0, 0, 0, 0, 0, 192, 0], 192);
    assert_eq!((data.len(), residue, status), (0, 192, 1));
    assert_eq!(host.sense(), (0x05, 0x20, 0x00));

    // A short reply to a longer request ends with a short packet.
    let (sense, residue, status) = host.command_in(&[0x03, 0, 0, 0, 18, 0], 252);
    assert_eq!((sense.len(), residue, status), (18, 234, 0));

    // Prevent, then eject refused; allow, then eject.
    assert_eq!(host.command(&[0x1E, 0, 0, 0, 1, 0]), 0);
    assert_eq!(host.command(&[0x1B, 0, 0, 0, 2, 0]), 1);
    assert_eq!(host.sense(), (0x05, 0x53, 0x02));
    assert!(!host.msc.ejected());
    assert_eq!(host.command(&[0x1E, 0, 0, 0, 0, 0]), 0);
    assert_eq!(host.command(&[0x1B, 0, 0, 0, 2, 0]), 0);
    assert!(host.msc.ejected());
    assert_eq!(
        host.command(&[0, 0, 0, 0, 0, 0]),
        1,
        "no medium once ejected"
    );
    assert_eq!(host.sense(), (0x02, 0x3A, 0x00));
}

#[test]
fn full_speed_transfers() {
    let mut buf = [0; 1024];
    let mut host = Host::new(disk(16, true), &mut buf, Speed::Full);
    host.enumerate();
    let data: Vec<u8> = (0..3 * 512).map(|i| (i % 253) as u8).collect();
    assert_eq!(host.command_out(&write10(3, 3), &data), (0, 0));
    let (back, _, status) = host.command_in(&read10(3, 3), 3 * 512);
    assert_eq!((back, status), (data, 0));
}

#[test]
fn a_read_only_disk_is_write_protected() {
    let mut buf = [0; 1024];
    let mut host = Host::new(disk(16, false), &mut buf, Speed::High);
    host.enumerate();
    let before = host.msc.disk.bytes.clone();
    let (mode, _, _) = host.command_in(&[0x1A, 0, 0x3F, 0, 4, 0], 4);
    assert_eq!(mode[2], 0x80);
    let (residue, status) = host.command_out(&write10(0, 2), &[0xAA; 1024]);
    assert_eq!((residue, status), (1024, 1));
    assert_eq!(host.sense(), (0x07, 0x27, 0x00));
    assert_eq!(host.msc.disk.bytes, before);
}

#[test]
fn an_invalid_command_block_needs_a_reset() {
    let mut buf = [0; 1024];
    let mut host = Host::new(disk(16, true), &mut buf, Speed::High);
    host.enumerate();
    host.bulk_out(b"not a command block").unwrap();
    for _ in 0..5 {
        host.poll();
    }
    assert_eq!(host.bulk_in(13), Err(Refused::Stall));
    host.clear_halt(0x81);
    assert_eq!(
        host.bulk_in(13),
        Err(Refused::Stall),
        "still stalled before the reset"
    );
    host.control([0x21, 0xFF, 0, 0, 0, 0, 0, 0], &[]).unwrap();
    host.clear_halt(0x81);
    host.clear_halt(0x01);
    assert_eq!(host.command(&[0, 0, 0, 0, 0, 0]), 0);
}

#[test]
fn a_bus_reset_deconfigures() {
    let mut buf = [0; 1024];
    let mut host = Host::new(disk(16, true), &mut buf, Speed::High);
    host.enumerate();
    host.core.borrow_mut().bus_reset(Speed::High);
    host.poll();
    assert_eq!(host.device.state(), State::Default);
    assert_eq!(host.device.resets(), 2);
    assert_eq!(host.core.borrow().get(base(usb::DCFG)) >> 4 & 0x7F, 0);
    host.enumerate();
    assert_eq!(host.command(&[0, 0, 0, 0, 0, 0]), 0);
}
