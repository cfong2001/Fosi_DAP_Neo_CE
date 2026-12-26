# Neo firmware in Rust

This page is for people who build, test or change the firmware. What it does for a listener, and how to use it, is on the [front page](../README.md).

This workspace builds the Rust firmware for the Fosi Audio DAP Neo and packs it into a stock-compatible update image.

## Abstract

The workspace replaces module 0 of the stock V137 package, the system core's resident code, and keeps every other stock byte except the decoders, the overlays and the asset blob. It holds 21 host-testable crates, the `device` binary for core 0, ten decoder programs for core 1, and the Python tools that pack and gate the image. The design is in [DESIGN.md](DESIGN.md).

Current image: [`release/neo.img`](release/neo.img), 13,631,492 bytes, SHA-256 `e0ef02ec518e9fc33d210994ac5fda8bbec42ef2d53a72564f68b5392b3d871c`, pinned in [PINS.txt](PINS.txt). `build.sh` writes it to `out/neo.img`, and a clean build gives the same bytes.

> **Not a release.** This image has run only in emulation, never on a player. The older patch build that ran on one was different code. Flash it only to test it, on a unit whose recovery you have already proven, and then restore a release. Recovery does not depend on this image: everything outside module 0, the decoders, the overlays and the asset blob is stock, and the Rockusb ID `2207:262D` belongs to the chip's mask ROM.

## Highlights

- **Boots like stock.** Module 0 holds the power rail on GPIO2.6, sets the clocks to 205.7 MHz and 480 MHz with stock's register sequence, and brings up the panel and backlight.
- **Plays ten formats.** FLAC, WAV, ALAC, APE, DSD, MP3, AAC and HE-AAC, Ogg Vorbis, Opus and WMA play at seven DAC rates from 32 to 192 kHz.
- **Indexes the whole card.** Every folder, every playable file by content, and every `.m3u` or `.m3u8` enter a library of up to 65,534 tracks, with about 36,000 in the 160 KiB arena.
- **Resumes at power-on.** The last track starts at the frame last heard, found by its path while the library comes up.
- **Applies a 31-band EQ.** 16 built-in curves, up to 8 of your own and ReplayGain run in fixed point on core 1, with 36 dB of headroom and a 2 ms look-ahead limiter.
- **Writes two files.** `/NEOCE.CFG` and `/NEOCE.IDX` are the only card writes, on FAT16 and FAT32, and a build with `--features read-only` writes none.
- **Resets itself on a hang.** The watchdog runs at stock's 10.44 s and the main loop feeds it only while the engine runs and core 1 answers.
- **Reproduces.** The image hash is the same across target directories and checkout paths.

## What the image does

