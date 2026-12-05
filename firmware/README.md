# Neo firmware in Rust

A firmware for the Fosi DAP Neo, written from scratch in Rust.
It uses what CE learned by reverse engineering the stock firmware.
Improvements become ordinary code instead of binary patches.
The design and the milestone plan are in [DESIGN.md](DESIGN.md).

## MVP for a hardware test: plays the microSD card, not a release

This image has not run on a player yet.
Flash it only to test it, on a unit whose recovery you have already proven, and then restore a release.

Current image: `out/neo.img`, SHA-256 `29484ec23a10bbb0af4e680682d5000229026c2b77c464bfc0ed00626d563bf6` (PINS.txt).
A clean build gives the same bytes.
Every test under `tests/` passes on it in emulation, and the flash gate accepts it.
Recovery does not depend on this image: everything outside module 0, the decoders, the overlays and the asset blob is stock, and the Rockusb ID `2207:262D` belongs to the chip's mask ROM, not to any firmware module.

What it should do:

- Hold the power rail on GPIO2.6, so the player stays on when you let go of the power key.
- Set both cores' clocks before anything else starts, to the ones stock plays a lossless file at: the system core at 205.7 MHz, core 1 at 480 MHz, with stock's own register sequence (DESIGN.md, "Clocks"). After boot the clocks follow the load through stock's lower profiles, down to 96 MHz, and both cores sleep between interrupts (DESIGN.md, "Power").
- Bring up the panel and the backlight, at the brightness of the Power Profile (Balanced, 60 %, by default).
- Read the internal eMMC (read only) and find its ten decoders, the interface's fonts and icons (a blob in stock module 61, `tools/ui_assets.py`) and stock's Font B in the firmware slot it booted from.
- Show the interface of `crates/ui` (Home, Music, Playlists, Settings with the EQ, DAC filter and Power Profile, Now Playing with the theater ground and the cover, track info, the lock screen): the screens of `crates/ui-sim`'s goldens, drawn in strips and sent to the panel as the rectangles that changed.
  The look is Soft focus: large titles, rows on rounded cards, Home's coloured tiles, letter badges, a drop shadow under the cover, a wave line for the played part of the progress line and a pill behind pause. Its title face, icons, wave and shadow are masks pre-rendered with antialiasing into the asset blob.
  Text other than Latin comes from stock's Font B, read from the package. A track's cover is read from its tags and decoded once per track, in slices from the `cover` overlay while the frames go on (baseline and progressive JPEG, `crates/cover`); PNG and Ogg covers show the no-art tile.
- Show a track's lyrics on Now Playing in place of its cover, when lyrics are on and the track has them: the line playing lit in the middle, the lines either side dimmer with their distance, and each new line scrolling into place in 300 ms; a line too wide for the screen scrolls across.
  They come from a file beside the track with the same name and `.lrc` in place of its extension, else from its tags: ID3v2 `USLT` or `SYLT`, a FLAC Vorbis comment `LYRICS` or `UNSYNCEDLYRICS`, MP4 `©lyr` (not from Ogg files, nor from ID3v2 tags written with unsynchronisation).
  LRC time tags `[mm:ss]`, `[mm:ss.xx]` and `[mm:ss.xxx]`, several on one line, and `[offset:]` are read; enhanced LRC's word tags are left out of the text. Text without time tags scrolls through the track in proportion to its length. Text is UTF-8, UTF-16 with a byte order mark, or Latin-1.
  Limits (`crates/lyrics`): the first 64 KiB of the lyrics, 512 lines (more are left out), and 255 bytes of a line's text, of which the screen shows up to 96 bytes of UTF-8.
