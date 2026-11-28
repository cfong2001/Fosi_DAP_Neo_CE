# Port a codec to core 1

This guide adds a decoder to the core-1 runtime. It assumes you know the
codec library you are porting. [ABI.md](ABI.md) explains what core 0 and
core 1 exchange. `include/ce_codec.h` is the interface your glue code
implements.

A finished port has these files.

- `codecs/<name>/UPSTREAM`, the pin and licence of the source you vendor.
- `codecs/<name>/upstream/`, the vendored source, unchanged except for
  patches listed in `UPSTREAM`.
- `codecs/<name>/<name>.c`, the glue that fills one `ce_codec` table entry.
- `programs/<name>/program.c` and `programs/<name>/<name>.ld.S`, the program
  image and its memory budget.
- Entries in `harness/vectors.json`.

## Check the licence first

The firmware is GPL-3.0-or-later. Every line you vendor must be compatible.
These verdicts apply to the libraries the port plan names.

| Library | Licence | Verdict |
|---|---|---|
| Helix AAC (RealNetworks) | RPSL / RCSL | Do not use. Neither licence is GPL-compatible. NeoPod ships it. Do not copy that. |
| FAAD2 | GPL-2.0-or-later | Use for AAC. |
| libmad | GPL-2.0-or-later | Use for MP3. |
| Tremor (integer Vorbis) | BSD-3-Clause | Use. |
| libopus | BSD-3-Clause | Use. |
| Apple ALAC | Apache-2.0 | Use. Apache-2.0 is compatible with GPL-3.0, not with GPL-2.0. |
| FFmpeg parts | LGPL-2.1-or-later | Use file by file. Record each file's licence. Most are LGPL-2.1-or-later, and some optional parts are GPL-2.0-or-later. |
| Monkey's Audio (APE) | changed between releases | Read the licence in the exact release you pin before you copy anything, and record it in `UPSTREAM`. |
| libFLAC | BSD-3-Clause | Use the library. The `flac` command-line tools are GPL and are not needed. |

Code that is GPL-2.0-only cannot be combined with GPL-3.0. The RKNanoD SDK
is "All rights reserved". Read it for facts, but never copy from it.

`tools/check_upstream.py` runs in `make check` and in CI. It fails when a
codec has an `upstream/` directory but no `UPSTREAM` file, or when the pin
or licence is incomplete or not on its compatible list.

## Pin the source

Write `codecs/<name>/UPSTREAM` with one `key: value` per line. Lines that
start with `#` are comments.

	name: libmad
	url: <git URL of the source you vendor>
	commit: <full 40-character commit id>
	sha256: <SHA-256 of `git archive --format=tar <commit>`, or of the release archive>
	licence: GPL-2.0-or-later
	licence_file: COPYING
	patches: none

`licence` is an SPDX expression. `A OR B` passes when one side is
compatible. `A AND B` needs both. Copy the upstream licence file into
`upstream/` unchanged. When you patch upstream code, put each patch in
`codecs/<name>/patches/` and list it under `patches`.

## Write the glue

1. If the codec has no id in `include/ce_core1_abi.h`, add `CE_CODEC_<NAME>`
   as the next number and raise `CE_CODEC_COUNT`. FLAC, MP3, AAC, Vorbis,
   Opus, ALAC and APE already have ids. Adding an id does not change the
   ABI version. Changing a layout does.
2. Write `codecs/<name>/<name>.c` and export one table entry.

		const ce_codec ce_codec_<name> = {
			.id = CE_CODEC_<NAME>,
			.name = "<name>",
			.open = <name>_open,
			.decode = <name>_decode,
			.seek = <name>_seek,
			.close = <name>_close,
		};

3. Declare it in `codecs/codecs.h` and add it to `host_codecs` in
   `harness/host/ce_host.c`.

The glue follows the contract in `ce_codec.h`.

- `open` reads the header through `ce_in_read` and `ce_in_seek`, starting
  at offset 0. It fills `ce_format`. It leaves nothing to clean up when it
  fails, because the runtime calls `close` only after a successful `open`.
- `decode` writes one bounded block, a frame or a few milliseconds, with
  `ce_out_write`. It returns `CE_END` after the last frame. Long decode calls
  delay commands, since the runtime handles a command only between calls or
  while a codec waits for input or ring space.
- `seek` makes the next decoded frame exactly the requested frame. If the
  library seeks only to a frame or packet start, decode from there and drop
  samples until the target. The runtime also calls `seek` after an
  interrupted `decode`, so reset all decode state.
