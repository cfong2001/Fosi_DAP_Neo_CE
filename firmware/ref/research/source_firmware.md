# A firmware built from source: NeoPod and the RKNanoD SDK

Research date 2026-11-28. Question: can CE move from patching Fosi's binary to a
firmware that compiles from source, and what does the Rockchip SDK add?

Inputs, read and built in a scratch directory (not vendored here):

- NeoPod v1.8.2, `github.com/danielNZ27/NeoPod-Fosi-DAP-Neo-Custom-Firmware`,
  commit `783d749`. GPL-3.0. A port of EchoPod (BasilSkyWalk) to the DAP Neo.
- RKNanoD SDK, `github.com/EACHAN-YIN/RKNanoD_MP3_V1.3_20161102`, commit
  `6c96571`. One third-party upload, no licence file.

## 1. NeoPod builds, but its release does not reproduce

NeoPod replaces module 0 of the stock V137 container with its own runtime and
loads four decoder programs for the second core from the SD card
(`.echo/neo_*.bin`).

| Step | Result |
|---|---|
| Device build, CMake and Ninja, `-DECHO_BOARD=neo` release flags from `build-neopod.ps1` | all 362 targets build with GCC 10.3, 13.2 and 14.2 |
| Packaging with `tools/build_neo_image.py --version 182` | valid image, header mirror and CRC pass |
| Byte match with `release/DP3_V182.IMG` (`4212d540…`) | **no**, with any of the three compilers |
| Same compiler, two build directories (GCC 14.2.Rel1) | identical, `1e41e370…`: the build is deterministic and path-independent |

The source at HEAD matches the release commit: nothing under `src/`,
`platform/` or the packaging tools changed after `9142423`, and no file uses
`__DATE__`. The README names no compiler version. The decoder files differ in
size by up to 8 % in both directions across the three compilers. So the
release came from a compiler not tried here, or from uncommitted changes.
A CE fork would pin its own compiler, as `ci/install_reference_toolchain.sh`
already does for CE's payloads.

Host tests (Linux x86-64, `-DECHO_BUILD_TESTS=ON`, sanitizers on): 106 of 126
pass. Eight source files fail `-Werror=conversion` where `long` is 64 bits;
NeoPod is developed on Windows, where it is 32 bits. With those two warnings
made non-fatal, 4 tests do not build and 16 fail, including the formatter and
comment lint. NeoPod's own notes report failures in its wider suite.

## 2. Features

| Feature | NeoPod v1.8.2 | CE Standard (V137) | Fosi V162 |
|---|---|---|---|
| MP3, FLAC 16/24-bit, AAC, WAV | yes | yes | yes |
| ALAC, APE, DSD, WMA | no decoder | yes, except WMA (replaced by Opus) | yes |
| Ogg Vorbis | no decoder | full precision, 85 to 97 dB SNR | stock, about 40 dB |
| Opus | yes | yes | no |
| Gapless | look-ahead and MP3 delay trim | same-format warm start | FLAC at one sample rate |
| Library | 65,535 tracks, scan on device | stock | 3 slots, 20,000 tracks |
| Natural sort | partial (case, articles) | yes | no |
| M3U | yes | yes | no |
| ReplayGain | yes | no | no |
| EQ | 5 bands, user presets | 31 bands, fitted presets as a build option | 31 bands |
| Bluetooth audio | yes, owner-tested on one headset | stock | stock, separate volume |
| USB DAC | UAC1 44.1/48 kHz, untested on hardware | stock UAC1 | stock UAC1 |
| E-books, LRC lyrics | no | stock | stock |
| Languages | English only | 21 | 21 |
| Clock, 12/24 h | no clock | no | yes |
| Theater background, lock-screen title | no | yes | no |

Checked in the NeoPod source: its second-core programs are `main.c` (FLAC),
`mp3_main.c`, `aac_main.c` and `opus_main.c` only.

NeoPod also needs files that stock does not: six companions in `.echo` on the
card, and about 110 MB of library, cover and scan data. Updates after the
first install go over Rockusb with its own flasher.

CE source that carries over as C: `patches/theater/frame_average.c`,
`patches/m3u/src/m3u.c`, and with rewrites the lock screen, Power Profile and
Bluetooth toggle. Natural sort and the EQ fitter carry over as reference
algorithms with test vectors. Full-precision Vorbis needs a new second-core
program built from the pinned Tremor source. The DAC counter, clock table,
wheel timer and gapless patches fix stock internals and do not apply.

## 3. What the SDK adds

The SDK has no CS43198 driver and no USB audio class. Its value is power and
storage. Ranked:

1. **Clock tiers per workload.** The SDK's `Common/Driver/CRU/cru.c` solves any
   PLL frequency and sets the system and decoder cores separately.
   `Common/System/SysService/PowerManager.c` holds per-codec rows (MP3 24 MHz,
   FLAC 150 MHz). NeoPod plays everything at `AUDIO_CLOCK_MHZ = 200`
   (`platform/device/board/audio.c`) and idles at 96 MHz (`src/app/app.c`).
2. **Idle.** The SDK's `System/Os/OsHook.c` `Os_idle` stops the tick, drops to
   the idle clock and waits for an interrupt, with a 10 ms tick. NeoPod waits
   for an interrupt only while the screen is dark, with a 1 ms tick that never
   stops (`board/main.c`, `board/clock.c`). Rockchip disabled the deeper PMU
   mode in its own code, so start with the tick and clock changes.
3. **Storage DMA and high speed.** The SDK's `MemDev/SD_MMC` enables DMA and
   switches cards to 48 MHz and eMMC to 52 MHz. NeoPod's `board/mmc.c` and
   `board/sd.c` use programmed I/O at one fixed divider.
4. **Watchdog interrupt before reset**, so a hang with interrupts masked can
   leave a record (`Driver/WatchDog`, response mode in `Hw_WatchDog.h`).
5. **USB.** DMA, high-speed init and suspend detection, from
   `Common/Driver/USB/device`. Higher USB DAC rates need FIFO sizes from the
   TRM or a UAC2 driver; the SDK has neither.

Trap: the SDK's core voltage switch drives GPIO2A3. On the Neo that pin is the
charge-status input.

None of these savings is measured. Each needs a current measurement on
hardware before it counts as a battery-life gain.

## 4. Licence

Of 533 source files, 412 carry Rockchip or Rockchip-format copyright headers
ending "All rights reserved", and the upload has no licence file. That code
cannot be copied into a GPL-3.0 firmware. Use it as a reference for registers,
bit meanings and sequences, written fresh. The few BSD (lwBT, Tremor), LGPL
(FFmpeg) and GPL-2+ files are compatible with their notices kept, and none is
needed for the items above. The 32 prebuilt `.lib` binaries must not be
redistributed. This matches CE's existing rule for the SDK
(`analysis/clock_table.md`).

## 5. Recommendation

A NeoPod fork gives CE a clean, compiling source tree, ReplayGain and full
control of the UI. It loses ALAC, APE, DSD, WMA, Vorbis, e-books, lyrics,
20 languages and every future Fosi decoder and library fix. Keep both lines:

- the patched-stock image, rebased on V162 with `tools/port_patches.py`, for
  users who want Fosi's formats and updates;
- a source build, forked from NeoPod at a pinned commit and compiler, that
  takes CE's C features and the SDK-informed power and storage work.

Order for the source line:

1. Pin GCC 14.2.Rel1, fix the 64-bit conversion errors, and get the host
   suite green.
2. Add clock tiers and idle.
3. Measure current on hardware.
4. Port theater, natural sort and Vorbis.

Each step has a check that a script can rerun.
