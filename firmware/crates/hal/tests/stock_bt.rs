//! The Bluetooth UART, the module's power steps and the clock chip against
//! stock DP3_V137, recorded by `firmware/tests/stock_bt.py` (through
//! `stock_oracle.py`) into `tests/stock/bt_*.txt` and `tests/stock/rtc.txt`.

use std::collections::BTreeMap;
use std::fs;

use neo_hal::board::Step;
use neo_hal::clock::{self, MicroDelay};
use neo_hal::gpio::{Direction, Level};
use neo_hal::rtc::{self, DateTime};
use neo_hal::{Bus, Reg, i2c, uart};
use neo_hal_regs::{i2c0, uart1};

/// The stock lines of `name`, without presets and the names appended.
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

/// The lines between `case <title>` and the next case.
fn case(lines: &[String], title: &str) -> Vec<String> {
    let start = lines
        .iter()
        .position(|l| l.starts_with(&format!("case {title}")))
        .unwrap_or_else(|| panic!("no case {title}"));
    lines[start + 1..]
        .iter()
        .take_while(|l| !l.starts_with("case "))
        .cloned()
        .collect()
}

/// Registers, a UART whose transmit FIFO always has room, and an I2C0
/// controller with a clock chip behind it, logged as stock's stubs log it.
#[derive(Default)]
struct Rig {
    regs: BTreeMap<u32, u32>,
    lines: Vec<String>,
    chip: Vec<u8>,
    pointer: usize,
    /// Writes that fail before one succeeds.
    failures: u32,
}

impl Rig {
    fn get(&self, reg: Reg) -> u32 {
        self.regs.get(&reg.address()).copied().unwrap_or(0)
    }

    fn pend(&mut self, bits: u32) {
        let pending = self.get(i2c0::IPD) | bits;
        self.regs.insert(i2c0::IPD.address(), pending);
    }

