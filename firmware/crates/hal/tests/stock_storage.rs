//! The storage drivers against stock DP3_V137's own DW-MMC driver,
//! recorded under Unicorn by `firmware/tests/stock_storage.py` into
//! `tests/stock/`.
//!
//! The rig is a port of `firmware/tests/mmc_model.py`: the same controller
//! and the same scripted SD card and eMMC, so both drivers meet identical
//! answers. What must match stock, in order: every register write except
//! the raw interrupt status (stock clears it from its interrupt routine,
//! this driver as it polls), every command the card sees, every block it
//! moves, and every delay except stock's 1 us polling ticks. Reads are not
//! compared: stock waits on an interrupt flag where this driver polls.

use std::collections::{BTreeMap, VecDeque};
use std::fs;

use neo_hal::card::{BLOCK, Card, Drive, Internal, SdCard};
use neo_hal::clock::{self, MicroDelay};
use neo_hal::mmc::{self, Error, Slot};
use neo_hal::{Bus, Reg};

const SD: u32 = 0x6002_0000;
const EMMC: u32 = 0x6003_0000;
/// The card clock's source under the lossless profile the fixtures were
/// recorded with: the 1.44 GHz PLL.
static SOURCE: std::sync::Once = std::sync::Once::new();
const SD_BLOCKS: u32 = 0x10000;
const EMMC_BLOCKS: u32 = 0x20_0000;

// Controller offsets and bits, as in mmc_model.py.
const CTRL: u32 = 0x00;
const BYTCNT: u32 = 0x20;
const INTMASK: u32 = 0x24;
const CMDARG: u32 = 0x28;
const CMD: u32 = 0x2C;
const RESP0: u32 = 0x30;
const MINTSTS: u32 = 0x40;
const RINTSTS: u32 = 0x44;
const STATUS: u32 = 0x48;
const FIFOTH: u32 = 0x4C;
const FIFO: u32 = 0x200;
const START: u32 = 1 << 31;
const UPDATE_CLOCK: u32 = 1 << 21;
const WRITE: u32 = 1 << 10;
const DATA: u32 = 1 << 9;
const LONG: u32 = 1 << 7;
const RESPONSE: u32 = 1 << 6;
const CD: u32 = 1 << 2;
const DTO: u32 = 1 << 3;
const TXDR: u32 = 1 << 4;
const RXDR: u32 = 1 << 5;
const RTO: u32 = 1 << 8;
const DEPTH: usize = 32;

const IDLE: u32 = 0;
const READY: u32 = 1;
const IDENT: u32 = 2;
const STBY: u32 = 3;
const TRAN: u32 = 4;
const APP_CMD: u32 = 1 << 5;

/// What a card does with a command.
#[derive(Default)]
struct Reply {
    response: Option<[u32; 4]>,
    data: Option<Vec<u8>>,
    /// Blocks to send from this LBA, as many as BYTCNT asks for.
    blocks: Option<u32>,
    /// Data the host is to send: a block write at this LBA, or the bus test.
    write: Option<Option<u32>>,
}

fn short(word: u32) -> Option<[u32; 4]> {
    Some([word, 0, 0, 0])
}

fn long(value: u128) -> Option<[u32; 4]> {
    Some([0, 1, 2, 3].map(|i| (value >> (32 * i)) as u32))
}

/// Block contents a test can recognise, as stock_storage.py's pattern().
fn pattern(lba: u32) -> Vec<u8> {
    let mut block = lba.to_le_bytes().to_vec();
    block.extend((0..508).map(|i| (lba as usize + i) as u8));
    block
}

#[derive(PartialEq)]
enum Kind {
    Sd,
    Emmc,
}

struct Device {
    kind: Kind,
    state: u32,
    rca: u32,
    app: bool,
    ready_after: u32,
    /// A standard-capacity card: CCS stays clear and addresses are bytes.
    standard: bool,
    total: u32,
    ext_csd: Vec<u8>,
    bus_test: Vec<u8>,
    written: BTreeMap<u32, Vec<u8>>,
}

impl Device {
    fn new(kind: Kind, total: u32) -> Self {
        let mut ext_csd = vec![0; 512];
        ext_csd[192] = 5;
        ext_csd[196] = 3;
        ext_csd[212..216].copy_from_slice(&total.to_le_bytes());
        Self {
            kind,
            state: IDLE,
            rca: 0,
            app: false,
            ready_after: 3,
            standard: false,
            total,
            ext_csd,
            bus_test: Vec::new(),
            written: BTreeMap::new(),
        }
    }

