//! The two Synopsys DesignWare MMC host controllers, driven by polling.
//!
//! Drive 0 at 0x60020000 serves the microSD slot and drive 1 at 0x60030000
//! the internal eMMC (ref/analysis/storage_stack.md). Bring-up, clocking and
//! the command encoding follow stock module 0: config init 0x0305f96e,
//! controller init 0x0305f8d0, clock setup 0x0305e21c and the command
//! engine 0x0305e390, whose command descriptors are this controller's CMD
//! register. `tests/stock_storage.rs` checks the register writes against
//! stock's, recorded by `tests/stock_storage.py`.
//!
//! Stock waits for an interrupt that its handler (0x0305e128) raises and
//! moves the receive FIFO from that handler. This driver polls the raw
//! interrupt status and moves the FIFO itself, so it makes no interrupt
//! registration and no NVIC line is enabled. It keeps stock's interrupt
//! mask and enable bit, which only route the controller's request line.

use core::sync::atomic::{AtomicU32, Ordering};

use neo_hal_regs::{Bus, Reg, cru, grf, masked_write, sdmmc};

use crate::clock::{self, Clocks, Line, MicroDelay};

/// One controller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    /// Drive 0: the microSD slot, a 4-bit bus on GPIO1.5 to GPIO1.10.
    Card,
    /// Drive 1: the internal eMMC, an 8-bit bus on GPIO0.0 to GPIO0.10.
    Internal,
}

/// Errors from the controller or the card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The slot is empty (card detect is high).
    NoCard,
    /// The card did not answer a command.
    Timeout,
    /// The response or a data block failed its CRC.
    Crc,
    /// A data transfer did not complete or the FIFO misbehaved; the raw
    /// interrupt status is kept.
    Data(u32),
    /// The controller or the card stayed busy.
    Busy,
    /// The card answered with error bits set in its status, or a value
    /// this driver does not accept (an unknown OCR or a failed switch).
    Card(u32),
    /// The card is password locked.
    Locked,
    /// The block range is outside the card.
    Range,
}

/// A command as the CMD register holds it, which is also stock's command
/// descriptor; [`BUSY`] is stock's extra bit for an R1b response.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Command(u32);

pub const RESPONSE: u32 = 1 << 6;
pub const LONG: u32 = 1 << 7;
pub const CRC: u32 = 1 << 8;
pub const DATA: u32 = 1 << 9;
pub const WRITE: u32 = 1 << 10;
/// Wait for the previous data transfer before sending.
pub const WAIT: u32 = 1 << 13;
pub const STOP: u32 = 1 << 14;
/// Send the 80 initialisation clocks first.
pub const INIT: u32 = 1 << 15;
/// Not a CMD bit: wait for the card's busy signal after the response.
pub const BUSY: u32 = 1 << 16;

const R1: u32 = RESPONSE | CRC | WAIT;

impl Command {
    pub const fn new(index: u8, flags: u32) -> Self {
        Self(index as u32 | flags)
    }

    pub const fn index(self) -> u8 {
        (self.0 & 0x3F) as u8
    }

    pub const fn has(self, flag: u32) -> bool {
        self.0 & flag == flag
    }
}

