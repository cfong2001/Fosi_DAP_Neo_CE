//! The microSD card and the internal eMMC: identification, block reads,
//! card detect, and SD writes behind the `sd-write` feature.
//!
//! Identification is stock's card init (0x0305e9fa) for both drives: CMD0,
//! then CMD8, CMD5 and CMD55 tell an SD card (version 2 or 1) from an MMC
//! device. The SD path is 0x0305f200 and 0x0305f566 (high capacity, 4-bit
//! bus, high speed through CMD6); the MMC path is 0x0305ed20 (sector mode,
//! EXT_CSD, high-speed timing, bus test, 8-bit bus). Where this code
//! departs from stock, the function says so and why.
//!
//! The internal eMMC holds the firmware slots and DAP Sys
//! (ref/analysis/boot_slots.md, storage_stack.md). [`Internal`] has no write
//! path; the only eMMC writes go through [`FirmwareArea`], which reaches
//! the firmware slots and nothing else. Only [`SdCard`] can be built with
//! a general write.

use neo_hal_regs::Bus;

use crate::board::CARD_DETECT;
use crate::clock::MicroDelay;
use crate::gpio::{self, Level};
use crate::mmc::{self, Error, Slot, Source};

pub const BLOCK: usize = 512;

/// ACMD41 and CMD1 attempts before a card counts as dead (stock).
const SD_OCR_TRIES: u32 = 2040;
const MMC_OCR_TRIES: u32 = 8000;
/// Attempts per block transfer before an error is returned.
const TRIES: u32 = 3;

const IF_COND: u32 = 0x1AA;
const SD_OCR_V2: u32 = 0x41FF_8000;
const SD_OCR_V1: u32 = 0x00FF_8000;
const MMC_OCR: u32 = 0x40FF_8000;
const OCR_READY: u32 = 1 << 31;
const OCR_CAPACITY: u32 = 1 << 30;
const STATUS_APP_CMD: u32 = 1 << 5;
const STATUS_SWITCH_ERROR: u32 = 1 << 7;
const STATUS_LOCKED: u32 = 1 << 25;
/// Out of range, address error, CRC, illegal command, card error.
const STATUS_ERRORS: u32 = 1 << 31 | 1 << 30 | 1 << 23 | 1 << 22 | 1 << 19;
/// The RCA this driver gives the eMMC (stock gives 2).
const MMC_RCA: u16 = 2;

/// The default-speed ceiling of an SD card, and stock's high-speed rate.
const SD_DEFAULT_KHZ: u32 = 24_000;
const SD_HIGH_SPEED_KHZ: u32 = 50_000;
const MMC_HIGH_SPEED_KHZ: [u32; 2] = [26_000, 50_000];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// An SD memory card; `version2` when it answered CMD8.
    Sd { version2: bool },
    /// An MMC or eMMC device.
    Mmc,
}

/// An identified card in the transfer state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Card {
    pub slot: Slot,
    pub kind: Kind,
    pub rca: u16,
    /// 512-byte blocks.
    pub blocks: u32,
    /// Block addressing (SDHC, SDXC, eMMC in sector mode); otherwise the
    /// card takes byte addresses.
    pub block_addressed: bool,
    pub width: u8,
    pub khz: u32,
    pub high_speed: bool,
}

impl Card {
    fn rca_argument(&self) -> u32 {
        u32::from(self.rca) << 16
    }

    fn address(&self, lba: u32) -> u32 {
        if self.block_addressed { lba } else { lba << 9 }
    }

    fn check_range(&self, lba: u32, count: usize) -> Result<(), Error> {
        let end = u64::from(lba) + count as u64;
        if count == 0 || end > u64::from(self.blocks) {
            Err(Error::Range)
        } else {
            Ok(())
        }
    }

    /// Reads whole blocks from `lba` into `buf`: CMD17 for one block, CMD18
    /// then CMD12 for more (stock 0x0305dc80). A failed transfer is retried.
    pub fn read(&self, bus: &mut impl Bus, lba: u32, buf: &mut [u8]) -> Result<(), Error> {
        assert!(buf.len().is_multiple_of(BLOCK));
        self.check_range(lba, buf.len() / BLOCK)?;
        let mut result = Err(Error::Busy);
        for _ in 0..TRIES {
            result = self.read_once(bus, lba, buf);
            if result.is_ok() {
                break;
            }
        }
        result
    }

