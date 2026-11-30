#!/usr/bin/env bash
# Build module 0 and the core-1 programs, pack them into out/neo.img and print
# the image's SHA-256. The programs need arm-none-eabi-gcc 13.2.1.
# With --check, also fail unless the hash equals the one pinned in PINS.txt.
# CARGO_TARGET_DIR is honoured, so two target directories can be compared.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
cd "$here"

check=false
case "${1-}" in
  --check) check=true ;;
  '') ;;
  *) echo "usage: $0 [--check]" >&2; exit 2 ;;
esac

target_dir=${CARGO_TARGET_DIR:-target}
mkdir -p "$target_dir"
core1_build=$(cd "$target_dir" && pwd)/core1
make -C core1 --no-print-directory -j"$(nproc)" BUILD="$core1_build" programs
# Module 0 builds with a pinned nightly: core rebuilt for size with panics as
# a trap, the machine outliner and no inlining by threshold. Together they
# take 10.7 KB off module 0; test_frame and test_latency hold their targets.
# No cross-crate inlining of small functions and MIR optimisation level 1,
# with the per-crate levels in Cargo.toml, take 1.7 KB more.
RUSTFLAGS="-Zunstable-options -Cpanic=immediate-abort -Cllvm-args=-enable-machine-outliner=always -Cllvm-args=-inline-threshold=0 -Zcross-crate-inline-threshold=never -Zmir-opt-level=1" \
  cargo "+$(cat device-toolchain.txt)" build --release --locked -p neo-device \
  --target thumbv7m-none-eabi -Zbuild-std=core -Zbuild-std-features=optimize_for_size
python3 tools/pack.py --elf "$target_dir/thumbv7m-none-eabi/release/neo-device" \
  --core1 "$core1_build" --out out/neo.img

sha=$(sha256sum out/neo.img | cut -d' ' -f1)
echo "out/neo.img sha256 $sha"

# Refuse any image the stock installer or boot path could reject.
python3 tools/flash_gate.py out/neo.img > out/neo.img.flash-gate.json

if $check; then
  pinned=$(awk '$1 == "neo.img" { print $2 }' PINS.txt)
  if [[ "$sha" != "$pinned" ]]; then
    echo "out/neo.img does not match PINS.txt ($pinned)" >&2
    exit 1
  fi
  echo "matches PINS.txt"
fi
