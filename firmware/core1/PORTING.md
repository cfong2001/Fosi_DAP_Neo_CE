# Port a codec to core 1

This guide adds a decoder to the core-1 runtime. It assumes you know the
codec library you are porting. [ABI.md](ABI.md) explains what core 0 and
core 1 exchange. `include/ce_codec.h` is the interface your glue code
implements.

A finished port has these files, all in its own two directories. The
Makefile, the harnesses and the lint discover them, so a port edits no
shared file. `codecs/wav/` and `programs/wav/` are the worked example.

- `codecs/<name>/UPSTREAM`, the pin and licence of the source you vendor.
- `codecs/<name>/upstream/`, the vendored source, unchanged except for
  patches listed in `UPSTREAM`.
- `codecs/<name>/<name>.c`, the glue that fills and registers one
  `ce_codec` table entry.
- `codecs/<name>/codec.mk`, its sources, flags and programs.
- `codecs/<name>/vectors.json`, its test vectors and scenarios.
- `codecs/<name>/gen_vectors.py`, only when ffmpeg alone cannot make its
  vectors.
- `programs/<name>/program.c` and `programs/<name>/<name>.ld.S`, the program
  image and its memory budget. A codec that joins an existing program has
  no `programs/` directory of its own. A codec that shares a demuxer with
  another but needs a different split gets its own program: ALAC shares
  `codecs/mp4demux` with AAC, and each has a program.

The one shared line a port may need is a codec id (step 1 below).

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
| Rockbox libwma | LGPL-2.0-or-later (wmadeci.c), LGPL-2.1-or-later, GPL-2.0-or-later, Xiph BSD-3-Clause | Use. Each "or later" licence reaches GPL-3.0. |

Code that is GPL-2.0-only cannot be combined with GPL-3.0. The RKNanoD SDK
is "All rights reserved". Read it for facts, but never copy from it.

`tools/check_upstream.py` runs in `make check` and in CI, after its own test
(`tools/test_check_upstream.py`). It fails when a codec has an `upstream/`
directory but no `UPSTREAM` file, or when the pin or licence is incomplete
or not on its compatible list.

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
   Opus, ALAC, APE, WMA and DSD already have ids. Adding an id does not change the
   ABI version. Changing a layout does.
2. Write `codecs/<name>/<name>.c` with one table entry and register it.

		const ce_codec ce_codec_<name> = {
			.id = CE_CODEC_<NAME>,
			.name = "<name>",
			.open = <name>_open,
			.decode = <name>_decode,
			.seek = <name>_seek,
			.close = <name>_close,
		};
		CE_CODEC_REGISTER(ce_codec_<name>);

   `CE_CODEC_REGISTER` puts a pointer to the entry in section `ce_codecs`.
   The linker collects that section, so a core-1 program's codec table is
   every codec linked into it and the host harness's is every codec. The
   host harness stops when two codecs share an id. The `name` is what
   `vectors.json` calls the `decoder`, and `CE_CODEC_<NAME>` must be that
   name in capitals.
