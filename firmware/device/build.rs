//! Links module 0 with `neo.ld`. The overlays.ld it includes is the one
//! `NEO_OVERLAYS` names, which tools/overlay_link.py writes for the final
//! link; without it this is the graph link of `graph/overlays.ld`.
//! tools/build-device.sh runs both. `NEO_MAP` names a link map to write.
//! Relocations stay in the ELF for tools/overlay_link.py; pack.py takes
//! only the loaded sections.

use std::path::Path;

fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
    println!("cargo:rerun-if-env-changed=NEO_OVERLAYS");
    println!("cargo:rerun-if-env-changed=NEO_MAP");
    println!("cargo:rerun-if-changed=neo.ld");
    let overlays = match std::env::var("NEO_OVERLAYS") {
        Ok(path) => path,
        Err(_) => {
            // In the graph link .code may run into HIGH_RAM.
            println!("cargo:rustc-link-arg-bins=--no-check-sections");
            format!("{dir}/graph/overlays.ld")
        }
    };
    println!("cargo:rerun-if-changed={overlays}");
    let overlays = Path::new(&overlays);
    assert_eq!(
        overlays.file_name().and_then(|n| n.to_str()),
        Some("overlays.ld"),
        "neo.ld includes a file named overlays.ld"
    );
    let parent = overlays.parent().expect("overlays.ld has a directory");
    // Searched first, so that its overlays.ld is the one neo.ld includes.
    println!("cargo:rustc-link-search={}", parent.display());
    println!("cargo:rustc-link-search={dir}");
    println!("cargo:rustc-link-arg-bins=-Tneo.ld");
    println!("cargo:rustc-link-arg-bins=--nmagic");
    println!("cargo:rustc-link-arg-bins=--emit-relocs");
    // The city's drawing for core 1 (core1/hand), if build.sh made it.
    println!("cargo:rerun-if-env-changed=NEO_HAND");
    println!("cargo:rustc-check-cfg=cfg(neo_hand)");
    if let Ok(code) = std::env::var("NEO_HAND") {
        println!("cargo:rerun-if-changed={code}");
        println!("cargo:rustc-cfg=neo_hand");
    }
    if let Ok(map) = std::env::var("NEO_MAP") {
        println!("cargo:rustc-link-arg-bins=-Map={map}");
    }
}
