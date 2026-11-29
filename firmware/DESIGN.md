# Neo firmware design

This firmware replaces stock module 0, the resident image of the Neo's system core, with Rust built from source.
It keeps Fosi's update container, the stock boot path and the stock contract for the decoder core.
CE's reverse engineering supplies the hardware facts, and each one is cited below.
New features become ordinary code with tests instead of binary patches.

## Goal: replace patched CE, flashed as safely

This firmware will replace the patched CE image as the main release.
The patcher then becomes a legacy tool, kept as a "stock plus fixes" image for people who want Fosi's own code.

The new firmware is meant to be better than patched CE, not identical to it.
The comparison with known-good firmware is about flashing.
An image must be one that the stock installer and boot path accept, in the same way as images already flashed on hardware.

`tools/flash_gate.py` checks this on every build, against stock DP3_V137.img.
That is the template the image is packed from, and it has been flashed and booted on hardware.

- **Package.** CE's pre-flash audit (`tools/prepare_flash.py`) must pass: 82 modules, an aligned and matching header mirror, the trailer CRC, the stock 13 MiB transfer and no segment outside it. `validate_grown` must also pass.
- **Everything outside module 0 is stock.** Every byte except module 0's code and data, its record, the header date, their mirror copies and the CRC equals the template. The boot validator (module 1), the installer (module 8) and every resource are therefore the code that already flashed.
- **Boot contract.** Code at 0x03050000 within the stock length, the 8-byte entry vector at 0x03004000 with SP 0x03004000 and a reset address inside the code, and .bss inside system RAM.

The gate does not test behaviour.
`tests/test_boot.py` checks the reset path under emulation, and the first hardware flash checks the rest.
The release keeps the patched image as the default until the new firmware boots, plays and recovers on hardware, and its features are at least the patched image's.

## What runs where

The RKNanoD has two Cortex-M3 cores ([platform_architecture.md](../analysis/platform_architecture.md)).

- Core 0, the system core, runs this Rust firmware. It owns storage, the library, the UI, input, power and the audio output path.
- Core 1, the decoder core, runs one decoder program at a time. These programs stay in C, because the decoders worth using (libFLAC, libmad, Tremor, libopus) are C libraries. Every program also runs the EQ and the ReplayGain gain that core 0 designs, on the PCM it decodes (`core1/runtime/eq.c`, ABI.md "EQ"), so core 0 only copies PCM to the output.
- Core 0 loads a decoder program into core 1's RAM, resets core 1 and exchanges frames with it through the mailbox and shared-RAM contract in [core1_loader_protocol.md](../analysis/core1_loader_protocol.md). That contract is the only boundary between the two languages.

## Crates

- `crates/core` holds logic that touches no hardware. It is `no_std`, and every module builds and tests on the host. Today it holds the natural sort.
- Other host-testable crates sit beside it under `crates/`, one per domain (for example the FAT reader, tags, playlists, EQ). The workspace picks up every directory in `crates/` without an edit to `Cargo.toml`.
- `crates/hal-regs` holds the register map, generated from one table (`registers.txt`), and the only `unsafe` MMIO code. It also provides a recording fake bus for host tests.
- `crates/hal` holds the drivers (GPIO, board init, clock, backlight, panel, keys and wheel, jack detect, I2C0, the CS43198 DAC, I2S1, DMA channel 5, and the DW-MMC hosts with the SD card and internal eMMC behind them). Its tests replay stock module 0's own init routines, recorded under emulation, and require the same register writes in the same order (`tests/stock_oracle.py`).
- `device` is the module 0 binary. It holds the boot contract (`neo.ld` and the reset path) and wires the drivers together.

Logic moves into `crates/core` whenever it can be separated from a register.
A board crate stays a thin layer of register reads and writes.

## Boot contract

The stock boot chain runs module 1, and module 1 loads module 0 from the module table.
NeoPod proved on hardware that a replacement module 0 boots this way.
These are the rules, with the file that enforces each one.