// Stock's descriptors, by name (SD and MMC share the numbers below 8).
pub const GO_IDLE: Command = Command::new(0, INIT | CRC);
pub const MMC_SEND_OP_COND: Command = Command::new(1, RESPONSE | WAIT);
pub const ALL_SEND_CID: Command = Command::new(2, R1 | LONG);
pub const RELATIVE_ADDRESS: Command = Command::new(3, R1);
pub const IO_SEND_OP_COND: Command = Command::new(5, RESPONSE | WAIT);
pub const SD_SET_BUS_WIDTH: Command = Command::new(6, R1);
pub const SD_SWITCH: Command = Command::new(6, R1 | DATA);
pub const MMC_SWITCH: Command = Command::new(6, R1 | BUSY);
pub const SELECT: Command = Command::new(7, R1 | BUSY);
pub const SEND_IF_COND: Command = Command::new(8, R1);
pub const MMC_SEND_EXT_CSD: Command = Command::new(8, R1 | DATA);
pub const SEND_CSD: Command = Command::new(9, R1 | LONG);
pub const STOP_TRANSMISSION: Command = Command::new(12, RESPONSE | CRC | STOP);
pub const MMC_SEND_STATUS: Command = Command::new(13, RESPONSE | CRC);
pub const SEND_STATUS: Command = Command::new(13, R1);
pub const MMC_BUS_TEST_R: Command = Command::new(14, R1 | DATA);
pub const SET_BLOCK_LENGTH: Command = Command::new(16, R1);
pub const READ_SINGLE: Command = Command::new(17, R1 | DATA);
pub const READ_MULTIPLE: Command = Command::new(18, R1 | DATA);
pub const MMC_BUS_TEST_W: Command = Command::new(19, R1 | DATA | WRITE);
pub const WRITE_SINGLE: Command = Command::new(24, R1 | DATA | WRITE);
pub const WRITE_MULTIPLE: Command = Command::new(25, R1 | DATA | WRITE);
pub const SD_SEND_OP_COND: Command = Command::new(41, RESPONSE | WAIT);
pub const SET_CLR_CARD_DETECT: Command = Command::new(42, R1);
pub const SEND_SCR: Command = Command::new(51, R1 | DATA);
pub const APP_CMD: Command = Command::new(55, R1);

const START: u32 = 1 << 31;
const USE_HOLD: u32 = 1 << 29;
const UPDATE_CLOCK: u32 = START | 1 << 21 | WAIT;

// RINTSTS bits.
const RESPONSE_ERROR: u32 = 1 << 1;
const COMMAND_DONE: u32 = 1 << 2;
const DATA_OVER: u32 = 1 << 3;
const RESPONSE_CRC: u32 = 1 << 6;
const RESPONSE_TIMEOUT: u32 = 1 << 8;
/// Data CRC, read timeout, starvation, FIFO overrun, start bit and end bit.
const DATA_ERRORS: u32 = 1 << 7 | 1 << 9 | 1 << 10 | 1 << 11 | 1 << 13 | 1 << 15;
const ALL: u32 = u32::MAX;

// STATUS bits.
const FIFO_EMPTY: u32 = 1 << 2;
const DATA_BUSY: u32 = 1 << 9;
const FIFO_COUNT_SHIFT: u32 = 17;
const FIFO_COUNT_MASK: u32 = 0x1FFF;

const CTRL_RESET_ALL: u32 = 7;
const CTRL_FIFO_RESET: u32 = 2;
const CTRL_INT_ENABLE: u32 = 1 << 4;
/// RX watermark 15 and TX watermark 16 words, bursts of 16 (stock).
const FIFOTH: u32 = 0x300F_0010;
/// Data timeout 0xFFFFFF card clocks, response timeout 0x40.
const TMOUT: u32 = 0xFFFF_FF40;
/// Command done, data over, both FIFO watermarks, overrun, start bit error.
const INTMASK: u32 = 0x283C;
const CLKENA_ON: u32 = 0x0001_0001;

/// Polls of a register before a wait gives up. Every wait here is also
/// bounded by the controller's own response and data timeouts; these
/// counts only stop a dead controller from hanging the core.
const START_POLLS: u32 = 50_000;
const RESET_POLLS: u32 = 1_000;
const COMMAND_POLLS: u32 = 1_000_000;
const DATA_POLLS: u32 = 10_000_000;
const BUSY_POLLS: u32 = 5_000_000;

const CRYSTAL_KHZ: u32 = 24_000;
/// The system core must reach this before stock clocks the card from the
/// PLL rather than the crystal (0x0305e8e4).
const SYSTEM_MIN_HZ: u32 = 24_000_000;

/// Where the card clock comes from: the 24 MHz crystal, or the PLL at the
/// given rate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Crystal,
    Pll(u32),
}

