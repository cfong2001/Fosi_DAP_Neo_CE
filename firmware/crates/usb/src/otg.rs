//! The DesignWare HS OTG core's registers, as a device without DMA.
//!
//! Stock leaves the FIFOs at their reset sizes: a 147-word receive FIFO
//! shared by every OUT endpoint and a 128-word transmit FIFO shared by
//! every non-periodic IN endpoint. It checks the transmit FIFO's free
//! words and request queue (GNPTXSTS) before each packet (module 10
//! 0x0307d44a), and so does this driver. A periodic (isochronous or
//! interrupt) IN endpoint would need the periodic transmit FIFO sized
//! first; the audio class's feedback endpoint does that
//! ([`Usb::periodic_fifo`]).
//!
//! [`Usb`] holds the state of each endpoint's transfer. Data stays with
//! the caller: [`crate::Device::poll`] asks the function for the bytes to
//! send and the buffer to fill, so a transfer may span many packets and
//! many polls.

use neo_hal_regs::{Bus, Reg, usb};

/// Endpoints this driver reaches: 0 to 3 in each direction.
pub const ENDPOINTS: usize = 4;
/// Endpoint 0's packet size.
pub const EP0_SIZE: usize = 64;

pub(crate) const RX_LEVEL: u32 = 1 << 4;
pub(crate) const EARLY_SUSPEND: u32 = 1 << 10;
pub(crate) const SUSPEND: u32 = 1 << 11;
pub(crate) const BUS_RESET: u32 = 1 << 12;
pub(crate) const ENUM_DONE: u32 = 1 << 13;
pub(crate) const IN_ENDPOINTS: u32 = 1 << 18;
pub(crate) const OUT_ENDPOINTS: u32 = 1 << 19;

const SOFT_DISCONNECT: u32 = 1 << 1;
const CLEAR_IN_NAK: u32 = 1 << 8;
const AHB_IDLE: u32 = 1 << 31;
const CORE_RESET: u32 = 1 << 0;
const FLUSH_TOKENS: u32 = 1 << 3;
const FLUSH_RX: u32 = 1 << 4;
const FLUSH_TX_ALL: u32 = 1 << 5 | 0x10 << 6;
const FLUSH_TX: u32 = 1 << 5;
const UNMASK_FIFO_EMPTY: u32 = 1 << 7;
const GLOBAL_INTERRUPTS: u32 = 1 << 0;
const ADDRESS: u32 = 0x7F << 4;

pub(crate) const ENABLE: u32 = 1 << 31;
pub(crate) const DISABLE: u32 = 1 << 30;
const SET_DATA0: u32 = 1 << 28;
/// For an isochronous endpoint the same two bits set the frame parity it
/// serves: bit 28 even, bit 29 odd (the DesignWare core's SetEvenFr and
/// SetOddFr; stock's audio class does not use them in its recording).
const SET_EVEN_FRAME: u32 = 1 << 28;
const SET_ODD_FRAME: u32 = 1 << 29;
const TX_FIFO_NUMBER: u32 = 22;
pub(crate) const SET_NAK: u32 = 1 << 27;
pub(crate) const CLEAR_NAK: u32 = 1 << 26;
pub(crate) const STALL: u32 = 1 << 21;
const ACTIVE: u32 = 1 << 15;
const PACKET_COUNT: u32 = 19;

pub(crate) const TRANSFER_DONE: u32 = 1 << 0;
pub(crate) const SETUP_DONE: u32 = 1 << 3;

/// Stock's interrupt masks (0x03067e9a to 0x03067ede).
const IN_MASK: u32 = 0x2F;
const OUT_MASK: u32 = 0x0F;
const EP0_INTERRUPTS: u32 = 0x0001_0001;
const CORE_MASK: u32 = 0xC00C_3C10;

/// Status reads before a reset or flush counts as stuck (stock 10,000).
const POLLS: u32 = 10_000;

/// GRXSTSP's packet status.
pub(crate) const RX_OUT_DATA: u32 = 2;
pub(crate) const RX_SETUP_DATA: u32 = 6;

/// The core did not finish a reset or flush.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timeout;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Speed {
    High,
    Full,
}