    fn r1(&self, extra: u32) -> u32 {
        self.state << 9 | 1 << 8 | if self.app { APP_CMD } else { 0 } | extra
    }

    fn block(&self, lba: u32) -> Vec<u8> {
        if let Some(block) = self.written.get(&lba) {
            return block.clone();
        }
        match self.kind {
            Kind::Sd if lba < self.total => pattern(lba),
            _ => vec![0; 512],
        }
    }

    fn command(&mut self, index: u32, argument: u32) -> Reply {
        match self.kind {
            Kind::Sd => self.sd(index, argument),
            Kind::Emmc => self.emmc(index, argument),
        }
    }

    fn sd(&mut self, index: u32, argument: u32) -> Reply {
        let app = std::mem::take(&mut self.app);
        let r1 = |s: &Self| Reply {
            response: short(s.r1(0)),
            ..Reply::default()
        };
        if index == 0 {
            (self.state, self.rca) = (IDLE, 0);
            return Reply::default();
        }
        if self.state == IDLE && !matches!(index, 8 | 55) && !(app && index == 41) {
            return Reply::default();
        }
        if index == 55 {
            self.app = true;
            return r1(self);
        }
        if app {
            return self.sd_app(index, argument);
        }
        let rca_command = matches!(index, 7 | 9 | 13);
        match index {
            8 => Reply {
                response: short(argument & 0xFFF),
                ..Reply::default()
            },
            2 if self.state == READY => {
                self.state = IDENT;
                Reply {
                    response: Some([0x23A4_5601, 0x1000_0001, 0x4341_5244, 0x4144_5344]),
                    ..Reply::default()
                }
            }
            3 if matches!(self.state, IDENT | STBY) => {
                (self.state, self.rca) = (STBY, 0x1234);
                Reply {
                    response: short(self.rca << 16 | 0x0500),
                    ..Reply::default()
                }
            }
            _ if rca_command && argument >> 16 != self.rca => Reply::default(),
            9 if self.state == STBY => {
                let c_size = u128::from(self.total.div_ceil(1024) - 1);
                let csd = 1 << 126 | 0x0E << 112 | 0x32 << 96 | 0x5B5 << 84 | 9 << 80;
                Reply {
                    response: long(csd | c_size << 48 | 0x7F << 39 | 0x0A << 22 | 1 << 1),
                    ..Reply::default()
                }
            }
            7 => {
                let reply = r1(self);
                self.state = TRAN;
                reply
            }
            13 => r1(self),
            _ if self.state != TRAN && index != 12 => Reply::default(),
            16 | 12 => r1(self),
            6 => Reply {
                data: Some(sd_switch_status(argument)),
                ..r1(self)
            },
            17 | 18 | 24 | 25 if self.standard && !argument.is_multiple_of(512) => Reply {
                response: short(self.r1(1 << 30)),
                ..Reply::default()
            },
            17 | 18 if self.lba(argument) >= self.total => Reply {
                response: short(self.r1(1 << 31)),
                ..Reply::default()
            },
            17 | 18 => Reply {
                blocks: Some(self.lba(argument)),
                ..r1(self)
            },
            24 | 25 => Reply {
                write: Some(Some(self.lba(argument))),
                ..r1(self)
            },
            _ => Reply::default(),
        }
    }

    fn lba(&self, argument: u32) -> u32 {
        if self.standard {
            argument / 512
        } else {
            argument
        }
    }

    fn sd_app(&mut self, index: u32, argument: u32) -> Reply {
        let status = Reply {
            response: short(self.r1(APP_CMD)),
            ..Reply::default()
        };
        match index {
            41 if self.ready_after > 0 => {
                self.ready_after -= 1;
                Reply {
                    response: short(0x00FF_8000),
                    ..Reply::default()
                }
            }
            41 => {
                self.state = READY;
                let ocr = if argument & 1 << 30 != 0 && !self.standard {
                    0xC0FF_8000
                } else {
                    0x80FF_8000
                };
                Reply {
                    response: short(ocr),
                    ..Reply::default()
                }
            }
            42 | 6 => status,
            51 => Reply {
                data: Some(vec![0x02, 0x35, 0x80, 0, 0, 0, 0, 0]),
                ..status
            },
            _ => Reply::default(),
        }
    }

