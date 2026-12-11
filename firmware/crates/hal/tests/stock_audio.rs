//! The audio drivers against stock DP3_V137's own audio routines, recorded
//! under Unicorn by `firmware/tests/stock_audio.py` into `tests/stock/`.
//!
//! Stock's I2C transfers are recorded as bytes, so the rig here models the
//! I2C0 controller just far enough to turn this driver's register writes
//! back into bytes, and a register file stands in for the CS43198, as in
//! the recording. The I2S FIFO clear bit self-clears and the DMAC's
//! channel enable honours its write-enable bits. Every write, delay and
//! I2C transfer must then match stock in order. Reads are not compared:
//! stock polls and logs where this code does not need to.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;

use neo_hal::clock::{self, MicroDelay};
use neo_hal::dac::{self, Balance, Filter, Settings, Volume};
use neo_hal::dma::{self, Descriptor};
use neo_hal::i2s::{self, Rate, Width};
use neo_hal::{Bus, Reg, i2c};
use neo_hal_regs::{dmac, i2c0, i2s1, wdt};

const START_DONE: u32 = 1 << 4;
const STOP_DONE: u32 = 1 << 5;
const TX_DONE: u32 = 1 << 2;
const RX_DONE: u32 = 1 << 3;
const NAK: u32 = 1 << 6;

#[derive(Default)]
struct Rig {
    regs: BTreeMap<u32, u32>,
    lines: Vec<String>,
    /// Record I2C0's own registers too, not only the bytes they carry.
    show_i2c_registers: bool,
    dac: BTreeMap<Vec<u8>, u8>,
    address_phase: Option<Vec<u8>>,
    /// The controller never completes anything.
    silent: bool,
    /// The device answers the address byte with NAK.
    nak: bool,
}

impl Rig {
    fn get(&self, reg: Reg) -> u32 {
        self.regs.get(&reg.address()).copied().unwrap_or(0)
    }

    fn set(&mut self, reg: Reg, value: u32) {
        self.regs.insert(reg.address(), value);
    }

    fn is_i2c(reg: Reg) -> bool {
        reg.address() & !0xFFFF == 0x4004_0000
    }

    fn pend(&mut self, bits: u32) {
        let pending = self.get(i2c0::IPD) | bits;
        self.set(i2c0::IPD, pending);
    }

    /// The controller's response to a write to one of its registers.
    fn i2c_write(&mut self, reg: Reg, value: u32) {
        if reg == i2c0::IPD {
            let pending = self.get(i2c0::IPD) & !value;
            self.set(i2c0::IPD, pending);
            return;
        }
        self.set(reg, value);
        if self.silent {
            return;
        }
        if reg == i2c0::MTXCNT && self.nak {
            self.pend(NAK);
        } else if reg == i2c0::CON && value & 1 << 3 != 0 {
            self.pend(START_DONE);
        } else if reg == i2c0::CON && value & 1 << 4 != 0 {
            self.pend(STOP_DONE);
        } else if reg == i2c0::MTXCNT {
            let bytes: Vec<u8> = i2c0::TXDATA
                .iter()
                .flat_map(|&reg| self.get(reg).to_le_bytes())
                .take(value as usize)
                .collect();
            let (address, frame) = (bytes[0], bytes[1..].to_vec());
            if frame.len() == 5 {
                self.dac.insert(frame[..3].to_vec(), frame[4]);
                self.lines
                    .push(format!("i2c w {address:#04x} {}", hex(&frame)));
            } else {
                self.address_phase = Some(frame);
            }
            self.pend(TX_DONE);
        } else if reg == i2c0::MRXCNT {
            let frame = self
                .address_phase
                .take()
                .expect("a read follows its address phase");
            let value = self.dac.get(&frame[..3]).copied().unwrap_or(0);
            let address = self.get(i2c0::MRXADDR) as u8 & !1;
            self.lines
                .push(format!("i2c r {address:#04x} {} {value:#04x}", hex(&frame)));
            self.set(i2c0::RXDATA[0], value as u32);
            self.pend(RX_DONE);
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, byte| {
        write!(out, "{byte:02x}").unwrap();
        out
    })
}

impl Bus for Rig {
    fn read(&mut self, reg: Reg) -> u32 {
        let value = self.get(reg);
        if self.show_i2c_registers || !Self::is_i2c(reg) {
            self.lines
                .push(format!("r {:#010x} {value:#010x}", reg.address()));
        }
        value
    }

