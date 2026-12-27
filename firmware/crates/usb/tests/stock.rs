//! The controller's bring-up, endpoint setup and endpoint 0 packets
//! against stock DP3_V137's own, recorded under Unicorn by
//! `firmware/tests/stock_usb.py` into `crates/hal/tests/stock/usb_*.txt`.
//!
//! The rig models the core as the recording does: registers read back
//! what was written, GRSTCTL reads AHB idle with its reset and flush bits
//! clear, and GNPTXSTS reads 8 request slots and 128 free words. Every
//! read, write and wait must match stock in order, except the lines this
//! driver leaves out on purpose: stock sets the controller's vector and
//! enables or disables its interrupt line (NVIC), and this driver is
//! polled.

use std::collections::BTreeMap;
use std::fs;

use neo_hal::clock::MicroDelay;
use neo_hal_regs::{Bus, Reg, usb};
use neo_usb::otg::{Kind, Speed, Usb};
use neo_usb::power;

#[derive(Default)]
struct Rig {
    regs: BTreeMap<u32, u32>,
    lines: Vec<String>,
}

impl Bus for Rig {
    fn read(&mut self, reg: Reg) -> u32 {
        let mut value = self.regs.get(&reg.address()).copied().unwrap_or(0);
        if reg == usb::GRSTCTL {
            value = value & !0x39 | 1 << 31;
        } else if reg == usb::GNPTXSTS {
            value = 8 << 16 | 128;
        }
        self.lines
            .push(format!("r {:#010x} {value:#010x}", reg.address()));
        value
    }

    fn write(&mut self, reg: Reg, value: u32) {
        self.regs.insert(reg.address(), value);
        self.lines
            .push(format!("w {:#010x} {value:#010x}", reg.address()));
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

/// The fixture's cases, each its access lines without register names; a
/// fixture without cases is one case named "".
fn cases(name: &str) -> Vec<(String, Vec<String>)> {
    let path = format!(
        "{}/../hal/tests/stock/{name}.txt",
        env!("CARGO_MANIFEST_DIR")
    );
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let mut cases = vec![(String::new(), Vec::new())];
    for line in text.lines().filter(|l| !l.starts_with('#')) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        match cols[0] {
            "set" => {}
            "case" => cases.push((cols[1..].join(" "), Vec::new())),
            _ => cases
                .last_mut()
                .unwrap()
                .1
                .push(cols.iter().take(3).copied().collect::<Vec<_>>().join(" ")),
        }
    }
    cases.retain(|(name, lines)| !name.is_empty() || !lines.is_empty());
    cases
}

/// Stock's lines less its vector and interrupt line handling.
fn polled(lines: &[String]) -> Vec<String> {
    lines
        .iter()
        .filter(|l| !l.starts_with("vector") && !l.contains(" 0xe000e"))
        .cloned()
        .collect()
}

#[test]
fn open_matches_stock() {
    let stock = cases("usb_open");
    assert_eq!(stock.len(), 1);
    assert!(stock[0].1.contains(&"vector 21 0x03066919".to_string()));
    assert!(
        stock[0].1.contains(&"w 0xe000e100 0x00000020".to_string()),
        "IRQ 5 enabled"
    );
    let mut rig = Rig::default();
    power::up(&mut rig, Speed::High).unwrap();
    assert_eq!(rig.lines, polled(&stock[0].1));
}

#[test]
fn close_matches_stock() {
    let stock = cases("usb_close");
    let mut rig = Rig::default();
    power::down(&mut rig);
    assert_eq!(rig.lines, polled(&stock[0].1));
}

#[test]
fn endpoints_match_stock() {
    let stock = cases("usb_endpoints");
    assert_eq!(stock.len(), 2);
    for (case, lines) in stock {
        let size = match case.as_str() {
            "full" => Speed::Full.bulk(),
            "high" => Speed::High.bulk(),
            _ => panic!("{case}"),
        };
        let mut usb = Usb::new(Rig::default());
        usb.configure_out(1, Kind::Bulk, size);
        usb.configure_in(1, Kind::Bulk, size);
        assert_eq!(usb.bus.lines, lines, "{case}");
    }
}

#[test]
fn ep0_matches_stock() {
    let stock = cases("usb_ep0");
    assert_eq!(stock.len(), 4);
    let mut usb = Usb::new(Rig::default());
    for (case, lines) in stock {
        usb.bus.lines.clear();
        let words: Vec<&str> = case.split(' ').collect();
        match words[..] {
            ["status"] => usb.send_ep0(&[]).unwrap(),
            ["device", hex] => {
                let bytes: Vec<u8> = (0..hex.len())
                    .step_by(2)
                    .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
                    .collect();
                assert_eq!(bytes, neo_usb::msc::DEVICE_DESCRIPTOR);
                usb.send_ep0(&bytes).unwrap();
            }
            ["stall", "in"] => usb.stall(0x80),
            ["stall", "out"] => usb.stall(0x00),
            _ => panic!("{case}"),
        }
        assert_eq!(usb.bus.lines, lines, "{case}");
    }
}
