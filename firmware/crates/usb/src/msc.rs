//! The mass storage class: a Bulk-Only Transport SCSI target over a
//! [`Disk`], with stock's identity (module 12, ref/analysis/usb_msc.md).
//!
//! One logical unit on bulk endpoints 0x81 and 0x01. The commands are
//! INQUIRY, TEST UNIT READY, READ CAPACITY (10), READ (10), WRITE (10),
//! MODE SENSE (6), REQUEST SENSE, PREVENT ALLOW MEDIUM REMOVAL and START
//! STOP UNIT; any other fails with ILLEGAL REQUEST. A transfer moves
//! through the caller's buffer a whole number of blocks at a time.
//!
//! Where the host and the device disagree on a data stage, the device
//! follows the Bulk-Only Transport's thirteen cases (USB Mass Storage
//! Class Bulk-Only Transport 1.0, 6.7): a residue in the status, the data
//! pipe stalled when it cannot end the stage with a short packet, and a
//! phase error when the directions differ or the host expects less. A
//! command block that is not valid stalls both pipes until a Bulk-Only
//! Mass Storage Reset.

use neo_hal_regs::Bus;

use crate::device::{
    self, CONFIGURATION, DEVICE, Function, OTHER_SPEED, QUALIFIER, STRING, Setup, Stall,
};
use crate::otg::{Kind, Speed, Usb};

pub const BLOCK: usize = 512;

/// The bulk endpoints: IN 0x81 and OUT 0x01.
const EP: usize = 1;
const IN: u8 = 0x81;
const OUT: u8 = 0x01;

/// Stock's device descriptor (module 12 0x030374d4): USB 2.0, the class in
/// the interface, a 64-byte endpoint 0, vendor 0x071B, product 0x3203,
/// release 2.00, strings 1, 2 and 3, one configuration.
pub const DEVICE_DESCRIPTOR: [u8; 18] = [
    0x12, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x40, 0x1B, 0x07, 0x03, 0x32, 0x00, 0x02, 0x01, 0x02,
    0x03, 0x01,
];

/// The configuration at each speed: one interface of class 8 (mass
/// storage), subclass 6 (SCSI), protocol 0x50 (Bulk-Only), and its two
/// bulk endpoints; bus powered at 400 mA, as stock (0x030373f4,
/// 0x03037418). Stock's endpoint descriptors are 8 bytes long with
/// wTotalLength 34; these are the standard 7, so wTotalLength is 32.
const fn configuration(kind: u8, packet: u16) -> [u8; 32] {
    let [lo, hi] = packet.to_le_bytes();
    [
        9, kind, 32, 0, 1, 1, 0, 0x80, 0xC8, //
        9, 0x04, 0, 0, 2, 0x08, 0x06, 0x50, 0, //
        7, 0x05, IN, 0x02, lo, hi, 0, //
        7, 0x05, OUT, 0x02, lo, hi, 0,
    ]
}

pub const HIGH_SPEED: [u8; 32] = configuration(CONFIGURATION, 512);
pub const FULL_SPEED: [u8; 32] = configuration(CONFIGURATION, 64);
const HIGH_AS_OTHER: [u8; 32] = configuration(OTHER_SPEED, 512);
const FULL_AS_OTHER: [u8; 32] = configuration(OTHER_SPEED, 64);

/// The device qualifier. Stock's (module 10 0x03024872) repeats the
/// interface's class in the device class fields, which the device
/// descriptor leaves 0; this one matches the device descriptor.
pub const QUALIFIER_DESCRIPTOR: [u8; 10] =
    [0x0A, 0x06, 0x00, 0x02, 0x00, 0x00, 0x00, 0x40, 0x01, 0x00];

/// English (United States), then stock's strings (module 12): 1 the
/// manufacturer and 2 the product, both "Fosi Audio DAP Neo DAC", and 3
/// the serial number "USBV1.00".
const LANGUAGES: [u8; 4] = [4, STRING, 0x09, 0x04];
const NAME: [u8; 46] = device::string("Fosi Audio DAP Neo DAC");
const SERIAL: [u8; 18] = device::string("USBV1.00");

