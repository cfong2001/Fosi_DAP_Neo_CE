# Neo firmware in Rust

A firmware for the Fosi DAP Neo, written from scratch in Rust.
It uses what CE learned by reverse engineering the stock firmware.
Improvements become ordinary code instead of binary patches.
The design and the milestone plan are in [DESIGN.md](DESIGN.md).

## Do not flash this image

This is milestone 0, a skeleton.
It does not hold the power rail and drives no display.
A real player that boots it sits dark until you reset it.
The image is proven only in emulation (`tests/test_boot.py`).

`build.sh` names it `out/neo.img` on purpose.
Do not rename it to `DP3_Vnnn.IMG` or `RKNANOFW.IMG`.
The stock updater installs files with those names.

## Layout

- `crates/core`: pure logic with no hardware access, tested on the host. It holds the library's natural sort, ported from CE.
- `crates/device`: the module 0 binary for the system core, with its linker script `neo.ld`.
- `tools/pack.py`: packs the device ELF into a DP3 image built from stock `DP3_V137.img`.
- `tools/gen_sort_fixture.py`: writes the sort fixture from CE's host reference.
- `tests/test_boot.py`: boots the packed image under Unicorn.
- `tests/test_pack.py`: checks that `pack.py` refuses bad inputs.
- `PINS.txt`: the image hash a build must reproduce.

## Build and test

The toolchain is pinned in `rust-toolchain.toml`, and rustup installs it.
The Python tests need `unicorn` 2.1.4.

```sh
cd firmware
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo clippy --release -p neo-device --target thumbv7m-none-eabi -- -D warnings
cargo test
./build.sh --check
python3 tools/gen_sort_fixture.py --check
python3 tests/test_pack.py
python3 tests/test_boot.py
```

`build.sh` prints the image's SHA-256.
With `--check` it fails unless the hash matches `PINS.txt`.
The build is reproducible across target directories and checkout paths.
Update `PINS.txt` in the same commit as any change to the image.

## License

GPL-3.0-or-later, like the rest of this repository.