    fn read_once(&self, bus: &mut impl Bus, lba: u32, buf: &mut [u8]) -> Result<(), Error> {
        let address = self.address(lba);
        if buf.len() == BLOCK {
            let status = mmc::read(bus, self.slot, mmc::READ_SINGLE, address, BLOCK as u32, buf)?;
            return card_status(status);
        }
        let read = mmc::read(
            bus,
            self.slot,
            mmc::READ_MULTIPLE,
            address,
            BLOCK as u32,
            buf,
        );
        // Stock stops the transfer after an error too, so the card is back
        // in the transfer state for the retry.
        let stop = mmc::command(bus, self.slot, mmc::STOP_TRANSMISSION, 0);
        card_status(read?)?;
        stop.map(|_| ())
    }
}

fn card_status(status: u32) -> Result<(), Error> {
    if status & STATUS_ERRORS == 0 {
        Ok(())
    } else {
        Err(Error::Card(status))
    }
}

/// Whether a card sits in the slot: card detect is GPIO0.11, low when a
/// card is in (stock 0x03057110).
pub fn present(bus: &mut impl Bus) -> bool {
    gpio::read(bus, CARD_DETECT) == Level::Low
}

/// The microSD card in drive 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SdCard(pub Card);

/// The internal eMMC in drive 1, read only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Internal(pub Card);

impl SdCard {
    /// Brings up drive 0 and identifies the card in it: stock's drive 0
    /// registration (0x03054274) and probe (0x030542e0). Unlike stock, an
    /// empty slot is refused before the card is powered, rather than after
    /// stock's whole command sequence times out.
    pub fn open(bus: &mut impl MicroDelay, source: Source) -> Result<Self, Error> {
        mmc::init(bus, Slot::Card)?;
        if !present(bus) {
            mmc::park(bus, Slot::Card)?;
            return Err(Error::NoCard);
        }
        identify(bus, Slot::Card, source).map(Self)
    }

    /// Powers the card off, as stock's removal (0x030542a2) does.
    pub fn close(self, bus: &mut impl Bus) {
        mmc::power(bus, Slot::Card, false);
    }

    /// Writes whole blocks from `data` at `lba` ([`Card::write`]). Not yet
    /// tested on hardware.
    #[cfg(feature = "sd-write")]
    pub fn write(&self, bus: &mut impl Bus, lba: u32, data: &[u8]) -> Result<(), Error> {
        self.0.write(bus, lba, data)
    }
}

impl Card {
    /// Writes whole blocks from `data` at `lba`: CMD24 for one block, CMD25
    /// then CMD12 for more (stock 0x0305fae4), and waits until the card
    /// has programmed them.
    fn write(&self, bus: &mut impl Bus, lba: u32, data: &[u8]) -> Result<(), Error> {
        assert!(data.len().is_multiple_of(BLOCK));
        self.check_range(lba, data.len() / BLOCK)?;
        let address = self.address(lba);
        if data.len() == BLOCK {
            let status = mmc::write(
                bus,
                self.slot,
                mmc::WRITE_SINGLE,
                address,
                BLOCK as u32,
                data,
            )?;
            return card_status(status);
        }
        let written = mmc::write(
            bus,
            self.slot,
            mmc::WRITE_MULTIPLE,
            address,
            BLOCK as u32,
            data,
        );
        let stop = mmc::command(bus, self.slot, mmc::STOP_TRANSMISSION, 0);
        card_status(written?)?;
        stop.map(|_| ())
    }
}

impl Internal {
    /// Brings up drive 1 with its 8-bit bus and identifies the eMMC: the
    /// registration and card init in stock's device 3 init (0x0305ebe4),
    /// without its ID block scan.
    pub fn open(bus: &mut impl MicroDelay, source: Source) -> Result<Self, Error> {
        mmc::init(bus, Slot::Internal)?;
        identify(bus, Slot::Internal, source).map(Self)
    }
}

/// Stock's card init (0x0305e9fa): power, 1-bit bus at 400 kHz, CMD0, and
/// the CMD8, CMD5 and CMD55 probes that pick the SD or MMC path. A failure
/// powers the card off again.
fn identify(bus: &mut impl MicroDelay, slot: Slot, source: Source) -> Result<Card, Error> {
    mmc::power(bus, slot, true);
    let card = start(bus, slot, source);
    if card.is_err() {
        mmc::power(bus, slot, false);
    }
    card
}