/// Stock's INQUIRY data (module 12 0x03037452): a removable direct-access
/// device, vendor "Fosi", product "Audio DSP Neo", revision "1.00".
pub const INQUIRY: [u8; 36] = *b"\x00\x80\x00\x00\x1f\x00\x00\x00Fosi    Audio DSP Neo   1.00";

const CBW_SIGNATURE: u32 = 0x4342_5355;
const CSW_SIGNATURE: u32 = 0x5342_5355;
const CBW_LEN: usize = 31;

const TEST_UNIT_READY: u8 = 0x00;
const REQUEST_SENSE: u8 = 0x03;
const INQUIRY_COMMAND: u8 = 0x12;
const MODE_SENSE_6: u8 = 0x1A;
const START_STOP_UNIT: u8 = 0x1B;
const PREVENT_ALLOW: u8 = 0x1E;
const READ_CAPACITY_10: u8 = 0x25;
const READ_10: u8 = 0x28;
const WRITE_10: u8 = 0x2A;

const GET_MAX_LUN: u8 = 0xFE;
const RESET: u8 = 0xFF;
const GET_INTERFACE: u8 = 10;
const SET_INTERFACE: u8 = 11;

/// A sense key with its additional sense code and qualifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sense(pub u8, pub u8, pub u8);

pub const NO_SENSE: Sense = Sense(0, 0, 0);
pub const NOT_PRESENT: Sense = Sense(0x02, 0x3A, 0x00);
pub const READ_ERROR: Sense = Sense(0x03, 0x11, 0x00);
pub const WRITE_ERROR: Sense = Sense(0x03, 0x0C, 0x00);
pub const BAD_COMMAND: Sense = Sense(0x05, 0x20, 0x00);
pub const OUT_OF_RANGE: Sense = Sense(0x05, 0x21, 0x00);
pub const BAD_FIELD: Sense = Sense(0x05, 0x24, 0x00);
pub const REMOVAL_PREVENTED: Sense = Sense(0x05, 0x53, 0x02);
pub const WRITE_PROTECTED: Sense = Sense(0x07, 0x27, 0x00);

const GOOD: u8 = 0;
const FAILED: u8 = 1;
const PHASE_ERROR: u8 = 2;

/// 512-byte blocks the host reads and writes.
pub trait Disk {
    fn blocks(&self) -> u32;
    fn writable(&self) -> bool;
    /// Fills `buf`, whole blocks, from block `lba`.
    fn read(&mut self, lba: u32, buf: &mut [u8]) -> bool;
    /// Writes `data`, whole blocks, from block `lba`.
    fn write(&mut self, lba: u32, data: &[u8]) -> bool;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Bot {
    /// Not configured.
    Off,
    /// Waiting for a command block.
    Command,
    /// Sending a reply from the buffer.
    Reply,
    /// Sending blocks read from the disk.
    Reading,
    /// Receiving blocks for the disk.
    Writing,
    /// The bulk IN pipe is stalled; the status follows the host's clear.
    StatusAfterHalt,
    Status,
    /// An invalid command block: stalled until a reset.
    Stuck,
}

/// What the host last did, for the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Counters {
    pub commands: u32,
    pub read_blocks: u32,
    pub written_blocks: u32,
}

pub struct MassStorage<'b, D> {
    pub disk: D,
    buf: &'b mut [u8],
    bot: Bot,
    packet: u16,
    tag: u32,
    /// dCBWDataTransferLength, and whether the host expects data in.
    expected: u32,
    to_host: bool,
    moved: u32,
    status: u8,
    lba: u32,
    left: u32,
    chunk: u32,
    sense: Sense,
    prevent: bool,
    ejected: bool,
    pub counters: Counters,
}