- Index the whole card: every folder, every file it can play (by content, whatever its name) with its tags, and every `.m3u` or `.m3u8`.
  RAM keeps 2 bytes a track and 2 a place in the play order (a 160 KiB arena, about 36,000 tracks; 65,534 at most); names and tags stay in `/NEOCE.IDX` on the card and are read through a small cache when a screen shows them.
  If `/NEOCE.IDX` holds an index whose fingerprint (every entry's name, size, first cluster and kind) still matches the card, it is loaded; else the index is built again and the file rewritten.
  Either way the library comes up in slices of the main loop, so the interface, the keys and the sound go on meanwhile.
- Resume at power-on: the last track starts at once at the frame last heard, found by its path while the library comes up; then the play order (scope, playlist and the same shuffle) takes over from it without a break.
  Without a last track it plays all tracks in library order (folders by path, then files by name, both in natural order: `Disc 2` before `Disc 10`), or what `/NEOCE.CFG` asks for.
  It plays FLAC, WAV, ALAC, APE, DSD, MP3, AAC and HE-AAC, Ogg Vorbis, Opus and WMA.
- Read `/NEOCE.CFG`, a text file (format in `crates/playback/src/settings.rs`), for: the volume; the 31-band EQ in 0.1 dB, its preamp (`auto` or a level), the name of the preset it plays (`eq-preset`) and up to 8 presets of the listener's own (`eq-custom-1` to `eq-custom-8`, a name, a colon and 31 gains; a file without them sounds as before); ReplayGain (`off`, `track` or `album`, a preamp, clip protection); the scope (`all`, `folder` or `album` of the last track, or `playlist` with a path); shuffle; repeat (`off`, `all`, `one`); pausing when the headphones come out (`jack-pause`, on by default); the last track and frame, where playback resumes; the queue (`queue`, up to 32 tracks, written by the player); and the interface's backgrounds, the menus' and the player's apart (`menu` and `player`: `dark`, `light` or `theater`; dark menus and a theater player by default; older files' `theme` and `theater` still read), focus mode, lyrics or the cover on Now Playing (`lyrics on`, off by default), DAC filter, brightness, screen-off and power-off times and Bluetooth auto-off.
  The image writes it 3 s after a change and before it switches off (the low-battery switch-off too): in place when the file is large enough, else as a new 4 KiB file.
- Write the card, by default: only `/NEOCE.CFG` and `/NEOCE.IDX`, in its root, on FAT16 and FAT32 cards (exFAT cards get the settings rewritten in place, if the file is there and large enough, and the index kept in RAM).
  A file is created or grown through fresh clusters and swapped in by one directory sector, so a power cut at any write leaves a volume fsck accepts, at worst with lost clusters (firmware/DESIGN.md, "Card writes"; `tests/test_settings_write.py`).
  It never writes the internal storage, but for the update path. Built with `--features read-only`, it has no card write at all, and the index lives in RAM, bounded by it.
- Offer the EQ under Settings, Equalizer: a list of presets under a graph of the realised curve of the row under the cursor (the 0 dB line, a grid at 6 and 12 dB, the preamp). The rows are Off, 16 built-in curves (Bass boost, Bass cut, Treble boost, Treble cut, Vocal, Spoken word, Acoustic, Classical, Electronic, Hip-hop, Jazz, Rock, Pop, Late night, Small speakers, Loudness), the listener's own presets, "Card EQ" when the card's curve matches none of them, and "Edit current". The graph follows the wheel at once; the row plays once the wheel has rested 100 ms, crossfaded in; OK keeps it, holding OK goes back to what played.
  The editor edits what plays: Tone (Bass 60 Hz, Low mid 250 Hz, Mid 1 kHz, Presence 4 kHz, Air 12 kHz) or the 31 Bands; OK takes a value, the wheel moves it 0.5 dB a detent (1 dB turned fast), OK lets go. It also sets the preamp (Auto or fixed), resets to flat and deletes the listener's own preset (OK twice). OK held with Power turns the EQ off to compare. The first edit of a built-in or the card's curve saves a new preset, named after it ("Vocal edit"), in `/NEOCE.CFG`.
- Apply the EQ and ReplayGain in fixed point, the EQ's filtering on core 1 (31 bands fit at 96 kHz), with 36 dB of headroom inside and the automatic preamp; a flat EQ with no gain is bit for bit the decoded PCM.
- Limit the output after the EQ and ReplayGain on core 1, with a 2 ms look-ahead, and dither it at the stream's depth. With the EQ, ReplayGain and preamp off, nothing runs and the output is the decoded PCM bit for bit.
- Play every rate the decoders give. The DAC runs at 32, 44.1, 48, 88.2, 96, 176.4 and 192 kHz, and core 1 raises 8 to 24, 64 and 128 kHz to one of them.
- Reset itself when it hangs. The watchdog runs at stock's 10.44 s and the main loop feeds it only while the engine runs and core 1 answers. A hang, fault or panic puts the panel to sleep, writes a note to RAM and resets; the next boot shows the note once.
- Pause when the headphones come out (the jack detect of unit 2a, 150 ms filter), unless `jack-pause off`.
- Join files of one format with no gap, even when the next one needs another decoder.
  A change of rate or depth drains the output first, so there is a short silence.
- Stay silent on a file at a rate it cannot play, such as 37.8 kHz, and show its rate.
- Keys, the Neo has OK, Power, Vol+, Vol- and the wheel (`crates/ui/src/input.rs`): the wheel moves through lists and sets the volume on Now Playing, by one of stock's 120 steps per detent; OK opens, and on Now Playing pauses and resumes (after the last file, it starts again from the first); holding OK goes back (and on Home's Now Playing row opens the track info); a tap of Vol+ or Vol- steps the volume and holding one for 0.7 s skips to the next or previous file; a tap of Power locks and unlocks, holding it 0.7 s switches Bluetooth on or off.
  OK held down is a shift until its 0.7 s long press: with the wheel it jumps a list to the first row of the next or previous initial, letter or number, and shows the initial large (on Now Playing it opens the queue); with Vol+ it plays the track under the cursor, or the one playing, next, and with Vol- it adds it to the end of the queue; with Power, on Now Playing, it switches between the track's lyrics and its cover (a toast says "Lyrics on" or "Lyrics off"; a track without lyrics keeps its cover; on other screens the chord does nothing). Power alone still locks.
  The wheel must turn within 0.7 s of OK going down, else OK's hold goes back as before; OK let go after a shift does nothing else.
  In the queue view the wheel moves and OK takes a track out.
  A key counts once it is steady (`device/src/input.rs`): OK and Power after 3 ms, Vol+ and Vol- after two still readings inside their band, where stock waits 10 to 20 ms, so a bouncing contact gives one press, and a volume key whose reading slides across the other's band on its way gives only its own. Each wheel detent counts once, however its contacts bounce (stock loses one to a bounce). No key repeats while held: each one's hold already means something.
- Show the battery in the status bar: SARADC channel 0, as stock reads it, filtered and mapped through a lithium-ion curve; the figure only falls while discharging, and USB power shows as charging.
  After 10 s below 3.35 V off USB it saves its place and switches off. Readings under 2.8 V are taken as no cell and ignored, so a wrong channel on some unit shows no battery instead of switching off.
- Darken the screen after the Power Profile's idle time (the next key only wakes it), and switch off after its idle minutes while not playing.
- Switch off after the power key is held for 2 seconds: playback stops (muted, DAC powered down, core 1 held in reset), the screen goes dark and the player turns off when you release the key.
- Index a card put in later and play it as its settings say; stop and clear the list when it comes out.
- Play through Bluetooth headphones: Settings, Bluetooth scans, pairs and connects; the player reconnects to the saved headphones when Bluetooth comes on, and the headphones' keys pause and skip. While they are connected the wired output is silent, as on stock. Bluetooth switches itself off after 5 minutes without a link.
- Read the time from the clock chip at boot and show it in the status bar; Settings, Clock sets the date, the time and 12 or 24-hour time.
- Check its own hardware: Settings, Self-check reads the card, the clock chip, the DAC, the Bluetooth module, the battery, USB power, the headphone jack and the last restart's note, and shows a hex code that holds every result ("Reading the self-check code").
- Show the card to a computer as a USB disk while the cable is in, and go back to playing when the cable comes out, the computer ejects the card or the power key is held. A charger only charges.

The power-on press does not count: power-off is armed only after the key has been up once.
On USB power the player cannot cut its own rail, so after a long press it stays dark until you unplug it.

What is proven, and how:

- `tests/test_play.py` runs this image on core 0 and the decoders on core 1, each under its own Unicorn engine on one HIGHRAM and one mailbox.
  The eMMC holds the image, and the card a FAT32 volume with FLAC, AAC, MP3, WMA and Opus files at 44.1 and 48 kHz, 16 and 24 bits, stereo and mono.
  Every word the DMA takes from the I2S ring equals `core1/harness/emu.py`'s reference PCM for its file: 81,506 words in 2.8 s of emulated time, no underruns, and FLAC to AAC joined without a gap across a decoder reload.
  A pause and resume inside a file loses no sample: every word equals emu.py's but for the 2 ms ramps, which equal the documented ramp word for word (`crates/playback/src/output.rs`); holding Vol+ skips; the long press sends stock's mute and power-down bytes.
  A second card nests its tracks in folders out of natural order and carries `/NEOCE.CFG` with all 31 EQ bands, the automatic preamp and track ReplayGain: the tracks play in library order and every word equals the script's own model of the fixed-point chain on emu.py's PCM, with the bands and gain neo-playback's host build designs, bit for bit (the FLAC's +4 dB clipped to its 0.8 peak, the filter running on across the gapless join). The DSP costs 32 instructions per sample and band there. A third boot plays the card's M3U in its order, pauses when the headphones come out and resumes on OK, equal to emu.py.
