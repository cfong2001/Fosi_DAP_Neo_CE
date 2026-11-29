# Neo firmware in Rust

A firmware for the Fosi DAP Neo, written from scratch in Rust.
It uses what CE learned by reverse engineering the stock firmware.
Improvements become ordinary code instead of binary patches.
The design and the milestone plan are in [DESIGN.md](DESIGN.md).

## Hardware-test candidate: plays the microSD card, not a release

This image has not run on a player yet.
Flash it only to test it, on a unit whose recovery you have already proven, and then restore a release.

What it should do:

- Hold the power rail on GPIO2.6, so the player stays on when you let go of the power key.
- Bring up the panel and the backlight, at stock's middle brightness setting.
- Read the internal eMMC (read only) and find its ten decoders in the firmware slot it booted from.
  The title row says `Neo CE   10 decoders`, or why it found none: `no eMMC`, `no firmware slot` or `eMMC read failed`.
- Index the whole card at boot: every folder, every file it can play (by content, whatever its name) with its tags, and every `.m3u` or `.m3u8`.
  The index is bounded by RAM (176 KiB, about 1,500 tracks at 110 bytes each with long names and titles), not by a track count.
  If `/NEOCE.IDX` holds an index image whose fingerprint (every folder's names, sizes and kinds) still matches the card, it is loaded instead of reading every file again; else the index is rebuilt.
- Start playing at boot: all tracks in library order (folders by path, then files by name, both in natural order: `Disc 2` before `Disc 10`), or what `/NEOCE.CFG` asks for.
  It plays FLAC, WAV, ALAC, APE, DSD, MP3, AAC and HE-AAC, Ogg Vorbis, Opus and WMA.
  The screen lists the play order around the current track (title, else file name), highlighted; the row below shows `> 2/5 name`, and the bottom row the volume, the stream's rate and depth, and `no hp` without headphones.
- Read `/NEOCE.CFG`, a text file (format in `crates/playback/src/settings.rs`), for: the volume; the 31-band EQ in 0.1 dB, its preamp (`auto` or a level); ReplayGain (`off`, `track` or `album`, a preamp, clip protection); the scope (`all`, `folder` or `album` of the last track, or `playlist` with a path); shuffle; repeat (`off`, `all`, `one`); pausing when the headphones come out (`jack-pause`, on by default); the last track and frame, where playback resumes.
  This image only reads it. Built with `--features sd-write`, it also rewrites it in place, 3 s after a change and at power off, and writes the index image into `/NEOCE.IDX` after a rebuild: both files must already exist and be large enough (1 KiB; the index needs 64 bytes plus its words in use, at most 176 KiB), since the image never changes the FAT, a directory or a file's size (`tests/test_settings_write.py`). It never writes the internal storage.
- Apply the EQ and ReplayGain on core 0 in fixed point, with 36 dB of headroom inside and the automatic preamp; a flat EQ with no gain is bit for bit the decoded PCM.
- Pause when the headphones come out (the jack detect of unit 2a, 150 ms filter), unless `jack-pause off`.
- Join files of one format with no gap, even when the next one needs another decoder.
  A change of rate or depth drains the output first, so there is a short silence.
- Skip a file at a rate the DAC link cannot clock (anything but 44.1, 48, 88.2, 96, 176.4 and 192 kHz) without sound; the bottom row shows `no I2S rate`.
- Turn the wheel to change the volume by one of stock's 120 steps per detent, from stock's default of 50 (-35 dB).
- Press OK to pause and again to resume. Once the last file has played, OK starts again from the first.
- Hold Vol+ for half a second to skip to the next file, Vol- for the previous one (or the start of this one after 3 s), as NeoPod does. A short press steps the volume, as in stock.
- Switch off after the power key is held for 2 seconds: playback stops (muted, DAC powered down, core 1 held in reset), the screen goes dark and the player turns off when you release the key.
- Index a card put in later and play it as its settings say; stop and clear the list when it comes out.

The power-on press does not count: power-off is armed only after the key has been up once.
On USB power the player cannot cut its own rail, so after a long press it stays dark until you unplug it.

What is proven, and how:

- `tests/test_play.py` runs this image on core 0 and the decoders on core 1, each under its own Unicorn engine on one HIGHRAM and one mailbox.
  The eMMC holds the image, and the card a FAT32 volume with FLAC, AAC, MP3, WMA and Opus files at 44.1 and 48 kHz, 16 and 24 bits, stereo and mono.
  Every word the DMA takes from the I2S ring equals `core1/harness/emu.py`'s reference PCM for its file: 81,506 words in 2.8 s of emulated time, no underruns, and FLAC to AAC joined without a gap across a decoder reload.
  A pause and resume inside a file loses no sample; holding Vol+ skips; the long press sends stock's mute and power-down bytes.
  A second card nests its tracks in folders out of natural order and carries `/NEOCE.CFG` with all 31 EQ bands, the automatic preamp and track ReplayGain: the tracks play in library order and every word equals the script's own model of the fixed-point chain on emu.py's PCM, with the bands and gain neo-playback's host build designs, bit for bit (the FLAC's +4 dB clipped to its 0.8 peak, the filter running on across the gapless join). The DSP costs 35 instructions per sample and band there. A third boot plays the card's M3U in its order, pauses when the headphones come out and resumes on OK, equal to emu.py.