impl<'b, D: Disk> MassStorage<'b, D> {
    /// `buf` holds a transfer's blocks: at least one block, a whole number.
    pub fn new(disk: D, buf: &'b mut [u8]) -> Self {
        let whole = buf.len() / BLOCK * BLOCK;
        assert!(whole >= BLOCK);
        Self {
            disk,
            buf: &mut buf[..whole],
            bot: Bot::Off,
            packet: 64,
            tag: 0,
            expected: 0,
            to_host: false,
            moved: 0,
            status: GOOD,
            lba: 0,
            left: 0,
            chunk: 0,
            sense: NO_SENSE,
            prevent: false,
            ejected: false,
            counters: Counters::default(),
        }
    }

    /// The host ejected the medium (START STOP UNIT with LoEj).
    pub fn ejected(&self) -> bool {
        self.ejected
    }

    /// No command is under way: the device waits for the next one.
    pub fn idle(&self) -> bool {
        matches!(self.bot, Bot::Off | Bot::Command)
    }

    fn wait_command<B: Bus>(&mut self, usb: &mut Usb<B>) {
        self.bot = Bot::Command;
        usb.receive(EP, usize::from(self.packet));
    }

    fn send_status<B: Bus>(&mut self, usb: &mut Usb<B>) {
        let residue = self.expected.saturating_sub(self.moved);
        self.buf[..4].copy_from_slice(&CSW_SIGNATURE.to_le_bytes());
        self.buf[4..8].copy_from_slice(&self.tag.to_le_bytes());
        self.buf[8..12].copy_from_slice(&residue.to_le_bytes());
        self.buf[12] = self.status;
        self.bot = Bot::Status;
        usb.send(EP, 13);
    }

    /// Ends a data stage that moved less than the host expected, or none:
    /// a stalled IN pipe and then the status, or a stalled OUT pipe and
    /// the status at once.
    fn end_short<B: Bus>(&mut self, usb: &mut Usb<B>) {
        if self.moved >= self.expected {
            self.send_status(usb);
        } else if self.to_host {
            usb.stall(IN);
            self.bot = Bot::StatusAfterHalt;
        } else {
            usb.stall(OUT);
            self.send_status(usb);
        }
    }

    fn fail<B: Bus>(&mut self, usb: &mut Usb<B>, sense: Sense) {
        self.sense = sense;
        self.status = FAILED;
        self.end_short(usb);
    }

    fn phase_error<B: Bus>(&mut self, usb: &mut Usb<B>) {
        self.status = PHASE_ERROR;
        self.end_short(usb);
    }

    /// Sends `len` reply bytes from the buffer, as many as the host takes.
    fn reply<B: Bus>(&mut self, usb: &mut Usb<B>, len: usize) {
        if self.expected == 0 || !self.to_host {
            return self.phase_error(usb);
        }
        let len = len.min(self.expected as usize);
        self.moved = len as u32;
        self.bot = Bot::Reply;
        usb.send(EP, len);
    }

