# Firmware plan

Goal: a from-scratch firmware for the Fosi DAP Neo that plays every format the
player can decode, carries every CE feature, and lifts the limits that stock
code imposed. It replaces the patched CE image once it flashes as safely
(`tools/flash_gate.py`) and works on hardware.

Rigor: high. Each unit ends in a check a script reruns. A unit only counts as
done after the check passes on the real artifact. Hardware results come from
the owner's player and are recorded with the image hash.

## How the work runs

- Each wave lists units that touch disjoint paths, so they run in parallel on
  their own branches and merge into `dev` after review.
- At most three units run at once, to stay inside the owner's usage limits.
- Pushes to `dev` start no CI. A pull request runs CI only once it leaves draft.
- Sources from other projects are pinned with URL, commit and SHA-256, and
  must be GPL-3.0-compatible (`core1/tools/check_upstream.py`). The RKNanoD SDK
  is a reference only.

## Wave 1: offline foundations

| Unit | Work | Check |
|---|---|---|
| 1a | Core-1 ABI v2: each program declares its own split of high RAM between rings and working memory. Then HE-AAC v1 and v2 (FAAD2 SBR and PS) in the MP4 program. | `make check`; HE-AAC against ffmpeg's decode |
| 1b | Core-0 hardware layer: GPIO, clocks, power hold, the 8080 LCD and backlight, wheel and keys, timers. | the Rust drivers' register writes equal stock module 0's own init sequences recorded under emulation |
| 1c | Core-0 logic crates: FAT32 and exFAT reader, tag readers, M3U, EQ design and AutoEQ fit, theater colour. | host tests against CE's existing references and fuzzing |

Then 1d: WMA (v1, v2) on ABI v2, from Rockbox libwma or FFmpeg's decoder.

Wave 1 status (2026-11-29): done. Core 1 plays WAV, FLAC, ALAC, APE, DSD,
MP3, AAC-LC, HE-AAC v1 and v2, Vorbis, Opus and WMA v1 and v2: 1,119 of 1,119
host runs and 373 of 373 emulated scenarios pass. The core-0 hardware layer
and the logic crates pass their stock oracles and host tests. Unit 2a, the
audio output path, is also merged.

## Wave 2: playing music

Storage driver (DW-MMC, SD and internal), the Rust side of the core-1 loader,
the DAC, I2S and DMA path, the playback engine with sample-exact gapless, and
settings storage. Check: emulated playback of every format end to end, then
the first audio on hardware.

Wave 2 status (2026-11-29): unit 2d done. The image plays the microSD card's
root through core 1: the ten programs sit in stock's decoder modules 71 to
80 and are read from the booted slot, core 1 starts with stock's reset
sequence, and in emulation of both cores every word the DMA plays equals
emu.py's PCM for FLAC, AAC, MP3, WMA and Opus files, with no underrun.
Settings storage and playing below the root remain. Next is the first
audio on hardware (firmware/README.md).

## Wave 3: the interface

UI framework and simulator that renders screens to PNG. Screens: browse with
natural sort, Now Playing with theater colour, lock screen, focus mode,
playlists, EQ, DAC filter, Power Profile, Bluetooth on long press. Fonts and
icons from CE's antialiased assets, with fallback fonts for other scripts.
Check: simulator screenshots reviewed against CE's renders, then hardware.