fn start(bus: &mut impl MicroDelay, slot: Slot, source: Source) -> Result<Card, Error> {
    mmc::set_width(bus, slot, 1);
    mmc::set_clock(bus, slot, source, 400)?;
    bus.delay_us(100);
    mmc::command(bus, slot, mmc::GO_IDLE, 0)?;
    bus.delay_us(100);
    let version2 = match mmc::command(bus, slot, mmc::SEND_IF_COND, IF_COND) {
        Ok([echo, ..]) if echo & 0xFFF == IF_COND => true,
        Ok([echo, ..]) => return Err(Error::Card(echo)),
        Err(Error::Timeout) => false,
        Err(error) => return Err(error),
    };
    // Only SDIO cards answer CMD5; this driver has no use for one.
    match mmc::command(bus, slot, mmc::IO_SEND_OP_COND, 0) {
        Err(Error::Timeout) => {}
        Ok([ocr, ..]) => return Err(Error::Card(ocr)),
        Err(error) => return Err(error),
    }
    if version2 {
        return sd(bus, slot, source, true);
    }
    match mmc::command(bus, slot, mmc::APP_CMD, 0) {
        Ok(_) => sd(bus, slot, source, false),
        Err(Error::Timeout) => mmc_device(bus, slot, source),
        Err(error) => Err(error),
    }
}

/// Bits `start..start + size` of a 128-bit register held as RESP0..RESP3.
fn bits(words: &[u32; 4], start: u32, size: u32) -> u32 {
    (0..size).rev().fold(0, |value, bit| {
        let at = start + bit;
        value << 1 | (words[(at / 32) as usize] >> (at % 32) & 1)
    })
}

/// The capacity in 512-byte blocks a CSD gives.
fn csd_blocks(csd: &[u32; 4]) -> u32 {
    if bits(csd, 126, 2) == 1 {
        return (bits(csd, 48, 22) + 1) * 1024;
    }
    let blocks = (bits(csd, 62, 12) + 1) << (bits(csd, 47, 3) + 2);
    let length = bits(csd, 80, 4);
    if length >= 9 {
        blocks << (length - 9)
    } else {
        blocks >> (9 - length)
    }
}

/// The CSD's TRAN_SPEED in kHz. Stock (table 0x0306e314) reads only three
/// bits of the multiplier; this reads all four, which agrees on every
/// rate a card states in practice (25 and 26 MHz).
fn tran_speed_khz(csd: &[u32; 4]) -> u32 {
    const UNIT: [u32; 4] = [10, 100, 1000, 10_000];
    const TENTHS: [u32; 16] = [
        0, 10, 12, 13, 15, 20, 25, 30, 35, 40, 45, 50, 55, 60, 70, 80,
    ];
    let unit = UNIT[bits(csd, 96, 3).min(3) as usize];
    unit * TENTHS[bits(csd, 99, 4) as usize]
}

/// SD identification (stock 0x0305f200).
fn sd(
    bus: &mut impl MicroDelay,
    slot: Slot,
    source: Source,
    version2: bool,
) -> Result<Card, Error> {
    let argument = if version2 { SD_OCR_V2 } else { SD_OCR_V1 };
    let mut ready = None;
    for _ in 0..SD_OCR_TRIES {
        let [status, ..] = mmc::command(bus, slot, mmc::APP_CMD, 0)?;
        if status & STATUS_APP_CMD == 0 {
            continue;
        }
        let [ocr, ..] = mmc::command(bus, slot, mmc::SD_SEND_OP_COND, argument)?;
        if ocr & OCR_READY != 0 {
            ready = Some(ocr);
            break;
        }
    }
    let ocr = ready.ok_or(Error::Timeout)?;
    mmc::command(bus, slot, mmc::ALL_SEND_CID, 0)?;
    let rca = (mmc::command(bus, slot, mmc::RELATIVE_ADDRESS, 0)?[0] >> 16) as u16;
    let csd = mmc::command(bus, slot, mmc::SEND_CSD, u32::from(rca) << 16)?;
    let khz = tran_speed_khz(&csd).min(SD_DEFAULT_KHZ);
    let mut card = Card {
        slot,
        kind: Kind::Sd { version2 },
        rca,
        blocks: csd_blocks(&csd),
        block_addressed: version2 && ocr & OCR_CAPACITY != 0,
        width: 1,
        khz: mmc::set_clock(bus, slot, source, khz)?,
        high_speed: false,
    };
    mmc::command(bus, slot, mmc::SELECT, card.rca_argument())?;
    mmc::command(bus, slot, mmc::SET_BLOCK_LENGTH, BLOCK as u32)?;
    mmc::command(bus, slot, mmc::APP_CMD, card.rca_argument())?;
    // Disconnect the card's pull-up on DAT3, which would fight card detect.
    let [status, ..] = mmc::command(bus, slot, mmc::SET_CLR_CARD_DETECT, 0)?;
    if status & STATUS_LOCKED != 0 {
        return Err(Error::Locked);
    }
    sd_bus(bus, &mut card, source);
    Ok(card)
}