| Rule | Value | Enforced by |
| --- | --- | --- |
| Code address | `0x03050000`, starting with the vector table | `neo.ld`, `pack.py` |
| Code length | at most `0x29C14`, the stock module 0 code length | `neo.ld`, `pack.py` |
| Data segment | exactly the 8-byte entry vector, loaded to `0x03004000` | `neo.ld`, `pack.py` |
| Entry vector | initial SP `0x03004000`, then the reset address with the Thumb bit | `pack.py`, `test_boot.py` |
| Stack | `0x03000000` to `0x03004000`, below the data segment | `neo.ld`, `test_boot.py` |
| `.bss` | inside RAM `0x03004000` to `0x0304C000`, zeroed by reset | `neo.ld`, `pack.py`, `test_boot.py` |
| HIGH_RAM | `0x0307F000`, `0x20000` bytes, never loaded; below it stock module 8's window for the update path | `neo.ld`, `pack.py`, `machine.py` |

The reset path follows stock's own entry at `0x030556b0`.
It masks interrupts and takes SP from the linker script, because nothing proves that the loader sets SP.
It zeroes `.bss` in assembly before any Rust code runs.
It then turns off SysTick, disables and clears NVIC lines 0 to 255, clears SHCSR, points VTOR at its own table and clears active exceptions.
In milestone 0 it then waits for interrupts forever.

`tools/pack.py` builds the image from stock `DP3_V137.img`.
Only module 0's code, data and module record change, and the CRC is recomputed.
The header mirror stays at `0xC94000`.
`tests/test_boot.py` loads the packed image the way module 1 does and checks every memory access the reset path makes.

## Milestones

Each milestone ends in a check that a script reruns.

0. **Skeleton.** The workspace, the boot contract, the natural sort and CI. The check is `test_boot.py` plus the image hash in `PINS.txt`.
1. **Power hold, LCD and wheel.** Drive power hold on GPIO2.6 high, then bring up the 240 by 320 panel on the 8080 bus on GPIO0 and the backlight PWM on GPIO2.4. Read the wheel quadrature on GPIO2.12 and GPIO2.13 and OK on GPIO2.14 ([neopod_xref.md](../analysis/neopod_xref.md) A1, A10, B2 to B4, B9). Confirm Rockusb recovery (B18) before the first flash. The check is the first hardware boot: the player stays on, draws a test screen and counts wheel steps.
2. **Storage and FAT.** Read the SD card and internal storage through the DW-MMC controller ([storage_stack.md](../analysis/storage_stack.md), [block_device_dispatch.md](../analysis/block_device_dispatch.md)). The FAT16, FAT32 and exFAT reader lives in `crates/core`. The check is host tests over disk images and a file read on hardware from each medium.
3. **Audio path.** Feed I2S from a DMA ring in data RAM. Set up the CS43198 over I2C at `0x66`, the 8-bit address form, from the stock sequence ([dac_audio_path.md](../analysis/dac_audio_path.md), [dac_init_table.txt](../analysis/dac_init_table.txt)). Run one decoder, FLAC, on core 1. The check is decoder output that matches the reference decoder bit for bit in emulation, then a FLAC file that plays on hardware.
4. **Library and UI.** Scan, index and browse, sorted by `neo_core::sort`. The check is host tests for the index and a browse of a 10,000-track card on hardware.
5. **CE features.** Port M3U, gapless warm start, the theater background, the lock-screen title, fitted EQ presets and full-precision Vorbis from Tremor. Each port reuses CE's test vectors.
6. **Stock features.** Add the other decoders (ALAC, APE, DSD), Bluetooth, USB mass storage, USB DAC, the 21 languages, e-books and lyrics. The check is a parity list against Fosi V162.
7. **Power work.** Add clock tiers per workload, a tick that stops at idle, storage DMA and a watchdog interrupt before reset, using the SDK as a reference ([source_firmware.md](../research/source_firmware.md) section 3). The check is battery current measured against stock V137 under the plan in [power_and_features.md](../analysis/power_and_features.md).

## Lessons

These come from CE's analysis, from NeoPod and from building this skeleton.