impl Source {
    /// Stock's choice (0x0305e8e4): the PLL, at the rate its clock record
    /// holds, once the system core runs at 24 MHz or more.
    pub const fn for_clocks(clocks: &Clocks) -> Self {
        if clocks.system_hz >= SYSTEM_MIN_HZ {
            Self::Pll(clocks.pll_hz)
        } else {
            Self::Crystal
        }
    }

    fn khz(self) -> u32 {
        match self {
            Self::Crystal => CRYSTAL_KHZ,
            Self::Pll(hz) => hz / 1000,
        }
    }
}

/// The CRU divider (1 to 32) and the controller's CLKDIV for a card clock
/// at most `khz`, as stock computes them (0x0305e21c): the CRU divider
/// rounds up to even, then CLKDIV takes the rest.
pub fn dividers(source_khz: u32, khz: u32) -> (u32, u32) {
    let even = |n: u32| if n % 2 == 1 && n != 1 { n + 1 } else { n };
    let cru = even(source_khz.div_ceil(khz)).min(32);
    let rest = even((source_khz / cru).div_ceil(khz));
    (cru, rest / 2)
}

/// The card clock those dividers give, in kHz.
pub fn card_khz(source_khz: u32, (cru, clkdiv): (u32, u32)) -> u32 {
    source_khz / cru / if clkdiv == 0 { 1 } else { 2 * clkdiv }
}

const SDMMC: u32 = 0x6002_0000;

/// Clock gates and resets, per slot (stock 0x0305fa54).
const CARD_BUS_GATE: Line = Line(0x18);
const CARD_CLOCK_GATE: Line = Line(0x6B);
const INTERNAL_BUS_GATE: Line = Line(0x19);
const INTERNAL_CLOCK_GATE: Line = Line(0x6C);
/// Stock releases this line for both controllers. NeoPod's SD driver
/// releases 0x12 instead; both boot, so the slot's own line is already
/// out of reset.
const RESET: Line = Line(0x11);

impl Slot {
    const fn base(self) -> u32 {
        match self {
            Self::Card => SDMMC,
            Self::Internal => 0x6003_0000,
        }
    }

    /// This controller's register at `reg`'s offset in SDMMC.
    pub const fn reg(self, reg: Reg) -> Reg {
        Reg::at(self.base() + reg.address() - SDMMC)
    }

    const fn bus_gate(self) -> Line {
        match self {
            Self::Card => CARD_BUS_GATE,
            Self::Internal => INTERNAL_BUS_GATE,
        }
    }

    /// The bus widths the slot is wired for.
    pub const fn width(self) -> u8 {
        match self {
            Self::Card => 4,
            Self::Internal => 8,
        }
    }

    fn read(self, bus: &mut impl Bus, reg: Reg) -> u32 {
        bus.read(self.reg(reg))
    }

    fn write(self, bus: &mut impl Bus, reg: Reg, value: u32) {
        bus.write(self.reg(reg), value);
    }

    /// Polls `reg` until `done` holds, at most `polls` times.
    fn poll(self, bus: &mut impl Bus, reg: Reg, polls: u32, done: impl Fn(u32) -> bool) -> bool {
        (0..polls).any(|_| done(self.read(bus, reg)))
    }
}

