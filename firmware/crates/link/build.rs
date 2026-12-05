//! Generates the ABI constants and the layout checks from
//! `core1/include/ce_core1_abi.h`, the only source of truth for the ABI.
//!
//! Every `#define CE_NAME <literal>` becomes `pub const CE_NAME: u32`. Every
//! field offset (`CE_HOST_OFS_*`, `CE_DSP_OFS_*`, `CE_IMG_OFS_*`) and struct
//! size (`CE_HOST_BYTES`, `CE_DSP_BYTES`, `CE_IMG_BYTES`) becomes a
//! compile-time assertion on the `#[repr(C)]` structs in `src/abi.rs`, so a
//! field the header adds, drops, renames or moves fails the build.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::{env, fs};

const HEADER: &str = "../../core1/include/ce_core1_abi.h";
const STRUCTS: [(&str, &str, &str); 3] = [
    ("CE_HOST_OFS_", "CE_HOST_BYTES", "HostBlock"),
    ("CE_DSP_OFS_", "CE_DSP_BYTES", "DspBlock"),
    ("CE_IMG_OFS_", "CE_IMG_BYTES", "ImageHeader"),
];

fn main() {
    println!("cargo:rerun-if-changed={HEADER}");
    let text = fs::read_to_string(HEADER).expect("read ce_core1_abi.h");
    let mut consts = String::new();
    let mut checks = String::new();
    let mut sizes = 0;
    for line in text.lines() {
        let mut words = line.split_whitespace();
        let (Some("#define"), Some(name), Some(value)) = (words.next(), words.next(), words.next())
        else {
            continue;
        };
        let parsed = match value.strip_prefix("0x") {
            Some(hex) => u32::from_str_radix(hex, 16),
            None => value.parse(),
        };
        let (true, Ok(value)) = (name.starts_with("CE_"), parsed) else {
            continue;
        };
        writeln!(consts, "pub const {name}: u32 = {value:#x};").unwrap();
        for (prefix, size, ty) in STRUCTS {
            if let Some(field) = name.strip_prefix(prefix) {
                let field = field.to_lowercase();
                writeln!(
                    checks,
                    "const _: () = assert!(core::mem::offset_of!({ty}, {field}) == {name} as usize, \"{ty}.{field}\");"
                )
                .unwrap();
            } else if name == size {
                sizes += 1;
                writeln!(
                    checks,
                    "const _: () = assert!(core::mem::size_of::<{ty}>() == {name} as usize, \"{ty} size\");"
                )
                .unwrap();
            }
        }
    }
    assert_eq!(sizes, STRUCTS.len(), "{HEADER} lacks a struct size");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("abi_consts.rs"), consts).unwrap();
    fs::write(out.join("abi_checks.rs"), checks).unwrap();
}