impl Speed {
    /// A bulk endpoint's packet size at this speed.
    pub const fn bulk(self) -> u16 {
        match self {
            Speed::High => 512,
            Speed::Full => 64,
        }
    }
}

/// An endpoint's transfer type, numbered as endpoint descriptors and the
/// core's EPType field number them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    Control = 0,
    Isochronous = 1,
    Bulk = 2,
    Interrupt = 3,
}

/// Words of the periodic FIFO: a feedback packet is 4 bytes at most, and
/// the core wants room for a few of them.
pub const FEEDBACK_WORDS: usize = 16;

/// The bit that makes an isochronous endpoint serve `frame`'s parity.
const fn parity(frame: u16) -> u32 {
    if frame & 1 == 0 {
        SET_EVEN_FRAME
    } else {
        SET_ODD_FRAME
    }
}

const fn at(base: Reg, step: u32, n: usize) -> Reg {
    Reg::at(base.address() + step * n as u32)
}

pub(crate) const fn in_ctl(n: usize) -> Reg {
    at(usb::DIEPCTL0, 0x20, n)
}
pub(crate) const fn in_int(n: usize) -> Reg {
    at(usb::DIEPINT0, 0x20, n)
}
const fn in_size(n: usize) -> Reg {
    at(usb::DIEPTSIZ0, 0x20, n)
}
pub(crate) const fn out_ctl(n: usize) -> Reg {
    at(usb::DOEPCTL0, 0x20, n)
}
pub(crate) const fn out_int(n: usize) -> Reg {
    at(usb::DOEPINT0, 0x20, n)
}
const fn out_size(n: usize) -> Reg {
    at(usb::DOEPTSIZ0, 0x20, n)
}
const fn fifo(n: usize) -> Reg {
    at(usb::FIFO0, 0x1000, n)
}

fn wait(bus: &mut impl Bus, done: impl Fn(u32) -> bool) -> Result<(), Timeout> {
    for _ in 0..POLLS {
        if done(bus.read(usb::GRSTCTL)) {
            return Ok(());
        }
    }
    Err(Timeout)
}

/// Initialises the core as a device at `speed` and connects it to the bus
/// (stock 0x03067de0): soft disconnect, core reset, PHY clock gating off
/// after 10 ms, the speed, address 0, FIFO flushes, endpoint 0 stopped,
/// the interrupt masks, then connect.
pub fn init(bus: &mut impl Bus, speed: Speed) -> Result<(), Timeout> {
    disconnect(bus);
    wait(bus, |v| v & AHB_IDLE != 0)?;
    bus.modify(usb::GRSTCTL, |v| v | CORE_RESET);
    wait(bus, |v| v & CORE_RESET == 0)?;
    bus.write(usb::PCGCCTL, 0xF);
    bus.delay_ms(10);
    bus.write(usb::PCGCCTL, 0);
    bus.modify(usb::GAHBCFG, |v| v | UNMASK_FIFO_EMPTY);
    let full = match speed {
        Speed::High => 0,
        Speed::Full => 1,
    };
    bus.modify(usb::DCFG, |v| v & !3 | full);
    bus.modify(usb::DCFG, |v| v & !ADDRESS);
    flush(bus)?;
    for (ctl, size, int) in [
        (usb::DIEPCTL0, usb::DIEPTSIZ0, usb::DIEPINT0),
        (usb::DOEPCTL0, usb::DOEPTSIZ0, usb::DOEPINT0),
    ] {
        bus.write(ctl, DISABLE | SET_NAK);
        bus.write(size, 0);
        bus.write(int, 0xFF);
    }
    bus.write(usb::DIEPMSK, IN_MASK);
    bus.write(usb::DOEPMSK, OUT_MASK);
    bus.write(usb::DAINT, u32::MAX);
    bus.write(usb::DAINTMSK, EP0_INTERRUPTS);
    bus.write(usb::GINTSTS, u32::MAX);
    bus.write(usb::GOTGINT, u32::MAX);
    bus.write(usb::GINTMSK, CORE_MASK);
    bus.modify(usb::GAHBCFG, |v| v | GLOBAL_INTERRUPTS);
    bus.modify(usb::DCTL, |v| v & !SOFT_DISCONNECT);
    Ok(())
}

