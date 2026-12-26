//! Generates the register constants from `registers.txt`.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::{env, fs, path::Path};

struct Register {
    address: u32,
    count: u32,
    fields: Vec<(String, u32, u32)>,
}

fn parse_bits(text: &str) -> (u32, u32) {
    let (high, low) = text.split_once(':').unwrap_or((text, text));
    let parse = |s: &str| {
        s.parse::<u32>()
            .unwrap_or_else(|_| panic!("bad bit number {s}"))
    };
    let (high, low) = (parse(high), parse(low));
    assert!(low <= high && high < 32, "bits {text} out of range");
    (low, high - low + 1)
}

fn main() {
    let table = fs::read_to_string("registers.txt").expect("registers.txt");
    println!("cargo:rerun-if-changed=registers.txt");
    let mut blocks: BTreeMap<String, BTreeMap<String, Register>> = BTreeMap::new();
    for (number, line) in table.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let at = |what: &str| format!("registers.txt:{}: {what}", number + 1);
        let columns: Vec<&str> = line.split_whitespace().collect();
        assert!(
            columns.len() >= 4,
            "{}",
            at("need address, register, field, bits")
        );
        let address = u32::from_str_radix(columns[0].trim_start_matches("0x"), 16)
            .unwrap_or_else(|_| panic!("{}", at("bad address")));
        let (block, name) = columns[1].split_once('.').expect("BLOCK.REGISTER");
        let (name, count) = match name.split_once('[') {
            Some((name, rest)) => (
                name,
                rest.trim_end_matches(']').parse().expect("array count"),
            ),
            None => (name, 1),
        };
        let registers = blocks.entry(block.to_lowercase()).or_default();
        if columns[2] == "-" {
            assert_eq!(columns[3], "31:0", "{}", at("a register row spans 31:0"));
            let old = registers.insert(
                name.to_string(),
                Register {
                    address,
                    count,
                    fields: Vec::new(),
                },
            );
            assert!(old.is_none(), "{}", at("register declared twice"));
        } else {
            let register = registers
                .get_mut(name)
                .unwrap_or_else(|| panic!("{}", at("field before its register")));
            assert_eq!(
                register.address,
                address,
                "{}",
                at("field address differs from its register")
            );
            let (lsb, width) = parse_bits(columns[3]);
            register.fields.push((columns[2].to_string(), lsb, width));
        }
    }

    let mut out = String::new();
    for (block, registers) in &blocks {
        writeln!(
            out,
            "pub mod {block} {{\n    #[allow(unused_imports)]\n    use crate::{{Field, Reg}};"
        )
        .unwrap();
        for (name, register) in registers {
            if register.count == 1 {
                writeln!(
                    out,
                    "    pub const {name}: Reg = Reg::at({:#010x});",
                    register.address
                )
                .unwrap();
            } else {
                let items: Vec<String> = (0..register.count)
                    .map(|i| format!("Reg::at({:#010x})", register.address + 4 * i))
                    .collect();
                writeln!(
                    out,
                    "    pub const {name}: [Reg; {}] = [{}];",
                    register.count,
                    items.join(", ")
                )
                .unwrap();
            }
            for (field, lsb, width) in &register.fields {
                writeln!(
                    out,
                    "    pub const {name}_{field}: Field = Field::new({lsb}, {width});"
                )
                .unwrap();
            }
        }
        writeln!(out, "}}").unwrap();
    }
    let path = Path::new(&env::var("OUT_DIR").expect("OUT_DIR")).join("registers.rs");
    fs::write(path, out).expect("write registers.rs");
}