    fn emmc(&mut self, index: u32, argument: u32) -> Reply {
        let r1 = |s: &Self| Reply {
            response: short(s.r1(0)),
            ..Reply::default()
        };
        match index {
            0 => {
                (self.state, self.rca) = (IDLE, 0);
                Reply::default()
            }
            1 if self.state == IDLE && self.ready_after > 0 => {
                self.ready_after -= 1;
                Reply {
                    response: short(0x00FF_8080),
                    ..Reply::default()
                }
            }
            1 if self.state == IDLE => {
                self.state = READY;
                Reply {
                    response: short(0xC0FF_8080),
                    ..Reply::default()
                }
            }
            _ if self.state == IDLE => Reply::default(),
            2 if self.state == READY => {
                self.state = IDENT;
                Reply {
                    response: long(0x0015_0100_4D4D_4331_3610_1234_5678_A101),
                    ..Reply::default()
                }
            }
            3 if self.state == IDENT => {
                (self.state, self.rca) = (STBY, argument >> 16);
                r1(self)
            }
            7 | 9 | 13 if argument >> 16 != self.rca => Reply::default(),
            9 => {
                let csd = 3 << 126 | 4 << 122 | 0x0E << 112 | 0x32 << 96 | 0x0F5 << 84 | 9 << 80;
                Reply {
                    response: long(csd | 0xFFF << 62 | 7 << 47 | 1 << 1),
                    ..Reply::default()
                }
            }
            7 => {
                let reply = r1(self);
                self.state = TRAN;
                reply
            }
            13 => r1(self),
            _ if self.state != TRAN && index != 12 => Reply::default(),
            16 | 12 => r1(self),
            8 => Reply {
                data: Some(self.ext_csd.clone()),
                ..r1(self)
            },
            6 if argument >> 24 == 3 => {
                self.ext_csd[(argument >> 16 & 0xFF) as usize] = (argument >> 8) as u8;
                r1(self)
            }
            19 => Reply {
                write: Some(None),
                ..r1(self)
            },
            14 => Reply {
                data: Some(self.bus_test.iter().map(|b| !b).collect()),
                ..r1(self)
            },
            17 | 18 => Reply {
                blocks: Some(argument),
                ..r1(self)
            },
            _ => Reply::default(),
        }
    }

    fn receive(&mut self, lba: Option<u32>, data: &[u8], lines: &mut Vec<String>) {
        match lba {
            None => self.bus_test = data.to_vec(),
            Some(_) if self.kind == Kind::Emmc => panic!("a write reached the internal storage"),
            Some(lba) => {
                for (i, block) in data.chunks(512).enumerate() {
                    lines.push(format!("block w {}", lba + i as u32));
                    self.written.insert(lba + i as u32, block.to_vec());
                }
            }
        }
    }
}

/// CMD6's status, as SdCard.switch_status in mmc_model.py.
fn sd_switch_status(argument: u32) -> Vec<u8> {
    let mut status = vec![0u8; 64];
    status[1] = 100;
    for group in 0..6 {
        status[2 + 2 * group] = 0x80;
        status[3 + 2 * group] = if group == 5 { 0x03 } else { 0x01 };
    }
    let group1 = (argument & 0xF) as u8;
    status[16] = if group1 <= 1 { group1 } else { 0xF };
    status[17] = 1;
    status
}

/// One controller with its card, plus a register file for everything else.
struct Rig {
    base: u32,
    device: Device,
    regs: BTreeMap<u32, u32>,
    lines: Vec<String>,
    fifo: VecDeque<u32>,
    pending: VecDeque<u32>,
    reading: bool,
    incoming: Option<(Option<u32>, usize)>,
    written: Vec<u8>,
    /// Data reads still to fail their CRC.
    crc_errors: u32,
}

impl Rig {
    fn new(base: u32, kind: Kind, total: u32) -> Self {
        SOURCE.call_once(|| {
            let pll_hz = clock::LOSSLESS.clocks().pll_hz;
            mmc::retime(&mut neo_hal_regs::fake::Recorder::default(), pll_hz);
        });
        let mut regs = BTreeMap::new();
        regs.insert(base + FIFOTH, 0x00FF_0000);
        Self {
            base,
            device: Device::new(kind, total),
            regs,
            lines: Vec::new(),
            fifo: VecDeque::new(),
            pending: VecDeque::new(),
            reading: false,
            incoming: None,
            written: Vec::new(),
            crc_errors: 0,
        }
    }