/// Flushes every transmit FIFO, the receive FIFO and the IN token queue
/// (stock 0x03067e5a).
fn flush(bus: &mut impl Bus) -> Result<(), Timeout> {
    bus.modify(usb::GRSTCTL, |v| v | FLUSH_TX_ALL);
    wait(bus, |v| v & FLUSH_TX == 0)?;
    bus.modify(usb::GRSTCTL, |v| v | FLUSH_RX);
    wait(bus, |v| v & FLUSH_RX == 0)?;
    bus.modify(usb::GRSTCTL, |v| v | FLUSH_TOKENS);
    Ok(())
}

/// Takes the device off the bus: the host sees it unplugged.
pub fn disconnect(bus: &mut impl Bus) {
    bus.modify(usb::DCTL, |v| v | SOFT_DISCONNECT);
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Transfer {
    pub len: usize,
    pub done: usize,
    pub busy: bool,
}

/// The core plus each endpoint's transfer.
pub struct Usb<B> {
    pub bus: B,
    pub(crate) speed: Speed,
    pub(crate) size_in: [u16; ENDPOINTS],
    pub(crate) size_out: [u16; ENDPOINTS],
    pub(crate) tx: [Transfer; ENDPOINTS],
    pub(crate) rx: [Transfer; ENDPOINTS],
}

impl<B: Bus> Usb<B> {
    pub fn new(bus: B) -> Self {
        Self {
            bus,
            speed: Speed::High,
            size_in: [EP0_SIZE as u16; ENDPOINTS],
            size_out: [EP0_SIZE as u16; ENDPOINTS],
            tx: [Transfer::default(); ENDPOINTS],
            rx: [Transfer::default(); ENDPOINTS],
        }
    }

    /// The speed the host enumerated the device at.
    pub fn speed(&self) -> Speed {
        self.speed
    }

    /// Activates IN endpoint `n` (stock 0x0307d3d8): its interrupt, then
    /// DATA0, NAK, active, the type and the packet size; it sends nothing
    /// until [`Usb::send`].
    pub fn configure_in(&mut self, n: usize, kind: Kind, size: u16) {
        self.size_in[n] = size;
        self.tx[n] = Transfer::default();
        self.bus.modify(usb::DAINTMSK, |v| v | 1 << n);
        self.bus.write(
            in_ctl(n),
            SET_DATA0 | SET_NAK | ACTIVE | (kind as u32) << 18 | u32::from(size),
        );
        self.bus.modify(usb::DCTL, |v| v | CLEAR_IN_NAK);
    }

    /// Activates OUT endpoint `n` armed for one packet, as stock does
    /// (0x0307d3d8); [`crate::Function::received`] reports it.
    pub fn configure_out(&mut self, n: usize, kind: Kind, size: u16) {
        self.size_out[n] = size;
        self.rx[n] = Transfer {
            len: usize::from(size),
            done: 0,
            busy: true,
        };
        self.bus.modify(usb::DAINTMSK, |v| v | 1 << (16 + n));
        self.bus
            .write(out_size(n), 1 << PACKET_COUNT | u32::from(size));
        let kind = kind as u32 & 0xF7;
        self.bus.write(
            out_ctl(n),
            ENABLE | SET_DATA0 | CLEAR_NAK | ACTIVE | kind << 18 | u32::from(size),
        );
        self.bus.write(out_int(n), 0xFF);
    }

    /// Stops endpoint `n` in both directions and forgets its transfers.
    pub fn deactivate(&mut self, n: usize) {
        self.bus.write(in_ctl(n), SET_NAK);
        self.bus.write(out_ctl(n), SET_NAK);
        self.bus
            .modify(usb::DAINTMSK, |v| v & !(1 << n | 1 << (16 + n)));
        self.tx[n] = Transfer::default();
        self.rx[n] = Transfer::default();
    }

    /// True while a transfer on IN endpoint `n` is under way.
    pub fn sending(&self, n: usize) -> bool {
        self.tx[n].busy
    }

    /// True while OUT endpoint `n` is armed.
    pub fn receiving(&self, n: usize) -> bool {
        self.rx[n].busy
    }

    /// Starts an IN transfer of `len` bytes on endpoint `n` (not 0), a
    /// short or empty packet ending it; the function's
    /// [`crate::Function::in_data`] gives the bytes as the FIFO takes them.
    pub fn send(&mut self, n: usize, len: usize) {
        let size = usize::from(self.size_in[n]);
        let packets = len.div_ceil(size).max(1) as u32;
        self.bus
            .write(in_size(n), packets << PACKET_COUNT | len as u32);
        self.bus.modify(in_ctl(n), |v| v | ENABLE | CLEAR_NAK);
        self.tx[n] = Transfer {
            len,
            done: 0,
            busy: true,
        };
    }

    /// Arms OUT endpoint `n` (not 0) for up to `len` bytes, a whole number
    /// of packets; a short packet ends the transfer early.
    pub fn receive(&mut self, n: usize, len: usize) {
        let size = usize::from(self.size_out[n]);
        let packets = len.div_ceil(size).max(1);
        self.bus.write(
            out_size(n),
            (packets as u32) << PACKET_COUNT | (packets * size) as u32,
        );
        self.bus.modify(out_ctl(n), |v| v | ENABLE | CLEAR_NAK);
        self.rx[n] = Transfer {
            len,
            done: 0,
            busy: true,
        };
    }

    /// Ends IN endpoint `n`'s transfer early: the endpoint disabled and
    /// NAKing, and the shared transmit FIFO flushed of what it held.
    pub fn abort_in(&mut self, n: usize) {
        if self.bus.read(in_ctl(n)) & ENABLE != 0 {
            self.bus.modify(in_ctl(n), |v| v | DISABLE | SET_NAK);
        }
        self.bus
            .modify(usb::GRSTCTL, |v| v & !(0x1F << 6) | FLUSH_TX);
        let _ = wait(&mut self.bus, |v| v & FLUSH_TX == 0);
        self.tx[n] = Transfer::default();
    }

    /// Stalls endpoint `address` (bit 7 set for IN) (stock 0x0307d71a).
    pub fn stall(&mut self, address: u8) {
        let n = usize::from(address & 0xF);
        let reg = if address & 0x80 != 0 {
            in_ctl(n)
        } else {
            out_ctl(n)
        };
        self.bus.modify(reg, |v| v | STALL);
    }

    /// Clears a stall and resets the endpoint's data toggle to DATA0, as
    /// CLEAR_FEATURE(ENDPOINT_HALT) requires.
    pub fn clear_stall(&mut self, address: u8) {
        let n = usize::from(address & 0xF);
        let reg = if address & 0x80 != 0 {
            in_ctl(n)
        } else {
            out_ctl(n)
        };
        self.bus.modify(reg, |v| v & !STALL | SET_DATA0);
    }

    pub fn stalled(&mut self, address: u8) -> bool {
        let n = usize::from(address & 0xF);
        let reg = if address & 0x80 != 0 {
            in_ctl(n)
        } else {
            out_ctl(n)
        };
        self.bus.read(reg) & STALL != 0
    }

    /// True when the shared transmit FIFO has a request slot and `words`
    /// free words, read as stock reads them.
    fn room(&mut self, words: usize) -> bool {
        self.bus.read(usb::GNPTXSTS) & 0x00FF_0000 != 0
            && (self.bus.read(usb::GNPTXSTS) & 0xFFFF) as usize >= words
    }

    fn push(&mut self, n: usize, data: &[u8]) {
        for chunk in data.chunks(4) {
            let mut word = [0; 4];
            word[..chunk.len()].copy_from_slice(chunk);
            self.bus.write(fifo(n), u32::from_le_bytes(word));
        }
    }

    /// Sends one packet of at most 64 bytes on endpoint 0 (stock
    /// 0x0307d44a): room in the FIFO first, then the size, the enable and
    /// the data.
    pub fn send_ep0(&mut self, data: &[u8]) -> Result<(), Timeout> {
        let mut polls = 0;
        while !self.room(data.len().div_ceil(4)) {
            polls += 1;
            if polls == POLLS {
                return Err(Timeout);
            }
        }
        self.bus
            .write(usb::DIEPTSIZ0, 1 << PACKET_COUNT | data.len() as u32);
        self.bus.write(usb::DIEPCTL0, ENABLE | CLEAR_NAK);
        self.push(0, data);
        self.tx[0] = Transfer {
            len: data.len(),
            done: data.len(),
            busy: true,
        };
        Ok(())
    }

    /// Arms endpoint 0's OUT side for a packet: a setup or a data or
    /// status stage, whichever the host sends.
    pub(crate) fn arm_ep0(&mut self) {
        self.bus.write(
            usb::DOEPTSIZ0,
            3 << 29 | 1 << PACKET_COUNT | EP0_SIZE as u32,
        );
        self.bus.modify(usb::DOEPCTL0, |v| v | ENABLE | CLEAR_NAK);
        self.rx[0] = Transfer {
            len: EP0_SIZE,
            done: 0,
            busy: true,
        };
    }

    /// Pushes the packets of IN endpoint `n`'s transfer that fit in the
    /// FIFO now, from `data`, the whole transfer's bytes.
    pub(crate) fn fill(&mut self, n: usize, data: &[u8]) {
        let size = usize::from(self.size_in[n]);
        loop {
            let t = self.tx[n];
            if !t.busy || t.done >= t.len {
                return;
            }
            let packet = size.min(t.len - t.done);
            if !self.room(packet.div_ceil(4)) {
                return;
            }
            let end = (t.done + packet).min(data.len());
            self.push(n, &data[t.done.min(end)..end]);
            self.tx[n].done += packet;
        }
    }

    /// Pops `len` received bytes into `buf` from `at`, dropping what does
    /// not fit.
    pub(crate) fn pop(&mut self, len: usize, buf: &mut [u8], at: usize) {
        let mut at = at;
        for i in (0..len).step_by(4) {
            let word = self.bus.read(fifo(0)).to_le_bytes();
            for &byte in &word[..(len - i).min(4)] {
                if let Some(slot) = buf.get_mut(at) {
                    *slot = byte;
                }
                at += 1;
            }
        }
    }

    /// The frame number the core counts (DSTS bits 21:8): a millisecond at
    /// full speed, a microframe at high speed.
    pub fn frame(&mut self) -> u16 {
        (self.bus.read(usb::DSTS) >> 8 & 0x3FFF) as u16
    }

    /// Gives IN endpoint 1 a periodic transmit FIFO of [`FEEDBACK_WORDS`]
    /// words after the shared one, unless the core already has one that
    /// size. False when the core's FIFO RAM has no room for it.
    ///
    /// Stock leaves the FIFOs at their reset sizes and has no periodic IN
    /// endpoint, so this is the DesignWare databook's layout (GHWCFG3 for
    /// the RAM's depth, DIEPTXF1 for the FIFO), not a recorded sequence.
    /// Call it with the FIFOs empty, before the endpoint is configured.
    pub fn periodic_fifo(&mut self) -> bool {
        let have = self.bus.read(usb::DIEPTXF1);
        if have >> 16 >= FEEDBACK_WORDS as u32 {
            return true;
        }
        let shared = self.bus.read(usb::GNPTXFSIZ);
        let start = (shared & 0xFFFF) + (shared >> 16);
        let total = self.bus.read(usb::GHWCFG3) >> 16;
        if start + FEEDBACK_WORDS as u32 > total {
            return false;
        }
        self.bus
            .write(usb::DIEPTXF1, (FEEDBACK_WORDS as u32) << 16 | start);
        let _ = self.flush_periodic();
        true
    }

    fn flush_periodic(&mut self) -> Result<(), Timeout> {
        self.bus
            .modify(usb::GRSTCTL, |v| v & !(0x1F << 6) | FLUSH_TX | 1 << 6);
        wait(&mut self.bus, |v| v & FLUSH_TX == 0)
    }

    /// Activates isochronous OUT endpoint `n` with packets of up to `size`
    /// bytes. It takes nothing until [`Usb::arm_iso_out`].
    pub fn configure_iso_out(&mut self, n: usize, size: u16) {
        self.size_out[n] = size;
        self.rx[n] = Transfer::default();
        self.bus.modify(usb::DAINTMSK, |v| v | 1 << (16 + n));
        self.bus.write(
            out_ctl(n),
            SET_NAK | ACTIVE | (Kind::Isochronous as u32) << 18 | u32::from(size),
        );
        self.bus.write(out_int(n), 0xFF);
    }

    /// Arms isochronous OUT endpoint `n` for one packet in `frame`, the
    /// frame whose parity (and no other) the core accepts. Arming an
    /// armed endpoint only moves it to `frame`.
    pub fn arm_iso_out(&mut self, n: usize, frame: u16) {
        let size = u32::from(self.size_out[n]);
        if !self.rx[n].busy {
            self.bus.write(out_size(n), 1 << PACKET_COUNT | size);
            self.rx[n] = Transfer {
                len: size as usize,
                done: 0,
                busy: true,
            };
        }
        self.bus
            .modify(out_ctl(n), |v| v | ENABLE | CLEAR_NAK | parity(frame));
    }

    /// Activates isochronous IN endpoint `n` on periodic FIFO 1, for
    /// packets of up to `size` bytes; it sends nothing until
    /// [`Usb::send_iso_in`].
    pub fn configure_iso_in(&mut self, n: usize, size: u16) {
        self.size_in[n] = size;
        self.tx[n] = Transfer::default();
        self.bus.modify(usb::DAINTMSK, |v| v | 1 << n);
        self.bus.write(
            in_ctl(n),
            SET_NAK
                | ACTIVE
                | 1 << TX_FIFO_NUMBER
                | (Kind::Isochronous as u32) << 18
                | u32::from(size),
        );
        self.bus.modify(usb::DCTL, |v| v | CLEAR_IN_NAK);
    }

    /// Queues `data` (at most one packet) on isochronous IN endpoint `n`
    /// for `frame`. False, and nothing queued, if the periodic FIFO has
    /// no room. A packet still queued from before is dropped first: a
    /// feedback value is worth only its newest.
    pub fn send_iso_in(&mut self, n: usize, data: &[u8], frame: u16) -> bool {
        if self.tx[n].busy {
            self.abort_iso_in(n);
        }
        let words = data.len().div_ceil(4) as u32;
        if self.bus.read(at(usb::DTXFSTS1, 0x20, n - 1)) & 0xFFFF < words {
            return false;
        }
        self.bus
            .write(in_size(n), 1 << PACKET_COUNT | data.len() as u32);
        self.bus
            .modify(in_ctl(n), |v| v | ENABLE | CLEAR_NAK | parity(frame));
        self.push(n, data);
        self.tx[n] = Transfer {
            len: data.len(),
            done: data.len(),
            busy: true,
        };
        true
    }

    /// Drops what isochronous IN endpoint `n` holds: the endpoint
    /// disabled and NAKing, and its periodic FIFO flushed.
    pub fn abort_iso_in(&mut self, n: usize) {
        if self.bus.read(in_ctl(n)) & ENABLE != 0 {
            self.bus.modify(in_ctl(n), |v| v | DISABLE | SET_NAK);
        }
        let _ = self.flush_periodic();
        self.tx[n] = Transfer::default();
    }

    /// Back to the state a bus reset leaves: address 0, every endpoint but
    /// 0 stopped, the FIFOs flushed.
    pub(crate) fn reset(&mut self) {
        for n in 1..ENDPOINTS {
            self.deactivate(n);
        }
        self.tx[0] = Transfer::default();
        self.bus.write(usb::DAINTMSK, EP0_INTERRUPTS);
        self.bus.modify(usb::DCFG, |v| v & !ADDRESS);
        let _ = flush(&mut self.bus);
    }

    pub(crate) fn set_address(&mut self, address: u8) {
        self.bus
            .modify(usb::DCFG, |v| v & !ADDRESS | u32::from(address & 0x7F) << 4);
    }

    /// Enumeration finished (stock 0x0307dc20): the speed from DSTS,
    /// endpoint 0 armed, the global IN NAK cleared.
    pub(crate) fn enumerated(&mut self) {
        self.speed = match self.bus.read(usb::DSTS) >> 1 & 3 {
            0 => Speed::High,
            _ => Speed::Full,
        };
        self.arm_ep0();
        self.bus.modify(usb::DCTL, |v| v | CLEAR_IN_NAK);
    }
}