Wave 3 status (2026-11-29): unit 3b done. The image indexes every folder
of the card (natural sort, tags, M3U) in a RAM arena with no track cap,
plays all tracks, a folder, an album or a playlist, shuffled or repeated,
as `/NEOCE.CFG` says, applies the 31-band EQ and ReplayGain on core 0
(bit for bit equal to test_play's model of the chain), and pauses when the
headphones come out. An index image in `/NEOCE.IDX` loads when the
card's folders still match it; the `sd-write` build writes it after a
rebuild and rewrites the settings file, both in place.
Unit 3d done: the interface runs on the device. Every screen of the
simulator is wired to the player, the library and the settings, with the
Neo's keys, covers from tags (baseline JPEG) and the theater ground taken
once per cover; under emulation of both cores, 11 screens equal the
simulator's goldens for the same card and keys pixel for pixel
(`tests/test_ui.py`).

## Release blockers

- **Update path.** Done (unit 3c). At boot the firmware looks for `RKNANOFW.IMG` or the highest `DP3_Vnnn.IMG` on DAP Sys, as stock module 1 does, and runs stock's installer (module 8, byte-identical, its calls relinked). In emulation it makes the same 53,280 eMMC writes as stock's own run, in the same order with the same data. It refuses a damaged file before any write, and it leaves a file that is already installed alone. Stock reinstalls such a file at every boot. Not yet run on hardware.
- **Module 0 code space.** Solved (unit 3d). With the interface, the interrupt-driven audio (3f), the display's DMA path with neo-ui at opt-level "s" (3e) and the EQ on core 1 with the cached cover (3g), module 0 holds 156,316 of 171,028 bytes. Unit 4a (card writes, the index on the card, resume) brought it to 170,816; the build flags of 2026-11-30 took it to 158,416, and unit 4b (jump by letter, the queue) to 165,296, and unit 4c's overlays to 147,632, with the limit itself lifted: code past it runs from RAM. Unit 4e gave the room's top 12 KiB to RAM: module 0's room is now 159,744 bytes, 7,372 left. Fonts and icons sit in stock module 61, the voice-recorder overlay, which neither the boot validator nor the installer loads (flash gate rule 5). Font B is read from the package on demand.

Unit 3d status (2026-11-29): done. Every simulator screen runs on the device; 11 of them equal ui-sim's goldens pixel for pixel in dual-core emulation (tests/test_ui.py). Baseline JPEG covers decode on core 0. PNG and progressive JPEG covers show the no-art tile, because a 32 KiB inflate window does not fit. Stack peaks at 14,848 of 16,384 bytes. Not yet run on hardware.

## Wave 3.5: responsiveness

Stock's interface felt slow and its audio path favoured large buffers. This
firmware owns the whole system, so it can set its own latency and frame rate.
Every target is measured: in emulation first (cycles counted on both cores),
then on hardware with the image hash recorded.

| Unit | Work | Target and check |
|---|---|---|
| 3e display | Trace stock's VOP (the RKNanoD display controller that stock drives the 8080 panel through) and replace the GPIO bit-bang with VOP transfers fed by DMA. Dirty rectangles from crates/ui go straight to the controller. Frame pacing to the panel's tearing signal if it is wired. Bus timing raised only within the panel controller's datasheet limits, with a safe default. | full-screen frame time and per-rectangle time in emulated bus cycles; 60 frames per second for scroll and focus animations; pixels equal the simulator goldens |
| 3f latency | Interrupt-driven audio: DMA half-block interrupts at the highest priority refill I2S from the PCM ring, UI and storage run below them, and long main-loop work is split into bounded slices. Smaller output and core-1 rings with a dropout guard. Volume, pause and skip ramp over a few milliseconds instead of jumping. | button to audible change under 20 ms, skip to first sample of the next track under 50 ms, zero underruns with the worst-case UI and storage load, in dual-core emulation |

Unit 3f status (2026-11-29): done in emulation, with two misses. Audio runs
from the DMAC's block interrupt (stock's line and priority) refilling a
two-half ring of about 2.9 ms per half from a 20 ms staging queue; the
player runs in its own context on the core-1 mailbox's line, the keys in
SysTick's, and the interface, covers, the card walk and the EQ designs in
the thread, which reaches the player only through a lock. Preemption, not
slicing, bounds what the thread's long work costs the sound and the keys:
the longest wait of SysTick behind the engine is 5.3 ms, and the engine
bounds its own runs (one copy through the EQ, 16 KiB of a program, 4 KiB
of input each). `tests/test_latency.py`, core 0 at an assumed 200 MHz,
31 bands at 44.1 kHz, a 977 KiB cover and full redraws: volume reaches the
DAC within 1 ms, pause is silent within 8 ms and resume sounds within
6 ms, a skip within one decoder plays its first sample in 21 ms, no
underrun; the same at 96 kHz with the EQ off. Misses: a skip that reloads
the decoder takes 93 ms (the eMMC load of the program on core 0, then core
1's boot), one that changes the rate 241 ms (the DAC's 80 ms settle, the
new rate's EQ design); and 31 bands at 96 kHz need 95% of core 0, so the
output goes silent 11% of the time and the interface stops. Next: the EQ
on core 1, which has the headroom (7% busy decoding), and storage DMA for
the program load.

Unit 3e status (2026-11-29): done in emulation, with one miss. The panel
(an ST7789V) runs on the VOP as stock drives it: stock's init, window and
standby access for access, its VOP DMA channel (0, request line 14, below
the audio channel's priority, no interrupt). Each dirty rectangle renders a
strip at a time straight into the window's packed rows, and DMA sends one
strip while the next renders; frames come every 16 ms. The bus timing is
stock's where it meets the datasheet and the datasheet's otherwise (75 ns
a byte at 200 MHz; `fast-panel` builds 70 ns). `tests/test_frame.py`, core
0 and the VOP at an assumed 200 MHz: a title scroll frame takes 1.9 ms, a
list focus move 5.3 ms (6.7 longest), so both reach 60 fps; the 11 screens
still equal the goldens. Miss: a full-screen redraw takes 23 ms (36
longest), 43 fps, render-bound on the cover's per-frame resampling; its bus
time is 11.5 ms. The panel refreshes at 58 Hz and stock wires no tearing
signal. `tests/test_latency.py` with the display path active: keys
within 6 ms (8 before), skips within 20 ms (21), no underrun, the DMAC
interrupt never kept waiting; SysTick's longest wait behind the engine
is 5.9 ms (5.3 before; a guess, not yet traced: the engine's runs fall
differently against 16 ms frames). Trace and numbers: `analysis/vop_display.md`.

Unit 3g status (2026-11-29): done in emulation. The EQ filters on core 1
(core1 eq_band.S, 14.2 instructions per sample and band), so 31 bands at
96 kHz play with no silent word; core 1 is then 91% busy. Core 0 keeps the
EQ design and publishes the next rate's coefficients ahead of a skip. The
cover is fitted once at decode and kept, and each dirty pixel is drawn
once: a full-screen frame takes 12.6 ms (13.3 longest), so every frame in
`tests/test_frame.py` reaches 60 fps. `tests/test_latency.py`: keys within
7 ms, a skip within one decoder 18 ms, a reload 78 ms (was 85), a rate
change 150 ms (was 241), no underrun. SysTick's longest wait fell from
5.9 to 2.7 ms: the old peak was an EQ copy and a FAT read in one engine
run. Stock has no live storage DMA path (the helper at 0x0305e824 is never
called and the controller's DMA enable bit is never set), so the program
load stays on the CPU.

## Wave 4: the library and the card

Unit 4a status (2026-11-29): done in emulation. The default image writes
the microSD card: `/NEOCE.CFG` and `/NEOCE.IDX` in its root, created or
grown through fresh clusters and swapped in by one directory sector, so
fsck.fat accepts the card after every block written (DESIGN.md, "Card
writes"; `tests/test_settings_write.py`). The `read-only` feature compiles
every card write out. The library keeps 2 bytes a track in RAM and its
names and tags in `/NEOCE.IDX`, read through a four-sector cache when a
screen shows them; it comes up in slices of the main loop while the last
track resumes at the frame last heard, and the play order (scope,
playlist, the saved shuffle) takes over from it without a break. A
low-battery switch-off writes the settings first. `tests/test_library.py`,
core 0 at an assumed 200 MHz and the card model's timing, on 20,000
tracks with names of about 90 characters and four tags each: the rebuild
takes 19.4 s with core 1 off (its longest main-loop pass 21 ms), RAM holds
2.1 bytes a track before the play order, the index loads 2.3 s after the
first pass, /Big's 1,000 rows open in 16 ms, each of 999 scroll detents is
drawn within 18 ms (median 15), the last track sounds 13 ms after OK and
Now Playing is drawn in 24 ms. In `tests/test_latency.py` a rebuild of
the card while its last track plays keeps every Vol+ tap within 0 ms and
plays with no underrun. Module 0 holds 170,816 of 171,028 bytes. Misses:
the index's reuse (2.3 s) is bound by the census of every directory entry;
on the small test cards, the first sample comes 3 ms (test_play) later, a
skip within one decoder 1 to 4 ms later and SysTick's longest wait 0.3 to
0.8 ms longer than before (card writes and slices inside the engine lock),
all still inside 3f's targets; exFAT cards keep their index in RAM. Not
yet run on hardware.

Unit 4b status (2026-12-03): done in emulation. Two features on the
Neo's five keys, with OK held as a shift until its 0.7 s long press:
OK held and the wheel jump a list to the first row of the next or
previous initial, and OK held with Vol+ or Vol- plays a track next or
adds it to the queue (README, "Keys"; DESIGN.md, "Jump by letter" and
"The queue"). The jump binary-searches the folder's two sorted runs on
`neo_core::sort::Initial`, reading a row's name from the index file only
for the rows it looks at; the landed row goes to the top and a tile shows
the initial three times the body size while OK is held. The queue is up
to 32 tracks in the play order itself, right after the cursor, so the
player opens a queued track as its gapless successor (`Player::requeue`)
without touching the sound; Now Playing's queue view (OK held and the
wheel) lists it and OK takes a track out. It is kept as the last line of
`/NEOCE.CFG` with the index's fingerprint, and no other file is written.
`tests/test_ui.py` now walks 19 screens, the letter tile, both toasts, the
queue view, a skip to the queued track and the queue after a second boot
on the card the first left, each equal to ui-sim's goldens pixel for
pixel. `tests/test_library.py`, core 0 at an assumed 200 MHz: on /Big's
1,000 rows, 25 jumps forward through A to Z and 25 back are each drawn
within 22 ms of the detent (median 19), where a scroll detent takes 18.
test_frame's longest frame stays 15.98 ms; test_latency keeps keys
within 7 ms and a skip within one decoder at 16 ms, with no underrun.
Module 0 holds 165,296 of 171,028 bytes (6,880 more); .bss grew 248
bytes and HIGH_RAM nothing. Limits: the wheel must turn within 0.7 s of
OK going down, or OK's hold goes back as before; the initial is the file
name's, which the folder is sorted by, not the title tag a row may show;
a playlist's own order has no jump; a queue edit waits for the player to
settle, so while paused with the next track already decoded into the
ring (a short track) it is made once playback goes
on, though a track the player reached leaves the queue at once. Not yet
run on hardware.

Unit 4c status (2026-12-03): done in emulation. Overlays lift module 0's
code limit (DESIGN.md, "Overlays"). Core 0 loads an overlay from stock
module 39's code bytes of the booted package into a 17,724-byte window at
0x0307A000, RAM that no module record of this image loads, checks its
CRC-32 and runs it; nothing else used that RAM, so no buffer shrank. A
feature is ordinary Rust: `overlay!` declares a table of entry points,
and the build links twice, giving each overlay every function and
constant only its table reaches (tools/overlay_link.py), then refuses the
image if module 0 refers into an overlay other than through its table, an
overlay into another, or an overlay or a handler can reach the loader.
pack.py writes the overlays and flash gate rule 6 accepts module 39 with
them. Two overlays prove it: the update path (6,905 bytes, loaded at each
boot in 0.78 ms at an assumed 200 MHz) and the EQ design (11,528 bytes,
about 1.3 ms once after boot). Module 0 holds 147,632 of 171,028 bytes
(17,664 fewer, 23,396 left); .bss grew 416 bytes for the directory,
HIGH_RAM nothing. test_update installs as stock does, test_play's EQ
equals the model bit for bit through the overlay, test_frame's longest
frame stays 15.98 ms, test_ui's 19 screens equal the goldens, and
test_latency keeps keys within 7 ms and a skip within one decoder at
16 ms (a reload 66 ms, a rate change 147 ms), with no underrun.
`tests/test_library.py` on 20,000 tracks: the rebuild takes 18.2 s, the
reuse 2.3 s, jumps by letter are drawn within 21 ms and scroll detents
within 18 ms. The install path's stack peaks at 15,076 of 16,384 bytes.
`tests/machine.py` hooks a `wfi` that an overlay brings, as it does
module 0's.
Limits: one window, so two overlays used in turn reload each other; a
pointer into the window must not outlive the call (not checked). Not yet
run on hardware.

Unit 4d status (2026-12-03): done in emulation. Now Playing shows
synchronised lyrics in place of the cover: the line playing in full ink,
its neighbours dimmed, each change a 300 ms ease over 24 pixels. OK held
with Power switches lyrics and the cover on Now Playing, toasts the choice
and keeps it as `lyrics on` in `/NEOCE.CFG`; elsewhere the chord does
nothing and Power alone still locks. The lyrics come from a sidecar `.lrc`
with the track's stem, else the tags (ID3v2 SYLT, then USLT; Vorbis
LYRICS in FLAC; MP4 ©lyr), in UTF-8, UTF-16 with a BOM or Latin-1, and
lines past Font A draw from Font B. `crates/lyrics` reads the text in
512-byte pieces into a table of 8-byte lines (`[mm:ss.xx]`,
`[mm:ss.xxx]`, several stamps on a line, `[offset:]`, word stamps
dropped, sorted by time); a seek finds its line by binary search, and
plain text advances with the track by each line's share of the
characters. Limits: a source of 64 KiB, 512 lines, 255 bytes a line,
about 96 bytes of it drawn. The table takes 4,096 bytes of HIGH_RAM
(1,048 left) and the ten lines on screen 1,192 bytes of `.bss`; a frame
never reads the card. The search and the parse run as the overlay
`lyrics` (3,930 bytes); module 0 holds 152,372 of 171,028 bytes (4,740
more, 18,656 left), `.bss` 1,232 bytes more. The thread now reads the
eMMC a sector per engine lock, so the engine's own program loads never
break into an overlay load or a Font B read. 20 new ui-sim goldens (90 in
all); test_ui's 21 screens equal them on the device, with the setting
written and read back; test_frame's 53 lyric scroll frames take at most
16.04 ms (median 7.07); test_latency, with a 400-line `.lrc` on every
track, keeps keys within 7 ms, a skip within 16 ms (a reload 64 ms, a
rate change 135 ms) and no underrun, and measures the lyrics overlay's
load at 0.51 ms and the EQ design's at 1.39 ms. A 31-minute fuzz run of
the parser and the tags' lyrics (`fuzz/fuzz_targets/lyrics.rs`) made
31,345,341 runs with no crash; the first run found a minutes overflow in
an LRC stamp, now a rejected stamp with a test. Limits: Ogg Opus and
Vorbis lyrics and unsynchronised ID3v2 frames are not located; a line
wider than the screen scrolls sideways while it plays, not wrapped, and
only its first 96 bytes are drawn. Not yet run on hardware.

Unit 4e status (2026-12-03): done in emulation. RAM, not code, limited
new features: unit 4d left 5,088 bytes free (4,040 in `.bss`, 1,048 in
HIGH_RAM). `tools/ram_map.py` now prints every region and every symbol
of 1 KiB or more from the ELF, and `build.sh` fails when a region keeps
less than its 1 KiB reserve, when stock RAM that module 8 writes is not
idle while it installs, or when a record of the boot chain or the update
path loads RAM this image took (DESIGN.md, "RAM"; `tests/test_ram_map.py`).
Free RAM is now 38,700 bytes (`.bss` 22,472, TAIL_RAM 8,192, HIGH_RAM
8,036), 33,612 more: SYSRAM0's last 16 KiB (`0x0304C000` to
`0x03050000`, which `.bss` may now reach), the top 12 KiB of module 0's
code room as TAIL_RAM (the room becomes 159,744 bytes, 7,372 left; the
lyrics' 4 KiB table moved there), 2,892 bytes at HIGH_RAM's two ends, and
2,048 from the handlers' stack (peak 3,868 of 6,144). In stock's boot
detection and installer, run in `tests/test_update.py`, modules 1 and 8
write none of the RAM taken (stock module 0's own file code kept a
buffer at `0x03079C14`, code this firmware replaces), and no record of
modules 1, 2, 4 or 8 loads it. Measured and
kept: STAGED's 64 KiB covers a program reload (a new 192 kHz join in
`tests/test_latency.py`: core 1's first ALAC word 38 ms after the
last FLAC word was staged, 9.3 ms of the 42.7 still staged, no
underrun), so the queue does not shrink to its 20 ms target; the arena
stays 160 KiB, about 36,000 tracks (20,000 take 82,672 bytes with their
play order). No capacity changed, and every number held: keys within
7 ms, a skip within 16 ms (a reload 64 ms, a rate change 135 ms), no
underrun, 31 bands at 96 kHz with no silent word; the longest frame
16.04 ms; on 20,000 tracks the rebuild 18,166 ms, the reuse 2,290 ms,
jumps within 21 ms, scroll detents within 18 ms; test_ui's 21 screens,
test_play, test_settings_write and test_update pass as before. Not yet
run on hardware.

Unit 4f status (2026-12-03): done in emulation. Nothing set the cores'
clocks: stock sets them in module 0, which this image replaces, and
modules 1, 2 and 4 never touch the PLL or the core dividers, so the
cores ran on the TRM's reset clocks (core 0 at 12 MHz) while every
timing test assumed 200 MHz. `tests/machine.py` now runs each core at
one instruction per cycle of the clock its CRU words describe, from the
reset values, with the PLL's lock bit; on the old image a full screen
then took 275 ms and test_latency's boot ran out of instructions. Boot
now applies stock's lossless profile first, after power hold
(`clock::apply(clock::LOSSLESS)`; DESIGN.md, "Clocks"): the PLL at
1,440 MHz, the system core 205.7 MHz, pclk 51.4 MHz, core 1 480 MHz.
`tests/stock_clock.py` runs stock's own solver for a FLAC from the reset
clocks and records its register sequence and clock record
(`clock_apply`), which `apply` matches access for access; every other
fixture is recorded with that clock record, so the backlight's PWM
period, I2C0's divider and the SD and eMMC card clocks equal stock's at
these clocks (the card clock now comes from the PLL, as stock's does).
The panel keeps its datasheet floor (14 clocks, 68 ns, where stock's 10
give 48.6 ns) and the tick 1 ms. Old against new: the longest frame
16.04 to 15.30 ms (a full screen 15.57 to 15.28, median 13.59 to 12.96);
keys within 8 ms (7), a skip within 16 ms (16; the FLAC skip 15 to
11 ms), a reload 54 ms (64), a rate change 122 ms (135), no underrun;
31 bands at 96 kHz keep core 1 busy 19% of the time (91% of the 100 MHz assumed before);
on 20,000 tracks the rebuild 17,902 ms (18,166), the reuse 2,273 ms
(2,290), jumps within 17 ms (21), scroll detents within 14 ms (18).
Module 0 holds 152,036 of its 159,744 bytes (336 fewer, 7,708 left).
Limits: one profile for every format and every screen, where stock
drops lower for light formats and idle; the power unit (wave 5) should
choose per format and state through the same `clock::Profile`, holding
core 1 and the DMA and retiming the panel, tick and card clocks around
each change as stock does. One instruction per cycle stays an
assumption. Not yet run on hardware.

Unit 4h status (2026-12-03): done in emulation. Boot waited about
890 ms on the panel, stock's waits copied, and then 181 ms on the DAC
with nothing else running. The panel now gets one reset pulse, after
its bus pins, and the ST7789V datasheet's waits: 20 us low, 120 ms
after reset (table 9, reset in sleep-out mode, since stock's installer
may restart the player with the panel awake), 10 ms after sleep out
(9.1.12) and none after memory write, about 132 ms on the 1 ms tick
(crates/hal/src/panel.rs names each source). Boot steps the DAC's
power-up through the 120 ms (`Panel::reset`, `Reset::init`). A
switch-off and the update path's restart send sleep in first; a
switch-off within 240 ms of sleep out waits that long. The DAC's
power-up (`dac::Sequence`, `output::Rising`) starts before the panel
and runs a wait at a time on the tick, which now counts from boot
(SysTick's handler only counts until the player is built); boot steps
it between its stages and the engine finishes it while the card mounts.
Its register order and every wait are stock's or longer, and no output
starts before it ends (DESIGN.md, "Boot order"). The backlight starts
dark and from then on writes only PWM0.DUTY: 150 ms fades on a gamma
2.2 curve for the boot, a wake, a change of level and the dark screen,
and a dim stage at 30 % of the light 5 s before the screen goes off;
`backlight::level` maps 0 to 100 onto 16 even steps, from 1 % lit, for
the settings slider to take later. Old against new, emulated from
reset: the first frame drawn 1,206 to 255 ms (test_boot), the backlight
lit at 937 ms on a black screen to a fade from 261 ms, at its level at
405; the first sample 1,334 to 384 ms (test_play's first track). test_boot idles 30 s: the
light dims to 30 % 5,001 ms before it fades dark in 148 ms, OK brings it
back in 149 ms, and the PWM never restarts. Unchanged: test_ui's 21
screens, test_play, test_update; test_frame's longest frame 15.36 ms
(15.30, a full screen 12.96 median); test_latency keeps keys within 8 ms,
a skip within 17 ms (16, one tick), a reload 54 ms, a rate change 122 ms,
no underrun, the handlers' stack peak 3,972 of 6,144 bytes (3,868).
Module 0 holds 153,024 of its 159,744 bytes (988 more, 6,720 left);
`.bss` 16 bytes more. Limits: the PWM stays at 1 kHz, since the LED
driver behind GPIO2.4 is not identified and only 1 kHz is shown on a
Neo (the SDK uses 4 kHz); the DAC ends about 50 ms after its waits,
held by the engine lock while the card mounts and the track opens; the
first boot after stock's own installer restarts the player may find the
panel in sleep-out mode, where sleep out needs 120 ms after reset; the
boot's black fill (about 10 ms) stays for the update path's
screen; a switch-off cuts the light at once, with no fade. Not yet run
on hardware.

Unit 4i status (2026-12-03): done in emulation. The keys count once
steady (`device/src/input.rs`): OK and Power after 3 equal samples a
millisecond apart (`keys::Debounce`), where stock wants the same mask on
two 10 ms ticks; Vol+ and Vol- enter a band after 2 readings 8 counts
inside it and within 12 counts of each other, and leave it 8 counts
outside (`adc::Ladder`), so a reading on a band's edge does not chatter
and a press whose reading slides through the other key's band does not
press that key (a host test sweeps ramps of 13 to 1,023 counts a
millisecond). The wheel is decoded by position (`keys::Detents`): a step
every two phases, as stock counts, and none for a bounce. Stock's decoder
loses a detent to a bounce and counts each later one half a detent late;
on 199 seeded traces of 60 detents with up to 3 bounces an edge, Detents
gives every detent once, in order. The interface reads the wheel's speed
from the time between detents (`Gestures::wheel_speed`: slow under 4 a
second, fast over 12, held fast down to 8), and `list_steps` steps a
page a detent when fast on lists over 40 rows. Neither is wired yet: the
list code and the EQ editor sit in `crates/ui/src/ui.rs`, which unit 4g
owns, and `crates/ui/src/input.rs` shows the two lines each needs. No
key repeats while held: OK's hold goes back, Power's switches Bluetooth
(and off at 2 s), Vol+ and Vol- skip, so no key has a hold free.
`tests/test_latency.py`: keys within 9 ms (8 before; OK's pause to
silence, 8 to 9 idle and 6 to 9 during a cover decode, the debounce's
2 ms rounded up by the 2.9 ms DMA half-block), a Vol+ tap and a wheel
detent still reach the DAC within 0 ms, skips within 12 ms (16), a
reload 44 ms (54), a rate change 123 ms (122), no underrun. test_ui's 21
screens equal the goldens pixel for pixel; test_frame's longest frame
15.30 ms (15.30); on 20,000 tracks jumps within 18 ms (17), scroll
detents within 13 ms (14); test_boot, test_play and
test_settings_write pass. Module 0 holds 152,220 of its 159,744 bytes
(184 more, 7,524 left); .bss 16 bytes more. Limits: the margins and the
still bound are guesses, not readings of the Neo's ladder, whose Vol+
and Vol- voltages are not measured; a reading that creeps through
Vol-'s band slower than 12 counts a millisecond still presses it; and
the simulator feeds a whole `wheel N` at one millisecond, which reads
slow, where test_ui turns the emulated wheel at a detent every 2 ms,
which reads fast, so a screen that uses the speed needs both to agree.
Not yet run on hardware.

Unit 4g status (2026-12-03): done in emulation. The 31-band EQ has new
screens (DESIGN.md, "Equalizer"). Settings, Equalizer opens a list of
presets under a graph of the realised curve of the row under the cursor
(the 0 dB line, a grid at 6 and 12 dB, frequency labels, a dim fill to
0 dB, the preamp): Off, 16 built-in curves of this project's own control
points, the listener's own presets, "Card EQ" when the card's curve
matches none, then "Edit current". The graph follows every detent; the
row plays once the wheel rests; OK keeps it and goes back, a long OK goes
back to what played. The editor edits what plays: five tone controls or
the 31 bands, a value grabbed with OK, 0.5 dB a detent (1 dB with
detents under 60 ms apart), the preamp (Auto or fixed), Reset to flat and
Delete; OK with Power compares against flat. The first edit of a
built-in or the card's curve saves a preset of the listener's own (up to
8, named automatically) in `/NEOCE.CFG`, whose older files sound the
same. Core 1 crossfades every change. Measured (`tests/test_eq.py`, a
1 kHz sine at -6 dBFS, both cores emulated at the clocks the image
sets): the frame after each of 22 detents redraws the graph and ends
13.1 to 24.4 ms after the detent, and no frame on the EQ screens takes
longer than 12.67 ms (target 15.3); Off to Bass boost starts 262 ms after
the detent (target 300); a 0.5 dB edit starts 47 to 53 ms after it
(target 55: 44 to 48 before unit 4m's limiter, whose 2 ms look-ahead
delays every sample; a shorter edit warm-up clicks, -48.7 dBFS at 10 ms); the worst distance from an ideal crossfade is -86.6 dBFS for
the audition and -92.7 dBFS for the edits (target -50; the host model's
worst over 18 preset pairs is -88.6 and over 27 edits -51.2); no
underrun. `tests/test_latency.py`: keys within 8 ms, 31 bands at 96 kHz
keep core 1 busy 19%, no underrun. `tests/test_ui.py`: 27 screens equal
ui-sim's goldens pixel for pixel, among them the list, an audition, the
editor, a grabbed band and, after a second boot, the preset the first
made, read back from the card. `tests/test_frame.py`: every frame within 16.67 ms, the longest 15.30 ms. Module 0 holds 155,412 of its
159,744 bytes (4,332 left, 7,708 at unit 4f); free RAM is 33,788 bytes;
the thread's stack peaks at 13,960 bytes. Deviations from the design:
the row plays after 100 ms of rest, not 250 (with 250 the audition would
start about 410 ms after the detent); the graph, matching and editing
run in the "eq" overlay with the screens' scene code. Not yet run on
hardware.

Unit 4j status (2026-12-03): done in emulation. The library is usable
as soon as the card mounts, and card reads take time in the emulator.
`tests/mmc_model.py` now times the microSD card on a 4-bit bus at 48 MHz
in PIO, each figure cited in the file: a command's 48 bits, NCR and
response; 257 us to a read's first block (what is left of the A1 class's
1,500 random 4 KiB reads a second; the CSD's fixed 1 ms TAAC is nominal
only); each further block at the A1 class's 10 MB/s; 2 ms programming a
write. A poll that would find nothing new holds core 0 to the next change
or the next millisecond, so the tick still comes; the eMMC stays untimed.
With that timing the old image rebuilds 20,000 tracks in 56,913 ms
(17,902 untimed) and loads its index 4,615 ms after the first pass
(2,273). Now `/NEOCE.IDX` loads at once when its header is sound
(version 3, its table and heap inside the file), and the census checks
it in the background, 96 raw 32-byte records a slice, hashed as they are
on the card with the access date masked; it rebuilds only if they
disagree. Until the census agrees, every open first compares a key over
the track's own directory records, found again by its folder's cluster
and the record's position, with the key the index stored, so a moved,
renamed or rewritten file is refused, never another opened; a screen
shows what the index holds until the census disagrees, and then the
playing track goes on as a resumed track, the browser returns to the
card's root and the build runs (DESIGN.md, "Library"). Directories are
read through an 8-sector cache filled by one CMD18, and a file read takes
clusters that follow each other in one read. An index of version 2 or
older fails the header check and is rebuilt. On 20,000 tracks, old
against new, both timed: the index is usable 0 ms after the mount (the
same millisecond; target 100 ms), where the old one came 4,615 ms after
the first pass; the census agrees 881 ms after the mount, with Vol+ and
Vol- taps through it reaching the DAC within 1 ms (target 9 ms) and no
underrun; the rebuild 56,072 ms (56,913), its index 9,827 block writes
(9,194, for the 16 bytes a track adds); browse 14 ms (14), jumps within
37 ms (40), scroll detents within 26 ms (28), the last track's start
19 ms (15), Now Playing 28 ms (26). The build's step moved to a fourth
overlay, `build` (5,208 bytes), so module 0 holds 150,196 of its 159,744
bytes (1,840 fewer, 9,548 left); the cache takes 4,096 bytes of `.bss`,
leaving 34,492 bytes of RAM free (38,700). `tests/test_latency.py` now
also takes the card out and back in with its index: usable at once, the
census agreeing 1 ms after the mount, Vol+ within 1 ms, no underrun.
The timing found four things the untimed model hid, each the same on the
old image. SysTick, below the engine, loses ticks while the card holds
the engine or its lock for more than a millisecond: 9,641 of 10,117 ms
counted in test_latency's worst walk, so a 720 ms hold of Vol+ counted
as 681 and skipped nothing; the test now holds Vol+ for 720 of the
image's own milliseconds, and the clock needs a timer that does not
count interrupts (the keys' unit). Reinserting a card that plays its
last track runs the output dry once (test_latency's re-index, which so
fails on both images). A 977 KiB cover reads 512 bytes a command, about
1,950 commands. test_play's 31-band design for the first track takes
tens of millions of instructions in one pass, which the timing moves
out of the boot's budget (test_boot's wait now allows 400 million).
Limits: entries of a playlist are not checked before the census agrees;
a stopped player still gets the resumed track back after a rebuild, as
before. Not yet run on hardware.

Unit 4k status (2026-12-03): done in emulation. Every rate the decoders
emit plays (DESIGN.md, "Audio output"). The DAC runs at 32, 44.1, 48,
88.2, 96, 176.4 and 192 kHz; 32 kHz is new (stock's PLL row). Core 1
raises 8, 11.025 and 12 kHz by 4, 16, 22.05 and 24 kHz by 2, 64 kHz by 3
and 128 kHz by 3/2 (`core1/runtime/raise.c`, polyphase Kaiser sincs with
images 80 dB down, equal bit for bit to `harness/raise_model.py`: the
host check passes 1,218 of 1,218 and the 33 raise scenarios under
emulation equal it byte for byte). Before, 8 to 24, 64 and 128 kHz were
silent. I2S always runs 24-bit words, so a change of width or channels
at the same rate joins without a restart (`Sink::change`); before, every
change of format stopped the clocks. A change of rate fades the last
2 ms out, mutes the DAC (0x090003 = 0x8F), restarts the bit clock on
silence and unmutes 4 ms later; stock's 80 ms wait between the DMA and
the bit clock guarded nothing documented. `tests/test_output.py` plays
a 1 kHz tone at every rate from 8 to 192 kHz: each plays word for word
at its LRCK, the three 44.1 kHz tones join with no clock or mute
change, each rate change takes 19 to 24 ms (median 21) from the last
frame to the next tone's first, and the worst click is -53.3 dBFS from
an ideal fade (88.2 to 96 kHz; target -50). `tests/test_latency.py`:
a skip to a track in another program at another rate 53 ms (123
before), keys within 9 ms (8), skips within 18 ms (11), a reload 54 ms
(41), no underrun. The skips' flush to first sample is unchanged (41 ms
for the AAC both times, 12 against 9 ms at 96 kHz); the long press now
lands at another point of the thread's work, which acts on it up to
13 ms later. test_ui's 27 screens equal the goldens pixel for pixel;
test_frame's longest frame 15.28 ms; test_boot, test_play, test_eq,
test_update and test_settings_write pass. Module 0 holds 156,788 of its
159,744 bytes (148 more, 2,956 left); free RAM 33,732 bytes (24 less);
the mp4 program has 300 bytes of RAM left. STAGED now holds 186 ms of
16-bit 44.1 kHz stereo, 371 before. Limits: 37.8 kHz and other odd
rates stay silent; 352.8 and 384 kHz never reach core 0; the screen
shows the raised rate; the filter state does not survive a program
reload; a queue of five or more short tracks fails the fifth
(`LinkError::Busy`, the link's four streams; found, not fixed). Not yet
run on hardware: the analog click, the DAC's clock lock and whether
4 ms is enough for its serial port are not measured.

Unit 4n status (2026-12-04): done in emulation. Short tracks: a track
that ends while the link's four stream records are taken now waits
(`Stage::Following`) until the oldest stream has played, so any number
of short tracks plays. `tests/test_short.py` plays twelve 100 ms tracks
of five programs at five rates: the dev image fails two of them; now all
twelve play in order, word for word, with 0 underruns, joins as before
(one frame by the measure), a reload with nothing between and rate
changes in 20 to 33 ms. `test_output` gains from it too: on dev four
high rates (96, 128, 176.4, 192 kHz) do not play as given, now they do.
The guard (DESIGN.md, "The guard"): the watchdog at stock's 2^29 pclk
cycles (10.44 s), fed by the main loop only when the engine ran and core
1 answers; a hang, a fault or a panic writes a note to TAIL_RAM, sleeps
the panel and resets, and the update overlay shows the note once at the
next boot. `tests/test_watchdog.py`: a hung thread and a hung engine
reset 10,451 ms after the hang, a core 1 that stops 12,058 ms after (the
link's stall and READY timeouts first), a panic 10 ms after; each time
the panel's last commands are display off and sleep in, the eMMC is not
written, the note names the kind, context and pc, and the next boot
shows it (its first frame 3,003 ms later), clears it and plays with the
watchdog fed. A minute of playback with the wheel moving through the
library: 54,482 feeds, no reset (3 underruns, counted from boot; where they fell was not checked). test_latency's longest thread pass is
3,141 ms (a 977 KiB cover), so a 2.6 s timeout would have reset there.
test_update also sees the install's watchdog reset the chip. Module 0
holds 155,608 of its 159,744 bytes (432 more than dev, 4,136 left); the
update overlay is 7,421 bytes (in the window of 17,724); free RAM 29,480 bytes (28 less). test_eq
and test_latency fail as on dev, with the same messages (a 56.36 ms
frame, 56.42 on dev; 96 kHz's next track); test_output's first-track
boot underrun is dev's too, now without dev's four rate failures.
test_settings_write's battery case boots with core 1, since it runs past
the timeout with a resumed track. Limits: a hang with interrupts masked,
or in the DMAC handler, resets on the second timeout with no note; a
fault before the watchdog starts stops with a note but no reset; a
reset during a settings write can leave `/NEOCE.CFG` as a cut would;
a persistent hang at boot restarts every 13 s or so. Not yet run on
hardware: whether TAIL_RAM survives the chip's watchdog reset and the
boot ROM, and the reset pulse itself.

Unit 4l status (2026-12-04): done in emulation. Before and after are
239b73d and this unit's image, both under the timed card, in
`tests/test_latency.py`'s worst walk unless named. The clock: SysTick
now only counts, at the DMAC's preemption level, and pends PendSV,
which reads the keys below the engine (DESIGN.md, "Contexts and the
clock"); it counted 9,645 of 10,107 ms before and 9,406 of 9,406 after
(96 kHz: 6,601 of 7,570, now 6,338 of 6,338; the re-index and recheck:
1,756 of 1,756), and its longest wait is 109 us (2,953 before). A late
keys run is one sample; the jack, the power key and the gestures take
the milliseconds that passed. The test's 720-image-ms hold is gone: it
holds Vol+ for the long press plus 20 emulated ms and asserts drift 0
on every card. The emulator now looks at what is pending right after an
exception return, as the core's tail-chaining does; it merged ticks
after DMAC runs and lost 16 of 1,770 ms. The re-index underrun was not
the restart: the build's last slice held the engine lock 25 ms
(flushing the index, finding free clusters, writing the FAT), past the
20 ms staged, so the output now stages all of STAGED while the library
comes up; the re-index has no underrun (1 before) and the recheck's
index is usable 5 ms after the mount. Reads: track data through a 4 KiB
read-ahead, the FAT through a 2 KiB read-ahead, the cover decoder's
input 4 KiB at a time, and input paced to once every 4 ms while core 1
holds 100 ms of PCM. The 977 KiB cover loads in 3,358 ms with 9
single-block and 332 multiple-block reads (3,880 ms and 2,478
single-block reads before; the decode itself is most of it). test_eq's
longest EQ frame is 13.84 ms (56.01 before; bound 15.3), with no
underrun. test_output plays every rate as given with no underrun; rate
changes take 19 to 24 ms, the worst click -53.3 dBFS. Targets: keys
within 10 ms (target 9; OK to silence is 10 idle and 9 during the cover
decode, 11 and 10 before, most of it the 3-sample debounce and the DMA
ring's two 2.9 ms halves), Vol+ and wheel 1 to 2 ms; the skip to a
track that stays on the program 20 ms (target 17; 27 before), 25 ms at
96 kHz (44); no underrun anywhere. Waiting for the new track's first
PCM before its cover read made the skip 16 to 17 ms, but after the
watchdog merge a Vol+ tap during the cover decode then missed the
DAC, so the view follows at once as before. Module 0 holds 156,400 of
its 159,744 bytes (792 more than dev, 3,344 left); free RAM is 19,680
bytes (9,800 less: the two read-aheads and WORK's larger cover input).
test_latency's longest thread pass is 3,119 ms (a 977 KiB cover), under
the watchdog's 10.44 s. Every emulator test passes on this image but
test_library: its rebuild boots without core 1 (`core1=False`), the
program it loads never answers READY, `Link::silent` stops the
guard's feeding and the watchdog resets the chip at 11,016 ms; dev's
own image (0e74adc) resets at 11,289 ms the same way, so the test needs
core 1 or the guard needs to allow for it (unit 4n's). Not yet run on
hardware: PendSV and the priorities on the silicon, the card's real
multiple-block timing.
Unit 4m status (2026-12-04): done in emulation. Core 1 limits the output
after the EQ and ReplayGain (`core1/runtime/limit.c`, DESIGN.md "Limiter
and dither"): a look-ahead of 2 ms, at most 256 frames (1.33 ms at
192 kHz), a gain that falls in a line to the peak, holds and releases
smoothly, and TPDF dither from xorshift32 at the stream's depth. With
the EQ, ReplayGain and preamp off, nothing runs and the output stays
bit-exact (test_output plays every rate word for word). `tests/
test_quality.py` plays a sine boosted 12 dB at 192 kHz 24-bit: every
word equals the Rust model (`crates/playback/src/dsp.rs`), the peak is
8,388,604 and no sample reaches full scale; the limiter takes 43.6
instructions a sample over the stream, 3.49% of core 1 at 480 MHz. On
a bench of limit.c under Unicorn, a new peak every frame takes 55 a
sample in the worst block, 4.4% at 192 kHz stereo; the loop is built at
O3 for that (66, 5.3%, at -Os), 1,236 bytes more in each program but
mp4, which keeps -Os. The host tests (`crates/playback/tests/
limiter.rs`) hold a +12 dB sine under the ceiling at -12.00 dB of gain,
recover within 0.1 dB after 178 ms and reach unity after 576 ms at
48 kHz; the 16-bit dither has a variance of 0.250 LSB squared at every
fraction, the 24-bit dither moves 0.126 and 0.124 of samples by one
LSB each way. Output gain (High) and Balance are Settings rows stored
in /NEOCE.CFG as "dac-gain high|low" and "balance N" (-12 to 12 dB
between the channels, half on each); files without them keep low gain
and the centre. A gain change sets PDN_HP, waits 8 ms, writes OUT_FS
and +1dB_EN, powers the outputs up pop-free and unmutes 12 ms later,
with the ring held to silence 2 ms before the mute (30 ms muted under
test_quality). Balance trims VOLUME_A and VOLUME_B in opposite
directions; test_quality reads both registers and the gain register
after a reboot. Module 0 holds 154,940 of its 159,744 bytes (668 fewer
than dev, 4,804 left), since the DAC filter, Power Profile and Balance
lists now draw from the "eq" overlay (16,160 of 17,724 bytes); free RAM
29,480 bytes, as dev. test_eq's clicks are -83.9 to -87.1 dBFS (dev
-86.5 to -92.9): the dither's noise, far under the -50 target. test_boot,
test_ui (27 screens equal), test_play, test_update, test_settings_write,
test_short, test_watchdog and test_quality pass; test_output, test_eq,
test_frame and test_latency fail as on dev, with the same messages.
Not yet run on hardware: the analog pop of a gain change, which register
drives which channel, and the limiter's sound are not measured.

Unit 4o status (2026-12-04): partly done in emulation; test_ui fails.
Before is fab72d8, after is this unit's image, both in
`tests/test_cover.py` (new), which plays tracks with covers on the
timed card and skips to each. A cover now decodes in slices from a new
`cover` overlay (7,996 bytes) while the frames go on. Thread time of a
decode, before and after (the before figure is one main-loop pass):
baseline 500 px 632 and 438 ms, 1200 px (977 KiB) 3,088 and 1,762 ms,
1400 px 4,216 and 2,393 ms; the 1200 px cover reaches the screen in
2,493 ms. The scaled IDCTs give the gain: 1200 px decodes at 1/2 scale
and 3000 px at 1/8. During the 1200 px decode a Vol+ tap and a wheel
detent reach the DAC in 1 ms and nothing underruns. Progressive files
showed no cover before; now every size tried shows: 100, 300, 500,
1000, 1600 and 3000 px and an 800 px greyscale, in 32 to 940 ms of the
thread (DESIGN.md, "Covers", lists the sizes that fit). The cover
already stayed cached for the playing track (COVER); test_cover checks
that leaving and returning to Now Playing starts no decode. Longest
pass without a frame: 5.0 to 7.9 ms for every file, and frames entered
at most 18.2 ms apart. Fixed after the merge with dev: a cover smaller
than the 144 px box is now grown in COVER between frames, like a larger
one is shrunk, so its frame takes 12.9 ms, not 28.7 ms; a skipped AC
refinement scan's entropy data asks the deadline every 512 bytes; and
the kept pass transforms an MCU row, then turns it to RGB 4 pixel rows
at a time, each a unit between checks (the 100 px and 500 px files'
passes were 9.0 and 10.3 ms). test_cover holds every check. test_ui's queue screens, which failed in the unit, pass after the
merge with dev. RAM: 2,032 bytes less free
(17,648), for the decoder's state (1,932 of `.bss`). Module 0's code
went from 156,400 to 153,544 bytes: the decoder moved to the overlay.
After the merge every emulated test and ui-sim's check pass; nothing
has run on hardware.

Unit 4p status (2026-12-04): done in emulation; nothing has run on
hardware. Before is dev at c30e352, after is this unit's image, both
measured by the new `tests/test_power.py` over 3 emulated seconds a
state at one instruction a cycle (DESIGN.md, "Power"). Core 0 now picks
the slowest of five stock profiles whose core 1 meets the stream's
measured worst case times 2.5, and the top one (205.7 and 480 MHz)
while the screen is in use, a cover decodes or the library builds. A
change holds core 1 asleep and runs in a new `power` overlay (1,356
bytes) with every divider set for the faster clock first. Core 1 sleeps
in `wfi` at every wait instead of spinning. With the screen off the
panel sleeps, the thread dozes (a pass every 16 ms, the keys and the
engine every 4 ms; the tick stays at 1 ms, since Vol+ and Vol- must be
polled and `delay_ms` counts ticks), and a pause of 2 s parks the
output. Core 0 instructions a second, dev then this unit, with this
unit's clocks: FLAC 44.1 kHz screen off 8.58 M then 5.02 M at 96 MHz
(core 1 96 MHz, 94 % asleep); paused screen off 5.07 M then 0.39 M at
96 MHz; MP3 320 kbit/s 9.08 M then 5.61 M at 96 MHz (core 1 96 MHz,
71 % asleep); FLAC 192 kHz 39.73 M then 34.20 M at 100 MHz (core 1
200 MHz); AAC 9.60 M then 6.11 M at 150 MHz (core 1 300 MHz); FLAC
96 kHz with 31 bands 18.74 M then 14.54 M at 100 MHz (core 1 400 MHz);
paused with the screen lit 15.16 M then 15.28 M at 96 MHz (the same
work at under half the clock); browsing 24.30 M then 23.90 M, both at
205.7 MHz. No state
underruns. Keys stay within 10 ms at every profile (test_power's floor
checks: Vol+ and a wheel detent 1 ms, OK resume 7 ms), headphones out
reach silence in 7 to 10 ms, and OK lights a dark screen in 22 to 25 ms
(dev 4 ms; the panel's sleep out takes 10 of them). test_frame's full
screen is 12.38 ms longest (dev 12.49). Module 0 holds 156,616 of its
159,744 bytes (dev 158,232): the settings writer moved into the build
overlay (now 11,624 bytes). Free RAM 14,272 bytes (dev 14,296). Two
tests changed: test_boot reads the light as a share of the PWM period,
since a change of profile writes the period and the duty again, and
test_quality walks to Settings as Home's sixth row (the Soft focus Home
moved it, so the walk missed Output gain on dev too). test_quality then
fails on dev and here alike, with 90 words not silent around a gain
change. Not done: a profile below stock's 96 MHz
floor, word-wise memcpy and memset for the refill, and the A2B mailbox
line on core 1 (number 9, from the SDK) is unconfirmed; if it is wrong,
core 1 wakes on its own SysTick, at most 5 ms late at the floor. Not
measured: battery current, and whether the chip keeps the panel's
memory and the DAC quiet through each change.

Unit 5a status (2026-12-04): done in emulation; nothing has run on
hardware. The player is a USB mass storage device for the microSD card
only; the eMMC is never offered. When VBUS comes, module 0 connects the
controller (0x60080000) as a high-speed device. A bus reset within 2 s
means a computer; none means a charger, and the controller goes off
again with charging unchanged. On a reset, module 0 stops playback,
writes the settings as at power off, closes the card and sets the top
clock profile with no doze and the screen lit; the session starts once the
cores reach that profile. It runs in a new `usb` overlay (6,656 bytes of
the 17,724 byte window), polled with no USB interrupt, and ends when the
cable comes out, the computer ejects the card or the power key is held.
The library then opens the card as a card that went in and rebuilds its
index when the computer changed it. `crates/usb` holds the device core and
the Bulk-Only Transport SCSI target (53 host tests); `tests/usb_model.py`
is the emulated host and `tests/test_usb.py` drives it. In emulation the
host enumerated the device as 0x071b:0x3203 with stock's SCSI identity,
read 1 MiB at 5.54 MB/s and wrote 2,158 blocks in 23 runs at 3.98 MB/s
(high speed, emulated time). The written card equalled an mtools image of
the same files, fsck.fat passed before and after the index rebuild (2
tracks, 99 ms, 18 blocks written), playback stayed stopped, and the USB
screen matched ui-sim pixel for pixel. A full-speed host that ejected the
card ended the session with the cable in. Module 0 holds 156,896 of its
159,744 bytes (2,848 free; 4p left 3,128), free RAM is 14,272 bytes
as before. Not measured: speed against a real card and computer, the
current drawn while connected (the session holds the top profile), and
the controller's behaviour with a host that suspends or resets the bus
mid-transfer; stock's USB audio mode is not built.

Unit 5b status (2026-12-05): done in emulation; nothing has run on
hardware. The player drives the Bluetooth module on UART1 as stock's
recordings show (analysis/bluetooth.md): power-on and banner, a scan, a
pair, a reconnect to the saved device 3 s after the banner, the query
every 1 s (5 s with a link), the stream on and off (`CY0`), the headphone
keys and the 5 minute auto-off. With a link up, GPIO2.1 holds the DAC in
reset and the module takes the I2S stream; without one, the DAC powers up
again. The status bar and Settings show the real link. The clock chip
(0xA2 on I2C0) is read at boot and set from the Clock page (date, time,
12 or 24 hour), and the choices go to /NEOCE.CFG with the saved device.
The code runs in the `setup` overlay (7,533 bytes) and, for a playlist's
import, in the `lyrics` overlay (now 9,451 bytes), since the directory
holds 8 overlays. Module 0 holds 154,620 of its 159,744 bytes (5,124
free); free RAM is 13,536 bytes. UART1 runs from the crystal, so clock
profiles and the doze leave its divisor alone. `tests/test_bt.py` boots
the image against a scripted module and a clock chip model: 8 screens
equal ui-sim's goldens pixel for pixel, the saved device connects 3 s
after the banner, a pair switches devices, Bluetooth off brings the DAC
back, the clock writes 2026-12-04 16:42 to the chip and 12 hour to the
card, a lost clock gets stock's 2026-06-26 12:00, and with the screen off
for 12 s the link stays up and a headphone key pauses within 31 ms. Not
measured: the module's real timing (scan length, how fast `CQ` reports a
link, a pair the headphones refuse), the clock chip's real drift, and the
current drawn while streaming.

Unit 5c plan (2026-12-05, owner approved; paused the same day for the MVP, work so far in wip/unit-5c-usb-dac.bundle): USB DAC mode with saving to
the card. `analysis/usb_capture.md` holds the research. The steps, in order:

1. DAC mode as its own USB configuration: UAC2 at high speed plus a vendor
   HID interface, no mass storage. Data mode stays mass storage. On USB
   power both modes run both cores at the top profile (205.7 MHz and
   480 MHz) with no doze; the cable supplies the power and core 1 has no
   decoding to do.
2. Saving the stream: an option on the USB screen, kept in NEOCE.CFG
   (`usb-record`, `usb-format`). Formats are FLAC, then Opus (libopus,
   BSD, encoder on core 1, 48 kHz only, so other rates are resampled
   first). Opus is measured in emulation before it ships. Files are labelled
   "as received": they equal the source only when the computer sends
   bit-perfect sound.
3. The host helper for Windows, Linux and macOS. It answers the player's
   HID requests with the title, artist and album. Where it can find the
   playing file (MPRIS on Linux, a player plug-in on Windows), it copies
   the file itself, bit-identical with its tags and cover. Recording is the
   fallback for sources with no file.

Card writes this adds, approved by the owner: firmware may create music
files on the card in DAC mode with the option on. It never overwrites or
deletes a file. A new append writer checkpoints every 2 s, so a cut loses
at most the last 2 s. The `read-only` build compiles all of this out. exFAT
cards stay unwritten. Open risks: SD write stalls against a buffer borrowed
from idle RAM, 8,000 polled packets a second, and helper coverage on macOS.

## Features this firmware makes possible

Stock's code space, overlays and fixed buffers ruled these out. Each is a
candidate for wave 4 or later, in rough order of value for effort.

- Sample-exact gapless for every format (done) and optional crossfade, since core 0 now mixes PCM.
- ReplayGain (done) and a limiter instead of clipping (done, unit 4m; sample peaks, not true peaks).
- Instant resume: last track, position and queue restored at power-on (done, unit 4a).
- Queue editing: add next, add to end (done, unit 4b), reorder, save as M3U.
- Search, and fast-scroll by letter over the library index (done, unit 4b).
- Smooth scrolling lists, Cover Flow and animated transitions, once 3e lands.
- Synchronised LRC lyrics on Now Playing (done, unit 4d).
- Battery time estimate from measured discharge curves.
- Per-headphone EQ profiles switched by jack or Bluetooth device.
- A spectrum or level meter from the PCM already on core 0.
- Soft focus look with separate menu and player backgrounds, dark, light or theater (colours done; layouts in progress).
- Higher USB DAC rates, if the USB FIFOs allow (measured).

## Wave 4: the rest of stock

USB mass storage and USB audio, the Bluetooth module, e-books, LRC lyrics (done, unit 4d),
21 languages, the clock with 12/24-hour time. Check: a parity list against
Fosi V162 and patched CE.

## Wave 5: hardware and power

Bring-up on the owner's player, recovery tested first. Clock tiers per
workload and the idle doze (done in emulation, unit 4p; the tick stays at
1 ms, see DESIGN.md "Power"), storage DMA (the watchdog interrupt before
reset is done, unit 4n). Check: battery current measured against patched CE.

## Limits this firmware removes

| Stock or CE limit | New firmware |
|---|---|
| WMA dropped for Opus; no HE-AAC | WMA v1/v2, HE-AAC v1/v2 and Opus together (done) |
| M3U up to 150 tracks from 32 folders (CE code space) | the play order's RAM only: 2 bytes a place |
| EQ presets use 5 of 31 bands; AutoEQ only at build time | 31-band presets and AutoEQ files chosen in the menu |
| Gapless only between same-format files, not sample-exact | sample-exact for every format with delay and padding data |
| Library near 20,000 tracks in V162 slots | 2 bytes of RAM a track, names and tags in `/NEOCE.IDX` on the card: about 36,000 tracks (65,534 at most), 20,000 measured (unit 4a) |
| Settings and library written to internal storage, rebuilt with the screen held | settings and index on the card, written so a power cut leaves a sound volume; the index reused while the card is unchanged and rebuilt in slices, the last track playing meanwhile (unit 4a) |
| Resume only to the last folder | last track, frame last heard, play order and shuffle restored with no audible jump (unit 4a) |
| DAC filter fixed in stock menus | selectable |
| Bluetooth auto-off fixed at 5 minutes | configurable |
| Vorbis decoded at about 40 dB SNR | full precision, 85 to 97 dB |
| USB audio 16-bit 48 kHz | higher rates if the USB FIFOs allow, measured |

## Decision log

| Date | Decision | Why |
|---|---|---|
| 2026-11-28 | From-scratch Rust on core 0, C decoders on core 1 | no porting cost per Fosi release; decoders worth using are C |
| 2026-11-28 | Own FLAC decoder | libFLAC needs 256 KiB for 16384-sample blocks |
| 2026-11-28 | No Helix AAC | RPSL and RCSL are not GPL-compatible |
| 2026-11-28 | ABI v2 per-program memory split | fixed 64 + 64 KiB rings left 120 KiB, too little for libwma and SBR |
| 2026-11-28 | Workspace members by glob, device crate at `device/` | parallel crates merge without editing `Cargo.toml` |
| 2026-11-29 | ALAC in its own program; core 0 picks by the `stsd` sample entry | mp4 was at 127.7 of 128 KiB and ALAC's PCM ring had dropped to 32 KiB |
| 2026-11-29 | WMA from Rockbox libwma with four accuracy and memory patches | fits 208 KiB of ABI v2 RAM; 96 to 115 dB against ffmpeg |
| 2026-11-29 | HE-AAC from FAAD2 SBR/PS with a PS sign fix | upstream regression made v2's right channel unusable |
| 2026-11-29 | Core-1 programs in stock's decoder modules 71..80, one gate rule for them | 481 KB fit stock's 629 KB there, so length, mirror and every other module stay stock |
| 2026-11-29 | The booted slot is the one holding the running module 0 | module 1, which tells stock, does not run; matching the code cannot pick the wrong slot |
| 2026-11-29 | One copyable register handle in the device crate | the link reaches the mailbox, card and eMMC from inside `poll`; one core, no interrupts |
| 2026-11-29 | EQ and ReplayGain on core 0, in the player before the sink | core 1 runs the decoders and their ABI stays as is; 35 instructions per sample and band under emulation, core 1 9% busy on the test card |
| 2026-11-29 | Library index in one lent arena, tracks found again by directory ordinals | no track cap and no file handle per track; neo-fs stays read only |
| 2026-11-29 | Updates run stock's module 8, not a Rust installer | its writes are the reference; test_update.py compares ours with stock's under emulation |
| 2026-11-29 | Skip an update whose transfer fw1 already holds | stock reinstalls on every boot while the file stays; the check only reads |
| 2026-11-29 | Interface assets in stock module 61 | module 0 had no room; module 1 loads only modules 2 and 4, module 8 none |
| 2026-11-29 | Release builds at opt-level z | 15.5 KB smaller; drawing costs about 40% more instructions, which 3e's DMA path should recover |
| 2026-11-29 | Settings as a text file rewritten in place, never resized | neo-fs cannot allocate; one or two sector writes touch no FAT or directory |
| 2026-11-29 | Interface fonts and icons in stock module 61, one gate rule for it | the voice recorder overlay; module 1 loads only modules 2 and 4, module 8 none; 37 KB out of module 0 |
| 2026-11-29 | Non-Latin text from stock's Font B in the package, 33 bytes a glyph on demand | 2.1 MB stays stock in the resources; a 64-glyph cache in RAM |
| 2026-11-29 | Neo keys: hold OK is Back, OK on Now Playing pauses, hold Vol+/Vol- skips | the Neo has no Back or Play key; every screen stays reachable |
| 2026-11-29 | Card writes by default, a `read-only` feature to compile them out | the owner's choice; every write goes through one writer whose order is argued in DESIGN.md and checked by fsck.fat after each block |
| 2026-11-29 | Root files replaced through a fresh chain and one directory sector, never resized in place | a cut leaves at worst lost clusters, never a cross-link or a chain shorter than its size |
| 2026-11-29 | Library names and tags in `/NEOCE.IDX`, RAM 2 bytes a track | 20,000 tracks with long names would need about 2 MB of RAM; the card has room, a four-sector cache serves the screens |
| 2026-11-29 | Resume by path first, then renumber the playing track into the rebuilt order (`Player::requeue`) | a rebuild of a large card takes seconds; the sound starts at once and never restarts |
| 2026-11-29 | Covers: own baseline JPEG decoder, no PNG | JPEG fits 13 KB of RAM and 5 KB of code; PNG's 32 KB inflate window does not fit beside the 190 px cover |
| 2026-11-29 | Release profile at opt-level z | 15.5 KB smaller; the DSP runs faster, drawing about 40% more instructions |
| 2026-11-30 | EQ fit adds adjacent pair moves, ridge 0.05, a per-band response cache | a parameter search on synthetic AutoEQ curves cut mean error from 0.707 to 0.567 dB; never worse than eqfit.py on its fixtures; 46% fewer band responses |
| 2026-12-03 | OK held is a shift until its long press: with the wheel the jump by letter, with Vol+ play next, with Vol- add to queue | every existing gesture keeps its meaning (OK alone, hold OK as Back, the wheel, Vol taps and holds); OK is under the thumb that turns the wheel |
| 2026-12-03 | The jump binary-searches initials (`neo_core::sort::Initial`), the first unit of the sort key | the device holds only the visible rows of a folder; about 2 log2(n) names are read, 20 for 1,000 rows, and no letter table needs RAM or rebuilding |
| 2026-12-03 | Large initials as the body face magnified three times with bilinear coverage | a 3x face would not fit the asset blob's 844 bytes of headroom; the tile is drawn only while OK is held |
| 2026-12-03 | The queue lives in the play order, kept after the cursor (`neo_playback::upnext`), changed only while the player is settled | 2 bytes a place like any track; the player's own successor logic plays it gapless, and `Player::requeue` already reopens the successor without touching the sound |
| 2026-12-03 | The queue persists as `/NEOCE.CFG`'s last line, with the index fingerprint, at most 32 tracks | the firmware writes no other file; the line drops on a card whose library changed, and a file without room keeps the queue's head |
| 2026-12-03 | Overlays run in `0x0307A000..0x0307E53C`, the RAM below stock module 8's code | no record of this image loads it; sharing STAGED, COVER or ARENA would tie overlays to when those idle, and taking 17.7 KB from the arena would cost about 4,400 tracks |
| 2026-12-03 | Module 0 and its overlays in one link, overlay contents planned from a first link's call graph | every call is resolved by the linker, so no entry table into module 0 can drift; a feature needs only `overlay!`, and the check after the final link makes any unsafe reference a build failure |
| 2026-12-03 | Overlays in stock module 39's code bytes, one gate rule (6) | stock's case-folding helpers for stock module 0; module 1 loads only modules 2 and 4, module 8 none; 138,928 bytes, the largest unused region |
| 2026-12-03 | The update path and the EQ design are the first overlays | the update runs once a boot; the EQ design only on an EQ or rate change, from the thread; together 18,424 bytes |
| 2026-12-03 | neo-playback's `deferred-designs` feature for the device | the engine's own call to `Design::new` would reach an overlay from a handler; with it the player only asks, and a flat EQ needs no design |
| 2026-12-03 | OK and Power count after 3 samples a millisecond apart; Vol+ and Vol- after 2 still readings 8 counts inside their band | a bounce or a reading on its way to another band gives no key; a press reaches the interface 2 ms later, where stock takes 10 to 20 ms |
| 2026-12-03 | The device counts wheel detents by position (`keys::Detents`), stock's decoder kept as the oracle's reference | stock's decoder loses a detent to a bounce and then counts late; Detents gives the same two steps per four edges with none lost |
| 2026-12-03 | The wheel's speed is a reading on `Gestures`, not a new `Input` | every screen and test that matches `Input` stays as it is; a screen opts in |
| 2026-12-03 | Module 0's cargo build and flags in `tools/build-device.sh`, used by build.sh and test_settings_write's read-only build | the read-only image built without the flags overflowed module 0 by 2,128 bytes; one place for the flags |
| 2026-12-03 | OK held with Power switches Now Playing between lyrics and the cover | OK's shift had the wheel, Vol+ and Vol-; Power under OK had no meaning, and Power alone still locks; the choice persists as `lyrics` in `/NEOCE.CFG` |
| 2026-12-03 | Lyrics as a table of 8-byte lines (time, text offset and length), the text read again from the card only for the ten lines around the one playing | 512 lines take 4 KiB of HIGH_RAM and a window 1,192 bytes of `.bss`; a seek is a binary search, and a frame never reads the card |
| 2026-12-03 | A sidecar `.lrc` before the tags' lyrics, SYLT before USLT; Ogg and unsynchronised ID3v2 lyrics not located | a file the owner added is meant to win; those two are not a plain run of bytes in the file |
| 2026-12-03 | The lyrics' search and parse in the overlay `lyrics`, the binary search and the decoding in module 0 | the parse runs once per track, beside the cover decode, so a reload beside the EQ design costs 0.51 ms (the design's own 1.39 ms) at a track start, where keeping it in module 0 would take 3,930 of its 18,656 bytes left; every frame needs the search and the decoding |
| 2026-12-03 | The thread reads the eMMC (overlays, Font B) a sector per engine lock | the engine loads core-1 programs from the same eMMC in its own context and could break into a thread's command; a sector per lock keeps the engine's wait to one read, and an aligned piece adds 9% to a load against 69% for an unaligned one |
| 2026-12-03 | `.bss` may reach `0x03050000`, the end of SYSRAM0 | the old bound `0x0304C000` had no traced reason; stock's own overlays keep `.bss` up to `0x0304FE34`, no record of the boot chain or the update path loads it, and stock's emulated boot detection and install write none of it |
| 2026-12-03 | Module 0's code room is `0x27000`; its top 12 KiB and the 1,004 bytes past the stock length are TAIL_RAM | RAM limits features and overlays lift the code limit; 7,372 bytes of room stay for code a frame or a handler needs |
| 2026-12-03 | HIGH_RAM from `0x0307E960` (after module 8's context words) to `0x0309F4AC` (the top of module 39's record) | neither end is loaded by a record of this image; stock reaches `0x0309F4AC` itself, and nothing above it is known to be RAM |
| 2026-12-03 | Handlers' stack 6 KiB, with 1 KiB required left at the measured peak | its peak is 3,868 bytes under test_latency's worst load |
| 2026-12-03 | STAGED stays 64 KiB | a program reload at 192 kHz needs 38 ms of what it holds (42.7 ms at that rate); the 20 ms target alone would need 30 KiB |
| 2026-12-03 | No lender for the cover decode and the library's build, nor for the EQ design | the resumed track's cover decodes while the library comes up, and the design has no buffer of its own; WORK already serves the decode and the drawing strips |
| 2026-12-03 | A 1 KiB reserve per region, checked by `tools/ram_map.py` in `build.sh` | a build that eats the last of a region fails before it is packed, with the map to show where |
| 2026-12-03 | The EQ screens' scene code, the graph, preset matching and edits in the "eq" overlay; the frame builds, paints and clears those screens inside one overlay call | module 0 overflowed by 856 bytes with them; the overlay keeps the window (14,178 of 17,724 bytes) while the screens show, and no node outlives the call, so no string points into a replaced window |
| 2026-12-03 | The settings text in a 4 KiB static (`CFG_TEXT`), a new file 4 KiB, rewritten only when its hash changed | 8 presets with names fit; one buffer serves reading, writing and the hash, so the stack carries none of it |
| 2026-12-03 | Settings read in place (`Settings::read`) | by value, with 8 presets, the mount's stack peaked 1.7 KB higher (15,700 of 16,384 bytes) |
| 2026-12-03 | The last design kept in a static (`DESIGNED`) and updated band by band (`Design::update`) | an edit redesigns one band, not 31, bit for bit equal to a full design; 1 KB of `.bss` |
| 2026-12-03 | A row plays after 100 ms of rest, not 250 | 120 ms of settling and about 40 ms of pipeline put a 250 ms rest at about 410 ms, past the 300 ms target; 100 ms gives 262 ms |
| 2026-12-03 | Core 1 at most 4 ms ahead of the output while the EQ screens show (`out_lead`) | with its whole ring an edit waits 0.37 s; the output's level moved 59 to 63 ms after the detent at 10 ms and 53 to 56 ms at 4 ms, where the crossfade starts 44 to 48 ms after it |
| 2026-12-03 | Crossfades on core 1: the new chain settles 120 ms (a preset) or 12 ms (an edit), then 1,024 frames | -88.6 and -51.2 dBFS from an ideal crossfade on the host model; the AAC pool gives 1 KiB (144 to 143 KiB) for the crossfade's statics in the mp4 program |
| 2026-12-03 | What plays is matched to a preset only when a screen names it | a boot then loads no overlay for it, and the update overlay stays in the window, as test_boot checks |
| 2026-11-30 | Module 0 builds with per-crate levels (eq, hal, link at "s"; theater, update at 2), no cross-crate inlining and MIR level 1 | a coordinate descent over every crate's level and nine compiler flags, about 650 builds, took module 0 from 160,160 to 158,416 bytes with test_frame's longest frame unchanged at 15.98 ms; a 2,000 bytes-per-ms weight found 15.16 ms for 160,016 bytes, not taken |
| 2026-12-03 | Core 1 raises 8 to 24, 64 and 128 kHz by a small factor to a rate the DAC takes (`CE_OPEN_RAISE`) | the CS43198 has no 64 or 128 kHz mode and nothing under 32 kHz; a raise on core 1 costs module 0 nothing and runs before the EQ; 128 kHz goes to 192 by 3/2, since the DAC cannot take the 128 kHz the PLL can clock |
| 2026-12-03 | I2S always runs two 24-bit words a frame | a change of width or channels at the same rate then needs no restart; STAGED holds 186 ms of 16-bit 44.1 kHz, still past the 38 ms a reload at 192 kHz needs |
| 2026-12-03 | A rate change mutes, restarts on silence and unmutes after 4 ms, where stock waits 80 ms before the bit clock | the DAC's filters fill in at most 39.5 frames (1.23 ms at 32 kHz) and its clock switch takes 150 us; nothing documents what 80 ms guards; the rate change took 123 ms and now 53 |
| 2026-12-03 | The last 2 ms before a change of rate fade out (`Staging::end_here`) | the stop then starts from silence; with the mute the worst click is -53.3 dBFS from an ideal fade |
| 2026-12-03 | A track that ends while the link's four stream records are taken waits for the oldest to play before its successor opens (`Stage::Following`), instead of a fifth record | the records free only once core 0 reads a stream's last byte; waiting keeps the link's bound and costs no gap, since the ring still holds the earlier tracks' PCM; module 0 got 104 bytes smaller |
| 2026-12-03 | The watchdog at stock's 10.44 s, fed by the main loop only when the engine ran and core 1 answers; core 1 counts as hung only when it stays silent after a release | a shorter timeout risks a reset in a long cover decode; a hang inside one stream already ends in the link's 1 s stall and a skip, so a bad file cannot loop the player through resume |
| 2026-12-03 | The reason for a restart is shown on the screen by the update overlay, not written to `/NEOCE.CFG` | the listener sees it at once; it costs module 0 nothing, since the overlay loads at every boot; the settings file is only written after a change and read on a computer |
| 2026-12-03 | SysTick only counts, at the DMAC's preemption level; the keys run in PendSV below the engine | a tick below the engine was lost whenever the engine or its lock held it past the next one (462 of 10,107 ms in test_latency's worst walk); the keys' fast path takes the engine lock, so they stay below it |
| 2026-12-03 | A late keys run reads the pins once, as one sample; timed parts take the milliseconds that passed | a second read at the same instant tells a debouncer nothing, and counting it twice would let a bounce pass as steady; a hold still lasts as long as it did |
| 2026-12-03 | The library's slices stage all of STAGED while it comes up (`Player::stage_deep`) | the index commit holds the engine lock 25 ms on a timed card, past the 20 ms the output usually stages |
| 2026-12-03 | Track data through a 4 KiB read-ahead, the FAT through a 2 KiB read-ahead, covers 4 KiB at a time | a CMD17 costs about 0.3 ms of core 0 on the timed card, a CMD18 257 us plus 51 us a block; sharing the directory cache with the FAT made the build evict its own directory runs and come up late |
| 2026-12-03 | The link serves input once every 4 ms while core 1 holds 100 ms of PCM | core 1 may decode its whole ring ahead at once, and a read a millisecond then took half of core 0; below 100 ms the pace does not apply, so starts are not slowed |
| 2026-12-03 | A look-ahead limiter and TPDF dither on core 1, after the EQ and ReplayGain, at the stream's depth | a boosted EQ clipped at full scale; core 1's ring carries 16 or 24 bits, and dithering a 16-bit stream at the 24-bit LSB would need a wider ring, a new link format and a new depth on screen |
| 2026-12-03 | The limiter's line is 2 ms, at most 256 frames (128 in mp4, 96 in wma), flushed at each stream's end | a flush must fit one EQ block and the PCM ring's least room; mp4 had 264 bytes of RAM left after taking 1 KiB from the AAC pool |
| 2026-12-03 | A gain change runs `dac::GAIN_CHANGE` on the thread, 28 ms with the ring held to silence and the DAC muted | the datasheet allows OUT_FS and +1dB_EN to change only with PDN_HP set; a step-by-step change in the engine cost 220 bytes more of module 0 and the staged PCM covers the wait |
| 2026-12-03 | The DAC filter, Power Profile and Balance lists draw from the "eq" overlay | Output gain and Balance cost module 0 1,234 bytes, past the 900 allowed; with the lists moved it is 660 bytes smaller than before, and the overlay holds 16,160 of 17,724 bytes |
| 2026-12-04 | The limiter's loop is built at O3, but in mp4 | at -Os a new peak every frame took 5.3 % of core 1 at 192 kHz stereo, at O3 4.4 %; mp4 would have kept 352 bytes of its code window, and AAC stops at 96 kHz |
| 2026-12-04 | Covers decode in slices from the `cover` overlay, the decoder's state in module 0 | a 977 KiB cover held one pass for 3,088 ms; the window holds one overlay at a time, so the state cannot live in it |
| 2026-12-04 | The JPEG decoder reduces in the IDCT (1/2, 1/4, 1/8) and keeps progressive coefficients in COVER | free RAM is 17,648 bytes; COVER is idle while its cover decodes |

Queue edits while paused (2026-12-04): the player could open the next
track's stream gaplessly before a pause, and then `Player::settled` stayed
false until that track was heard, so queue edits waited for play to resume.
Unit 4o's sliced covers changed the main loop's timing enough for
test_ui's queue screens to hit this. Now, while paused with edits waiting,
`Player::settle_paused` reopens the heard track at the frame heard, and a
stream that ends while paused waits in `Stage::Following` (which is
settled) instead of opening the next one; it opens on resume. test_ui: 27
screens equal.

Soft focus (2026-12-04): the firmware's one look, in light and dark,
after a short run of five switchable colour themes (be6f298) that the
listener narrowed to this one. The menus and the player each have their
own background setting, dark, light or theater (`menu` and `player` in
/NEOCE.CFG; older files' `theme` and `theater` still read). Theater fills
with the playing cover's outer frame average (the pixels within an eighth
of the shorter side of an edge), unmixed, and draws in white or black,
whichever contrasts more; every other colour is the ground mixed toward
that ink. A test holds Soft focus's palettes and theater on 216 cover
colours to contrast floors for text, muted text, cards, the selected
row, grabbed controls and the EQ parts. Theater text is at least 4.45:1,
the crossover where white and black contrast alike. The EQ screens left
their bottom 4 px row unpainted (40 + 116 + 4 x 40 = 316); they now fill
it, and ui-sim starts its banded render from magenta, so any pixel that
no item paints fails its check.

Soft focus layouts (2026-12-04): the lists have a 64 px header with a 22 px
title face, a back caption and the status icons, and 36 px rows on a
rounded card with a selected pill. Home is Library: Now playing, Music,
Playlists and Queue on one card, Equalizer and Settings under "Sound",
each with a coloured tile icon and its value (the track, the playlist
count, the queue length, the preset). Lists off a card carry letter
badges. The EQ screens, the settings lists, track info and the empty
screen keep the 40 px header. The player puts a drop shadow under the
cover, a wave for the played part of the progress line and a pill behind
pause. The title face, the tile icons, the back chevron, the wave and the
shadow's corner and edge are antialiased masks in the asset blob, drawn
at 8 x 8 supersampling (blob version 2, 40,896 bytes). Module 0 overflowed
by 1,620 bytes: the old progress bar's paint went (408 bytes), and the
settings parser moved to the `build` overlay, which loads once a mount
anyway (now 9,044 bytes). The first device run missed 60 fps: full
screen frames took up to 18.5 ms and the frame showing a cover 17.5 ms.
Profiled by function on the emulated core, four drawing routines visited
pixels they did not change: the shadow went over the whole cover box,
rounded rectangles blended their corner rows pixel by pixel, the no-art
tile's outline tested all 144 x 144 pixels (about 940,000 instructions)
and a fitted cover tested every pixel for a corner (about 960,000). Each
now draws its straight runs as spans or slice copies and works pixel by
pixel only at the corners, and the shadow writes from a 16-colour table
over the ground. The output is the same, pixel for pixel. test_frame:
full screen 11.17 ms median, 12.49 ms longest (12.68 and 15.23 before
Soft focus), lyric scroll 11.96 ms longest; test_cover: every check
holds; test_ui: 27 screens equal; test_eq: longest EQ frame 13.04 ms;
test_settings_write passes. The device walk in test_ui and 05_device.txt
went from Settings to Music by Home's old row count; it now moves four
rows. Module 0 holds 158,232 of its 159,744 bytes, 1,512 left.

Self-check (2026-12-05): Settings' last row runs the hardware checks a
first flash needs and shows a code of five hex groups that holds every
result (README, "Reading the self-check code"; `SelfCheck::code` and
`from_code` in crates/ui/src/state.rs). The checks live in the "setup"
overlay (10,188 bytes): the card mounted, the clock chip read twice 1.5
to 5 s apart, the DAC's power register read back (not while a Bluetooth
link holds it in reset), the Bluetooth module powered for its banner
when it is off, the battery's millivolts, USB power, the jack, and the
last restart's note, which `guard::take` now keeps. Module 0 grew 564
bytes to 155,184. test_bt runs it on the emulated player: code 55AD 0000
74A6 0000 0000, the battery failing at the emulator's 0 V.