/// The 4-bit bus and high speed (stock 0x0305f566). Each step that fails
/// leaves the card as it was: a narrower or slower card still reads.
fn sd_bus(bus: &mut impl Bus, card: &mut Card, source: Source) {
    let slot = card.slot;
    let app = |bus: &mut _| mmc::command(bus, slot, mmc::APP_CMD, card.rca_argument()).is_ok();
    let mut scr = [0u8; 8];
    if !app(bus) || mmc::read(bus, slot, mmc::SEND_SCR, 0, 8, &mut scr).is_err() {
        return;
    }
    if slot.width() >= 4
        && scr[1] & 4 != 0
        && app(bus)
        && mmc::command(bus, slot, mmc::SD_SET_BUS_WIDTH, 2).is_ok()
    {
        mmc::set_width(bus, slot, 4);
        // Stock reads the SCR again to prove the wide bus.
        if app(bus) && mmc::read(bus, slot, mmc::SEND_SCR, 0, 8, &mut scr).is_ok() {
            card.width = 4;
        } else if app(bus) && mmc::command(bus, slot, mmc::SD_SET_BUS_WIDTH, 0).is_ok() {
            mmc::set_width(bus, slot, 1);
        }
    }
    // SD_SPEC 1 (version 1.10) and later have CMD6.
    if !matches!(scr[0] & 0xF, 1 | 2) {
        return;
    }
    if sd_switch(bus, slot, false)
        && sd_switch(bus, slot, true)
        && let Ok(khz) = mmc::set_clock(bus, slot, source, SD_HIGH_SPEED_KHZ)
    {
        card.khz = khz;
        card.high_speed = true;
    }
}

/// CMD6 for high speed in function group 1, checking (`set` false) or
/// switching. True when the card offers it, is not busy with it and
/// reports no group in error. Stock reads the busy flag one byte early
/// (status byte 28, not 29); this reads the one the SD specification names.
fn sd_switch(bus: &mut impl Bus, slot: Slot, set: bool) -> bool {
    let mut status = [0u8; 64];
    let argument = 0x00FF_FFF1 | u32::from(set) << 31;
    if mmc::read(bus, slot, mmc::SD_SWITCH, argument, 64, &mut status).is_err() {
        return false;
    }
    let chosen = status[16] & 0xF == 1;
    if set {
        // Groups 6 to 2 must not report an error (0xF) either.
        let groups = [
            status[14] >> 4,
            status[14] & 0xF,
            status[15] >> 4,
            status[15] & 0xF,
            status[16] >> 4,
        ];
        return chosen && !groups.contains(&0xF);
    }
    let offered = status[13] & 1 << 1 != 0;
    let busy = match status[17] {
        0 => false,
        1 => status[29] & 1 << 1 != 0,
        _ => true,
    };
    offered && chosen && !busy
}