/// Clocks, pin mux and controller setup: stock's config init (0x0305f96e)
/// and controller init (0x0305f8d0), in stock's order.
pub fn init(bus: &mut impl MicroDelay, slot: Slot) -> Result<(), Error> {
    match slot {
        Slot::Card => {
            clock::gate(bus, CARD_BUS_GATE, true);
            clock::gate(bus, CARD_CLOCK_GATE, true);
            clock::reset_settled(bus, RESET, false);
            bus.write(cru::CLKSEL7, masked_write(0x9F, 0x9F));
            bus.write(grf::GPIO1_IOMUX[0], 0xFC00_5400);
            bus.write(grf::GPIO1_IOMUX[1], 0x003F_0015);
            bus.delay_us(2);
        }
        Slot::Internal => {
            clock::gate(bus, INTERNAL_BUS_GATE, true);
            clock::gate(bus, INTERNAL_CLOCK_GATE, true);
            clock::reset_settled(bus, RESET, false);
            bus.write(cru::CLKSEL7, masked_write(0x9F00, 0x9F00));
            bus.write(grf::GPIO0_IOMUX[0], 0xFFFF_5555);
            bus.write(grf::GPIO0_IOMUX[1], 0x003F_0015);
            bus.write(grf::GPIO1_IOMUX[1], 0x00C0_0040);
        }
    }
    clock::gate(bus, slot.bus_gate(), true);
    bus.delay_us(10);
    slot.write(bus, sdmmc::CTRL, CTRL_RESET_ALL);
    if !slot.poll(bus, sdmmc::CTRL, RESET_POLLS, |v| v & CTRL_RESET_ALL == 0) {
        clock::gate(bus, slot.bus_gate(), false);
        return Err(Error::Busy);
    }
    slot.write(bus, sdmmc::FIFOTH, FIFOTH);
    slot.write(bus, sdmmc::CTYPE, 0);
    slot.write(bus, sdmmc::CLKSRC, 0);
    slot.write(bus, sdmmc::DEBNCE, 25 * CRYSTAL_KHZ);
    slot.write(bus, sdmmc::TMOUT, TMOUT);
    slot.write(bus, sdmmc::RINTSTS, ALL);
    slot.write(bus, sdmmc::INTMASK, INTMASK);
    slot.write(bus, sdmmc::CTRL, CTRL_INT_ENABLE);
    Ok(())
}

/// Card power and the controller's bus clock (stock 0x0305e318).
pub fn power(bus: &mut impl Bus, slot: Slot, on: bool) {
    if on {
        clock::gate(bus, slot.bus_gate(), true);
        slot.write(bus, sdmmc::PWREN, 1);
    } else {
        slot.write(bus, sdmmc::PWREN, 0);
        clock::gate(bus, slot.bus_gate(), false);
    }
}

/// Sets the host's bus width: 1, 4 or 8 bits (stock 0x0305f88c).
pub fn set_width(bus: &mut impl Bus, slot: Slot, bits: u8) {
    let ctype = match bits {
        8 => 0x1_0000,
        4 => 1,
        _ => 0,
    };
    slot.write(bus, sdmmc::CTYPE, ctype);
}

fn update_clock(bus: &mut impl Bus, slot: Slot) -> Result<(), Error> {
    slot.write(bus, sdmmc::CMD, UPDATE_CLOCK);
    if slot.poll(bus, sdmmc::CMD, START_POLLS, |v| v & START == 0) {
        Ok(())
    } else {
        Err(Error::Busy)
    }
}

/// Stops the card clock and starts it again at most `khz`; returns the
/// rate it runs at (stock 0x0305e21c).
pub fn set_clock(bus: &mut impl Bus, slot: Slot, source: Source, khz: u32) -> Result<u32, Error> {
    TARGET_KHZ[slot as usize].store(khz, Ordering::Relaxed);
    let source = match PLL_KHZ.load(Ordering::Relaxed) {
        0 => source,
        pll_khz => Source::Pll(pll_khz * 1000),
    };
    let source_khz = source.khz();
    let (cru_div, clkdiv) = dividers(source_khz, khz);
    slot.write(bus, sdmmc::CLKENA, 0);
    update_clock(bus, slot)?;
    slot.write(bus, sdmmc::CLKDIV, clkdiv);
    update_clock(bus, slot)?;
    let crystal = matches!(source, Source::Crystal) as u32;
    let word = match slot {
        Slot::Card => masked_write(0x9F, (cru_div - 1) | crystal << 7),
        Slot::Internal => masked_write(0x9F00, (cru_div - 1) << 8 | crystal << 15),
    };
    bus.write(cru::CLKSEL7, word);
    slot.write(bus, sdmmc::CLKENA, CLKENA_ON);
    update_clock(bus, slot)?;
    Ok(card_khz(source_khz, (cru_div, clkdiv)))
}