- Output is s16le or s24le (packed, 3 bytes), interleaved, in whole frames.
  Trim encoder delay and padding inside the codec so that the stream ends on
  its true last sample. Gapless playback depends on it.
- Return `CE_ERR_UNSUPPORTED` for a valid stream the codec does not play and
  `CE_ERR_FORMAT` for a malformed one. When `ce_in_read` comes back short,
  return `ce_in_error()` if it is not `CE_OK`.
- Core 1 is a Cortex-M3 without an FPU. Use the library's fixed-point build.
  Check the code for `long` used as a 64-bit type. It is 64 bits on the host
  and 32 bits on core 1, and the emulated harness then disagrees with the
  host harness.

### Heap

The default is no heap. A `-nostdlib` build has no `malloc`, so a library
that calls it fails at link time, not at run time. If the library needs a
heap, set `CE_ARENA_SIZE` in the program's linker script and give the library
its allocator from the arena.

	void *malloc(size_t size) { return ce_arena_alloc(size); }
	void free(void *block) { (void)block; }

`ce_arena_alloc` returns 8-byte aligned blocks and `NULL` when the arena is
full. Every OPEN empties the arena, so `free` can do nothing. A library that
reallocates as it decodes needs a bounded wrapper. Prefer the library's
static-buffer options where it has them.

## Add the program

1. Write `programs/<name>/program.c` with the codec table and the image
   header. Copy `programs/wav/program.c` and change the names and the
   `codec_mask`.
2. Write `programs/<name>/<name>.ld.S` with the budget, then include the
   shared script.

		#define CE_STACK_SIZE 0x3000
		#define CE_ARENA_SIZE 0
		#include "core1.ld.S"

3. In the `Makefile`, add the program to `PROGRAMS`, set
   `CODEC_SRC_<name>` to its sources and add them to `ALL_CODEC_SRC`.

The link fails when the program breaks the budget. The image (code,
read-only data and the `.data` image) must fit 128 KiB. `.data`, `.bss`, the
arena and the stack together must fit 120 KiB. Stack and arena sizes are
multiples of 4 KiB. NeoPod found that libmad's `III_decode` keeps about
7 KiB on the stack and gives its MP3 program 12 KiB of stack.

`arm-none-eabi-size build/<name>.elf` and `build/<name>.map` show where the
bytes go. The emulated run reports the stack each scenario used
(`stack_used` in `build/out/emu/<scenario>.json`). Keep a margin above the
deepest scenario.

## Add test vectors

Add entries to `harness/vectors.json`. Each base entry renders an
`aevalsrc` expression with ffmpeg and takes ffmpeg's own decode as the
reference.

| Field | Meaning |
|---|---|
| `name` | vector name, also the scenario name |
| `expr`, `rate`, `frames` | the signal: an `aevalsrc` expression (one per channel, split by `\|`), its rate and its exact length |
| `codec` | the ffmpeg encoder, for example `flac` |
| `format` | the ffmpeg muxer and the file extension, `wav` when absent |
| `decoder` | the core-1 codec name, `wav` when absent. The emulated run loads `build/<decoder>.elf`. |
| `bits` | the reference bit depth, 16 or 24. Needed when `codec` is not a PCM encoder. |
| `min_snr_db` | lossy codecs only: the SNR the decode must reach against ffmpeg |

Cover the formats the codec plays: each rate family (44.1, 48, 96, 192 kHz),
mono and stereo, 16 and 24 bits, silence, full-scale signals, noise, and a
length that is not a whole number of codec frames. Add files the codec must
refuse to `invalid` with their expected `open` status. Add seek and gapless
scenarios in `scenarios()` in `harness/check.py`.

`gen_vectors.py` checks that the reference holds exactly `frames` frames. A
lossy encoder adds delay and padding. For those formats, decide how ffmpeg
and your codec trim them before you relax that check. A mismatch there is
a gapless bug.

## Run both harnesses

	make check

`make check` builds every program, checks every `UPSTREAM` file, generates
the vectors and runs these checks.

1. The host harness (`build/host/ce_host`, ASan and UBSan) plays every
   scenario with three core-0 schedules. Its output must match ffmpeg
   exactly, or reach `min_snr_db`.
2. The emulated harness self-test proves that a stray access stops the run.
3. The emulated harness runs the built image under Unicorn. Its output and
   stream reports must match the host harness byte for byte.

The emulated run prints instructions per second of audio for each vector.
It is a first CPU-load figure from emulation, not a measurement. Unicorn
counts instructions, not cycles, and does not model memory wait states.
NeoPod runs core 1 at up to 100 MHz. Compare the figure with that clock
only as an estimate, and measure on the device before relying on it.