| Area | Behaviour |
| --- | --- |
| Interface | Home, Music, Playlists, Settings and Now Playing in the Soft focus look, drawn in strips and sent to the panel as the rectangles that changed. Home opens with what plays, and its cover grows into Now Playing. Pages slide, the selection glides, a skip brings its cover in from the side skipped to, and Now Playing's ground melts from one cover's colours to the next at 60 frames a second. Settings, Animations stops the motion. The goldens in [`crates/ui-sim`](crates/ui-sim/goldens) show every screen. |
| Visualizer | Focus mode and the lock screen show the spectrum of the sound in 24 bars, worked out from the samples on their way to the DAC. Settings, Visualizer switches it off. |
| Covers | The cover is read from the tags and decoded once per track, in slices while the frames go on. A cover that took 50 ms or more to decode is kept in `/NEOCE.IDX`, with room for about two an album and at most 1,024 (61 MB, never more than a twentieth of the free space), and shows in about 30 ms the next time. Baseline and progressive JPEG show, from the tags of every format, Ogg Vorbis and Opus included; PNG covers show the no-art tile. |
| Lyrics | A `.lrc` file beside the track, else the tags (ID3v2 `USLT` or `SYLT`, FLAC `LYRICS` or `UNSYNCEDLYRICS`, MP4 `©lyr`), replace the cover in Find on Now Playing. The line playing sits in the middle and each new line scrolls in over 300 ms. Limits: 64 KiB of text, 512 lines, 255 bytes a line. |
| Artists, albums, songs, genres | Songs of one album name in one folder are one album, whoever sings them. Music opens on Artists, Albums, Songs, Genres, Folders and Shuffle all. Songs is every track by its title. Songs, playlists and Up next name the artist under each title. Albums show as a grid of their covers, three to a row, with the name and artist of the one selected. A cover is made the first time its album is on screen and kept in `/NEOCE.IDX`. An album is a name and an album artist; without that tag, tracks by several artists show as an album for each. |
| Library | Natural order, so `Disc 2` comes before `Disc 10`. RAM keeps 2 bytes a track. A changed card rebuilds its index in slices while the interface runs. |
| Automatic lists | Playlists opens with Favourites, Recently added and Most played. Add, turned to Favourites, marks or unmarks a track. A track counts as played at half its length or 4 minutes. The marks are kept by path in `/NEOCE.IDX`, so a rescan keeps them and a renamed file or folder loses them. |
| Playlists made on the player | Add, turned to New playlist, starts a list. The list is one of eight, each known by its colour. Add stands under what you browse: OK puts in the song or the whole album selected, or takes it out. Opening a list and tapping Power twice for Add takes songs out of it. A list holds 504 songs in the order you put them in, in `/NEOCE.IDX`, and a rescan keeps it. Its last row, pressed twice, deletes it, and so does taking out its last song. The keys are in [How you use it](../README.md#how-you-use-it). |
| Settings file | `/NEOCE.CFG` holds the headphones' volume and the Bluetooth volume, EQ gains and presets, ReplayGain, scope, shuffle, repeat, `jack-pause`, the last track and frame, a queue of up to 32 tracks, backgrounds, animations, visualizer, whether Power has been found, DAC filter, brightness and the screen-off, power-off and Bluetooth auto-off times. The format is in [`crates/playback/src/settings.rs`](crates/playback/src/settings.rs). The image writes it 3 s after a change and before it switches off. |
| Equalizer | Settings, Equalizer lists Off, 16 built-in curves, your presets, "Card EQ" and "Edit current" under a graph of the realised curve. The row plays once the wheel has rested 100 ms, crossfaded in. The editor offers Tone (5 bands) or all 31 Bands, moves 0.5 dB a detent, and sets the preamp. |
| Crossfeed | Settings, Crossfeed: Off, Light, Medium or Strong. Each ear hears the other channel's low frequencies 9.5, 6 or 4.5 dB under its own. Mono and the middle of the mix do not change. |
| Output | The limiter and the dither sit after the EQ on core 1. With the EQ, crossfeed, ReplayGain and preamp off, the output is the decoded PCM bit for bit. A pause fades out and a resume fades in over 40 ms; a skip fades out over 20 ms. |
| Keys | The modes and keys are in [How you use it](../README.md#how-you-use-it). A key held counts after 0.35 s for Vol+ and Vol-, which then skip, and after 0.45 s for OK, which then goes back. Held on for a second, OK goes to Now Playing, or from Now Playing to Home. On Now Playing it goes back as it is let go, so the way Home shows no other screen. Power takes longer, since a slip there costs more: held for 0.7 s and let go it locks, and held for 2 s it switches the player off. The first key after the battery falls to 15% and to 5% shows "Battery low". The player also locks when the screen goes dark. Locked, OK still pauses and Vol+ and Vol- set the volume and skip, while the wheel does nothing. Bluetooth headphones have a volume of their own. Its switch is under Settings, Bluetooth. [`crates/ui/src/input.rs`](crates/ui/src/input.rs) holds the map. |
| Power | The screen darkens after the Power Profile's idle time. A 2 s hold of Power mutes, powers the DAC down, holds core 1 in reset and switches off on release. At 3.35 V or less for 10 s off USB it saves its place and switches off. Settings, Sleep timer does the same after 15 to 90 minutes. |
| Bluetooth | Settings, Bluetooth scans, pairs and connects. The player reconnects to the saved headphones, their keys pause and skip, and the wired output is silent while they are linked. It switches off after 5 minutes without a link. |
| Clock | The clock chip sets the status bar's time at boot. Settings, Clock sets the date, the time and 12 or 24-hour time. |
| USB | A cable to a computer asks for USB disk or USB DAC, as "USB DAC" below describes. As a disk, the player shows the card to the computer. Playback returns when the cable comes out, the computer ejects the card or the power key is held. A charger only charges. |
| Self-check | Settings, Self-check reads the card, the clock chip, the DAC, the Bluetooth module, the battery, USB power, the headphone jack and the last restart's note. |

## Differences from stock

| Stock | This image |
| --- | --- |
| Sets up I2C0 again before every DAC transfer and moves the bytes from an interrupt | Sets the bus up once and polls ([`crates/hal/src/i2c.rs`](crates/hal/src/i2c.rs)) |
| Moves one DMA block per interrupt and reprograms the next | Loops over a closed chain of two descriptors and refills the half that just played ([`dma_irq.rs`](crates/hal/src/dma_irq.rs)) |
| Runs the player from a scheduler | Runs four contexts: the DMAC interrupt, the engine on the mailbox line, SysTick for the keys, and the thread for the interface ([`crates/rt`](crates/rt)) |
| Powers the DAC up when a track starts | Powers it up at boot, muted, so no start waits 80 ms |
| Kicks the watchdog before DAC start and while it waits for core 1 | Feeds it from the main loop, only while the engine runs and core 1 answers |
| Passes decoders a parameter page and a ready word | Passes the ABI v2 control blocks ([`core1/ABI.md`](core1/ABI.md)) |
| Learns its firmware slot from module 1 | Finds the slot that holds its own module 0 ([`package.rs`](crates/hal/src/package.rs)) |
| Reads its SARADC in an interrupt | Polls it once a millisecond ([`adc.rs`](crates/hal/src/adc.rs)) |

## Known limits

| Limit | Detail |
| --- | --- |
| Index rebuild | A changed card takes about 51 s for 20,000 tracks, and the lists stay empty until it ends ([test_library.py](tests/test_library.py)) |
| Large covers | A 1200 x 1200 JPEG takes about 1 s to reach the screen |
| Rates | 352.8 and 384 kHz files do not play, and odd rates such as 37.8 kHz stay silent while the screen shows the rate |
| Hardware timing | Bluetooth and the clock chip work only in emulation, so the module's real timing and the chip's drift are not measured |
| Presets | At most 8 of your own; an edit with all 8 taken changes the card's curve |
| Power | Clock profiles stop at stock's 96 MHz floor, and battery current has not been measured on a player |
| Rate changes | A skip to a track at another rate drains the output first, which leaves a short silence |

## USB DAC

With the cable in a computer, the player asks whether to be a USB disk or a USB DAC. The wheel or a volume key moves the choice, OK takes it, and five seconds without a key takes the one shown. The choice is kept as `usb-mode` in `/NEOCE.CFG`. In DAC mode the player is a USB sound card (UAC1, 16 and 24 bit, stereo, 44.1 and 48 kHz) and plays through its own DAC and headphone output.

- The audio endpoint is isochronous with an asynchronous feedback endpoint. The audio PLL runs from the 24 MHz crystal, not from the USB clock, so the player can steer the host: the feedback value follows how full the ring is.
- The host's volume and mute work through a feature unit. The player's volume keys and wheel set the analog volume, and both apply.
- OK on the DAC screen turns the equalizer on or off for the USB stream. It is off by default and kept as `usb-eq`.
- A mute, a stop or an underrun fades out and fills with silence, so it does not click. The self-check screen shows the underrun and overrun counts.
- The screen follows the usual screen timeout. The DAC screen shows the rate, the bit depth, live or idle, the volume, and the battery.

Limits: the controller runs at full speed in DAC mode. The high-speed descriptors and feedback format are written and tested on the host only. The isochronous register sequences, the periodic transmit FIFO and the frame parity bits come from the DesignWare layout, not from stock, and nothing has run on a real player yet. The equalizer's cost on core 0 is not measured.

## Safety rules

- The internal firmware area is written only by the stock installer.
- SD writes go only to `/NEOCE.CFG` and `/NEOCE.IDX`, in the card's root.
- A file is created or grown through fresh clusters and swapped in by one directory sector, so a power cut leaves a volume fsck accepts, at worst with lost clusters ([DESIGN.md](DESIGN.md#card-writes)).
- `build.sh` names the image `out/neo.img` on purpose. Do not rename it to `DP3_Vnnn.IMG` or `RKNANOFW.IMG`, because the stock updater installs files with those names.

## Verification

| Check | What it proves | Run |
| --- | --- | --- |
| [test_play.py](tests/test_play.py) | Every I2S word equals the reference PCM: 81,506 words in 2.8 s of emulated time, no underruns, FLAC to AAC gapless across a decoder reload | `python3 tests/test_play.py` |
| [test_boot.py](tests/test_boot.py) | The boot contract, stock's panel init bytes, a full screen, the decoders found on the eMMC, core 1 held in reset, the card listed and removed, the wheel, the long press | `python3 tests/test_boot.py` |
| [test_ui.py](tests/test_ui.py) | The panel memory equals the simulator golden at each step of a walk through every screen | `python3 tests/test_ui.py` |
| [test_frame.py](tests/test_frame.py) | Every frame of the walk through the screens reaches the panel within 16.67 ms, and the panel's timing is within the ST7789V's limits | `python3 tests/test_frame.py` |
| [test_motion.py](tests/test_motion.py) | Every animated frame takes under 16.67 ms with a 96 kHz track playing, the album grid included, less core 0's waits for the card when the next track opens, and under 20 ms with them; the bars follow the sound and rest in a pause, the volume works with the controls hidden and the screen dark, no underrun | `python3 tests/test_motion.py` |
| [stock_oracle.py](tests/stock_oracle.py) | 42 routines of stock V137 recorded under Unicorn; the Rust drivers replay each one in [`crates/hal/tests`](crates/hal/tests) | `python3 tests/stock_oracle.py --check` |
| [flash_gate.py](tools/flash_gate.py) | Outside modules 0, 39, 61 and 71 to 80 the image is stock; each of modules 71 to 80 holds a valid decoder image | `./build.sh` |
| [ram_map.py](tools/ram_map.py) | Each region of core 0's RAM keeps its 1 KiB reserve and no record of the boot chain or update path loads RAM this image took | `./build.sh` |
| [overlay_link.py](tools/overlay_link.py) | Module 0 enters an overlay only through its table, and no overlay or interrupt handler reaches the overlay loader | `./build.sh` |
| [test_update.py](tests/test_update.py) | Stock's boot detection and module 8 install an update file and write none of the RAM this image took | `python3 tests/test_update.py` |
| [test_settings_write.py](tests/test_settings_write.py) | `/NEOCE.IDX` and `/NEOCE.CFG` are created and grown, fsck.fat accepts the card after every block, and the `read-only` build writes nothing | `python3 tests/test_settings_write.py` |
| [test_lists.py](tests/test_lists.py) | Favourites and play counts reach `/NEOCE.IDX` and survive a rebuild, the three lists and a list made on the player play, and fsck.fat accepts the card after every block | `python3 tests/test_lists.py` |
| [test_ogg_cover.py](tests/test_ogg_cover.py) | Covers in the comments of Ogg Vorbis, Opus and FLAC files show the same pixels as from a FLAC picture block, with no underrun | `python3 tests/test_ogg_cover.py` |
| [test_albums.py](tests/test_albums.py) | Each cover of the album grid matches the picture it came from, a rebuild keeps them, an album plays, and fsck.fat accepts the card after every block | `python3 tests/test_albums.py` |
| [test_latency.py](tests/test_latency.py) | Both cores at 205.7 and 480 MHz: a volume step reaches the DAC within 1 ms, a pause starts to fade 7 to 9 ms after OK comes up, a skip plays the next track 25 to 27 ms after the hold counts, no underrun | `python3 tests/test_latency.py` |
| [`crates/playback/tests`](crates/playback/tests) | The DSP stays within 6 LSB RMS of an f64 model at 24 bits over 28 bands, and the library behaves over every `crates/fs` fixture volume | `cargo test` |

## Testing it on a player

1. Prove recovery first, following [ref/FLASH_REVIEW.md](ref/FLASH_REVIEW.md), "Establish recovery before first flash".
   Take the two-pass full Rockusb backup with `ref/tools/backup_stock.py`, and have a stock or CE recovery image ready.
2. Use `release/neo.img`, or build it with `./build.sh --check`. Run `sha256sum -c release/neo.img.sha256` and confirm the hash matches `PINS.txt`.
3. Put a few audio files on a FAT32 or exFAT microSD card, some in folders: one per format you want to hear, at 44.1 or 48 kHz to start with, plus a text file and an `.m3u`. To try the EQ, add a `NEOCE.CFG` starting with `neo-settings 1`, then for example `eq on` and `eq-gains` with 31 values.
4. Flash `release/neo.img` with the qualified Rockusb procedure in the same document, "Repeating the qualified Rockusb procedure".
   Write both slots, read back every byte and compare.
   Do not use the stock updater: the image is named `neo.img` so the updater cannot pick it up.
5. Unplug USB, put the card in, start with the physical reset button, then the power key. Turn the volume down first: the wheel lowers it.
6. Open Settings, Self-check, the last row. It checks the hardware in about 2 s and shows each result, with a code of five groups of hex digits on the top row. OK runs it again. Write the code down with the image hash; see "Reading the self-check code" below.
7. Record what you see and hear, with the image hash:
   - Does the player stay on after you release the power key?
   - Does Home show? Under Music, Folders, is every folder and track there, in natural order? Do Cyrillic and CJK names draw? Does a JPEG cover show on Now Playing, with the ground in its colour?
   - Which file plays first, and does each format sound clean, at the right speed and pitch, with no clicks or dropouts?
   - Is there a gap between two files of one format? Between formats?
   - Which way of turning raises the volume on Now Playing? Does OK pause and resume there, and holding OK go back? Does holding Vol+ skip forward and Vol- back?
   - Do turning the wheel, opening screens or a new cover ever cause a click or dropout?
   - Does a 2-second hold of the power key stop the sound, darken the screen, and turn the player off on release?
   - Does the screen match the simulator's goldens in `crates/ui-sim/goldens/`: the rounded cards, Home's tiles, the cover shadow, the wave line? Are the edges smooth, with no stray pixels or tearing?
   - Do pages slide and the selection glide without tearing or stutter, and does the ground change smoothly at a new cover? Is any banding visible in Now Playing's gradient? Do the bars in focus mode and on the lock screen move with the music?
   - With the screen dark, does Vol+ or Vol- change the volume and light the screen? Does Find on Now Playing seek with the wheel? Does the sleep timer switch the player off?
   - Under Settings, Equalizer: does the graph follow the wheel, and does each preset sound as its name says? With the EQ on, at 96 kHz, is there any dropout?
   - Under Settings, Crossfeed: does an old stereo mix with instruments hard left and right sit closer to the middle on headphones at Strong? Do pause and resume fade without a click?
   - Do a `.lrc` file's lyrics scroll in time in Find on Now Playing? Does About open the album of the track? Does Up next show the queued tracks and then the rest, play the one you press OK on, and take a queued one out in Add?
   - Switch off and on: does it resume the same track at the same place, with the same volume, EQ and queue? Is `/NEOCE.CFG` on the card readable afterwards, and does a PC's disk check find no errors?
   - Does a progressive JPEG cover show? Do the covers of your Ogg Vorbis and Opus files, on Now Playing and in the album grid?
   - Under Music, are your artists, albums and genres right? How long does a screen of nine covers take the first time, and is it at once the second time? Does the grid scroll without stutter while a track plays?
   - Does the battery figure look right, and does it show charging on USB?
   - For the city, build `./build.sh --city-meter` and flash `out/city-meter.img` in the same way. Two lines at the top say what the last 32 frames took in ms: a frame, the longest one, then the parts of it that move the eye, light the frame and draw its tiles, and how many of the 20 tiles core 1 drew. "panel ok" says that `VOP.STATUS` works as the manual says, and "panel deaf" that it does not. Write them down for the map, a city, a song that plays, and a song in each format.
   - Does Bluetooth find, pair with and play to your headphones, and do their keys pause and skip? Does the wired output come back when you switch Bluetooth off?
   - Does the clock keep the time you set across a power off, and how far is it off after a day?
   - On a computer, does the player ask for USB disk or USB DAC? As a disk, does the card appear, copy files both ways, and pass a disk check after an eject? Does a charger leave the player playing?
   - As a USB DAC, does the computer list the player as a sound card? Does it play at 44.1 and 48 kHz, 16 and 24 bit, with no clicks or drift over 10 minutes? Do the player's volume keys work, and does pulling the cable return to normal playback?
   - Open a track with a large cover, about 1000 px or more, and note how long it takes to show. Open another track, then the first one again: does the cover now show at once, with the same colours and frame? After a power cycle, is it still fast, and does the card still pass a disk check?
8. Restore a release with the same Rockusb procedure and check that it boots.

If the screen stays dark or the player turns off as soon as you let go of the power key, go straight to step 8.

## Reading the self-check code

The code is `AAAA BBBB CCCC DDDD EEEE` in hex. `SelfCheck::from_code` in `crates/ui/src/state.rs` turns it back into the screen's lines.

- `AAAA` holds 2 bits a line, the first line in the top bits, in this order: microSD card, clock chip, DAC, Bluetooth module, battery, USB power, headphones, last restart. 0 is not measured, 1 pass, 2 fail. For USB power and the headphones, 3 is present and 2 absent.
- `BBBB` is the battery in millivolts. 0 means the gauge has no plausible reading yet.
- `CCCC`: the first digit is the clock chip's bits: 1 it replied, 2 its time is valid, 4 it counted. 7 is a pass. The second digit is the Bluetooth banner's byte count, at most 14, or F when Bluetooth was already on and linked. The last two digits are the DAC's power register as read back over I2C.
- `DDDD EEEE` is the note the last restart left: the kind in the first digit (1 stuck, 2 engine, 3 core 1, 4 fault, 5 panic), the context in the next two, and the program counter's low 5 digits, under 0x0300_0000. All zeros means no restart was noted since power-on.

A connected Bluetooth link holds the DAC in reset, so the DAC line shows "Held for Bluetooth" then, and its 2 bits read 3. With Bluetooth off, the check powers the module, waits up to 5 s for its banner and powers it off again.


## Layout

| Path | Holds |
| --- | --- |
| `crates/core` | Pure logic with no hardware access, tested on the host, including the library's natural sort |
| `crates/hal-regs` | The register map generated from `registers.txt`, the only `unsafe` MMIO code, and the recording fake bus for host tests |
| `crates/hal` | Core 0 drivers: GPIO, clocks, power hold, panel, backlight, keys and wheel, SARADC ladder, jack detect, I2C0, the CS43198 DAC, I2S1, DMA channel 5, the SD and eMMC hosts, core 1's port, and the firmware package reader |
| `crates/fs`, `link`, `playback`, `tags`, `playlist`, `eq`, `theater`, `cover`, `lyrics`, `bt`, `usb`, `update` | One host-testable crate per domain: file systems, core 0's half of the core-1 ABI, the player, tag readers, M3U import, EQ design, theater colours, JPEG covers, the LRC and SYLT parser, the Bluetooth link, USB disk mode, the stock update path |
| `crates/ui`, `ui-assets`, `ui-sim` | The interface, its generated fonts and icon masks, and the host simulator that writes the goldens |
| `crates/rt` | Interrupt priorities, the engine lock and the queues between contexts |
| `crates/core1-emu` | Host tests that run the built core-1 programs under Unicorn |
| `core1` | The decoder programs ([ABI.md](core1/ABI.md), [PORTING.md](core1/PORTING.md)) |
| `device` | The module 0 binary and its linker script `neo.ld` |
| `tools` | `pack.py` packs the device ELF and ten core-1 programs into a DP3 image; `core1_programs.py` and `overlays.py` place modules 71 to 80 and 39; `build-device.sh` and `overlay_link.py` link module 0 twice and check the overlays; `ram_map.py`, `flash_gate.py`; `gen_font.py`, `gen_ui_assets.py`, `gen_sort_fixture.py`, `ui_review_sheet.py`, `readme_screens.py` and `readme_motion.py` write generated sources and figures |
| `tests` | The emulated player (`machine.py`) and the 26 `test_*.py` suites; `stock_*.py` record stock's routines |
| `fuzz` | 6 fuzz targets |
| `ref` | Inputs: the stock V137 image, the two old CE images the asset generator reads, the Rockusb recovery review, the reverse-engineering notes the code cites, and the font files |
| `release` | The current image, `neo.img`, and its `sha256sum` file; `shelf` holds the image with albums as a shelf ([its README](release/shelf/README.md)), `city` the one with Music as a map ([its README](release/city/README.md)), and `test-119hz` holds an experiment with the panel's refresh ([its README](release/test-119hz/README.md)) |
| `PINS.txt` | The image hashes a build must reproduce |

The fixture generators in `crates/eq/tools`, `crates/playlist/tools` and `crates/theater/tools` read the earlier binary-patch tree, which is no longer in the repository. It is at commit `a790264` on `dev`. The committed fixtures stay valid without it.
| [fuzz](fuzz/fuzz_targets) | 6 targets: covers, file systems, lyrics, paths, probe and tags | `cargo fuzz run` |
| [stock fixtures](crates/hal/tests/stock) | The Rust drivers replay the recorded stock routines register access for register access | `cargo test` |

## Build and test

The toolchain is pinned in `rust-toolchain.toml`, and rustup installs it. The core-1 programs need `arm-none-eabi-gcc` 13.2.1 with newlib, as Ubuntu 24.04 ships it. The Python tests need `unicorn` 2.1.4 and `capstone` 5.0.7. `test_play.py` also needs the core-1 test vectors, which need ffmpeg.

```sh
cd firmware
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo clippy --release -p neo-device --target thumbv7m-none-eabi -- -D warnings
cargo clippy --release -p neo-device --target thumbv7m-none-eabi --features read-only -- -D warnings
cargo clippy --release -p neo-device --target thumbv7m-none-eabi --no-default-features --features shelf -- -D warnings
cargo clippy --release -p neo-device --target thumbv7m-none-eabi --features city -- -D warnings
cargo clippy --release -p neo-device --target thumbv7m-none-eabi --features panel-119hz -- -D warnings
cargo test
cargo test -p neo-hal --no-default-features
cargo test -p neo-ui --features city --test ui a_room
./build.sh --check
python3 tools/gen_sort_fixture.py --check
python3 tests/test_pack.py
python3 -m pytest -q tests/test_flash_gate.py tests/test_overlay_link.py tests/test_ram_map.py tests/test_release_image.py
python3 tests/stock_oracle.py --check
python3 tests/test_boot.py
make -C core1 vectors
python3 tests/test_play.py
python3 tests/test_latency.py
python3 tests/test_settings_write.py
python3 tests/test_library.py
python3 tests/test_ui.py
python3 tests/test_eq.py
cargo run -p neo-ui-sim -- --check
```

`build.sh` prints the image's SHA-256 and the free RAM, and fails when a RAM region keeps less than its reserve. `out/neo.img.ram-map.txt` holds the map. With `--check` it fails unless the hash matches `PINS.txt`. Update `PINS.txt` and copy `out/neo.img` to `release/neo.img` in the same commit as any change to the image. `tests/test_release_image.py` fails when they disagree. `./build.sh --city` builds the image of `release/city` into `out/city.img`, `./build.sh --city-meter` the same with its frame times on the screen, which has no pin, `./build.sh --shelf` the one of `release/shelf` into `out/shelf.img`, and `./build.sh --test-119hz` the one of `release/test-119hz` into `out/test-119hz.img`. Their pins move with them the same way.

## How it works

CE is written in Rust from the register level up. The player's chip has two processor cores: core 0 is the system core, which runs CE itself, and core 1 decodes the music. A module is one numbered part of the update file.

The firmware replaces module 0 of the stock V137 update package, the code that runs on the Neo's system core. It reuses the stock boot chain, the stock installer and stock's contract for the decoder core. Every byte outside modules 0, 39, 61 and 71 to 80 equals the stock image, and a gate checks that on every build.

Ten decoder programs in C run on core 1. Core 0 runs the library, the interface, the EQ, Bluetooth, the clock, the USB disk mode and the power logic, in Rust. Core 0 runs at 205.7 MHz and core 1 at 480 MHz while a lossless file plays, and both fall to 96 MHz under light load. 42 routines of stock V137 are recorded under emulation, and the Rust drivers replay each one register access for register access.

## The Rust port

CE began as a set of byte patches on the stock V137 image. That build is retired. The Rust port replaces stock's system-core code with new code written from the register level up, so every feature is source you can read, test and change. The old patch build stays in commit [a790264](https://github.com/cfong2001/Fosi_DAP_Neo_CE/commit/a790264).

Rust gives the port bounds-checked memory and no heap. The device binary is `no_std` and uses no crates from crates.io. All 21 crates build and test on a PC, so most of the firmware runs under `cargo test` before it reaches the emulator.

## Parts

| Part | What it holds | Where |
| --- | --- | --- |
| Module 0 | The system core's firmware: drivers, library, interface, player | [`firmware/device`](device), [`firmware/crates`](crates) |
| Decoder programs | 10 programs for core 1, in modules 71 to 80, with the shared EQ, gain and limiter | [`firmware/core1`](core1) |
| Overlays | 15 overlays run from RAM: player, update, EQ, lyrics, cover, USB, power, setup, browse, library, order, finish, save, boot and the USB chooser | [overlays](DESIGN.md#overlays) |
| Interface assets | Fonts, icons and masks in an asset blob in module 61 | [`firmware/crates/ui-assets`](crates/ui-assets) |
| Packer and gates | `pack.py`, `flash_gate.py`, `ram_map.py`, `overlay_link.py` | [`firmware/tools`](tools) |
| Build inputs | The stock V137 image and the reverse-engineering notes the code cites | [`firmware/ref`](ref) |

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

## Documentation

| To | Read |
| --- | --- |
| Understand the boot contract, clocks, power and RAM | [DESIGN.md](DESIGN.md) |
| Add a decoder | [core1/PORTING.md](core1/PORTING.md), [core1/ABI.md](core1/ABI.md) |
| See the earlier binary-patch build | Commit [a790264](https://github.com/cfong2001/Fosi_DAP_Neo_CE/commit/a790264) on `dev`, before the cleanup |
| Check a hardware fact the code cites | [ref/analysis](ref/analysis) |
| Recover a unit with Rockusb | [ref/FLASH_REVIEW.md](ref/FLASH_REVIEW.md) |
| Read the pinned toolchain and image hash | [rust-toolchain.toml](rust-toolchain.toml), [PINS.txt](PINS.txt) |

## License

GPL-3.0-or-later, like the rest of this repository.