- `crates/playback/tests/` check the DSP against an f64 model (6 LSB RMS at 24 bits over 28 bands), flat against bypass and saturation; the player's EQ, ReplayGain and repeat boundaries; and the library over every `crates/fs` fixture volume: order, reopening each file, lookup, folder and album scopes, shuffle, M3U import and the arena bound.
- `tests/test_boot.py` boots the image alone: the boot contract, stock's panel init bytes, a full screen, the decoders found on the eMMC, core 1 held in reset, the card listed, removed and listed again, the wheel, and the long press.
- `tests/test_ui.py` boots it with core 1 on a card of tagged tracks (a JPEG cover, Cyrillic and CJK titles, an M3U, a folder for the jump by letter, a sidecar `.lrc`) and walks every screen, the lyrics on Now Playing among them, with the emulated keys and wheel, the queue included, then boots again on the card it left to see the queue come back; at each step the panel's memory, rebuilt from the bytes the image sent, equals `crates/ui-sim`'s golden for the same card and keys (`scenarios/05_device.txt`) pixel for pixel.
- `tests/stock_oracle.py` runs stock DP3_V137's own routines under Unicorn and records their register accesses; the Rust drivers replay each one on a recording fake (`crates/hal/tests/`).
  Board init, key init, the backlight, the key scan, stock's wheel decoder (kept as the reference; the device counts detents with `keys::Detents`), the panel init bytes, the audio path (DAC, I2C, I2S, DMA), the storage driver (SD and eMMC), the SARADC key ladder and core 1's reset, start and mailbox (stock 0x0306cb2c) all match stock.
