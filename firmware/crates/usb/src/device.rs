//! Enumeration and control transfers: the standard requests on endpoint 0,
//! and the [`Function`] a class implements.
//!
//! [`Device::poll`] handles what the core has pending: a bus reset, the
//! end of enumeration, received packets, and finished transfers. It
//! answers the standard requests itself and passes class, vendor and
//! interface requests, configuration and every other endpoint's transfers
//! to the function.

use neo_hal_regs::{Bus, usb};

use crate::otg::{self, ENDPOINTS, EP0_SIZE, Speed, Usb};

/// Bytes a control transfer's data stage may carry either way.
pub const CONTROL_BYTES: usize = 256;

pub const GET_STATUS: u8 = 0;
pub const CLEAR_FEATURE: u8 = 1;
pub const SET_FEATURE: u8 = 3;
pub const SET_ADDRESS: u8 = 5;
pub const GET_DESCRIPTOR: u8 = 6;
pub const GET_CONFIGURATION: u8 = 8;
pub const SET_CONFIGURATION: u8 = 9;

pub const DEVICE: u8 = 1;
pub const CONFIGURATION: u8 = 2;
pub const STRING: u8 = 3;
pub const QUALIFIER: u8 = 6;
pub const OTHER_SPEED: u8 = 7;

const ENDPOINT_HALT: u16 = 0;

/// A request the device or its function refuses: endpoint 0 stalls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stall;

/// A control request's eight setup bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Setup {
    pub request_type: u8,
    pub request: u8,
    pub value: u16,
    pub index: u16,
    pub length: u16,
}

impl Setup {
    pub fn parse(b: &[u8; 8]) -> Self {
        Self {
            request_type: b[0],
            request: b[1],
            value: u16::from_le_bytes([b[2], b[3]]),
            index: u16::from_le_bytes([b[4], b[5]]),
            length: u16::from_le_bytes([b[6], b[7]]),
        }
    }

    /// Device to host.
    pub fn is_in(&self) -> bool {
        self.request_type & 0x80 != 0
    }

    /// 0 standard, 1 class, 2 vendor.
    pub fn kind(&self) -> u8 {
        self.request_type >> 5 & 3
    }

    /// 0 device, 1 interface, 2 endpoint.
    pub fn recipient(&self) -> u8 {
        self.request_type & 0x1F
    }
}

/// A class: what a configuration holds beyond endpoint 0.
pub trait Function {
    /// True for a function that wants [`Function::frame`]: the device
    /// then reads the frame number on every poll.
    const FRAMES: bool = false;

    /// A descriptor for GET_DESCRIPTOR: the device's, a configuration
    /// (index 0) at `speed`, the device qualifier, the other-speed
    /// configuration, or a string. `None` stalls the request.
    fn descriptor(&self, kind: u8, index: u8, speed: Speed) -> Option<&[u8]>;

    /// SET_CONFIGURATION with a value other than 0: activate the
    /// endpoints. False refuses the value.
    fn configure<B: Bus>(&mut self, usb: &mut Usb<B>, value: u8) -> bool;

    /// A bus reset or SET_CONFIGURATION 0: the endpoints are gone.
    fn deconfigure(&mut self);

    /// A class, vendor or interface request. `data` holds the data stage
    /// of a host-to-device request; a device-to-host one writes its reply
    /// there and returns its length. An error stalls the request.
    fn request<B: Bus>(
        &mut self,
        usb: &mut Usb<B>,
        setup: &Setup,
        data: &mut [u8],
    ) -> Result<usize, Stall>;

    /// The bytes of IN endpoint `n`'s transfer under way.
    fn in_data(&self, n: usize) -> &[u8];

    /// Where OUT endpoint `n`'s transfer goes.
    fn out_buffer(&mut self, n: usize) -> &mut [u8];

    /// IN endpoint `n` sent its whole transfer.
    fn sent<B: Bus>(&mut self, usb: &mut Usb<B>, n: usize);

    /// OUT endpoint `n` received `len` bytes, its transfer done.
    fn received<B: Bus>(&mut self, usb: &mut Usb<B>, n: usize, len: usize);

