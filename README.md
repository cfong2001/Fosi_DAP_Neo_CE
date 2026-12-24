# Fosi DAP Neo CE

CE is unofficial, community-made replacement software for the Fosi Audio DAP Neo, a small music player with a click wheel.
It takes the place of the software Fosi ships, which this page calls stock.
It plays more formats without a gap between songs, finds your music by artist, album, song, genre or folder, and lets you make playlists on the player itself.

> **Not ready to install.** This version has run only in emulation, on a computer that imitates the player's chips. It has never run on a real player. The photos further down show an older build, which was different code. If you are not a developer, wait for a release: there is no beginner's method yet. If installing goes wrong, the player may not switch on. The way back is to write a full backup of the player over USB from a computer, and nobody has tried that after installing this version. Fosi Audio does not make or support it. Developers find the steps in [Testing it on a player](firmware/README.md#testing-it-on-a-player).

**Try it in your browser.** The [web page](https://cfong2001.github.io/Fosi_DAP_Neo_CE/) runs the player's own interface code, with made-up music and no sound. Turn the wheel with the mouse, a finger or the left and right arrow keys.

## How you use it

The wheel moves, OK acts and Vol+ and Vol- set the volume. A tap of Power changes the mode. The shape of the screen shows which mode you are in.

| Mode | How to get there | The wheel | OK | Vol+ and Vol- |
| --- | --- | --- | --- | --- |
| Play | Where you start | Moves, or sets the volume on Now Playing | Opens, or plays and pauses | Volume |
| Find | Tap Power once | Jumps by letter in a list. Seeks in a song, or steps through its words | Done | Volume |
| Add | Tap Power twice | Moves | Puts the selection in, or takes it out | Choose where it goes |
| About | Tap Power three times on Now Playing | Picks Up next or Album | Opens it | Volume |

A tap skips a mode that has nothing to do on that screen. A list in an order of its own has no Find, so one tap goes to Add. Hold OK to leave a mode. A mode also ends after 25 seconds without a key, except the words of a song that is playing and About.

| To | Do this |
| --- | --- |
| Go back | Hold OK. Keep holding for Now Playing |
| Skip a song | Hold Vol+ or Vol- |
| Play a song next, or after those waiting | Add, then choose Play next or Up next |
| See what plays next | About, then Up next. Or Up next on Home |
| Open the album of the song playing | About, then Album |
| See the lyrics | Find on Now Playing |
| Mark a favourite | Add, then choose Favourites |
| Make a playlist | Add on a song or album, press Vol+ until New playlist, then OK |
| Change a playlist | Open it and tap Power for Add. OK takes a song out. To put more in, choose the list in Add on any song |
| Delete a playlist made on the player | Open it, choose the last row and press OK twice. The songs stay on the card |
| Lock the keys in a pocket | Hold Power for a second and let go. Tap Power to open |
| Switch off | Hold Power for 2 seconds |

Settings, Shortcuts shows these on the player.

There are two versions, and you choose one when you install. The standard one, [`neo.img`](firmware/release/neo.img), shows albums as a grid of covers. The [album shelf](firmware/release/shelf/README.md) shows them as a row of spines that you turn through. All else is the same.

## What it gives you over stock

| | Stock V137 | CE |
| --- | --- | --- |
| Library | Lists file names, and case and accents split the sort | Browses by artist, album, genre or folder. Shows title tags, with the file name as a fallback. Sorts in natural order, so `Disc 2` comes before `Disc 10`. Holds up to 65,534 tracks |
| Playlists | No `.m3u` support | Eight you make on the player, `.m3u` and `.m3u8` files from the card, and Favourites, Recently added and Most played |
| Between songs | A gap of up to about 0.3 s | No gap, even from one format to another |
| Starting a song | Waits 80 ms for the DAC to power up | Starts without that wait |
| Formats | No Opus | FLAC, WAV, ALAC, APE, DSD, MP3, AAC and HE-AAC, Ogg Vorbis, Opus and WMA, from 8 to 192 kHz |
| Sound | No levelling between songs | 31-band equalizer with 16 curves and 8 of your own, ReplayGain to level songs, and crossfeed for headphones. With all of them off, the music reaches the DAC unchanged |
| Ogg Vorbis sound | About 40 dB signal-to-noise | 85 dB or more |
| Text | Letters with jagged edges | Smooth letters. Cyrillic and Chinese, Japanese and Korean names draw |
| Clock | No clock on V137 | The clock chip sets the status bar's time. Settings sets the date, the time and 12 or 24-hour time |

CE also adds these, which stock V137 lacks:

- **Resume.** At power-on the last track starts at the frame you last heard, with the same volume, EQ and queue.
- **Up next.** Every track still to come, the queued ones first. OK plays one now. Add puts a track next or queues it, up to 32 tracks.
- **An album wall, or a shelf.** Albums show as a grid of their covers, kept on the card once made. A [second image](firmware/release/shelf/README.md) shows them as a shelf of spines that you turn through, for those who choose it when they flash.
- **One hold to the player.** Hold OK to go back. Keep holding for a second to reach Now Playing from anywhere. Artists, Albums, Songs, Genres and Folders open where you left them.
- **From the player to its album.** About, over Now Playing, leads to what plays next and to the album of the song.
- **Favourites.** Add marks a track as a favourite. The marks and the play counts are kept on the card and survive a rescan.
- **Find.** In a long list each step of the wheel jumps to the next or previous initial.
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

![Six looping panels: the cover growing from Home into the player, pages sliding and lists gliding, a skip with its cover and colours, focus mode with its spectrum, the lock screen dropping in, and seeking in Find](firmware/crates/ui-sim/review/motion.webp)

The simulator runs the firmware's own interface code for these clips, at 50 frames a second. The player draws up to 60. The simulator plays no sound, so the spectrum's levels here are made up. On the player they come from the music.

These photos show the Neo running the earlier binary-patch build:

<img width="400" alt="The DAP Neo running the earlier CE build, front" src="https://github.com/user-attachments/assets/ace329eb-5f2d-4ff1-ab70-3687fd7c0e25" />
<img width="400" alt="The DAP Neo running the earlier CE build, second view" src="https://github.com/user-attachments/assets/50edbfa9-f8a5-46ea-8dc8-c997382609b5" />

## How it works

CE is written in Rust from the register level up. The player's chip has two processor cores: core 0 is the system core, which runs CE itself, and core 1 decodes the music. A module is one numbered part of the update file.

The firmware replaces module 0 of the stock V137 update package, the code that runs on the Neo's system core. It reuses the stock boot chain, the stock installer and stock's contract for the decoder core. Every byte outside modules 0, 39, 61 and 71 to 80 equals the stock image, and a gate checks that on every build.

Ten decoder programs in C run on core 1. Core 0 runs the library, the interface, the EQ, Bluetooth, the clock, the USB disk mode and the power logic, in Rust. Core 0 runs at 205.7 MHz and core 1 at 480 MHz while a lossless file plays, and both fall to 96 MHz under light load. 42 routines of stock V137 are recorded under emulation, and the Rust drivers replay each one register access for register access.

The image is [`firmware/release/neo.img`](firmware/release/neo.img), 13,631,492 bytes, with SHA-256 `2ca2ac4bde5a07953846b863861663812e6c02a56c1d5627b7133769785b179d`. A clean build reproduces it byte for byte.

## The Rust port

CE began as a set of byte patches on the stock V137 image. That build is retired. The Rust port replaces stock's system-core code with new code written from the register level up, so every feature is source you can read, test and change. The old patch build stays in commit [a790264](https://github.com/cfong2001/Fosi_DAP_Neo_CE/commit/a790264).

Rust gives the port bounds-checked memory and no heap. The device binary is `no_std` and uses no crates from crates.io. All 21 crates build and test on a PC, so most of the firmware runs under `cargo test` before it reaches the emulator.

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
| Overlays | 15 overlays run from RAM: player, update, EQ, lyrics, cover, USB, power, setup, browse, library, order, finish, save, boot and the USB chooser | [overlays](firmware/DESIGN.md#overlays) |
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
| RAM map | Each core 0 RAM region keeps its 1 KiB reserve, with 6,432 bytes free ([ram_map.py](firmware/tools/ram_map.py)) |
| Host tests | 459 tests pass in `cargo test`, with `cargo fmt --check` and `clippy -D warnings` clean |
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
