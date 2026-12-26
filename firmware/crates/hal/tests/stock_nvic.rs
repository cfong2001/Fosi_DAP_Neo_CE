//! The interrupt controller helpers against stock DP3_V137's own, recorded
//! under Unicorn by `firmware/tests/stock_nvic.py`: every read and write,
//! in order.

use std::fs;

use neo_hal::nvic;
use neo_hal_regs::fake::Recorder;

/// Module 1's priority table (0x0307e51c), a word per vector from 0.
const STOCK_TABLE: [u32; 57] = [
    0xfffffffd, 0xfffffffd, 0xfffffffe, 0xffffffff, 0x0, 0x0, 0x0, 0x3ff8, 0x3ff8, 0x3ff8, 0x3ff8,
    0x3ff8, 0x3ff8, 0x3ff8, 0xc0, 0x88, 0x90, 0x80, 0xb8, 0x40, 0x40, 0x80, 0x0, 0x48, 0x0, 0xc0,
    0xc0, 0x80, 0xc0, 0xa0, 0xa8, 0xb0, 0xb8, 0x50, 0x3ff8, 0x3ff8, 0xc0, 0x3ff8, 0x3ff8, 0xb8,
    0x3ff8, 0x78, 0xb8, 0xb8, 0xb8, 0xb8, 0xb8, 0xb8, 0xb8, 0xb8, 0x3ff8, 0x3ff8, 0x3ff8, 0x3ff8,
    0x3ff8, 0x3ff8, 0x3ff8,
];

/// The fixture's cases: name, then its access lines without register names.
fn cases() -> Vec<(String, Vec<String>)> {
    let path = format!("{}/tests/stock/nvic.txt", env!("CARGO_MANIFEST_DIR"));
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let mut cases: Vec<(String, Vec<String>)> = Vec::new();
    for line in text.lines().filter(|l| !l.starts_with('#')) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        match cols[0] {
            "set" => {}
            "case" => cases.push((cols[1..].join(" "), Vec::new())),
            _ => cases.last_mut().unwrap().1.push(cols[..3].join(" ")),
        }
    }
    cases
}

fn ours(case: &str) -> Vec<String> {
    let mut bus = Recorder::new();
    let mut words = case.split(' ');
    let name = words.next().unwrap();
    let vector = words.next().map(|v| v.parse::<u8>().unwrap());
    match (name, vector) {
        ("priorities", None) => {
            nvic::group(&mut bus);
            for vector in 4..57u8 {
                nvic::set_priority(&mut bus, vector, STOCK_TABLE[usize::from(vector)]);
            }
        }
        ("clear", Some(v)) => nvic::clear_pending(&mut bus, v),
        ("enable", Some(v)) => nvic::enable(&mut bus, v),
        ("disable", Some(v)) => nvic::disable(&mut bus, v),
        _ => panic!("unknown case {case}"),
    }
    bus.text().lines().map(str::to_string).collect()
}

#[test]
fn nvic_matches_stock() {
    let cases = cases();
    assert_eq!(cases.len(), 7, "the fixture's cases");
    for (case, stock) in cases {
        assert_eq!(ours(&case), stock, "{case}: stock, then ours");
    }
    assert_eq!(STOCK_TABLE[usize::from(nvic::DMAC)], 0x00);
    assert_eq!(STOCK_TABLE[usize::from(nvic::MAILBOX)], 0xc0);
}
