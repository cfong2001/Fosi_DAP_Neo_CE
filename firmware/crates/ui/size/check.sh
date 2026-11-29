#!/usr/bin/env bash
# Links neo-ui into a bare thumbv7m image and fails past the budget:
# 48 KiB of code (.text) and 44 KiB of read-only data (.rodata: the
# fonts, icon masks and tables). Module 0's code region is 167 KiB.
set -euo pipefail
cd "$(dirname "$0")"
cargo build -q --release --locked --target thumbv7m-none-eabi
elf=target/thumbv7m-none-eabi/release/neo-ui-size
read -r text rodata < <(arm-none-eabi-size -A "$elf" | awk '$1==".text"{t=$2} $1==".rodata"{r=$2} END{print t, r}')
echo "neo-ui on thumbv7m: .text $text bytes (budget 49152), .rodata $rodata bytes (budget 45056)"
(( text <= 49152 && rodata <= 45056 ))
