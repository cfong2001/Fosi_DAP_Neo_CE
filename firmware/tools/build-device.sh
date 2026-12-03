#!/usr/bin/env bash
# Builds module 0 (the neo-device ELF) as build.sh does; extra arguments go
# to cargo (tests/test_settings_write.py adds `--features read-only`).
# CARGO_TARGET_DIR is honoured.
set -euo pipefail
cd "$(dirname "$0")/.."
# Module 0 builds with a pinned nightly: core rebuilt for size with panics as
# a trap, the machine outliner and no inlining by threshold. Together they
# take 10.7 KB off module 0; test_frame and test_latency hold their targets.
# No cross-crate inlining of small functions and MIR optimisation level 1,
# with the per-crate levels in Cargo.toml, take 1.7 KB more.
RUSTFLAGS="-Zunstable-options -Cpanic=immediate-abort -Cllvm-args=-enable-machine-outliner=always -Cllvm-args=-inline-threshold=0 -Zcross-crate-inline-threshold=never -Zmir-opt-level=1" \
  cargo "+$(cat device-toolchain.txt)" build --release --locked -p neo-device \
  --target thumbv7m-none-eabi -Zbuild-std=core -Zbuild-std-features=optimize_for_size "$@"