- `crates/hal/tests/package.rs` reads the decoders the way stock's segment loader does (0x0306777a): device 3 at eMMC sector 0x2000, the module table, fw1 then the fw2 candidates.
- `tools/flash_gate.py` accepts the image: outside modules 0, 39, 61 and 71..80 it is stock, each of modules 71..80 holds a valid CE decoder image inside stock's decoder bytes, module 61's code bytes hold the interface's asset blob and module 39's the overlays linked with this module 0 (records and data stock; neither the boot validator nor the installer loads module 39 or 61).
- `tools/ram_map.py` checks every build: each region of core 0's RAM keeps its 1 KiB reserve, the stock RAM module 8 writes is idle while it installs, and no record of the boot chain or the update path loads RAM this image took; `tests/test_update.py` shows stock's own boot detection and installer writing none of it, and `tests/test_ram_map.py` each refusal (DESIGN.md, "RAM").
- `tools/overlay_link.py` checks every build: module 0 enters an overlay only through its table, no overlay refers to another, and no overlay or interrupt handler can reach the overlay loader; `tests/test_overlay_link.py` shows each refusal. The update path, the EQ design and the lyrics' search and parse run as overlays from RAM at 0x0307A000 (DESIGN.md, "Overlays").

Deliberate differences from stock, each explained in its module:

