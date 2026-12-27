#!/usr/bin/env bash
# Build module 0 and the core-1 programs, pack them into out/neo.img and print
# the image's SHA-256. The programs need arm-none-eabi-gcc 13.2.1.
# With --test-119hz, build the experiment of release/test-119hz instead (the
# device's panel-119hz feature), in a target directory and an output of its own.
# With --shelf, build the interface with the album shelf the same way.
# With --city, build the interface whose Music is a city the same way.
# With --city-meter, build that with what its frames take on the screen.
# With --check, also fail unless the hash equals the one pinned in PINS.txt.
# CARGO_TARGET_DIR is honoured, so two target directories can be compared.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
cd "$here"

check=false
name=neo.img                    # in PINS.txt and release/
out=out/neo.img
target_dir=${CARGO_TARGET_DIR:-target}
features=()
programs=core1                  # their directory: one for each set of flags
core1=()
assets=()
for arg in "$@"; do
  case "$arg" in
    --check) check=true ;;
    --shelf)
      name=shelf/neo.img
      out=out/shelf.img
      target_dir=$target_dir/shelf
      features=(--no-default-features --features shelf)
      ;;
    --city)
      name=city/neo.img
      out=out/city.img
      target_dir=$target_dir/city
      features=(--features city)
      programs=core1-hand
      core1=(HAND=1)
      assets=(--assets crates/ui-assets/data/city.blob)
      ;;
    --city-meter)
      name=city-meter
      out=out/city-meter.img
      target_dir=$target_dir/city-meter
      features=(--features meter)
      programs=core1-hand
      core1=(HAND=1)
      assets=(--assets crates/ui-assets/data/city.blob)
      ;;
    --test-119hz)
      name=test-119hz/neo.img
      out=out/test-119hz.img
      target_dir=$target_dir/test-119hz
      features=(--features panel-119hz)
      ;;
    *) echo "usage: $0 [--test-119hz | --shelf | --city | --city-meter] [--check]" >&2; exit 2 ;;
  esac
done
export CARGO_TARGET_DIR=$target_dir

mkdir -p "$target_dir"
core1_build=$(cd "$target_dir" && pwd)/$programs
make -C core1 --no-print-directory -j"$(nproc)" BUILD="$core1_build" "${core1[@]}" programs
if [[ ${#core1[@]} -gt 0 ]]; then
  # What core 1 draws of the city, which module 0 carries in an overlay.
  tools/build-hand.sh "$core1_build/hand.bin"
  export NEO_HAND=$core1_build/hand.bin
fi
# Module 0, with the pinned nightly and its flags.
tools/build-device.sh "${features[@]}"
python3 tools/pack.py --elf "$target_dir/thumbv7m-none-eabi/release/neo-device" \
  --core1 "$core1_build" "${assets[@]}" --out "$out"

sha=$(sha256sum "$out" | cut -d' ' -f1)
echo "$out sha256 $sha"

# Refuse any image the stock installer or boot path could reject.
python3 tools/flash_gate.py "$out" > "$out.flash-gate.json"

# Refuse a module 0 whose RAM regions leave less than their reserves, or
# whose RAM stock's update path would overwrite while live (DESIGN.md, "RAM").
python3 tools/ram_map.py --check "$target_dir/thumbv7m-none-eabi/release/neo-device" > "$out.ram-map.txt"
grep '^free RAM' "$out.ram-map.txt"

if $check; then
  pinned=$(awk -v name="$name" '$1 == name { print $2 }' PINS.txt)
  if [[ "$sha" != "$pinned" ]]; then
    echo "$out does not match PINS.txt ($pinned)" >&2
    exit 1
  fi
  echo "matches PINS.txt"
fi
