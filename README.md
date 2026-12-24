# Fosi DAP Neo CE

CE is a firmware for the Fosi Audio DAP Neo, written in Rust, from scratch, and from the register level up. It replaces the player's resident system image entirely. ~79,750 lines of new code was written for this project, with ~53,000 being Rust running as the system core. There are many benefits to this open source, ground up design, from performance to customizability to theming.

> **This image has not run on a player yet.** Flash it only to test it, on a unit whose recovery you have already proven. The steps are in [Testing it on a player](firmware/README.md#testing-it-on-a-player).

## What it gives you over stock

| Area | Stock V137 | CE |
| --- | --- | --- |
| Track changes | Copies the decoder again and resets core 1 on every track, and silences the first three decoded buffers, up to about 279 ms for FLAC | Keeps the decoder loaded and joins tracks without a gap, even from FLAC to AAC |
| Formats | No Opus | FLAC, WAV, ALAC, APE, DSD, MP3, AAC and HE-AAC, Ogg Vorbis, Opus and WMA, at seven rates from 32 to 192 kHz. Core 1 raises 8 to 24, 64 and 128 kHz files to one of those rates |
| Ogg Vorbis | About 40 dB signal-to-noise against a reference decode | 85 dB or more, from Tremor at full precision |
| Library | Lists file names, and case and accents split the sort | Browses by artist, album, genre or folder. Shows title tags, with the file name as a fallback. Sorts in natural order, so `Disc 2` comes before `Disc 10`. Holds up to 65,534 tracks |
| Text | 1-bit fonts | Barlow SemiBold with 16 grey levels. Cyrillic and CJK names draw |
| Playlists | No `.m3u` support | `.m3u` and `.m3u8` files appear under Playlists, after Favourites, Recently added and Most played |
| Starting a track | Powers the DAC up at each start and waits 80 ms | Powers the DAC up at boot, muted, so no start waits |
| EQ | No ReplayGain | 31 bands, 16 built-in curves and 8 of your own. ReplayGain, an automatic preamp and a 2 ms look-ahead limiter run on core 1. Crossfeed for headphones in three strengths. With both off, the output is the decoded PCM bit for bit |
| Clock | No clock on V137 | The clock chip sets the status bar's time. Settings sets the date, the time and 12 or 24-hour time |

CE also adds these, which stock V137 lacks:

- **Resume.** At power-on the last track starts at the frame you last heard, with the same volume, EQ and queue.
- **Up next.** OK held with the wheel on Now Playing shows every track still to come, the queued ones first. OK plays one now. In any list, OK held with Vol+ plays a track next, and OK held with Vol- queues it, up to 32 tracks.
- **An album wall, or a shelf.** Albums show as a grid of their covers, kept on the card once made. A [second image](firmware/release/shelf/README.md) shows them as a shelf of spines that you turn through, for those who choose it when they flash.
- **One hold to the player.** OK held goes back, and held on for a second it goes to Now Playing from anywhere. Artists, Albums, Genres and Folders open where you left them.
- **Favourites.** OK and Power held together mark a track. The marks and the play counts are kept on the card and survive a rescan.
- **Jump by letter.** In a long list, OK held with the wheel jumps to the next or previous initial.
- **Covers.** Baseline and progressive JPEG covers show with rounded corners. In theater mode the player takes its colour from the cover. Focus mode hides the controls after 5 s without input and shows the spectrum in their place, and the first key press already does what it says.
- **Fast keys.** In emulation a volume step reaches the DAC within 1 ms, a pause starts to fade 7 to 9 ms after OK comes up, and a skip fades out and plays the next track 25 to 27 ms after the hold counts.
- **Power profiles.** Settings, Power Profile offers three profiles that set brightness, screen-off and power-off together.
- **A lock screen with the track.** With the player closed, the screen shows the title, artist and elapsed time. OK and the volume keys still pause, skip and set the volume, and a pocket cannot turn the wheel.
- **A self-check.** Settings, Self-check reads 8 hardware lines in about 2 s and shows one hex code that holds every result.
- **Safe card writes.** The image writes only `/NEOCE.CFG` and `/NEOCE.IDX`, and a power cut during any write leaves a volume that `fsck.fat` accepts. It never writes the internal flash.
- **Stock's boot and installer.** The boot validator, the installer and every resource are stock bytes, so stock's recovery paths still work.

Stock also has features CE does not have yet: the e-book reader and 21 menu languages. CE now has a USB DAC mode too, but it has not been tested on hardware. CE keeps stock's Bluetooth, USB disk mode and `.lrc` lyrics, rewritten in Rust.

Sources: [stock's decoder loader](firmware/ref/analysis/core1_loader_protocol.md), [source firmware notes](firmware/ref/research/source_firmware.md), [DESIGN.md](firmware/DESIGN.md) and [test_latency.py](firmware/tests/test_latency.py).

## Screens

![Now Playing in two cover colours, synced lyrics, the lock screen, the library, the music list, the EQ editor and the self-check](firmware/crates/ui-sim/review/readme.png)

The panels are the simulator's goldens at 2x. The emulated panel draws each one pixel for pixel ([test_ui.py](firmware/tests/test_ui.py)). [Every screen](firmware/crates/ui-sim/goldens)

![Six looping panels: the cover growing from Home into the player and a favourite's heart, pages sliding and lists gliding, a skip with its cover and colours, focus mode with its spectrum, the lock screen dropping in, and seeking with OK held](firmware/crates/ui-sim/review/motion.webp)

The simulator runs the firmware's own interface code for these clips, at 50 frames a second. The player draws up to 60. The simulator plays no sound, so the spectrum's levels here are made up. On the player they come from the music.

These photos show the Neo running the earlier binary-patch build:

<img width="400" alt="The DAP Neo running the earlier CE build, front" src="https://github.com/user-attachments/assets/ace329eb-5f2d-4ff1-ab70-3687fd7c0e25" />
<img width="400" alt="The DAP Neo running the earlier CE build, second view" src="https://github.com/user-attachments/assets/50edbfa9-f8a5-46ea-8dc8-c997382609b5" />

## How it works

The firmware replaces module 0 of the stock V137 update package, the code that runs on the Neo's system core. It reuses the stock boot chain, the stock installer and stock's contract for the decoder core. Every byte outside modules 0, 39, 61 and 71 to 80 equals the stock image, and a gate checks that on every build.

Ten decoder programs in C run on core 1. Core 0 runs the library, the interface, the EQ, Bluetooth, the clock, the USB disk mode and the power logic, in 20 Rust crates. Core 0 runs at 205.7 MHz and core 1 at 480 MHz while a lossless file plays, and both fall to 96 MHz under light load. 42 routines of stock V137 are recorded under emulation, and the Rust drivers replay each one register access for register access.

The image is [`firmware/release/neo.img`](firmware/release/neo.img), 13,631,492 bytes, with SHA-256 `a13e640937104e6782ef5c7c145119ffdf461c2087cb55ccacddbae0c6e52235`. A clean build reproduces it byte for byte.

## The Rust port

CE began as a set of byte patches on the stock V137 image. That build is retired. The Rust port replaces stock's system-core code with new code written from the register level up, so every feature is source you can read, test and change. The old patch build stays in commit [a790264](https://github.com/cfong2001/Fosi_DAP_Neo_CE/commit/a790264).

Rust gives the port bounds-checked memory and no heap. The device binary is `no_std` and uses no crates from crates.io. All 20 crates build and test on a PC, so most of the firmware runs under `cargo test` before it reaches the emulator.

## Code size

Non-blank lines in `firmware/`, counted on this branch:

| Code | Lines |
| --- | --- |
| Rust, core 0 firmware, tools and fuzz targets | 53,378 |
| Of which host tests | 11,572 |
| C written for core 1: the runtime, the decoder glue, and the FLAC, DSD, WAV, MP4 and Ogg readers | 9,043 |
| Python: packer, gates, generators and the emulation suites | 16,462 |
| Assembly and linker scripts | 870 |
| Vendored decoder libraries, unchanged except for the patches beside them | 121,903 |

About 79,750 lines are this project's own.

## Open source

The firmware is GPL-3.0-or-later. Every line that runs on the player is in this repository, and a clean build reproduces the pinned image byte for byte, so anyone can check that a published image comes from this source. The one input that is not open is the stock V137 image in [`firmware/ref`](firmware/ref): the build copies its boot chain, installer and resources unchanged. Fosi Audio and Rockchip own that image.

The Rockchip SDK was read for register meanings only. None of its code is in this repository.

## Libraries

Core 1's decoders vendor these libraries. Each is pinned to a commit, with its licence, in `firmware/core1/codecs/<name>/UPSTREAM`.

| Library | Decodes | Licence |
| --- | --- | --- |
| [FAAD2](https://github.com/knik0/faad2) | AAC and HE-AAC | GPL-2.0-or-later |
| [libmad](https://codeberg.org/tenacityteam/libmad) 0.16.5 | MP3 | GPL-2.0-or-later |
| [Tremor](https://gitlab.xiph.org/xiph/tremor) | Ogg Vorbis | BSD-3-Clause |
| [libopus](https://github.com/xiph/opus) | Opus | BSD-3-Clause |
| [Apple ALAC](https://github.com/macosforge/alac) | ALAC | Apache-2.0 |
| libdemac, from [Rockbox](https://github.com/Rockbox/rockbox) | APE | GPL-2.0-or-later |
| libwma, from [Rockbox](https://github.com/Rockbox/rockbox) | WMA | LGPL-2.0-or-later and others, by each file's header |

The project wrote its own FLAC, DSD and WAV decoders and its own MP4 and Ogg readers. The interface uses the [Barlow](https://github.com/jpt/barlow) typeface under the SIL Open Font License. On the PC, the interface simulator uses [`miniz_oxide`](https://crates.io/crates/miniz_oxide) to write PNGs, the core 1 host tests use the `unicorn-engine` crate 2.1.3, and the emulation suites use [Unicorn](https://www.unicorn-engine.org) 2.1.4, [Capstone](https://www.capstone-engine.org) 5.0.7 and pytest.

## Parts

| Part | What it holds | Where |
| --- | --- | --- |
| Module 0 | The system core's firmware: drivers, library, interface, player | [`firmware/device`](firmware/device), [`firmware/crates`](firmware/crates) |
| Decoder programs | 10 programs for core 1, in modules 71 to 80, with the shared EQ, gain and limiter | [`firmware/core1`](firmware/core1) |
| Overlays | 14 overlays run from RAM: update, EQ, lyrics, cover, USB, power, setup, browse, library, order, finish, save, boot and the USB chooser | [overlays](firmware/DESIGN.md#overlays) |
| Interface assets | Fonts, icons and masks in an asset blob in module 61 | [`firmware/crates/ui-assets`](firmware/crates/ui-assets) |
| Packer and gates | `pack.py`, `flash_gate.py`, `ram_map.py`, `overlay_link.py` | [`firmware/tools`](firmware/tools) |
| Build inputs | The stock V137 image and the reverse-engineering notes the code cites | [`firmware/ref`](firmware/ref) |

## Measured results

All rows run in emulation. No row has run on a player.

| Workload | Result | Evidence |
| --- | --- | --- |
| Playback on both cores | Every word the DMA takes from the I2S ring equals the reference PCM: 81,506 words, no underruns, FLAC joined to AAC without a gap | [test_play.py](firmware/tests/test_play.py) |
| Key latency | A volume step reaches the DAC within 1 ms; a pause starts to fade 7 to 9 ms after OK comes up; a skip fades out and plays the next track 25 to 27 ms after the hold counts | [test_latency.py](firmware/tests/test_latency.py) |
| Library | A 20,000-track card rebuilds its index in about 51 s while the keys and the screen go on | [test_library.py](firmware/tests/test_library.py) |
| Card writes | `fsck.fat` accepts the card after every block written | [test_settings_write.py](firmware/tests/test_settings_write.py) |
| Update path | Stock's own module 8 installs an update file and writes both slots | [test_update.py](firmware/tests/test_update.py) |
| Interface | Every screen on the emulated panel equals the simulator's golden, pixel for pixel | [test_ui.py](firmware/tests/test_ui.py), [goldens](firmware/crates/ui-sim/goldens) |
| EQ | The fixed-point filter stays within 6 LSB RMS of an f64 model at 24 bits, over 28 bands | [playback tests](firmware/crates/playback/tests) |

## Verification

| Check | Result |
| --- | --- |
| Image pin | `./build.sh --check` rebuilds the image and fails unless its hash equals [PINS.txt](firmware/PINS.txt) |
| Flash gate | The image keeps every module outside 0, 39, 61 and 71 to 80 equal to stock ([flash_gate.py](firmware/tools/flash_gate.py)) |
| RAM map | Each core 0 RAM region keeps its 1 KiB reserve, with 7,560 bytes free ([ram_map.py](firmware/tools/ram_map.py)) |
| Host tests | 420 tests pass in `cargo test`, with `cargo fmt --check` and `clippy -D warnings` clean |
| Emulation suites | all scripts in [firmware/tests](firmware/tests) pass except one case in `test_flash_gate.py` (1 of 46), as on `dev`: one asset-blob case is not refused |
| Stock oracle | 42 recorded stock routines replayed against the Rust drivers ([fixtures](firmware/crates/hal/tests/stock)) |
| Fuzzing | 6 targets: covers, file systems, lyrics, paths, probe and tags ([fuzz](firmware/fuzz/fuzz_targets)) |

## Run a test

Use Python 3.12, Rust through rustup, and `arm-none-eabi-gcc` 13.2.1 with newlib, from the repository root.

```sh
python3 -m pip install unicorn==2.1.4 capstone==5.0.7 pytest==8.3.4
cd firmware
./build.sh --check
cargo test
python3 tests/test_boot.py
```

The build prints the image's SHA-256 and the free RAM, and ends with `matches PINS.txt`. `test_boot.py` boots the image under Unicorn and checks the boot contract, the panel's init bytes and the first screen. [All commands](firmware/README.md#build-and-test)

## Documentation

| To | Read |
| --- | --- |
| Flash the image on a player | [Testing it on a player](firmware/README.md#testing-it-on-a-player), [recovery review](firmware/ref/FLASH_REVIEW.md) |
| Read the self-check code | [Reading the self-check code](firmware/README.md#reading-the-self-check-code) |
| Understand the design | [DESIGN.md](firmware/DESIGN.md): boot contract, clocks, power, RAM, overlays, card writes |
| Build and test the firmware | [firmware/README.md](firmware/README.md) |
| Add or change a decoder | [PORTING.md](firmware/core1/PORTING.md), [ABI.md](firmware/core1/ABI.md) |
| Check the hardware facts | [firmware/ref/analysis](firmware/ref/analysis), [source firmware notes](firmware/ref/research/source_firmware.md) |
| See the earlier binary-patch build | Commit [a790264](https://github.com/cfong2001/Fosi_DAP_Neo_CE/commit/a790264) on `dev`, before the cleanup |

## Credits

This project is not affiliated with Fosi Audio. Stock firmware remains Fosi Audio and Rockchip property, and addresses and hashes here refer to V137 only. NeoPod by danielNZ27 is the prior modification work for this device. The decoder libraries are listed under [Libraries](#libraries).

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