/// Each slot's card clock as last asked of [`set_clock`], in kHz; 0 for a
/// slot parked or never clocked.
static TARGET_KHZ: [AtomicU32; 2] = [AtomicU32::new(0), AtomicU32::new(0)];
/// The PLL's rate since the last [`retime`], in kHz, which [`set_clock`]
/// then uses whatever source it is given; 0 before any.
static PLL_KHZ: AtomicU32 = AtomicU32::new(0);

/// Clocks every slot that has a card clock again from the PLL at
/// `pll_hz`, at the rate last asked for it, and every [`set_clock`] after
/// that from there too: around a change of the PLL (unit 4p). The cards
/// must be idle.
pub fn retime(bus: &mut impl Bus, pll_hz: u32) {
    PLL_KHZ.store(pll_hz / 1000, Ordering::Relaxed);
    for slot in [Slot::Card, Slot::Internal] {
        let khz = TARGET_KHZ[slot as usize].load(Ordering::Relaxed);
        if khz != 0 {
            let _ = set_clock(bus, slot, Source::Pll(pll_hz), khz);
        }
    }
}

/// Stops the card clock and the controller's bus clock, as stock leaves
/// an empty slot (0x0305f9e4).
pub fn park(bus: &mut impl Bus, slot: Slot) -> Result<(), Error> {
    TARGET_KHZ[slot as usize].store(0, Ordering::Relaxed);
    slot.write(bus, sdmmc::CLKENA, 0);
    let stopped = update_clock(bus, slot);
    clock::gate(bus, slot.bus_gate(), false);
    stopped
}

fn wait_not_busy(bus: &mut impl Bus, slot: Slot) -> Result<(), Error> {
    if slot.poll(bus, sdmmc::STATUS, BUSY_POLLS, |v| v & DATA_BUSY == 0) {
        Ok(())
    } else {
        Err(Error::Busy)
    }
}

/// A transfer: `bytes` in all, in blocks of `block` bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Shape {
    block: u32,
    bytes: u32,
}

/// Sends a command and waits for its response (stock 0x0305e390). With
/// `data`, BLKSIZ and BYTCNT are set first; with `fill`, the FIFO is
/// loaded before the command, as stock loads a write.
fn send(
    bus: &mut impl Bus,
    slot: Slot,
    command: Command,
    argument: u32,
    data: Option<Shape>,
    fill: &[u8],
) -> Result<[u32; 4], Error> {
    if command.has(WAIT) {
        wait_not_busy(bus, slot)?;
    }
    if slot.read(bus, sdmmc::CMD) & START != 0 {
        return Err(Error::Busy);
    }
    if !command.has(STOP) && slot.read(bus, sdmmc::STATUS) & FIFO_EMPTY == 0 {
        let ctrl = slot.read(bus, sdmmc::CTRL);
        slot.write(bus, sdmmc::CTRL, ctrl | CTRL_FIFO_RESET);
        if !slot.poll(bus, sdmmc::CTRL, START_POLLS, |v| v & CTRL_FIFO_RESET == 0) {
            return Err(Error::Busy);
        }
    }
    for word in fill.chunks(4).take(32) {
        slot.write(bus, sdmmc::FIFO, word_of(word));
    }
    if let Some(shape) = data {
        slot.write(bus, sdmmc::BLKSIZ, shape.block);
        slot.write(bus, sdmmc::BYTCNT, shape.bytes);
    }
    slot.write(bus, sdmmc::CMDARG, argument);
    slot.write(bus, sdmmc::CMD, (command.0 & !BUSY) | START | USE_HOLD);
    if !slot.poll(bus, sdmmc::CMD, START_POLLS, |v| v & START == 0) {
        return Err(Error::Busy);
    }
    if !slot.poll(bus, sdmmc::RINTSTS, COMMAND_POLLS, |v| {
        v & COMMAND_DONE != 0
    }) {
        return Err(Error::Timeout);
    }
    let status = slot.read(bus, sdmmc::RINTSTS);
    let crc = if command.has(CRC) { RESPONSE_CRC } else { 0 };
    let failed = status & (RESPONSE_TIMEOUT | RESPONSE_ERROR | crc);
    if failed != 0 {
        slot.write(bus, sdmmc::RINTSTS, ALL);
        return Err(if failed & RESPONSE_TIMEOUT != 0 {
            Error::Timeout
        } else {
            Error::Crc
        });
    }
    slot.write(bus, sdmmc::RINTSTS, COMMAND_DONE);
    let mut response = [slot.read(bus, sdmmc::RESP[0]), 0, 0, 0];
    if command.has(LONG) {
        for (i, word) in response.iter_mut().enumerate().skip(1) {
            *word = slot.read(bus, sdmmc::RESP[i]);
        }
    }
    if command.has(BUSY) {
        wait_not_busy(bus, slot)?;
    }
    Ok(response)
}