3. Write `codecs/<name>/codec.mk`. The Makefile sets `codec_dir` to
   `codecs/<name>`, clears the variables below and includes the file. Paths
   start at `firmware/core1`.

		codec_src := $(codec_dir)/<name>.c $(wildcard $(codec_dir)/upstream/src/*.c)
		codec_includes := $(codec_dir)/upstream/include
		codec_cflags := -DFIXED_POINT
		codec_cflags.$(codec_dir)/upstream/src := -Wno-shadow -Wno-cast-align
		codec_programs := <name>

| Variable | Meaning |
|---|---|
| `codec_src` | C sources. Required. |
| `codec_includes` | include directories for the codec's own sources |
| `codec_cflags` | extra flags for the codec's own sources |
| `codec_cflags.<dir>` | extra flags for its sources directly in `<dir>`. Relax warnings for vendored code here, one directory at a time, never in `codec_cflags` for your glue. |
| `codec_programs` | the programs that link the codec. The Makefile stops on a name with no `programs/<name>/`. |
| `codec_vector_deps` | files to build before the vectors, for example an encoder that rules in your `codec.mk` build under `$(BUILD)` for your `gen_vectors.py` |

Every codec builds into the host harness, with or without a program. The
same flags apply to the target and host builds.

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
full. Every OPEN empties the arena, so `free` can do nothing. The host
harness gives the codec an arena of the size its program declares, so an
arena that is too small fails on the host too. A library that
reallocates as it decodes needs a bounded wrapper. Prefer the library's
static-buffer options where it has them.

## Add the program

1. Write `programs/<name>/program.c` with the image header, one
   `CE_PROGRAM` line. Copy `programs/wav/program.c` and change the name and
   the `codec_mask`. The mask must list every codec whose `codec_programs`
   names the program: the emulated run fails at boot when the table the
   runtime reports differs from the header.
2. Write `programs/<name>/<name>.ld.S` with the budget, then include the
   shared script.

		#define CE_IN_RING_BYTES 0x10000
		#define CE_OUT_RING_BYTES 0x10000
		#define CE_STACK_SIZE 0x3000
		#define CE_ARENA_SIZE 0
		#include "core1.ld.S"

A directory `programs/<name>/` with a `program.c` is a program, and
`make` builds `build/<name>.bin` from it.

The link fails when the program breaks the budget. The image (code,
read-only data and the `.data` image) must fit 128 KiB. The rings are powers
of two from 4 to 128 KiB, and program RAM gets the rest of 248 KiB: 120 KiB
with two 64 KiB rings. `.data`, `.bss`, the arena and the stack together
must fit it. Stack and arena sizes are multiples of 4 KiB. A decoder that
needs more RAM takes smaller rings: ABI.md lists each program's split. NeoPod found that libmad's `III_decode` keeps about
7 KiB on the stack and gives its MP3 program 12 KiB of stack.

`arm-none-eabi-size build/<name>.elf` and `build/<name>.map` show where the
bytes go. The emulated run reports the stack each scenario used
(`stack_used` in `build/out/emu/<scenario>.json`). Keep a margin above the
deepest scenario.

## Add test vectors

Write `codecs/<name>/vectors.json`. `harness/gen_vectors.py` reads every
codec's file, and vector and scenario names must be unique across codecs.
It has three lists of vectors. Each `base` entry renders an `aevalsrc`
expression with ffmpeg and takes ffmpeg's own decode as the reference. Each
`edits` entry derives a file from a base (`base` names it). Each `invalid`
entry must fail OPEN with its `open` status.

| Field | Meaning |
|---|---|
| `name` | vector name, also the scenario name |
| `expr`, `rate`, `frames` | the signal: an `aevalsrc` expression (one per channel, split by `\|`), its rate and its exact length |
| `codec` | the ffmpeg encoder, for example `flac` |
| `format` | the ffmpeg muxer and the file extension, `wav` when absent |
| `decoder` | the core-1 codec name, the directory name when absent. The emulated run loads `build/<decoder>.elf` when its header carries the codec, else the first program that does. |
| `bits` | the reference bit depth, 16 or 24. Needed when `codec` is not a PCM encoder. |
| `min_snr_db` | lossy codecs only: the SNR the decode must reach against ffmpeg |

Cover the formats the codec plays: each rate family (44.1, 48, 96, 192 kHz),
mono and stereo, 16 and 24 bits, silence, full-scale signals, noise, and a
length that is not a whole number of codec frames. Add files the codec must
refuse to `invalid` with their expected `open` status.

Every vector is a scenario on its own. Three more lists add scenarios.

| List | Entry | Scenario |
|---|---|---|
| `seeks` | `vector`, `at`, `to` | play `at` frames, then seek to frame `to` |
| `gapless` | `name`, `vectors` | play the vectors back to back in one stream of commands |
| `io_errors` | `name`, `vector`, `at`, `frames` | every read at byte `at` fails; expect the first `frames` frames and an `IO` end |

### Make vectors without ffmpeg

When ffmpeg cannot encode the format (APE, DSD) or the vectors edit the
container (WAV), write `codecs/<name>/gen_vectors.py` with

	def make(kind, item, ctx):
	    return input_bytes, expected_pcm_bytes

It is called for every entry, with `kind` `"base"`, `"edit"` or
`"invalid"`. The reference of an invalid entry is ignored.
`ctx.default(kind, item)` does what the generator does without the file.
`ctx.render(item, path)` renders the signal with the entry's ffmpeg `codec`
and `format`; pass a copy of the entry with `"codec": "pcm_s16le"` to get
a WAV for your own encoder. `ctx.reference(item, path)` decodes a file with
ffmpeg. `ctx.ffmpeg(*args)` runs ffmpeg. `ctx.base(name)` returns an earlier
base as `(input, reference, format)`. `ctx.out` is the vectors directory and
`ctx.build` the build directory. Build an encoder with rules in `codec.mk`
and name it in `codec_vector_deps`. `codecs/wav/gen_vectors.py` is the
example.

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
4. `check-lend` builds the programs of the city image and writes over the
   memory that the MP4 program lends to the drawing. Its output must stay the
   same.

The emulated run prints instructions per second of audio for each vector.
It is a first CPU-load figure from emulation, not a measurement. Unicorn
counts instructions, not cycles, and does not model memory wait states.
NeoPod runs core 1 at up to 100 MHz. Compare the figure with that clock
only as an estimate, and measure on the device before relying on it.