    /// The host cleared endpoint `address`'s halt.
    fn halt_cleared<B: Bus>(&mut self, usb: &mut Usb<B>, address: u8);

    /// A new frame began, number `frame`, seen from the first poll
    /// after it. Only while configured. An isochronous function arms
    /// its endpoints for the frame here; the default does nothing.
    fn frame<B: Bus>(&mut self, usb: &mut Usb<B>, frame: u16) {
        let _ = (usb, frame);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ep0 {
    Idle,
    /// Sending the reply; a zero-length packet follows when it is short
    /// of the request's length and a whole number of packets.
    Reply {
        len: usize,
        sent: usize,
        zero: bool,
    },
    /// Receiving a host-to-device request's data stage.
    Data {
        len: usize,
        got: usize,
    },
    /// The status stage, IN (a zero-length packet) or OUT.
    StatusIn,
    StatusOut,
}

/// The device state the host sees.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Powered, no bus reset yet.
    Attached,
    /// Reset or addressed, not configured.
    Default,
    Configured,
}

pub struct Device<B> {
    pub usb: Usb<B>,
    setup: Setup,
    setup_bytes: [u8; 8],
    control: [u8; CONTROL_BYTES],
    ep0: Ep0,
    config: u8,
    state: State,
    resets: u32,
    frame: u16,
}

impl<B: Bus> Device<B> {
    pub fn new(bus: B) -> Self {
        Self {
            usb: Usb::new(bus),
            setup: Setup::default(),
            setup_bytes: [0; 8],
            control: [0; CONTROL_BYTES],
            ep0: Ep0::Idle,
            config: 0,
            state: State::Attached,
            resets: 0,
            frame: 0,
        }
    }

    pub fn state(&self) -> State {
        self.state
    }

    /// Bus resets seen since [`Device::new`].
    pub fn resets(&self) -> u32 {
        self.resets
    }

    /// Handles everything the core has pending.
    pub fn poll<F: Function>(&mut self, f: &mut F) {
        let status = self.usb.bus.read(usb::GINTSTS);
        if status & otg::BUS_RESET != 0 {
            self.usb.bus.write(usb::GINTSTS, otg::BUS_RESET);
            self.bus_reset(f);
        }
        if status & otg::ENUM_DONE != 0 {
            self.usb.bus.write(usb::GINTSTS, otg::ENUM_DONE);
            self.usb.enumerated();
        }
        if status & (otg::EARLY_SUSPEND | otg::SUSPEND) != 0 {
            self.usb
                .bus
                .write(usb::GINTSTS, status & (otg::EARLY_SUSPEND | otg::SUSPEND));
        }
        if status & otg::RX_LEVEL != 0 {
            while self.usb.bus.read(usb::GINTSTS) & otg::RX_LEVEL != 0 {
                self.receive(f);
            }
        }
        if status & (otg::OUT_ENDPOINTS | otg::IN_ENDPOINTS) != 0 {
            let pending = self.usb.bus.read(usb::DAINT);
            for n in 0..ENDPOINTS {
                if pending & 1 << (16 + n) != 0 {
                    self.out_done(f, n);
                }
                if pending & 1 << n != 0 {
                    self.in_done(f, n);
                }
            }
        }
        for n in 1..ENDPOINTS {
            if self.usb.tx[n].busy {
                self.usb.fill(n, f.in_data(n));
            }
        }
        if F::FRAMES && self.state == State::Configured {
            let frame = self.usb.frame();
            if frame != self.frame {
                self.frame = frame;
                f.frame(&mut self.usb, frame);
            }
        }
    }

    fn bus_reset<F: Function>(&mut self, f: &mut F) {
        if self.state == State::Configured {
            f.deconfigure();
        }
        self.usb.reset();
        self.config = 0;
        self.ep0 = Ep0::Idle;
        self.state = State::Default;
        self.resets += 1;
    }