/// MMC identification (stock 0x0305ed20).
fn mmc_device(bus: &mut impl MicroDelay, slot: Slot, source: Source) -> Result<Card, Error> {
    let mut ready = None;
    for _ in 0..MMC_OCR_TRIES {
        let [ocr, ..] = mmc::command(bus, slot, mmc::MMC_SEND_OP_COND, MMC_OCR)?;
        if ocr & OCR_READY != 0 {
            ready = Some(ocr);
            break;
        }
    }
    let ocr = ready.ok_or(Error::Timeout)?;
    let rca = u32::from(MMC_RCA) << 16;
    mmc::command(bus, slot, mmc::ALL_SEND_CID, 0)?;
    mmc::command(bus, slot, mmc::RELATIVE_ADDRESS, rca)?;
    let csd = mmc::command(bus, slot, mmc::SEND_CSD, rca)?;
    // Stock runs the bus at 48 MHz from here, before high-speed timing is
    // on; this keeps the CSD's legacy rate, at most 26 MHz, until then.
    let mut card = Card {
        slot,
        kind: Kind::Mmc,
        rca: MMC_RCA,
        blocks: csd_blocks(&csd),
        block_addressed: ocr & OCR_CAPACITY != 0,
        width: 1,
        khz: mmc::set_clock(bus, slot, source, tran_speed_khz(&csd))?,
        high_speed: false,
    };
    mmc::command(bus, slot, mmc::SELECT, rca)?;
    mmc::command(bus, slot, mmc::SET_BLOCK_LENGTH, BLOCK as u32)?;
    if bits(&csd, 122, 4) < 4 {
        return Ok(card);
    }
    let mut ext_csd = [0u8; BLOCK];
    mmc::read(
        bus,
        slot,
        mmc::MMC_SEND_EXT_CSD,
        0,
        BLOCK as u32,
        &mut ext_csd,
    )?;
    let sectors = u32::from_le_bytes([ext_csd[212], ext_csd[213], ext_csd[214], ext_csd[215]]);
    if sectors != 0 {
        card.blocks = sectors;
    }
    let card_type = ext_csd[196];
    if card_type & 3 != 0 && mmc_switch(bus, slot, 185, 1) {
        // Stock asks 48 MHz of a 26 MHz-only device; this keeps to 26.
        let khz = MMC_HIGH_SPEED_KHZ[usize::from(card_type & 2 != 0)];
        if let Ok(khz) = mmc::set_clock(bus, slot, source, khz) {
            card.khz = khz;
            card.high_speed = true;
        }
    }
    card.width = mmc_width(bus, slot);
    Ok(card)
}

/// CMD6 writing `value` to EXT_CSD byte `index`, then CMD13; true when
/// neither reports a switch error.
fn mmc_switch(bus: &mut impl Bus, slot: Slot, index: u32, value: u32) -> bool {
    let argument = 3 << 24 | index << 16 | value << 8;
    let ok = |result: Result<[u32; 4], Error>| matches!(result, Ok([s, ..]) if s & STATUS_SWITCH_ERROR == 0);
    ok(mmc::command(bus, slot, mmc::MMC_SWITCH, argument))
        && ok(mmc::command(
            bus,
            slot,
            mmc::MMC_SEND_STATUS,
            u32::from(MMC_RCA) << 16,
        ))
}

/// The widest bus that passes the bus test (CMD19, CMD14), switched on
/// with BUS_WIDTH. The test writes only the device's test buffer, never
/// its storage. Stock tests only the slot's widest bus and leaves the host
/// at that width when the test fails; this falls back to 4 bits, then 1.
fn mmc_width(bus: &mut impl Bus, slot: Slot) -> u8 {
    /// Bus bits, BUS_WIDTH code, the pattern sent and the start of the
    /// inverted answer (stock 0x0305f05e and 0x0305f176).
    const TESTS: [(u8, u32, &[u8], &[u8]); 2] = [
        (
            8,
            2,
            &[0x55, 0xAA, 0x55, 0xAA, 0x55, 0xAA, 0x55, 0xAA],
            &[0xAA, 0x55],
        ),
        (4, 1, &[0x5A; 4], &[0xA5]),
    ];
    for (bits, code, pattern, answer) in TESTS {
        if bits > slot.width() {
            continue;
        }
        mmc::set_width(bus, slot, bits);
        let block = pattern.len() as u32;
        let mut echo = [0u8; 4];
        let passed = mmc::write(bus, slot, mmc::MMC_BUS_TEST_W, 0, block, pattern).is_ok()
            && mmc::read(bus, slot, mmc::MMC_BUS_TEST_R, 0, 4, &mut echo).is_ok()
            && echo.starts_with(answer);
        if passed && mmc_switch(bus, slot, 183, code) {
            return bits;
        }
    }
    mmc::set_width(bus, slot, 1);
    1
}

/// Card detect with a settling window: a change counts once the pin has
/// held its new level for the whole window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Detect {
    present: bool,
    held_ms: u32,
}

/// Contacts bounce as a card slides in; removal needs no wait, since the
/// card is gone either way.
pub const INSERTION_MS: u32 = 250;
pub const REMOVAL_MS: u32 = 0;

impl Detect {
    pub const fn new(present: bool) -> Self {
        Self {
            present,
            held_ms: 0,
        }
    }

    pub const fn present(self) -> bool {
        self.present
    }

