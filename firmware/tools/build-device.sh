#!/usr/bin/env bash
# Builds module 0 (the neo-device ELF) as build.sh does; extra arguments go
# to cargo (tests/test_settings_write.py adds `--features read-only`).
# CARGO_TARGET_DIR is honoured.
#
# Two links (DESIGN.md, "Overlays"): the graph link keeps every function in
# module 0, tools/overlay_link.py plans the overlays from its map and
# relocations, and the final link places them in the overlay window. The
# same tool then checks the final link and fails the build if module 0 and
# an overlay could disagree.
set -euo pipefail
cd "$(dirname "$0")/.."
target_dir=${CARGO_TARGET_DIR:-target}
mkdir -p "$target_dir/overlays"
work=$(cd "$target_dir/overlays" && pwd)
elf="$target_dir/thumbv7m-none-eabi/release/neo-device"
# Module 0 builds with a pinned nightly: core rebuilt for size with panics as
# a trap, the machine outliner and no inlining by threshold. Together they
# take 10.7 KB off module 0; test_frame and test_latency hold their targets.
# No cross-crate inlining of small functions and MIR optimisation level 1,
# with the per-crate levels in Cargo.toml, take 1.7 KB more.
link() {
  RUSTFLAGS="-Zunstable-options -Cpanic=immediate-abort -Cllvm-args=-enable-machine-outliner=always -Cllvm-args=-inline-threshold=0 -Zcross-crate-inline-threshold=never -Zmir-opt-level=1" \
    cargo "+$(cat device-toolchain.txt)" build --release --locked -p neo-device \
    --target thumbv7m-none-eabi -Zbuild-std=core -Zbuild-std-features=optimize_for_size "$@"
}
NEO_MAP="$work/graph.map" link "$@"
cp "$elf" "$work/graph.elf"
python3 tools/overlay_link.py plan --elf "$work/graph.elf" --map "$work/graph.map" \
  --out "$work/overlays.ld"
NEO_OVERLAYS="$work/overlays.ld" NEO_MAP="$work/final.map" link "$@"
python3 tools/overlay_link.py check --elf "$elf" --map "$work/final.map" \
  --plan "$work/overlays.ld"