    /// Pops one entry from the receive FIFO.
    fn receive<F: Function>(&mut self, f: &mut F) {
        let entry = self.usb.bus.read(usb::GRXSTSP);
        let n = (entry & 0xF) as usize;
        let len = (entry >> 4 & 0x7FF) as usize;
        match entry >> 17 & 0xF {
            otg::RX_SETUP_DATA => {
                let mut bytes = [0; 8];
                self.usb.pop(len, &mut bytes, 0);
                self.setup_bytes = bytes;
            }
            otg::RX_OUT_DATA if n == 0 => {
                if let Ep0::Data { got, .. } = self.ep0 {
                    self.usb.pop(len, &mut self.control, got);
                    if let Ep0::Data { got, .. } = &mut self.ep0 {
                        *got += len;
                    }
                } else {
                    self.usb.pop(len, &mut [], 0);
                }
            }
            otg::RX_OUT_DATA if n < ENDPOINTS => {
                let at = self.usb.rx[n].done;
                self.usb.pop(len, f.out_buffer(n), at);
                self.usb.rx[n].done += len;
            }
            _ => self.usb.pop(len, &mut [], 0),
        }
    }

    fn out_done<F: Function>(&mut self, f: &mut F, n: usize) {
        let int = self.usb.bus.read(otg::out_int(n));
        self.usb.bus.write(otg::out_int(n), int);
        if n == 0 {
            if int & otg::SETUP_DONE != 0 {
                self.usb.arm_ep0();
                self.setup(f);
            } else if int & otg::TRANSFER_DONE != 0 {
                self.usb.arm_ep0();
                self.ep0_out(f);
            }
        } else if int & otg::TRANSFER_DONE != 0 && self.usb.rx[n].busy {
            self.usb.rx[n].busy = false;
            let len = self.usb.rx[n].done;
            f.received(&mut self.usb, n, len);
        }
    }

    fn in_done<F: Function>(&mut self, f: &mut F, n: usize) {
        let int = self.usb.bus.read(otg::in_int(n));
        self.usb.bus.write(otg::in_int(n), int);
        if int & otg::TRANSFER_DONE == 0 || !self.usb.tx[n].busy {
            return;
        }
        self.usb.tx[n].busy = false;
        if n == 0 {
            self.ep0_in();
        } else {
            f.sent(&mut self.usb, n);
        }
    }

    /// Endpoint 0 sent a packet: the next one, or the status stage.
    fn ep0_in(&mut self) {
        match self.ep0 {
            Ep0::Reply { len, sent, zero } if sent < len || zero => {
                self.reply_packet(len, sent, zero)
            }
            Ep0::Reply { .. } => self.ep0 = Ep0::StatusOut,
            Ep0::StatusIn => self.ep0 = Ep0::Idle,
            _ => {}
        }
    }

    /// Endpoint 0 received a packet that was not a setup.
    fn ep0_out<F: Function>(&mut self, f: &mut F) {
        match self.ep0 {
            Ep0::Data { len, got } if got >= len => {
                let setup = self.setup;
                let done = f.request(&mut self.usb, &setup, &mut self.control[..len]);
                self.finish(done.map(|_| 0));
            }
            Ep0::StatusOut => self.ep0 = Ep0::Idle,
            _ => {}
        }
    }

    fn reply_packet(&mut self, len: usize, sent: usize, zero: bool) {
        let end = (sent + EP0_SIZE).min(len);
        let mut packet = [0; EP0_SIZE];
        packet[..end - sent].copy_from_slice(&self.control[sent..end]);
        if self.usb.send_ep0(&packet[..end - sent]).is_err() {
            self.stall_ep0();
            return;
        }
        // The zero-length packet is still owed unless this was it.
        self.ep0 = Ep0::Reply {
            len,
            sent: end,
            zero: zero && sent < len,
        };
    }

    /// Starts the data stage of a device-to-host reply of `len` bytes in
    /// `control`, or the status stage of a request without data.
    fn finish(&mut self, done: Result<usize, Stall>) {
        let Ok(len) = done else {
            self.stall_ep0();
            return;
        };
        if self.setup.is_in() && self.setup.length > 0 {
            let len = len.min(usize::from(self.setup.length));
            let zero = len < usize::from(self.setup.length) && len.is_multiple_of(EP0_SIZE);
            self.reply_packet(len, 0, zero);
        } else {
            self.ep0 = Ep0::StatusIn;
            if self.usb.send_ep0(&[]).is_err() {
                self.stall_ep0();
            }
        }
    }