    fn write(&mut self, reg: Reg, value: u32) {
        if self.show_i2c_registers || !Self::is_i2c(reg) {
            self.lines
                .push(format!("w {:#010x} {value:#010x}", reg.address()));
        }
        if Self::is_i2c(reg) {
            self.i2c_write(reg, value);
        } else if reg == i2s1::CLR {
            self.set(reg, 0);
        } else if reg == dmac::CH_EN {
            let enable = value >> 8 & 0xFF;
            let bits = self.get(reg) & !enable | value & enable;
            self.set(reg, bits & 0xFF);
        } else if reg == dmac::CFG5 {
            let empty = if value & dmac::CFG5_SUSPEND.mask() != 0 {
                dmac::CFG5_FIFO_EMPTY.mask()
            } else {
                0
            };
            self.set(reg, value | empty);
        } else {
            self.set(reg, value);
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

/// A fixture as recorded: register presets, case headers and lines.
enum Item {
    Set(u32, u32),
    Case(Vec<String>),
    Line(String),
}

fn fixture(name: &str) -> Vec<Item> {
    let path = format!("{}/tests/stock/{name}.txt", env!("CARGO_MANIFEST_DIR"));
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let number = |text: &str| match text.strip_prefix("0x") {
        Some(digits) => u32::from_str_radix(digits, 16).unwrap(),
        None => text.parse().unwrap(),
    };
    text.lines()
        .filter(|line| !line.starts_with('#'))
        .map(|line| {
            let cols: Vec<&str> = line.split_whitespace().collect();
            match cols[0] {
                "set" => Item::Set(number(cols[1]), number(cols[2])),
                "case" => Item::Case(cols[1..].iter().map(|s| s.to_string()).collect()),
                // Drop the register name the recorder appends for readers.
                "r" | "w" => Item::Line(cols[..3].join(" ")),
                _ => Item::Line(cols.join(" ")),
            }
        })
        .collect()
}

/// A fixture split at its case headers; the first block holds the presets
/// and any lines before the first case.
struct Case {
    args: Vec<String>,
    presets: Vec<(u32, u32)>,
    lines: Vec<String>,
}

fn cases(name: &str) -> Vec<Case> {
    let mut out = vec![Case {
        args: Vec::new(),
        presets: Vec::new(),
        lines: Vec::new(),
    }];
    for item in fixture(name) {
        match item {
            Item::Case(args) => out.push(Case {
                args,
                presets: Vec::new(),
                lines: Vec::new(),
            }),
            Item::Set(reg, value) => out.last_mut().unwrap().presets.push((reg, value)),
            Item::Line(line) => out.last_mut().unwrap().lines.push(line),
        }
    }
    out
}

impl Rig {
    fn preset(&mut self, presets: &[(u32, u32)]) {
        for &(reg, value) in presets {
            self.regs.insert(reg, value);
        }
    }

    fn take(&mut self) -> Vec<String> {
        std::mem::take(&mut self.lines)
    }
}

/// What is compared: writes, waits and I2C transfers, in order.
fn compared(lines: &[String]) -> Vec<String> {
    lines
        .iter()
        .filter(|line| !line.starts_with("r "))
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

fn rate(hz: &str) -> Rate {
    let hz: u32 = hz.parse().unwrap();
    Rate::ALL
        .into_iter()
        .find(|rate| rate.hz() == hz)
        .expect("a known rate")
}

#[test]
fn dac_power_up_matches_stock_but_for_the_watchdog() {
    let [start] = <[Case; 1]>::try_from(cases("dac_power_up")).ok().unwrap();
    // This firmware never starts the watchdog, so it does not kick it.
    let kick = format!("w {:#010x} 0x00000076", wdt::CRR.address());
    let stock: Vec<String> = start
        .lines
        .into_iter()
        .filter(|line| *line != kick)
        .collect();
    let mut rig = Rig::default();
    rig.preset(&start.presets);
    dac::power_up(&mut rig, Settings::default()).unwrap();
    assert_same("dac_power_up", &stock, &rig.take());
}

/// The power-up a wait at a time (unit 4h, overlapped with boot): every
/// access of stock's in order, its waits added where they follow each
/// other (2 + 1 + 8 ms) and none shorter.
#[test]
fn dac_power_up_in_steps_keeps_stocks_accesses_and_waits() {
    let [start] = <[Case; 1]>::try_from(cases("dac_power_up")).ok().unwrap();
    let kick = format!("w {:#010x} 0x00000076", wdt::CRR.address());
    let mut stock: Vec<String> = Vec::new();
    for line in start.lines.into_iter().filter(|line| *line != kick) {
        match (stock.last_mut(), line.strip_prefix("d ")) {
            (Some(last), Some(ms)) if last.starts_with("d ") => {
                let sum: u32 = last[2..].parse::<u32>().unwrap() + ms.parse::<u32>().unwrap();
                *last = format!("d {sum}");
            }
            _ => stock.push(line),
        }
    }
    let mut rig = Rig::default();
    rig.preset(&start.presets);
    let mut sequence = dac::Sequence::new(dac::POWER_UP);
    let mut waits = Vec::new();
    while let Some(ms) = sequence.advance(&mut rig, Settings::default()).unwrap() {
        rig.delay_ms(ms);
        waits.push(ms);
    }
    assert_same("dac_power_up in steps", &stock, &rig.take());
    assert_eq!(waits, [11, 80, 80, 10]);
}

#[test]
fn dac_power_down_matches_stock() {
    let [stop] = <[Case; 1]>::try_from(cases("dac_power_down")).ok().unwrap();
    let mut rig = Rig::default();
    rig.preset(&stop.presets);
    dac::power_down(&mut rig).unwrap();
    assert_same("dac_power_down", &stop.lines, &rig.take());
}

#[test]
fn volume_mute_filter_and_rate_match_stock() {
    let mut all = cases("dac_controls").into_iter();
    let mut rig = Rig::default();
    rig.preset(&all.next().unwrap().presets);
    let mut seen = [0; 3];
    for case in all {
        let args: Vec<&str> = case.args.iter().map(String::as_str).collect();
        match args[..] {
            ["volume", level, balance] => {
                let volume = Volume::new(level.parse().unwrap()).unwrap();
                let balance = Balance::new(balance.parse().unwrap()).unwrap();
                dac::set_volume(&mut rig, volume, balance).unwrap();
                seen[0] += 1;
            }
            ["filter", mode] => {
                dac::set_filter(&mut rig, Filter::ALL[mode.parse::<usize>().unwrap()]).unwrap();
                seen[1] += 1;
            }
            ["rate", hz] => {
                dac::set_rate(&mut rig, rate(hz)).unwrap();
                seen[2] += 1;
            }
            _ => panic!("unknown case {args:?}"),
        }
        assert_same(&case.args.join(" "), &case.lines, &rig.take());
    }
    assert_eq!(seen, [14, 5, 7]);
}

/// Not stock's: stock never mutes around a clock change. Immediate mute
/// (PCM_SZC 00, both mute bits), then immediate unmute and stock's 0xAC.
#[test]
fn mute_switches_at_once_and_gives_back_stocks_signal_control() {
    let mut rig = Rig::default();
    dac::mute(&mut rig, true).unwrap();
    dac::mute(&mut rig, false).unwrap();
    let sent: Vec<String> = rig
        .take()
        .into_iter()
        .filter(|line| line.starts_with("i2c"))
        .collect();
    assert_eq!(
        sent,
        [
            "i2c w 0x66 090003018f",
            "i2c w 0x66 090003018c",
            "i2c w 0x66 09000301ac"
        ]
    );
}

#[test]
fn i2c_setup_matches_stocks_bus_select() {
    let [select] = <[Case; 1]>::try_from(cases("i2c_select")).ok().unwrap();
    let mut rig = Rig {
        show_i2c_registers: true,
        ..Rig::default()
    };
    rig.preset(&select.presets);
    i2c::init(&mut rig, clock::LOSSLESS.clocks().pclk_hz);
    assert_same("i2c_select", &select.lines, &rig.take());
}

#[test]
fn i2s_start_and_stop_match_stock_at_every_rate_and_width() {
    let mut all = cases("i2s").into_iter();
    let presets = all.next().unwrap().presets;
    let mut rig = Rig::default();
    let mut started = 0;
    for case in all {
        let args: Vec<&str> = case.args.iter().map(String::as_str).collect();
        match args[..] {
            ["start", hz, bits] => {
                rig = Rig::default();
                rig.preset(&presets);
                let width = if bits == "16" {
                    Width::Bits16
                } else {
                    Width::Bits24
                };
                assert_eq!(width.bits().to_string(), bits);
                i2s::start(&mut rig, rate(hz), width);
                i2s::start_tx(&mut rig);
                started += 1;
            }
            ["stop"] => i2s::stop_tx(&mut rig),
            _ => panic!("unknown case {args:?}"),
        }
        assert_same(&case.args.join(" "), &case.lines, &rig.take());
    }
    assert_eq!(started, 14);
}

#[test]
fn dma_start_matches_stock_but_for_the_descriptor_chain() {
    let mut all = cases("dma").into_iter();
    let presets = all.next().unwrap().presets;
    let chain = 0x0300_8000;
    let mut stop_presets = Vec::new();
    let mut suspend = Vec::new();
    for case in all {
        let args: Vec<&str> = case.args.iter().map(String::as_str).collect();
        match args[..] {
            ["start", ring, words] => {
                let ring = u32::from_str_radix(ring.trim_start_matches("0x"), 16).unwrap();
                let mut items = [Descriptor::default(); 2];
                dma::ring(&mut items, ring, words.parse().unwrap(), chain);
                let mut rig = Rig::default();
                rig.preset(&presets);
                dma::start(&mut rig, &items[0], chain).unwrap();
                // Only the chain differs: the linked-list enables in CTL5
                // and the first descriptor in LLP5.
                let ours: Vec<String> = rig
                    .take()
                    .into_iter()
                    .map(|line| {
                        line.replace("w 0x600001d0 0x18909124", "w 0x600001d0 0x00909124")
                            .replace(
                                &format!("w 0x600001c8 {chain:#010x}"),
                                "w 0x600001c8 0x00000000",
                            )
                    })
                    .collect();
                assert_same(&case.args.join(" "), &case.lines, &ours);
                stop_presets = case.presets;
            }
            ["suspend"] => suspend = case.lines,
            ["resume"] => {
                // Stop is stock's suspend, a channel disable, then the
                // write of stock's resume.
                let mut expected = suspend.clone();
                expected.push("w 0x600003a0 0x00002000".to_string());
                expected.extend(case.lines);
                let mut rig = Rig::default();
                rig.preset(&stop_presets);
                dma::stop(&mut rig);
                assert_same("dma stop", &expected, &rig.take());
            }
            _ => panic!("unknown case {args:?}"),
        }
    }
}

#[test]
fn dma_refuses_a_running_channel() {
    let mut rig = Rig::default();
    rig.set(dmac::CH_EN, 1 << 5);
    assert_eq!(
        dma::start(&mut rig, &Descriptor::default(), 0),
        Err(dma::Busy)
    );
}

#[test]
fn i2c_reports_a_missing_or_refusing_dac() {
    let mut rig = Rig {
        silent: true,
        ..Rig::default()
    };
    assert_eq!(
        dac::write(&mut rig, 0x09_0001, 0x10),
        Err(i2c::Error::Timeout)
    );
    let mut rig = Rig {
        nak: true,
        ..Rig::default()
    };
    assert_eq!(
        dac::power_up(&mut rig, Settings::default()),
        Err(i2c::Error::Nak)
    );
    // The bus is released after the failure and nothing more is sent.
    let lines = rig.take();
    assert!(!lines.iter().any(|line| line.starts_with("i2c")));
    assert_eq!(rig.get(i2c0::CON), 0);
    // Power-down still leaves the DAC in reset with its enable off.
    assert_eq!(dac::power_down(&mut rig), Err(i2c::Error::Nak));
    let gpio2 = rig.get(neo_hal_regs::gpio2::DR);
    assert_eq!(gpio2 >> 1 & 1, 1, "DAC reset held");
    assert_eq!(gpio2 >> 2 & 1, 0, "DAC enable B off");
}

/// Not stock's: stock writes the gain only at power-up. A change sets
/// PDN_HP first and waits 8 ms, writes the gain with the outputs down,
/// then powers them up the pop-free way and waits 12 ms (DS1156F2 7.5.1,
/// 4.3, 5.6.1), leaving the power register as it found it.
#[test]
fn a_gain_change_powers_the_outputs_down_around_the_write() {
    let mut rig = Rig::default();
    rig.dac.insert(vec![0x02, 0x00, 0x00], 0xA6);
    dac::set_gain(&mut rig, dac::Gain::High).unwrap();
    let sent: Vec<String> = rig
        .take()
        .into_iter()
        .filter(|line| line.starts_with("i2c w") || line.starts_with("d "))
        .collect();
    assert_eq!(
        sent,
        [
            "i2c w 0x66 02000001b6",
            "d 8",
            "i2c w 0x66 0800000131",
            "i2c w 0x66 0100100199",
            "i2c w 0x66 0800320120",
            "i2c w 0x66 02000001a6",
            "d 12",
            "i2c w 0x66 0800320100",
            "i2c w 0x66 0100100100",
        ]
    );
    dac::set_gain(&mut rig, dac::Gain::Low).unwrap();
    assert_eq!(rig.dac[&vec![0x08, 0x00, 0x00]], 0x10);
    assert_eq!(rig.dac[&vec![0x02, 0x00, 0x00]], 0xA6);
}

/// Balance trims the two volume registers half a dB a step each way:
/// left (channel A) louder below centre.
#[test]
fn balance_trims_the_channels_in_opposite_directions() {
    let mut rig = Rig::default();
    let volume = Volume::new(100).unwrap();
    let mut regs = |offset: i8| {
        dac::set_volume(&mut rig, volume, Balance::from_offset(offset)).unwrap();
        (
            rig.dac[&vec![0x09, 0x00, 0x01]],
            rig.dac[&vec![0x09, 0x00, 0x02]],
        )
    };
    let (b, a) = regs(0);
    assert_eq!(b, a);
    assert_eq!(regs(-4), (b + 4, a - 4));
    assert_eq!(regs(12), (b - 12, a + 12));
}