- Stock sets up I2C0 again before every DAC transfer and moves the bytes from an interrupt. This image sets the bus up once and polls, as NeoPod does (`crates/hal/src/i2c.rs`).
- Stock's DMA moves one block per interrupt and reprograms the next. Here the channel loops over a closed chain of two descriptors, the two halves of a small ring, with each block's interrupt on (stock's line, IRQ 6, at stock's priority 0x00): the handler refills the half that just played (`crates/hal/src/dma_irq.rs`, `device/src/output.rs`).
- Stock runs its player from a scheduler. This image runs it in four contexts (`crates/rt`): the DMAC's interrupt, the engine on the core-1 mailbox's line, SysTick for the keys, and the thread for the interface; a key's audible part (volume, pause, skip) is applied from SysTick, before the interface has drawn anything (`device/src/input.rs`).
- Stock's playback overlay powers the DAC up when a track starts. This image powers it up at boot, muted, so no start waits for its 80 ms.
- Stock kicks the watchdog before DAC start and while it waits for core 1. This image feeds it from the main loop, and only while the engine runs and core 1 answers (DESIGN.md, "The guard").
- Stock's decoders take a parameter page and a ready word; CE's take the ABI v2 control blocks (`crates/hal/src/core1.rs`, `core1/ABI.md`).
- Stock learns its firmware slot from module 1, which this image does not run, so it finds the slot that holds its own module 0 (`crates/hal/src/package.rs`).
- Stock reads its SARADC in an interrupt; this image polls it once per millisecond (`crates/hal/src/adc.rs`).

Known limits of this candidate:

- A card that changed builds its index again, about 18 s for 20,000 tracks. The screen, the keys and the resumed track go on, but the lists stay empty until it ends (`tests/test_library.py`).
- A 1200 x 1200 JPEG cover takes about 2.5 s to reach the screen. The sound and the keys go on meanwhile.
- PNG and Ogg covers show the no-art tile.
- 352.8 and 384 kHz files do not play, and odd rates such as 37.8 kHz stay silent while the screen shows their rate.
- Bluetooth and the clock chip work only in emulation: the module's real timing and the chip's drift are not measured.
- At most 8 presets of the listener's own. An edit with all 8 taken changes the card's curve instead.
- Clock profiles stop at stock's 96 MHz floor. Battery current has not been measured on a player.
- A skip to a track at another rate drains the output first, so there is a short silence.

Latency (`tests/test_latency.py`, both cores emulated at the clocks the image sets at boot, core 0 at 205.7 MHz and core 1 at 480 MHz, one instruction per cycle (assumed), 31 EQ bands at 44.1 kHz, a 977 KiB cover decoding and full redraws): a volume step reaches the DAC within 1 ms of the key; a pause is silent 6 to 8 ms after OK comes up (the 2 ms fade-out starts before) and a resume sounds within 6 ms; a skip to the next file of the same decoder plays its first sample 11 ms after the hold counts as long; no underrun. The highlighted track now runs ahead of what you hear by the staged 20 ms and the 6 ms ring, not 0.37 s.

### Testing it on a player

1. Prove recovery first, following [release/FLASH_REVIEW.md](../release/FLASH_REVIEW.md), "Establish recovery before first flash".
   Take the two-pass full Rockusb backup with `tools/backup_stock.py`, and have a stock or CE recovery image ready.
2. Build the image with `./build.sh --check` and confirm its SHA-256 matches `PINS.txt`.
3. Put a few audio files on a FAT32 or exFAT microSD card, some in folders: one per format you want to hear, at 44.1 or 48 kHz to start with, plus a text file and an `.m3u`. To try the EQ, add a `NEOCE.CFG` starting with `neo-settings 1`, then for example `eq on` and `eq-gains` with 31 values.
4. Flash `out/neo.img` with the qualified Rockusb procedure in the same document, "Repeating the qualified Rockusb procedure".
   Write both slots, read back every byte and compare.
   Do not use the stock updater: the image is named `neo.img` so the updater cannot pick it up.
