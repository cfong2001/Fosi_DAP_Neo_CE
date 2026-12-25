fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
    println!("cargo:rerun-if-changed=hand.ld");
    println!("cargo:rustc-link-arg-bins=-T{dir}/hand.ld");
    println!("cargo:rustc-link-arg-bins=--nmagic");
}