- **`.data` holds only the entry vector.** Module 1 copies the data segment and nothing else initialises RAM, so a global with a nonzero start value would read garbage. `neo.ld` fails the link instead. Source: NeoPod `platform/device/board/echo_device.ld` and its `docs/architecture.md` image rules.
- **Stock starts from the data vector, not the code vector table.** Stock's entry vector holds SP `0x03004000` and reset `0x030556b1`. That routine quiets SysTick and the NVIC, zeroes `.bss` and sets VTOR. Only then does it load SP and PC from the code table, whose `0x03061f8b` is the main routine. Source: module 0 disassembly, `0x030556b0` to `0x03055724`.
- **The stack lives below the data segment.** SP `0x03004000` grows down into `0x03000000` to `0x03004000`, the bottom of SYSRAM0 ([rknanod_trm.md](../analysis/rknanod_trm.md), Table 12-1). No module record in DP3_V137 loads anything there.
- **Neo jack detection needs pull register bit 1.** The 3.5 mm detect input is GPIO0.13, and NeoPod sets its pull register bit to 1 on every boot. Bit 0 left the unplugged signal unstable and caused repeated pause and resume. NeoPod debounces removal for 150 ms and insertion for 1.2 s. Source: NeoPod `CHANGELOG.md`, v1.7.4 to v1.8.0.
- **Load decoder programs from internal storage.** NeoPod reads its four core 1 programs and its rescan overlay from `/.echo/` on the SD card (`platform/device/board/core1.c`, `overlay.c`). Without those card files it cannot decode. Stock loads its decoders from the firmware image ([core1_loader_protocol.md](../analysis/core1_loader_protocol.md)), and this firmware will too.
- **Stock reloads the decoder on every track.** It copies the program again and resets core 1 on each codec open, even for the same codec ([core1_loader_protocol.md](../analysis/core1_loader_protocol.md) section 0). Gapless playback needs the program to stay resident between tracks of one format.
- **Integer widths must not follow the host.** NeoPod's host build fails `-Werror=conversion` on Linux, where `long` is 64 bits, because it is developed on Windows, where `long` is 32 bits ([source_firmware.md](../research/source_firmware.md) section 1). In Rust, `usize` is 64 bits in host tests and 32 bits on the device. Code in `crates/core` uses fixed-width types for every value it stores or compares.
- **Pin the compiler.** NeoPod v1.8.2 builds deterministically with one compiler, but GCC 10.3, 13.2 and 14.2 all miss its released image ([source_firmware.md](../research/source_firmware.md) section 1). `rust-toolchain.toml` pins Rust 1.97.0, `PINS.txt` pins the image hash, and CI rebuilds against it. The hash is the same across target directories and checkout paths.
- **The RKNanoD SDK is a reference only.** 412 of its 533 source files end "All rights reserved", and the upload has no licence file. None of its code may be copied into this GPL-3.0 firmware. Read it for registers, bit meanings and sequences, then write the code fresh ([source_firmware.md](../research/source_firmware.md) section 4).
- **The SDK's voltage switch pin is the Neo's charge input.** The SDK drives GPIO2A3 to switch the core voltage. On the Neo, GPIO2.3 is the charge-status input that stock board init reads ([neopod_xref.md](../analysis/neopod_xref.md) A1). Leave that switch out of any power code taken from the SDK.
- **Validate images with `validate_grown`.** `firmware_patch.validate` pins the V137 length `0xD00004` and the mirror at `0xC94000`. It therefore refuses a correct image with any other layout. `validate_grown` derives both values from the image (`patches/framework/tools/validate_grown.py`), and `pack.py` runs it on every image.
- **Keep the audio ring in data RAM.** HIGH_RAM shares its SRAM with the code at `0x03050000`. With the ring there, NeoPod saw I2S underruns at 192 kHz while the screen was on (NeoPod `docs/architecture.md`, device playback).
- **A new image starts at the next power cycle.** A warm reboot does not work on this hardware (NeoPod `docs/architecture.md`, USB).
- **Unicorn 2.1.4 breaks IT blocks under memory hooks.** A load or store inside an IT block, at an address a memory hook covers, leaves the IT state live after the block. The next instructions then run as predicated, or a conditional branch faults as invalid. `test_boot.py` therefore models registers with `mmio_map` callbacks and hooks only memory where any access is already a fault.
- **Stock's reset helper waits 5 µs.** 0x0305261c ends in a 5 µs busy wait. The audio drivers use `clock::reset_settled`, which keeps it. Milestone 1's PWM reset predates this and skips the wait.
- **Unicorn 2.1.4 rejects `yield` in M-profile mode.** `core::hint::spin_loop` emits `yield`, and `halt` uses it. A fault under emulation therefore stops `test_boot.py` with an invalid-instruction error at `halt`, not with a spin.