    fn command<B: Bus>(&mut self, usb: &mut Usb<B>, len: usize) {
        let b = &self.buf[..CBW_LEN];
        let word = |at: usize| u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
        if len != CBW_LEN || word(0) != CBW_SIGNATURE || b[13] != 0 || !(1..=16).contains(&b[14]) {
            usb.stall(IN);
            usb.stall(OUT);
            self.bot = Bot::Stuck;
            return;
        }
        self.tag = word(4);
        self.expected = word(8);
        self.to_host = b[12] & 0x80 != 0;
        self.moved = 0;
        self.status = GOOD;
        self.counters.commands += 1;
        let mut cb = [0u8; 16];
        cb.copy_from_slice(&b[15..31]);
        let ready = !self.ejected;
        match cb[0] {
            TEST_UNIT_READY if ready => self.end_short(usb),
            REQUEST_SENSE => {
                let Sense(key, asc, ascq) = core::mem::replace(&mut self.sense, NO_SENSE);
                let sense = [
                    0x70, 0, key, 0, 0, 0, 0, 10, 0, 0, 0, 0, asc, ascq, 0, 0, 0, 0,
                ];
                self.buf[..18].copy_from_slice(&sense);
                self.reply(usb, usize::from(cb[4]).min(18));
            }
            INQUIRY_COMMAND if cb[1] & 1 != 0 => self.fail(usb, BAD_FIELD),
            INQUIRY_COMMAND => {
                self.buf[..36].copy_from_slice(&INQUIRY);
                self.reply(usb, usize::from(cb[4]).min(36));
            }
            MODE_SENSE_6 if ready => {
                let protect = if self.disk.writable() { 0 } else { 0x80 };
                self.buf[..4].copy_from_slice(&[3, 0, protect, 0]);
                self.reply(usb, usize::from(cb[4]).min(4));
            }
            START_STOP_UNIT => {
                let (start, eject) = (cb[4] & 1 != 0, cb[4] & 2 != 0);
                if eject && !start && self.prevent {
                    self.fail(usb, REMOVAL_PREVENTED);
                } else {
                    if eject && !start {
                        self.ejected = true;
                    }
                    self.end_short(usb);
                }
            }
            PREVENT_ALLOW => {
                self.prevent = cb[4] & 1 != 0;
                self.end_short(usb);
            }
            READ_CAPACITY_10 if ready => {
                let last = self.disk.blocks().saturating_sub(1);
                self.buf[..4].copy_from_slice(&last.to_be_bytes());
                self.buf[4..8].copy_from_slice(&(BLOCK as u32).to_be_bytes());
                self.reply(usb, 8);
            }
            READ_10 | WRITE_10 if ready => {
                let lba = u32::from_be_bytes([cb[2], cb[3], cb[4], cb[5]]);
                let count = u32::from(u16::from_be_bytes([cb[7], cb[8]]));
                self.transfer(usb, cb[0] == WRITE_10, lba, count);
            }
            TEST_UNIT_READY | MODE_SENSE_6 | READ_CAPACITY_10 | READ_10 | WRITE_10 => {
                self.fail(usb, NOT_PRESENT)
            }
            _ => self.fail(usb, BAD_COMMAND),
        }
    }

    fn transfer<B: Bus>(&mut self, usb: &mut Usb<B>, write: bool, lba: u32, count: u32) {
        let bytes = u64::from(count) * BLOCK as u64;
        if count != 0 && (self.to_host == write || u64::from(self.expected) < bytes) {
            return self.phase_error(usb);
        }
        if u64::from(lba) + u64::from(count) > u64::from(self.disk.blocks()) {
            return self.fail(usb, OUT_OF_RANGE);
        }
        if write && !self.disk.writable() {
            return self.fail(usb, WRITE_PROTECTED);
        }
        self.lba = lba;
        self.left = count;
        if count == 0 {
            self.end_short(usb);
        } else if write {
            self.next_write(usb);
        } else {
            self.next_read(usb);
        }
    }

    fn chunk(&self) -> u32 {
        self.left.min((self.buf.len() / BLOCK) as u32)
    }

    fn next_read<B: Bus>(&mut self, usb: &mut Usb<B>) {
        self.chunk = self.chunk();
        let len = self.chunk as usize * BLOCK;
        if !self.disk.read(self.lba, &mut self.buf[..len]) {
            return self.fail(usb, READ_ERROR);
        }
        self.bot = Bot::Reading;
        usb.send(EP, len);
    }

    fn next_write<B: Bus>(&mut self, usb: &mut Usb<B>) {
        self.chunk = self.chunk();
        self.bot = Bot::Writing;
        usb.receive(EP, self.chunk as usize * BLOCK);
    }

    fn advance(&mut self) {
        self.lba += self.chunk;
        self.left -= self.chunk;
        self.moved += self.chunk * BLOCK as u32;
    }