- `crates/playback/tests/` check the DSP against an f64 model (6 LSB RMS at 24 bits over 28 bands), flat against bypass and saturation; the player's EQ, ReplayGain and repeat boundaries; and the library over every `crates/fs` fixture volume: order, reopening each file, lookup, folder and album scopes, shuffle, M3U import and the arena bound.
- `tests/test_boot.py` boots the image alone: the boot contract, stock's panel init bytes, a full screen, the decoders found on the eMMC, core 1 held in reset, the card listed, removed and listed again, the wheel, and the long press.
- `tests/stock_oracle.py` runs stock DP3_V137's own routines under Unicorn and records their register accesses; the Rust drivers replay each one on a recording fake (`crates/hal/tests/`).
  Board init, key init, the backlight, the key scan, the wheel decoder, the panel init bytes, the audio path (DAC, I2C, I2S, DMA), the storage driver (SD and eMMC), the SARADC key ladder and core 1's reset, start and mailbox (stock 0x0306cb2c) all match stock.
- `crates/hal/tests/package.rs` reads the decoders the way stock's segment loader does (0x0306777a): device 3 at eMMC sector 0x2000, the module table, fw1 then the fw2 candidates.
- `tools/flash_gate.py` accepts the image: outside modules 0 and 71..80 it is stock, and each of modules 71..80 holds a valid CE decoder image inside stock's decoder bytes.

Deliberate differences from stock, each explained in its module:

- Stock drives the panel through the SoC's display controller. This image drives the same pins as GPIO, as NeoPod does on the Neo (`crates/hal/src/panel.rs`).
- Stock sets up I2C0 again before every DAC transfer and moves the bytes from an interrupt. This image sets the bus up once and polls, as NeoPod does (`crates/hal/src/i2c.rs`).
- Stock's DMA moves one block per interrupt. Here the channel loops over a closed chain of descriptors, as in NeoPod (`crates/hal/src/dma.rs`).
- Stock kicks the watchdog before DAC start and while it waits for core 1. This image never starts the watchdog, so it does not kick it (`crates/hal/src/dac.rs`, `tests/stock_core1.py`).
- Stock's decoders take a parameter page and a ready word; CE's take the ABI v2 control blocks (`crates/hal/src/core1.rs`, `core1/ABI.md`).
- Stock learns its firmware slot from module 1, which this image does not run, so it finds the slot that holds its own module 0 (`crates/hal/src/package.rs`).
- Stock reads its SARADC in an interrupt; this image polls it once per millisecond (`crates/hal/src/adc.rs`).

Known limits of this candidate: the highlighted track runs ahead of what you hear by up to the output buffer (about 0.37 s at 44.1 kHz); the index walk runs in one go at boot and insertion, so a large card holds the screen until it ends; there are no menus yet, so only `/NEOCE.CFG` sets the EQ and modes; and 31 active EQ bands need about 96 million core-0 instructions a second at 44.1 kHz stereo (35 per sample and band, measured in emulation), twice that at 96 kHz, which may be more than core 0 has: watch for `u` on the bottom row with the EQ on.

### Testing it on a player

1. Prove recovery first, following [release/FLASH_REVIEW.md](../release/FLASH_REVIEW.md), "Establish recovery before first flash".
   Take the two-pass full Rockusb backup with `tools/backup_stock.py`, and have a stock or CE recovery image ready.