    fn sd() -> Self {
        Self::new(SD, Kind::Sd, SD_BLOCKS)
    }

    fn emmc() -> Self {
        Self::new(EMMC, Kind::Emmc, EMMC_BLOCKS)
    }

    fn reg(&self, offset: u32) -> u32 {
        self.regs.get(&(self.base + offset)).copied().unwrap_or(0)
    }

    fn set(&mut self, offset: u32, value: u32) {
        self.regs.insert(self.base + offset, value);
    }

    fn raise(&mut self, bits: u32) {
        let status = self.reg(RINTSTS) | bits;
        self.set(RINTSTS, status);
    }

    fn levels(&mut self) {
        let (rx, tx) = (self.reg(FIFOTH) >> 16 & 0xFFF, self.reg(FIFOTH) & 0xFFF);
        let mut status = self.reg(RINTSTS) & !(RXDR | TXDR);
        if self.fifo.len() > rx as usize {
            status |= RXDR;
        }
        if self.incoming.is_some() && self.fifo.len() <= tx as usize {
            status |= TXDR;
        }
        self.set(RINTSTS, status);
    }

    fn refill(&mut self) {
        while self.fifo.len() < DEPTH {
            let Some(word) = self.pending.pop_front() else {
                break;
            };
            self.fifo.push_back(word);
        }
        if self.reading && self.pending.is_empty() {
            self.reading = false;
            self.raise(DTO);
        }
        self.levels();
    }

    fn take_written(&mut self) {
        if let Some((lba, length)) = self.incoming
            && self.written.len() >= length
        {
            let data: Vec<u8> = self.written.drain(..).take(length).collect();
            self.device.receive(lba, &data, &mut self.lines);
            self.incoming = None;
            self.raise(DTO);
        }
        self.levels();
    }

    fn command(&mut self, cmd: u32) {
        let (index, argument) = (cmd & 0x3F, self.reg(CMDARG));
        self.lines.push(format!("cmd {index} {argument:#010x}"));
        self.fifo.clear();
        self.pending.clear();
        (self.incoming, self.reading) = (None, false);
        let reply = self.device.command(index, argument);
        let Some(response) = reply.response else {
            self.raise(if cmd & RESPONSE != 0 { RTO | CD } else { CD });
            return;
        };
        for (i, word) in response.iter().enumerate() {
            if i == 0 || cmd & LONG != 0 {
                self.set(RESP0 + 4 * i as u32, *word);
            }
        }
        self.raise(CD);
        if cmd & DATA == 0 {
            return;
        }
        let length = self.reg(BYTCNT) as usize;
        if cmd & WRITE != 0 {
            self.incoming = Some((reply.write.unwrap_or(Some(0)), length));
            self.take_written();
            return;
        }
        if reply.blocks.is_some() && self.crc_errors > 0 {
            self.crc_errors -= 1;
            self.raise(1 << 7 | DTO);
            return;
        }
        let mut data = reply.data.unwrap_or_default();
        if let Some(lba) = reply.blocks {
            for i in 0..(length / 512) as u32 {
                self.lines.push(format!("block r {}", lba + i));
                data.extend(self.device.block(lba + i));
            }
        }
        data.resize(length, 0);
        self.pending = data
            .chunks(4)
            .map(|w| u32::from_le_bytes(w.try_into().unwrap()))
            .collect();
        self.reading = true;
        self.refill();
    }

    fn controller_read(&mut self, offset: u32) -> u32 {
        if offset >= FIFO {
            let word = self.fifo.pop_front().unwrap_or(0);
            self.refill();
            return word;
        }
        match offset {
            MINTSTS => self.reg(RINTSTS) & self.reg(INTMASK),
            STATUS => {
                let count = self.fifo.len() as u32;
                count << 17 | u32::from(count == 0) << 2 | u32::from(count >= DEPTH as u32) << 3
            }
            _ => self.reg(offset),
        }
    }