    /// Feeds one reading taken `elapsed_ms` after the last; returns the new
    /// state when it changes.
    pub fn update(&mut self, level: bool, elapsed_ms: u32) -> Option<bool> {
        if level == self.present {
            self.held_ms = 0;
            return None;
        }
        self.held_ms += elapsed_ms;
        if self.held_ms < if level { INSERTION_MS } else { REMOVAL_MS } {
            return None;
        }
        *self = Self::new(level);
        Some(level)
    }
}

/// The eMMC's firmware area, device 3's subdevice 0: `sectors` blocks from
/// eMMC block 0x2000, which hold both firmware slots. Sector `n` here is
/// device-3 sector `n`. Reads and writes outside it fail with
/// [`Error::Range`], so DAP Sys and the ID block are out of its reach.
/// Stock writes this area only from its installer, with device 3's
/// medium type set to `NAND` (module 8 0x0307e53c, device-3 write
/// 0x0305fc46); crates/update runs that installer through it.
#[derive(Clone, Copy, Debug)]
pub struct FirmwareArea<B> {
    drive: Drive<B>,
    sectors: u32,
}

impl<B: Bus> FirmwareArea<B> {
    pub fn new(internal: Internal, bus: B, sectors: u32) -> Self {
        Self {
            drive: Drive {
                bus,
                card: internal.0,
            },
            sectors,
        }
    }

    pub fn sectors(&self) -> u32 {
        self.sectors
    }

    fn lba(&self, sector: u32, len: usize) -> Result<u32, Error> {
        let end = u64::from(sector) + (len / BLOCK) as u64;
        if !len.is_multiple_of(BLOCK) || end > u64::from(self.sectors) {
            return Err(Error::Range);
        }
        Ok(sector + crate::package::DEVICE3_SECTORS as u32)
    }

    pub fn read(&mut self, sector: u32, buf: &mut [u8]) -> Result<(), Error> {
        let lba = self.lba(sector, buf.len())?;
        self.drive.card.read(&mut self.drive.bus, lba, buf)
    }

    pub fn write(&mut self, sector: u32, data: &[u8]) -> Result<(), Error> {
        let lba = self.lba(sector, data.len())?;
        self.drive.card.write(&mut self.drive.bus, lba, data)
    }
}

/// A card and the bus that reaches it, as a block device for neo-fs.
#[derive(Clone, Copy, Debug)]
pub struct Drive<B> {
    pub bus: B,
    pub card: Card,
}

impl<B: Bus> neo_fs::BlockDevice for Drive<B> {
    type Error = Error;

    fn read(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), Error> {
        let lba = u32::try_from(lba).map_err(|_| Error::Range)?;
        self.card.read(&mut self.bus, lba, buf)
    }
}

/// Writes reach the microSD card only: a drive over the eMMC refuses
/// them, so its one write path stays [`FirmwareArea`].
#[cfg(feature = "sd-write")]
impl<B: Bus> neo_fs::BlockWrite for Drive<B> {
    fn write(&mut self, lba: u64, buf: &[u8]) -> Result<(), Error> {
        let lba = u32::try_from(lba).map_err(|_| Error::Range)?;
        if self.card.slot != Slot::Card {
            return Err(Error::Range);
        }
        self.card.write(&mut self.bus, lba, buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csd_capacity_and_speed() {
        // CSD 2.0: C_SIZE 63 gives 64 x 1024 blocks; TRAN_SPEED 0x32 is 25 MHz.
        let csd = [
            0x0A40_0002,
            0x003F_0000 | 0x7F << 7,
            0x5B59_0000,
            0x400E_0032,
        ];
        assert_eq!(csd_blocks(&csd), 64 * 1024);
        assert_eq!(tran_speed_khz(&csd), 25_000);
        // CSD 1.0: C_SIZE 0xFFF, C_SIZE_MULT 7, READ_BL_LEN 9: 2 GiB less one.
        let mut v1 = [0u32; 4];
        v1[1] = 0xC000_0000 | 0x7 << 15;
        v1[2] = 0x3FF | 9 << 16;
        v1[3] = 0x2A;
        assert_eq!(csd_blocks(&v1), 4096 * 512);
        assert_eq!(tran_speed_khz(&v1), 20_000);
    }

    #[test]
    fn detect_waits_for_insertion_only() {
        let mut detect = Detect::new(false);
        assert_eq!(detect.update(true, INSERTION_MS - 1), None);
        assert_eq!(detect.update(false, 1), None);
        assert_eq!(detect.update(true, INSERTION_MS), Some(true));
        assert_eq!(detect.update(false, 1), Some(false));
        assert!(!detect.present());
    }
}
