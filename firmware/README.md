# Neo firmware in Rust

A firmware for the Fosi DAP Neo, written from scratch in Rust.
It uses what CE learned by reverse engineering the stock firmware.
Improvements become ordinary code instead of binary patches.
The design and the milestone plan are in [DESIGN.md](DESIGN.md).

## Milestone 1: a hardware-test candidate, not a release

This image has not run on a player yet.
Flash it only to test it, on a unit whose recovery you have already proven, and then restore a release.

What it should do:

- Hold the power rail on GPIO2.6, so the player stays on when you let go of the power key.
- Bring up the 240 by 320 panel and the backlight, at stock's middle brightness setting.
- Draw eight colour bars (white, yellow, cyan, green, magenta, red, blue, grey) over a black lower third.
- Show a step count in seven-segment digits, starting at 0. It goes up or down as the wheel turns.
- Light a square at the bottom left while OK is held, and one at the bottom right while power is held.
- Switch off after the power key is held for 2 seconds. The screen goes dark and the player turns off when you release the key.

The power-on press does not count: power-off is armed only after the key has been up once.
On USB power the player cannot cut its own rail, so after a long press it stays dark until you unplug it.

What is proven, and how:

- `tests/stock_oracle.py` runs stock DP3_V137's own board init, key init, panel init, backlight, key scan and wheel decoder under Unicorn and records their register accesses.
  The Rust drivers replay each one on a recording fake bus (`crates/hal/tests/stock_oracle.rs`).
  Board init, key init, the backlight and the key scan match stock access for access, with the same delays.
  The wheel decoder matches stock's counters on every sample.
  The panel gets stock's 63 init bytes with stock's reset timing.
- `tests/test_boot.py` boots the packed image in emulation into its main loop.
  It checks the power hold, the panel init bytes, a full test screen, the wheel, the keys and the long press.

One deliberate difference from stock: stock drives the panel through the SoC's display controller.
This image drives the same pins as GPIO, as NeoPod does on the Neo, because the controller's clock and timing setup has not been traced.
See `crates/hal/src/panel.rs`.

### Testing it on a player

1. Prove recovery first, following [release/FLASH_REVIEW.md](../release/FLASH_REVIEW.md), "Establish recovery before first flash".
   Take the two-pass full Rockusb backup with `tools/backup_stock.py`, and have a stock or CE recovery image ready.
2. Build the image with `./build.sh --check` and confirm its SHA-256 matches `PINS.txt`.
3. Flash `out/neo.img` with the qualified Rockusb procedure in the same document, "Repeating the qualified Rockusb procedure".
   Write both slots, read back every byte and compare.
   Do not use the stock updater: the image is named `neo.img` so the updater cannot pick it up.
4. Unplug USB, put the card back and start with the physical reset button, then the power key.
5. Record what you see, with the image hash:
   - Does the player stay on after you release the power key?
   - Do the bars show in the order above, the right way up, with no tearing or shifted rows?
   - Which way of turning raises the count, and does one detent move it by one?
   - Do the OK and power squares light while held?
   - Does a 2-second hold darken the screen, and does the player turn off on release?
6. Restore a release with the same Rockusb procedure and check that it boots.

If the screen stays dark or the player turns off as soon as you let go of the power key, go straight to step 6.

`build.sh` names the image `out/neo.img` on purpose.
Do not rename it to `DP3_Vnnn.IMG` or `RKNANOFW.IMG`.
The stock updater installs files with those names.

## Layout

- `crates/core`: pure logic with no hardware access, tested on the host. It holds the library's natural sort, ported from CE.
- `crates/hal-regs`: the register map, generated from the single table `registers.txt`, the only `unsafe` MMIO code, and the recording fake bus for host tests.
- `crates/hal`: the core-0 drivers (GPIO, clocks, power hold, panel, backlight, keys and wheel) and the test screen.
- `device`: the module 0 binary for the system core, with its linker script `neo.ld`.
- `tools/pack.py`: packs the device ELF into a DP3 image built from stock `DP3_V137.img`.
- `tools/gen_sort_fixture.py`: writes the sort fixture from CE's host reference.
- `tests/test_boot.py`: boots the packed image under Unicorn and drives its inputs.
- `tests/stock_oracle.py`: records stock's own hardware routines into `crates/hal/tests/stock/`.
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
python3 tests/stock_oracle.py --check
python3 tests/test_boot.py
```

`build.sh` prints the image's SHA-256.
With `--check` it fails unless the hash matches `PINS.txt`.
The build is reproducible across target directories and checkout paths.
Update `PINS.txt` in the same commit as any change to the image.

## License

GPL-3.0-or-later, like the rest of this repository.