    fn controller_write(&mut self, offset: u32, mut value: u32) {
        if offset >= FIFO {
            self.written.extend(value.to_le_bytes());
            self.take_written();
            return;
        }
        match offset {
            RINTSTS => {
                let status = self.reg(RINTSTS) & !value;
                self.set(RINTSTS, status);
                self.levels();
                return;
            }
            CTRL => {
                if value & 2 != 0 {
                    self.fifo.clear();
                    self.pending.clear();
                    self.reading = false;
                    self.written.clear();
                }
                value &= !7;
            }
            CMD if value & START != 0 => {
                value &= !START;
                self.set(CMD, value);
                if value & UPDATE_CLOCK == 0 {
                    self.command(value);
                }
                return;
            }
            _ => {}
        }
        self.set(offset, value);
    }

    fn take(&mut self) -> Vec<String> {
        std::mem::take(&mut self.lines)
    }
}

impl Bus for Rig {
    fn read(&mut self, reg: Reg) -> u32 {
        let address = reg.address();
        if address & !0xFFF == self.base {
            let value = self.controller_read(address - self.base);
            if address - self.base < FIFO {
                self.lines.push(format!("r {address:#010x} {value:#010x}"));
            }
            return value;
        }
        let value = self.regs.get(&address).copied().unwrap_or(0);
        self.lines.push(format!("r {address:#010x} {value:#010x}"));
        value
    }