5. Unplug USB, put the card in, start with the physical reset button, then the power key. Turn the volume down first: the wheel lowers it.
6. Open Settings, Self-check, the last row. It checks the hardware in about 2 s and shows each result, with a code of five groups of hex digits on the top row. OK runs it again. Write the code down with the image hash; see "Reading the self-check code" below.
7. Record what you see and hear, with the image hash:
   - Does the player stay on after you release the power key?
   - Does Home show? Under Music, is every folder and track there, in natural order? Do Cyrillic and CJK names draw? Does a JPEG cover show on Now Playing, with the ground in its colour?
   - Which file plays first, and does each format sound clean, at the right speed and pitch, with no clicks or dropouts?
   - Is there a gap between two files of one format? Between formats?
   - Which way of turning raises the volume on Now Playing? Does OK pause and resume there, and holding OK go back? Does holding Vol+ skip forward and Vol- back?
   - Do turning the wheel, opening screens or a new cover ever cause a click or dropout?
   - Does a 2-second hold of the power key stop the sound, darken the screen, and turn the player off on release?
   - Does the screen match the simulator's goldens in `crates/ui-sim/goldens/`: the rounded cards, Home's tiles, the cover shadow, the wave line? Are the edges smooth, with no stray pixels or tearing?
   - Under Settings, Equalizer: does the graph follow the wheel, and does each preset sound as its name says? With the EQ on, at 96 kHz, is there any dropout?
   - Do a `.lrc` file's lyrics scroll in time on Now Playing (OK held with Power)? Does the queue (OK held with the wheel on Now Playing) add, play and remove tracks?
   - Switch off and on: does it resume the same track at the same place, with the same volume, EQ and queue? Is `/NEOCE.CFG` on the card readable afterwards, and does a PC's disk check find no errors?
   - Does a progressive JPEG cover show?
   - Does the battery figure look right, and does it show charging on USB?
   - Does Bluetooth find, pair with and play to your headphones, and do their keys pause and skip? Does the wired output come back when you switch Bluetooth off?
   - Does the clock keep the time you set across a power off, and how far is it off after a day?
   - On a computer, does the card appear as a disk, copy files both ways, and pass a disk check after an eject? Does a charger leave the player playing?
8. Restore a release with the same Rockusb procedure and check that it boots.

If the screen stays dark or the player turns off as soon as you let go of the power key, go straight to step 8.

### Reading the self-check code

The code is `AAAA BBBB CCCC DDDD EEEE` in hex. `SelfCheck::from_code` in `crates/ui/src/state.rs` turns it back into the screen's lines.

- `AAAA` holds 2 bits a line, the first line in the top bits, in this order: microSD card, clock chip, DAC, Bluetooth module, battery, USB power, headphones, last restart. 0 is not measured, 1 pass, 2 fail. For USB power and the headphones, 3 is present and 2 absent.
- `BBBB` is the battery in millivolts. 0 means the gauge has no plausible reading yet.
- `CCCC`: the first digit is the clock chip's bits: 1 it replied, 2 its time is valid, 4 it counted. 7 is a pass. The second digit is the Bluetooth banner's byte count, at most 14, or F when Bluetooth was already on and linked. The last two digits are the DAC's power register as read back over I2C.
- `DDDD EEEE` is the note the last restart left: the kind in the first digit (1 stuck, 2 engine, 3 core 1, 4 fault, 5 panic), the context in the next two, and the program counter's low 5 digits, under 0x0300_0000. All zeros means no restart was noted since power-on.

A connected Bluetooth link holds the DAC in reset, so the DAC line shows "Held for Bluetooth" then, and its 2 bits read 3. With Bluetooth off, the check powers the module, waits up to 5 s for its banner and powers it off again.