fn word_of(bytes: &[u8]) -> u32 {
    if let Ok(whole) = <[u8; 4]>::try_from(bytes) {
        return u32::from_le_bytes(whole);
    }
    let mut word = [0; 4];
    word[..bytes.len()].copy_from_slice(bytes);
    u32::from_le_bytes(word)
}

/// Sends a command with no data; returns its response words.
pub fn command(
    bus: &mut impl Bus,
    slot: Slot,
    command: Command,
    argument: u32,
) -> Result<[u32; 4], Error> {
    let response = send(bus, slot, command, argument, None, &[]);
    if response.is_ok() {
        slot.write(bus, sdmmc::RINTSTS, ALL);
    }
    response
}

fn data_error(bus: &mut impl Bus, slot: Slot) -> Option<Error> {
    let status = slot.read(bus, sdmmc::RINTSTS);
    if status & DATA_ERRORS == 0 {
        return None;
    }
    slot.write(bus, sdmmc::RINTSTS, ALL);
    Some(if status & 1 << 7 != 0 {
        Error::Crc
    } else {
        Error::Data(status)
    })
}

fn wait_data_over(bus: &mut impl Bus, slot: Slot) -> Result<(), Error> {
    for _ in 0..DATA_POLLS {
        if let Some(error) = data_error(bus, slot) {
            return Err(error);
        }
        if slot.read(bus, sdmmc::RINTSTS) & DATA_OVER != 0 {
            slot.write(bus, sdmmc::RINTSTS, ALL);
            return Ok(());
        }
    }
    Err(Error::Data(slot.read(bus, sdmmc::RINTSTS)))
}

/// Sends a command that reads `buf.len()` bytes in blocks of `block`
/// bytes and drains the FIFO into `buf`; returns the response.
pub fn read(
    bus: &mut impl Bus,
    slot: Slot,
    command: Command,
    argument: u32,
    block: u32,
    buf: &mut [u8],
) -> Result<u32, Error> {
    let shape = Shape {
        block,
        bytes: buf.len() as u32,
    };
    let response = send(bus, slot, command, argument, Some(shape), &[])?[0];
    // The whole words, then the last one if it is short.
    let (whole, short) = buf.as_chunks_mut::<4>();
    let mut pending = whole.len() + usize::from(!short.is_empty());
    let mut words = whole.iter_mut();
    let (status, fifo) = (slot.reg(sdmmc::STATUS), slot.reg(sdmmc::FIFO));
    let mut polls = 0;
    while pending > 0 {
        if let Some(error) = data_error(bus, slot) {
            return Err(error);
        }
        let count = bus.read(status) >> FIFO_COUNT_SHIFT & FIFO_COUNT_MASK;
        let take = count.min(pending as u32) as usize;
        for _ in 0..take {
            let word = bus.read(fifo).to_le_bytes();
            match words.next() {
                Some(out) => *out = word,
                None => short.copy_from_slice(&word[..short.len()]),
            }
        }
        pending -= take;
        polls += 1;
        if polls > DATA_POLLS {
            return Err(Error::Data(slot.read(bus, sdmmc::RINTSTS)));
        }
    }
    wait_data_over(bus, slot)?;
    Ok(response)
}