    fn write(&mut self, reg: Reg, value: u32) {
        let address = reg.address();
        if address & !0xFFF == self.base {
            if address - self.base < FIFO {
                self.lines.push(format!("w {address:#010x} {value:#010x}"));
            }
            self.controller_write(address - self.base, value);
            return;
        }
        self.lines.push(format!("w {address:#010x} {value:#010x}"));
        self.regs.insert(address, value);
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

/// A fixture's lines, cases split out: (case arguments, lines).
fn fixture(name: &str) -> Vec<(String, Vec<String>)> {
    let path = format!("{}/tests/stock/{name}.txt", env!("CARGO_MANIFEST_DIR"));
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let mut out = vec![(String::new(), Vec::new())];
    for line in text
        .lines()
        .filter(|l| !l.starts_with('#') && !l.starts_with("set "))
    {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols[0] == "case" {
            out.push((cols[1..].join(" "), Vec::new()));
        } else {
            let line = cols[..cols.len().min(3)].join(" ");
            out.last_mut().unwrap().1.push(line);
        }
    }
    out
}

fn is_rintsts(line: &str) -> bool {
    [SD, EMMC]
        .iter()
        .any(|base| line.starts_with(&format!("w {:#010x} ", base + RINTSTS)))
}

/// What is compared, as the module comment says.
fn compared(lines: &[String]) -> Vec<String> {
    lines
        .iter()
        .filter(|l| !l.starts_with("r ") && *l != "u 1" && !is_rintsts(l))
        .cloned()
        .collect()
}

fn assert_same(name: &str, stock: &[String], ours: &[String]) {
    let (stock, ours) = (compared(stock), compared(ours));
    for (index, (s, o)) in stock.iter().zip(&ours).enumerate() {
        assert_eq!(
            s, o,
            "{name}: step {index} differs (stock first, then ours)"
        );
    }
    assert_eq!(
        stock.len(),
        ours.len(),
        "{name}: stock made {} steps, ours {}",
        stock.len(),
        ours.len()
    );
}

fn open_sd(rig: &mut Rig) -> SdCard {
    SdCard::open(rig).expect("the card opens")
}

#[test]
fn sd_init_matches_stocks_registration_and_probe() {
    let [(_, stock)] = <[_; 1]>::try_from(fixture("sd_init")).ok().unwrap();
    let mut rig = Rig::sd();
    let SdCard(card) = open_sd(&mut rig);
    assert_same("sd_init", &stock, &rig.take());
    assert_eq!(
        (
            card.blocks,
            card.block_addressed,
            card.width,
            card.khz,
            card.high_speed
        ),
        (SD_BLOCKS, true, 4, 48_000, true)
    );
}

#[test]
fn sd_reads_match_stock() {
    let mut cases = fixture("sd_read").into_iter().skip(1);
    let mut rig = Rig::sd();
    let SdCard(card) = open_sd(&mut rig);
    rig.take();
    let mut seen = 0;
    for (args, stock) in cases.by_ref() {
        let cols: Vec<&str> = args.split(' ').collect();
        let lba = u32::from_str_radix(cols[0].trim_start_matches("0x"), 16).unwrap();
        let count: usize = cols[1].parse().unwrap();
        let mut buf = vec![0; count * BLOCK];
        card.read(&mut rig, lba, &mut buf).unwrap();
        let want: Vec<u8> = (0..count as u32).flat_map(|i| pattern(lba + i)).collect();
        assert!(buf == want, "read {count} at {lba:#x}: wrong data");
        assert_same(&format!("sd_read {args}"), &stock, &rig.take());
        seen += 1;
    }
    assert_eq!(seen, 2);
}

#[test]
fn sd_removal_matches_stock() {
    let [(_, stock)] = <[_; 1]>::try_from(fixture("sd_remove")).ok().unwrap();
    let mut rig = Rig::sd();
    let card = open_sd(&mut rig);
    rig.take();
    card.close(&mut rig);
    assert_same("sd_remove", &stock, &rig.take());
}

/// Stock's device 3 init, split into its driver part and its ID block scan.
fn stock_emmc() -> (Vec<String>, Vec<String>) {
    let [(_, mut lines)] = <[_; 1]>::try_from(fixture("emmc_init")).ok().unwrap();
    // Device 3 opens the eMMC clock gate itself before the registration
    // does the same; the driver part starts at the registration.
    assert_eq!(
        lines.iter().find(|l| l.starts_with("w ")).unwrap(),
        "w 0x40180098 0x10000000"
    );
    let first = lines.iter().position(|l| l.starts_with("w ")).unwrap();
    lines.remove(first);
    // The scan starts where device 3 opens the gate again for its first read.
    let first_read = lines.iter().position(|l| l.starts_with("cmd 18")).unwrap();
    let scan = lines[..first_read]
        .iter()
        .rposition(|l| l == "w 0x40180098 0x10000000")
        .unwrap();
    let rest = lines.split_off(scan);
    (lines, rest)
}

#[test]
fn emmc_init_matches_stock_but_for_the_legacy_clock() {
    let (stock, _) = stock_emmc();
    // Stock clocks the device at 48 MHz straight after CMD9 (CRU divider
    // 30, CLKDIV 0); this driver keeps the CSD's 26 MHz until high-speed
    // timing is on: CRU divider 32 and CLKDIV 1, 22.5 MHz.
    let legacy = stock
        .iter()
        .position(|l| l == "w 0x40180030 0x9f001d00")
        .unwrap();
    let clkdiv = stock[..legacy]
        .iter()
        .rposition(|l| l.starts_with("w 0x60030008 "))
        .unwrap();
    let mut stock = stock;
    assert_eq!(stock[clkdiv], "w 0x60030008 0x00000000");
    stock[clkdiv] = "w 0x60030008 0x00000001".to_string();
    stock[legacy] = "w 0x40180030 0x9f001f00".to_string();
    let mut rig = Rig::emmc();
    let Internal(card) = Internal::open(&mut rig).expect("the eMMC opens");
    assert_same("emmc_init", &stock, &rig.take());
    assert_eq!(
        (
            card.blocks,
            card.block_addressed,
            card.width,
            card.khz,
            card.high_speed
        ),
        (EMMC_BLOCKS, true, 8, 48_000, true)
    );
}

#[test]
fn emmc_reads_match_stocks_id_block_scan() {
    let (_, scan) = stock_emmc();
    let mut rig = Rig::emmc();
    let Internal(card) = Internal::open(&mut rig).unwrap();
    rig.take();
    // The scan reads two blocks at 0x40 + 0x400 n, n < 5. Stock gates the
    // card clock around each read; this driver leaves power management to
    // wave 5, so those writes are dropped.
    let gate = |l: &String| l.starts_with("w 0x40180098 ");
    let stock: Vec<String> = scan.into_iter().filter(|l| !gate(l)).collect();
    let mut ours = Vec::new();
    for n in 0..5 {
        let mut buf = [0; 2 * BLOCK];
        card.read(&mut rig, 0x40 + 0x400 * n, &mut buf).unwrap();
        ours.extend(rig.take());
    }
    assert_same("emmc scan reads", &stock, &ours);
}

#[test]
fn an_empty_slot_is_refused_before_power() {
    let mut rig = Rig::sd();
    rig.regs.insert(0x4016_0050, 1 << 11);
    assert_eq!(SdCard::open(&mut rig), Err(Error::NoCard));
    let lines = rig.take();
    assert!(
        !lines.iter().any(|l| l.starts_with("cmd ")),
        "a command reached an empty slot"
    );
    assert!(
        !lines.iter().any(|l| l == "w 0x60020004 0x00000001"),
        "an empty slot was powered"
    );
}

#[test]
fn reads_past_the_end_or_failing_are_errors() {
    let mut rig = Rig::sd();
    let SdCard(card) = open_sd(&mut rig);
    let mut buf = [0; 2 * BLOCK];
    assert_eq!(
        card.read(&mut rig, SD_BLOCKS - 1, &mut buf),
        Err(Error::Range)
    );
    // Past the card's real end (a CSD that overstates it), the card
    // refuses: three tries, then the card's status comes back.
    let wrong = Card {
        blocks: u32::MAX,
        ..card
    };
    rig.take();
    assert!(matches!(
        wrong.read(&mut rig, SD_BLOCKS, &mut buf[..BLOCK]),
        Err(Error::Card(_))
    ));
    let tries = rig
        .take()
        .iter()
        .filter(|l| l.starts_with("cmd 17"))
        .count();
    assert_eq!(tries, 3);
}

#[test]
fn the_volume_mounts_through_the_block_device() {
    // Block 0 holds the test pattern, not a boot sector: the reader reads
    // it through the driver and finds no file system.
    let mut rig = Rig::sd();
    let SdCard(card) = open_sd(&mut rig);
    rig.take();
    let drive = Drive {
        bus: &mut rig,
        card,
    };
    assert!(matches!(
        neo_fs::Volume::mount(drive),
        Err(neo_fs::Error::NoFilesystem)
    ));
    assert!(rig.take().iter().any(|l| l == "block r 0"));
}

#[test]
fn the_internal_drive_has_no_write() {
    // Internal has no write method (a compile-time fact); its slot is the
    // internal controller, and the model fails any block write that reaches it.
    let mut rig = Rig::emmc();
    let Internal(card) = Internal::open(&mut rig).unwrap();
    assert_eq!(card.slot, Slot::Internal);
}

#[cfg(feature = "sd-write")]
#[test]
fn sd_writes_land_and_read_back() {
    let mut rig = Rig::sd();
    let sd = open_sd(&mut rig);
    for count in [1, 3] {
        let data: Vec<u8> = (0..count * BLOCK).map(|i| (i * 7) as u8).collect();
        sd.write(&mut rig, 0x200, &data).unwrap();
        let lines = rig.take();
        let command = if count == 1 {
            "cmd 24 0x00000200"
        } else {
            "cmd 25 0x00000200"
        };
        assert!(lines.iter().any(|l| l == command), "{count}: {lines:?}");
        assert_eq!(lines.iter().any(|l| l.starts_with("cmd 12")), count > 1);
        let mut back = vec![0; count * BLOCK];
        sd.0.read(&mut rig, 0x200, &mut back).unwrap();
        assert!(back == data, "{count} blocks did not read back");
    }
}

#[test]
fn standard_capacity_cards_take_byte_addresses() {
    let mut rig = Rig::sd();
    rig.device.standard = true;
    let SdCard(card) = open_sd(&mut rig);
    assert!(!card.block_addressed);
    rig.take();
    let mut buf = [0; 2 * BLOCK];
    card.read(&mut rig, 0x30, &mut buf).unwrap();
    assert!(rig.take().iter().any(|l| l == "cmd 18 0x00006000"));
    assert!(buf[..BLOCK] == pattern(0x30)[..] && buf[BLOCK..] == pattern(0x31)[..]);
}

#[test]
fn a_crc_error_is_retried() {
    let mut rig = Rig::sd();
    let SdCard(card) = open_sd(&mut rig);
    for count in [1, 4] {
        rig.take();
        rig.crc_errors = 2;
        let mut buf = vec![0; count * BLOCK];
        card.read(&mut rig, 0x99, &mut buf).unwrap();
        let want: Vec<u8> = (0..count as u32).flat_map(|i| pattern(0x99 + i)).collect();
        assert!(buf == want, "{count} blocks after two CRC errors");
        let lines = rig.take();
        let reads = lines
            .iter()
            .filter(|l| l.starts_with("cmd 17") || l.starts_with("cmd 18"))
            .count();
        let stops = lines.iter().filter(|l| l.starts_with("cmd 12")).count();
        assert_eq!(
            (reads, stops),
            (3, if count > 1 { 3 } else { 0 }),
            "{count}"
        );
    }
    rig.crc_errors = 3;
    let mut buf = [0; BLOCK];
    assert_eq!(card.read(&mut rig, 0x99, &mut buf), Err(Error::Crc));
}