2. Build the image with `./build.sh --check` and confirm its SHA-256 matches `PINS.txt`.
3. Put a few audio files on a FAT32 or exFAT microSD card, some in folders: one per format you want to hear, at 44.1 or 48 kHz to start with, plus a text file and an `.m3u`. To try the EQ, add a `NEOCE.CFG` starting with `neo-settings 1`, then for example `eq on` and `eq-gains` with 31 values.
4. Flash `out/neo.img` with the qualified Rockusb procedure in the same document, "Repeating the qualified Rockusb procedure".
   Write both slots, read back every byte and compare.
   Do not use the stock updater: the image is named `neo.img` so the updater cannot pick it up.
5. Unplug USB, put the card in, start with the physical reset button, then the power key. Turn the volume down first: the wheel lowers it.
6. Record what you see and hear, with the image hash:
   - Does the player stay on after you release the power key?
   - What does the title row say? Is the list every track, folders and names in natural order?
   - Which file plays first, and does each format sound clean, at the right speed and pitch, with no clicks or dropouts?
   - Is there a gap between two files of one format? Between formats?
   - Which way of turning raises the volume? Does OK pause and resume? Does holding Vol+ skip forward and Vol- back?
   - Does the bottom row ever show `u` and a number (underruns)?
   - Does a 2-second hold of the power key stop the sound, darken the screen, and turn the player off on release?
7. Restore a release with the same Rockusb procedure and check that it boots.

If the screen stays dark or the player turns off as soon as you let go of the power key, go straight to step 7.

`build.sh` names the image `out/neo.img` on purpose.
Do not rename it to `DP3_Vnnn.IMG` or `RKNANOFW.IMG`.
The stock updater installs files with those names.

## Layout

- `crates/core`: pure logic with no hardware access, tested on the host. It holds the library's natural sort, ported from CE.
- `crates/hal-regs`: the register map, generated from the single table `registers.txt`, the only `unsafe` MMIO code, and the recording fake bus for host tests.
- `crates/hal`: the core-0 drivers (GPIO, clocks, power hold, panel and text, backlight, keys and wheel, the SARADC ladder, jack detect, I2C0, the CS43198 DAC, I2S1, DMA channel 5, the SD and eMMC hosts, core 1's port) and the firmware package reader.
- `crates/fs`, `link`, `playback` and the other logic crates: the file systems, core 0's half of the core-1 ABI, and the player.
- `core1`: the decoder programs that run on core 1 (`core1/ABI.md`, `core1/PORTING.md`).
- `device`: the module 0 binary for the system core, with its linker script `neo.ld`.
- `tools/pack.py`: packs the device ELF and the ten core-1 programs into a DP3 image built from stock `DP3_V137.img`; `tools/core1_programs.py` places the programs in modules 71 to 80.
- `tools/gen_font.py`: writes `crates/hal/src/font.rs` from Barlow Condensed SemiBold.
- `tools/gen_sort_fixture.py`: writes the sort fixture from CE's host reference.
- `tests/machine.py`: the emulated player both boot tests run on.
- `tests/test_boot.py`: boots the packed image under Unicorn and drives its inputs.
- `tests/test_play.py`: plays a card on both cores in emulation and compares the output with `emu.py`.
- `tests/test_settings_write.py`: builds the `sd-write` variant and checks in emulation that it writes the index image and rewrites `/NEOCE.CFG` in place, only those files' sectors, across a fragmented chain, and that a second boot loads the index without reading the track.
- `tests/stock_oracle.py`: records stock's own hardware routines into `crates/hal/tests/stock/`, with the audio routines in `tests/stock_audio.py`.
- `tests/test_pack.py`: checks that `pack.py` refuses bad inputs.
- `PINS.txt`: the image hash a build must reproduce.

## Build and test

The toolchain is pinned in `rust-toolchain.toml`, and rustup installs it.
The core-1 programs need `arm-none-eabi-gcc` 13.2.1 with newlib, as Ubuntu 24.04 ships it.
The Python tests need `unicorn` 2.1.4 and `capstone` 5.0.7; `test_play.py` also needs the core-1 test vectors, which need ffmpeg.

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
make -C core1 vectors
python3 tests/test_play.py
```

`build.sh` prints the image's SHA-256.
With `--check` it fails unless the hash matches `PINS.txt`.
The build is reproducible across target directories and checkout paths.
Update `PINS.txt` in the same commit as any change to the image.

## License

GPL-3.0-or-later, like the rest of this repository.