    fn i2c(&mut self, reg: Reg, value: u32) {
        if reg == i2c0::IPD {
            let pending = self.get(reg) & !value;
            self.regs.insert(reg.address(), pending);
            return;
        }
        self.regs.insert(reg.address(), value);
        if reg == i2c0::CON && value & 1 << 3 != 0 {
            self.pend(1 << 4);
        } else if reg == i2c0::CON && value & 1 << 4 != 0 {
            self.pend(1 << 5);
        } else if reg == i2c0::CLKDIV {
            if value == i2c::divider(clock::LOSSLESS.clocks().pclk_hz, rtc::BUS_KHZ) {
                self.lines
                    .push(format!("i2c select {:#04x} 200", rtc::ADDRESS));
            }
        } else if reg == i2c0::MTXCNT {
            let frame: Vec<u8> = i2c0::TXDATA
                .iter()
                .flat_map(|r| self.get(*r).to_le_bytes())
                .take(value as usize)
                .collect();
            assert_eq!(frame[0], rtc::ADDRESS);
            if self.failures > 0 {
                self.failures -= 1;
                self.pend(1 << 6);
                return;
            }
            self.pointer = frame[1] as usize;
            if frame.len() > 2 {
                let data = &frame[2..];
                self.chip[self.pointer..self.pointer + data.len()].copy_from_slice(data);
                self.lines.push(format!(
                    "i2c w {:#04x} {:#04x} {}",
                    rtc::ADDRESS,
                    self.pointer,
                    hex(data)
                ));
            }
            self.pend(1 << 2);
        } else if reg == i2c0::MRXCNT {
            let data = self.chip[self.pointer..self.pointer + value as usize].to_vec();
            self.lines.push(format!(
                "i2c r {:#04x} {:#04x} {}",
                rtc::ADDRESS,
                self.pointer,
                hex(&data)
            ));
            for (i, chunk) in data.chunks(4).enumerate() {
                let mut word = [0; 4];
                word[..chunk.len()].copy_from_slice(chunk);
                self.regs
                    .insert(i2c0::RXDATA[i].address(), u32::from_le_bytes(word));
            }
            self.pend(1 << 3);
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

impl Bus for Rig {
    fn read(&mut self, reg: Reg) -> u32 {
        if reg == uart1::USR {
            return 0x06;
        }
        let value = self.get(reg);
        if reg.address() & !0xFFFF != i2c0::CON.address() & !0xFFFF {
            self.lines
                .push(format!("r {:#010x} {value:#010x}", reg.address()));
        }
        value
    }

    fn write(&mut self, reg: Reg, value: u32) {
        if reg.address() & !0xFFFF == i2c0::CON.address() & !0xFFFF {
            self.i2c(reg, value);
            return;
        }
        if reg == uart1::RBR && self.get(uart1::LCR) & 0x80 == 0 {
            self.lines.push(format!("tx {value:02x}"));
            return;
        }
        self.lines
            .push(format!("w {:#010x} {value:#010x}", reg.address()));
        self.regs.insert(reg.address(), value);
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

fn assert_same(name: &str, stock: &[String], ours: &[String]) {
    for (index, (s, o)) in stock.iter().zip(ours).enumerate() {
        assert_eq!(
            s, o,
            "{name}: line {index} differs (stock first, then ours)"
        );
    }
    assert_eq!(
        stock.len(),
        ours.len(),
        "{name}: stock {stock:?}, ours {ours:?}"
    );
}

#[test]
fn uart_open_matches_stock() {
    // Stock also installs and enables IRQ 25; this image drains the FIFO
    // from the keys' handler and leaves the line off.
    let stock: Vec<String> = fixture("bt_uart")
        .into_iter()
        .filter(|l| !l.starts_with("irq "))
        .collect();
    let mut rig = Rig::default();
    uart::open(&mut rig);
    assert_same("bt_uart", &stock, &rig.lines);
}

#[test]
fn uart_sends_stocks_frames() {
    let mut rig = Rig::default();
    rig.regs.insert(uart1::LCR.address(), 3);
    assert!(uart::send(&mut rig, b"CQ00\0"));
    let ours: Vec<String> = rig.lines.iter().map(|l| l[3..].to_string()).collect();
    // tests/stock/bt_poll.txt: "tx 4351303000 'CQ00.'".
    assert_eq!(ours.concat(), "4351303000");
}

fn pin_lines(steps: &[Step]) -> Vec<String> {
    steps
        .iter()
        .map(|step| match *step {
            Step::Mux(p, f) => format!("pin mux {}.{} {}", p.port(), p.index(), f as u8),
            Step::Dir(p, d) => {
                format!(
                    "pin dir {}.{} {}",
                    p.port(),
                    p.index(),
                    (d == Direction::Out) as u8
                )
            }
            Step::Drive(p, l) => {
                format!(
                    "pin level {}.{} {}",
                    p.port(),
                    p.index(),
                    (l == Level::High) as u8
                )
            }
            _ => unreachable!(),
        })
        .collect()
}

#[test]
fn power_steps_match_stock() {
    let power = fixture("bt_power");
    let banner = case(&power, "banner on poll 3");
    assert_eq!(pin_lines(uart::POWER_ON), banner[..3]);
    let timeout = case(&power, "no banner");
    assert_eq!(pin_lines(uart::POWER_ON), timeout[..3]);
    assert_eq!(pin_lines(uart::POWER_OFF), timeout[4..13]);
    let auto_off = case(&fixture("bt_supervisor"), "no link for 30,000 ticks");
    assert_eq!(pin_lines(uart::POWER_OFF), auto_off[3..12]);
}

fn chip(registers: &[u8]) -> Rig {
    let mut chip = registers.to_vec();
    chip.resize(16, 0);
    Rig {
        chip,
        ..Rig::default()
    }
}

fn time_line(t: &DateTime) -> String {
    format!(
        "time {:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        t.year, t.month, t.day, t.hour, t.minute, t.second
    )
}

#[test]
fn clock_frames_match_stock() {
    let stock = fixture("rtc");
    let pclk = clock::LOSSLESS.clocks().pclk_hz;
    let running = [
        0, 0, 0x07, 0x42, 0x15, 0x04, 0x05, 0x12, 0x26, 0x80, 0x80, 0x80, 0x80,
    ];
    for (title, registers) in [
        ("read: 2026", &running[..]),
        (
            "read with the high bits set",
            &[0, 0, 0x87, 0xC2, 0xD5, 0xC4, 0xFD, 0x92, 0x26][..],
        ),
    ] {
        let mut rig = chip(registers);
        let t = rtc::read(&mut rig, pclk).unwrap();
        rig.lines.push(time_line(&t));
        assert_same(title, &case(&stock, title), &rig.lines);
    }

    let mut rig = chip(&running);
    rtc::start(&mut rig, pclk).unwrap();
    assert_same("start", &case(&stock, "start"), &rig.lines);

    let mut rig = chip(&running);
    let t = DateTime {
        year: 2027,
        month: 1,
        day: 31,
        hour: 23,
        minute: 59,
        second: 58,
    };
    rtc::set(&mut rig, pclk, &t).unwrap();
    assert_same("set", &case(&stock, "set"), &rig.lines);

    // The boot check: an invalid time gets stock's default, with the real
    // weekday where stock writes 1.
    let mut rig = chip(&[]);
    let read = rtc::read(&mut rig, pclk).unwrap();
    assert!(!read.valid());
    rtc::set(&mut rig, pclk, &rtc::DEFAULT).unwrap();
    rig.lines.push(time_line(&rtc::DEFAULT));
    let mut boot = case(&stock, "boot check");
    let last = boot.pop().unwrap();
    assert_eq!(&last[last.len() - 14..], "00001226010626");
    boot.push(last[..last.find(" record").unwrap()].to_string());
    let weekday = boot
        .iter()
        .position(|l| l.ends_with("00001226010626"))
        .unwrap();
    boot[weekday] = boot[weekday].replace("00001226010626", "00001226050626");
    assert_same("boot check", &boot, &rig.lines);
}

#[test]
fn clock_write_retries_once_as_stock_does() {
    let pclk = clock::LOSSLESS.clocks().pclk_hz;
    let mut rig = Rig {
        failures: 1,
        ..chip(&[])
    };
    assert!(rtc::set(&mut rig, pclk, &rtc::DEFAULT).is_ok());
    let mut rig = Rig {
        failures: 2,
        ..chip(&[])
    };
    assert_eq!(
        rtc::set(&mut rig, pclk, &rtc::DEFAULT),
        Err(i2c::Error::Nak)
    );
}