    fn written<B: Bus>(&mut self, usb: &mut Usb<B>, len: usize) {
        let want = self.chunk as usize * BLOCK;
        if len < want {
            self.moved += len as u32;
            return self.phase_error(usb);
        }
        if !self.disk.write(self.lba, &self.buf[..want]) {
            return self.fail(usb, WRITE_ERROR);
        }
        self.counters.written_blocks += self.chunk;
        self.advance();
        if self.left > 0 {
            self.next_write(usb);
        } else {
            self.end_short(usb);
        }
    }

    fn stop<B: Bus>(&mut self, usb: &mut Usb<B>) {
        usb.abort_in(EP);
        self.wait_command(usb);
    }
}

impl<D: Disk> Function for MassStorage<'_, D> {
    fn descriptor(&self, kind: u8, index: u8, speed: Speed) -> Option<&[u8]> {
        let high = speed == Speed::High;
        Some(match (kind, index) {
            (DEVICE, _) => &DEVICE_DESCRIPTOR,
            (CONFIGURATION, 0) if high => &HIGH_SPEED,
            (CONFIGURATION, 0) => &FULL_SPEED,
            (OTHER_SPEED, 0) if high => &FULL_AS_OTHER,
            (OTHER_SPEED, 0) => &HIGH_AS_OTHER,
            (QUALIFIER, _) => &QUALIFIER_DESCRIPTOR,
            (STRING, 0) => &LANGUAGES,
            (STRING, 1 | 2) => &NAME,
            (STRING, 3) => &SERIAL,
            _ => return None,
        })
    }

    fn configure<B: Bus>(&mut self, usb: &mut Usb<B>, value: u8) -> bool {
        if value != 1 {
            return false;
        }
        self.packet = usb.speed().bulk();
        usb.configure_out(EP, Kind::Bulk, self.packet);
        usb.configure_in(EP, Kind::Bulk, self.packet);
        self.bot = Bot::Command;
        true
    }

    fn deconfigure(&mut self) {
        self.bot = Bot::Off;
    }

    fn request<B: Bus>(
        &mut self,
        usb: &mut Usb<B>,
        setup: &Setup,
        data: &mut [u8],
    ) -> Result<usize, Stall> {
        if setup.recipient() != 1 || setup.index != 0 || self.bot == Bot::Off {
            return Err(Stall);
        }
        match (setup.kind(), setup.request) {
            (1, GET_MAX_LUN) if setup.is_in() => {
                data[0] = 0;
                Ok(1)
            }
            (1, RESET) if !setup.is_in() && setup.length == 0 => {
                self.stop(usb);
                Ok(0)
            }
            (0, device::GET_STATUS) => {
                data[..2].fill(0);
                Ok(2)
            }
            (0, GET_INTERFACE) => {
                data[0] = 0;
                Ok(1)
            }
            (0, SET_INTERFACE) if setup.value == 0 => Ok(0),
            _ => Err(Stall),
        }
    }

    fn in_data(&self, _n: usize) -> &[u8] {
        self.buf
    }

    fn out_buffer(&mut self, _n: usize) -> &mut [u8] {
        self.buf
    }

    fn sent<B: Bus>(&mut self, usb: &mut Usb<B>, _n: usize) {
        match self.bot {
            Bot::Reply => self.end_short(usb),
            Bot::Reading => {
                self.counters.read_blocks += self.chunk;
                self.advance();
                if self.left > 0 {
                    self.next_read(usb);
                } else {
                    self.end_short(usb);
                }
            }
            Bot::Status => self.wait_command(usb),
            _ => {}
        }
    }

    fn received<B: Bus>(&mut self, usb: &mut Usb<B>, _n: usize, len: usize) {
        match self.bot {
            Bot::Command => self.command(usb, len),
            Bot::Writing => self.written(usb, len),
            _ => {}
        }
    }

    fn halt_cleared<B: Bus>(&mut self, usb: &mut Usb<B>, address: u8) {
        match self.bot {
            Bot::Stuck => usb.stall(address),
            Bot::StatusAfterHalt if address == IN => self.send_status(usb),
            _ => {}
        }
    }
}