`build.sh` names the image `out/neo.img` on purpose.
Do not rename it to `DP3_Vnnn.IMG` or `RKNANOFW.IMG`.
The stock updater installs files with those names.

## Layout

- `crates/core`: pure logic with no hardware access, tested on the host. It holds the library's natural sort, ported from CE.
- `crates/hal-regs`: the register map, generated from the single table `registers.txt`, the only `unsafe` MMIO code, and the recording fake bus for host tests.
- `crates/hal`: the core-0 drivers (GPIO, clocks, power hold, panel and text, backlight, keys and wheel, the SARADC ladder, jack detect, I2C0, the CS43198 DAC, I2S1, DMA channel 5, the SD and eMMC hosts, core 1's port) and the firmware package reader.
- `crates/lyrics`: the LRC and SYLT parser, which reads lyrics in bounded chunks into a table of line start times and text offsets, and decodes a line for the screen; host tests and a fuzz target (`fuzz/fuzz_targets/lyrics.rs`).
- `crates/fs`, `link`, `playback` and the other logic crates: the file systems, core 0's half of the core-1 ABI, and the player, with the output's staging queue and ramps.
- `crates/rt`: the interrupt priorities, the engine lock and the queues between the contexts.
- `core1`: the decoder programs that run on core 1 (`core1/ABI.md`, `core1/PORTING.md`).
- `device`: the module 0 binary for the system core, with its linker script `neo.ld`.
- `tools/pack.py`: packs the device ELF and the ten core-1 programs into a DP3 image built from stock `DP3_V137.img`; `tools/core1_programs.py` places the programs in modules 71 to 80, `tools/overlays.py` module 0's overlays in module 39.
- `tools/build-device.sh` and `tools/overlay_link.py`: link module 0 twice, plan its overlays from the first link's call graph and check the final link.
- `tools/ram_map.py`: prints core 0's RAM map from the ELF and checks each region's reserve; `tests/test_ram_map.py` shows its refusals.
- `tools/gen_font.py`: writes `crates/hal/src/font.rs` from Barlow Condensed SemiBold.
- `tools/gen_sort_fixture.py`: writes the sort fixture from CE's host reference.
- `tests/machine.py`: the emulated player both boot tests run on.
- `tests/test_boot.py`: boots the packed image under Unicorn and drives its inputs.
- `tests/test_play.py`: plays a card on both cores in emulation and compares the output with `emu.py`.
- `tests/test_latency.py`: times the keys, the skips and the underruns under the worst load the interface and the card make, and a gapless join across a program reload at 192 kHz, on both cores in emulation.
- `tests/test_settings_write.py`: checks in emulation that the image creates `/NEOCE.IDX` and `/NEOCE.CFG`, grows the index file and rewrites the settings in place, that fsck.fat accepts the card after every block written, that the low-battery switch-off saves first, that a second boot loads the index, and that the `read-only` build writes nothing.
- `tests/test_library.py`: a 20,000-track card with long names and tags: the rebuild, then the index's reuse, browsing a folder, jumping by letter and scrolling in a 1,000-entry list, starting a track and Now Playing, each timed in emulation.
- `tests/stock_oracle.py`: records stock's own hardware routines into `crates/hal/tests/stock/`, with the audio routines in `tests/stock_audio.py` and the interrupt controller in `tests/stock_nvic.py`.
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
cargo clippy --release -p neo-device --target thumbv7m-none-eabi --features read-only -- -D warnings
cargo test
cargo test -p neo-hal --no-default-features
./build.sh --check
python3 tools/gen_sort_fixture.py --check
python3 tests/test_pack.py
python3 -m pytest -q tests/test_flash_gate.py tests/test_overlay_link.py tests/test_ram_map.py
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

`build.sh` prints the image's SHA-256 and the free RAM, and fails when a RAM region keeps less than its reserve (`out/neo.img.ram-map.txt` holds the map).
With `--check` it fails unless the hash matches `PINS.txt`.
The build is reproducible across target directories and checkout paths.
Update `PINS.txt` in the same commit as any change to the image.

## License

GPL-3.0-or-later, like the rest of this repository.