/// Sends a command that writes `data` in blocks of `block` bytes, feeding
/// the FIFO; returns the response. Stock loads the first 32 words before
/// the command and the rest as the FIFO drains.
pub fn write(
    bus: &mut impl Bus,
    slot: Slot,
    command: Command,
    argument: u32,
    block: u32,
    data: &[u8],
) -> Result<u32, Error> {
    let shape = Shape {
        block,
        bytes: data.len() as u32,
    };
    let response = send(bus, slot, command, argument, Some(shape), data)?[0];
    let mut words = data.chunks(4).skip(32).peekable();
    let mut polls = 0;
    while words.peek().is_some() {
        if let Some(error) = data_error(bus, slot) {
            return Err(error);
        }
        let count = slot.read(bus, sdmmc::STATUS) >> FIFO_COUNT_SHIFT & FIFO_COUNT_MASK;
        for word in words.by_ref().take(32u32.saturating_sub(count) as usize) {
            slot.write(bus, sdmmc::FIFO, word_of(word));
        }
        polls += 1;
        if polls > DATA_POLLS {
            return Err(Error::Data(slot.read(bus, sdmmc::RINTSTS)));
        }
    }
    wait_data_over(bus, slot)?;
    wait_not_busy(bus, slot)?;
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dividers_follow_stock() {
        // The lossless profile's 1.44 GHz PLL, then the crystal at config
        // init, then a 96 MHz source.
        assert_eq!(dividers(1_440_000, 400), (32, 57));
        assert_eq!(dividers(1_440_000, 25_000), (32, 1));
        assert_eq!(dividers(1_440_000, 50_000), (30, 0));
        assert_eq!(card_khz(1_440_000, (32, 57)), 394);
        assert_eq!(card_khz(1_440_000, (30, 0)), 48_000);
        assert_eq!(dividers(96_000, 400), (32, 4));
        assert_eq!(dividers(96_000, 24_000), (4, 0));
        assert_eq!(dividers(96_000, 50_000), (2, 0));
        assert_eq!(dividers(24_000, 400), (32, 1));
        assert_eq!(dividers(24_000, 50_000), (1, 0));
        assert_eq!(card_khz(96_000, (32, 4)), 375);
        assert_eq!(card_khz(96_000, (2, 0)), 48_000);
    }

    #[test]
    fn no_rate_exceeds_its_target() {
        for source in [24_000, 48_000, 96_000, 100_000, 150_000, 200_000, 1_440_000] {
            for khz in [400, 20_000, 24_000, 25_000, 26_000, 48_000, 50_000, 52_000] {
                let rate = card_khz(source, dividers(source, khz));
                assert!(rate <= khz && rate > 0, "{source} kHz to {khz}: {rate}");
            }
        }
    }

    #[test]
    fn descriptors_are_stocks() {
        let stock = [
            (GO_IDLE, 0x8100),
            (SEND_IF_COND, 0x2148),
            (IO_SEND_OP_COND, 0x2045),
            (APP_CMD, 0x2177),
            (SD_SEND_OP_COND, 0x2069),
            (ALL_SEND_CID, 0x21C2),
            (RELATIVE_ADDRESS, 0x2143),
            (SEND_CSD, 0x21C9),
            (SELECT, 0x1_2147),
            (SET_BLOCK_LENGTH, 0x2150),
            (SET_CLR_CARD_DETECT, 0x216A),
            (SEND_SCR, 0x2373),
            (SD_SET_BUS_WIDTH, 0x2146),
            (SD_SWITCH, 0x2346),
            (READ_SINGLE, 0x2351),
            (READ_MULTIPLE, 0x2352),
            (STOP_TRANSMISSION, 0x414C),
            (WRITE_SINGLE, 0x2758),
            (WRITE_MULTIPLE, 0x2759),
            (MMC_SEND_OP_COND, 0x2041),
            (MMC_SEND_EXT_CSD, 0x2348),
            (MMC_SWITCH, 0x1_2146),
            (MMC_SEND_STATUS, 0x014D),
            (MMC_BUS_TEST_W, 0x2753),
            (MMC_BUS_TEST_R, 0x234E),
        ];
        for (command, word) in stock {
            assert_eq!(command.0, word, "CMD{}", command.index());
        }
    }
}