    /// Stock stalls both directions (0x0307d71a with 1, then 0).
    fn stall_ep0(&mut self) {
        self.usb.stall(0x80);
        self.usb.stall(0x00);
        self.ep0 = Ep0::Idle;
    }

    fn setup<F: Function>(&mut self, f: &mut F) {
        self.setup = Setup::parse(&self.setup_bytes);
        self.usb.tx[0].busy = false;
        let setup = self.setup;
        if !setup.is_in() && setup.length > 0 {
            let len = usize::from(setup.length);
            if len > CONTROL_BYTES {
                self.stall_ep0();
            } else {
                self.ep0 = Ep0::Data { len, got: 0 };
            }
            return;
        }
        let done = if setup.kind() == 0 && setup.recipient() != 1 {
            self.standard(f, &setup)
        } else {
            f.request(&mut self.usb, &setup, &mut self.control)
        };
        if setup.kind() == 0 && setup.request == SET_ADDRESS && done.is_ok() {
            self.usb.set_address(setup.value as u8);
        }
        self.finish(done);
    }

    fn standard<F: Function>(&mut self, f: &mut F, setup: &Setup) -> Result<usize, Stall> {
        let endpoint = setup.index as u8;
        let valid = usize::from(endpoint & 0xF) < ENDPOINTS;
        match (setup.request, setup.recipient()) {
            (GET_STATUS, 0) => {
                self.control[..2].copy_from_slice(&[0, 0]);
                Ok(2)
            }
            (GET_STATUS, 2) if valid => {
                let halted = self.usb.stalled(endpoint);
                self.control[..2].copy_from_slice(&[u8::from(halted), 0]);
                Ok(2)
            }
            (CLEAR_FEATURE, 2) if valid && setup.value == ENDPOINT_HALT => {
                if endpoint & 0xF != 0 {
                    self.usb.clear_stall(endpoint);
                    f.halt_cleared(&mut self.usb, endpoint);
                }
                Ok(0)
            }
            (SET_FEATURE, 2) if valid && setup.value == ENDPOINT_HALT => {
                self.usb.stall(endpoint);
                Ok(0)
            }
            (CLEAR_FEATURE | SET_FEATURE, 0) => Ok(0),
            (SET_ADDRESS, 0) => {
                self.state = State::Default;
                Ok(0)
            }
            (GET_DESCRIPTOR, 0) => {
                let [index, kind] = setup.value.to_le_bytes();
                let bytes = f.descriptor(kind, index, self.usb.speed).ok_or(Stall)?;
                let len = bytes.len().min(CONTROL_BYTES);
                self.control[..len].copy_from_slice(&bytes[..len]);
                Ok(len)
            }
            (GET_CONFIGURATION, 0) => {
                self.control[0] = self.config;
                Ok(1)
            }
            (SET_CONFIGURATION, 0) => {
                let value = setup.value as u8;
                if self.state == State::Configured {
                    f.deconfigure();
                    for n in 1..ENDPOINTS {
                        self.usb.deactivate(n);
                    }
                    self.state = State::Default;
                    self.config = 0;
                }
                if value != 0 {
                    if !f.configure(&mut self.usb, value) {
                        return Err(Stall);
                    }
                    self.state = State::Configured;
                    self.config = value;
                }
                Ok(0)
            }
            _ => Err(Stall),
        }
    }
}

/// A string descriptor from ASCII text, `N` = 2 + 2 x its length.
pub const fn string<const N: usize>(text: &str) -> [u8; N] {
    let bytes = text.as_bytes();
    assert!(N == 2 + 2 * bytes.len());
    let mut out = [0; N];
    out[0] = N as u8;
    out[1] = STRING;
    let mut i = 0;
    while i < bytes.len() {
        out[2 + 2 * i] = bytes[i];
        i += 1;
    }
    out
}
