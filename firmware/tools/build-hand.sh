#!/usr/bin/env bash
# Builds the city's drawing for core 1 (core1/hand) and writes its code to
# the file named. CARGO_TARGET_DIR is honoured; it builds in a directory of
# its own below that, as its flags are not module 0's.
set -euo pipefail
out=$1
cd "$(dirname "$0")/.."
target_dir=${CARGO_TARGET_DIR:-target}/hand
RUSTFLAGS="-Ctarget-cpu=cortex-m3 -Zunstable-options -Cpanic=immediate-abort" CARGO_TARGET_DIR=$target_dir \
  cargo "+$(cat device-toolchain.txt)" build --release --locked -p neo-hand \
  --target thumbv7m-none-eabi -Zbuild-std=core
arm-none-eabi-objcopy -O binary "$target_dir/thumbv7m-none-eabi/release/neo-hand" "$out"
