# Core-1 ABI, version 2

This is the contract between core 0 (the Rust system firmware) and a core-1
decoder program. `include/ce_core1_abi.h` is the only source of truth: every
address, offset, command and status code below comes from it, and its static
asserts check the struct layouts against the offsets. This file explains how
the pieces are used. When the two disagree, the header wins and this file has
a bug.

The design follows three rules.

- Every shared word has exactly one writer. Core 0 writes the core-0 block
  and the input ring. Core 1 writes the core-1 block and the PCM ring. No
  word is ever read, modified and written back by both cores.
- Counters only grow. Ring positions and sequence numbers count up from 0
  and wrap at 2^32. A reader compares them by subtraction.
- The mailbox only rings a doorbell. Everything a doorbell could say is also
  in a control block, so either core may poll instead of waiting for an
  interrupt.

## Memory map

Both cores see HIGHRAM at the same addresses, except that core 1 runs its
image from its low alias at `0x00000000` while core 0 writes it at
`0x01000000`.

| Region | Address | Size | Written by | Holds |
|---|---|---|---|---|
| Code | `0x01000000` (core 1: `0x00000000`) | 128 KiB | core 0, before reset release | image: vectors, header, code, read-only data, `.data` image |
| Core-0 block | `0x01020000` | 4 KiB page | core 0 | commands, input producer counters, PCM consumer counter |
| Core-1 block | `0x01021000` | 4 KiB page | core 1 | identity, state, results, stream format, input requests, PCM producer counter; after it the EQ's working memory and state ([EQ](#eq)) |
| Program RAM | `0x01022000` | `ram_bytes` | core 1 | `.data`, `.bss`, arena, stack (top at the input ring) |
| Input ring | `0x01022000 + ram_bytes` | `in_ring_bytes` | core 0 | stream bytes |
| PCM ring | input ring + `in_ring_bytes` | `out_ring_bytes` | core 1 | interleaved PCM |

Code is HIGHRAM0 (`0x01000000` to `0x0101FFFF`). Everything else fills
HIGHRAM1 (`0x01020000` to `0x0105FFFF`). Each control block has its own page
so that an emulator can map the core-0 block read-only for core 1.

The 248 KiB after the control blocks (`CE_PROGRAM_SPACE`) belong to the
program, which splits them three ways and declares the split in its image
header. A light decoder takes big rings; a heavy one trades ring space for
RAM. A split is valid when `CE_SPLIT_OK(ram_bytes, in_ring_bytes,
out_ring_bytes)` in the header holds:

- `ram_bytes` is a multiple of 4 KiB and at least 4 KiB (`CE_PROGRAM_RAM_MIN`),
- each ring is a power of two from 4 KiB (`CE_RING_MIN`) to 128 KiB (`CE_RING_MAX`),
- the three fit in 248 KiB.

| Program | `ram_bytes` | Input ring | PCM ring |
|---|---|---|---|
| alac, ape, dsd, flac, mp3, opus, vorbis, wav | 120 KiB | 64 KiB | 64 KiB |
| mp4 (AAC, HE-AAC) | 200 KiB | 16 KiB | 32 KiB |
| wma | 208 KiB | 8 KiB | 32 KiB |

With 64 KiB rings every address is that of version 1. In the programs of
`./build.sh --city` the input ring of vorbis is 16 KiB and that of opus
8 KiB, which leaves room for "Work lent by core 0".

### Program budget

Each program has a linker script, `programs/<name>/<name>.ld.S`, that sets
`CE_IN_RING_BYTES`, `CE_OUT_RING_BYTES`, `CE_STACK_SIZE` and `CE_ARENA_SIZE`
and includes `ld/core1.ld.S`. That script gives program RAM everything the
rings leave, defines the symbols the image header is built from
(`CE_PROGRAM` in `runtime/ce_runtime.h`), and fails the link when a program
breaks its budget.

| Limit | Value | Linker check |
|---|---|---|
| Image (vectors, header, `.text`, `.rodata`, `.data` image) | 128 KiB | `__ce_image_end <= CE_CODE_SIZE` |
| Split | as above | `CE_SPLIT_OK(ram, in, out)` |
| `.data` + `.bss` + arena + stack | `ram_bytes` | `__ce_arena_end <= __ce_stack_bottom` |
| Stack | at least 4 KiB, a multiple of 4 KiB | `CE_STACK_SIZE % 4096 == 0` |
| Arena | a multiple of 4 KiB, 0 for no heap | `CE_ARENA_SIZE % 4096 == 0` |

The stock firmware differs. Its decoders put a 144-byte parameter page and
an 8 KiB stack below `0x01022000` and their data above it
(`ref/analysis/core1_loader_protocol.md` section 3). This ABI keeps nothing of
that layout.

## Program image

An image is the raw `objcopy` output of a program, linked to run at
`0x00000000`.

| Offset | Contents |
|---|---|
| `0x00` | Boot vector table, 16 words: initial SP, reset, then the fault handler for every exception |
| `0x40` | `ce_image_header`, 44 bytes |
| `0x6C` | Code, read-only data, then the `.data` image |

`ce_image_header` fields:

| Offset | Field | Meaning |
|---|---|---|
| `0x00` | `magic` | `0x49314543` ("CE1I") |
| `0x04` | `abi_version` | `CE_ABI_VERSION` |
| `0x08` | `image_bytes` | length of the image, stamped after link by `tools/stamp_image.py` |
| `0x0C` | `image_crc32` | zlib CRC-32 of the image with this field zero, stamped after link |
| `0x10` | `codec_mask` | bit `1 << id` for every codec in the program |
| `0x14` | `ram_bytes` | program RAM from `0x01022000` |
| `0x18` | `in_ring_bytes` | input ring, right after program RAM |
| `0x1C` | `out_ring_bytes` | PCM ring, right after the input ring |
| `0x20` | `name` | 12 bytes, NUL-padded |

Core 0 picks a program by `codec_mask` before it loads anything, and takes
the ring addresses and sizes from the header of the program it loads.

An `.m4a` or `.mp4` file holds AAC (program `mp4`) or ALAC (program `alac`),
and only its sample entry says which. Before it loads a program, core 0
reads the first sound track's sample entry type: the four bytes after the
entry's size in `moov/trak/mdia/minf/stbl/stsd`, the 8-byte `stsd` header
skipped. `mp4a` loads `mp4` and opens with `CE_CODEC_AAC`; `alac` loads
`alac` and opens with `CE_CODEC_ALAC`. Core 0's tag reader walks the same
boxes for the metadata, so it can return the type with the tags. A track
whose handler (`hdlr`) is not `soun` is skipped, as the demuxer skips it.

## Load and start

Core 0 does these steps in order.

1. Read the image. Check `magic`, `abi_version`, that `image_bytes` equals the
   file length and is at most 128 KiB, the CRC, and that the split is valid.
2. Hold core 1 in reset with its clock on, as stock's reset-and-start
   routine does (module 0, 0x0306cb2c): clock gate 2 on, reset line 0x32
   held (`firmware/crates/hal/src/core1.rs`).
3. Copy the image to `0x01000000`.
4. Zero both control blocks, all but the EQ's state at `CE_EQ_STATE`
   (`CE_EQ_STATE_BYTES` at the end of the core-1 page), which runs on into
   the next program.
5. Clear the B2A channel-0 status bit, then release core 1 from reset
   (stock waits 5 ms after the load first).
6. Wait for the B2A channel-0 status bit. Check that the command word is
   `CE_MB_READY` and the data word is `0x01021000`. Clear the bit.
7. Check the core-1 block. `magic` must be `0x44314543` ("CE1D"),
   `abi_version` must be `CE_ABI_VERSION`, `codec_mask` must equal the
   header's, and `state` must be `CE_STATE_IDLE`.

Core 1's reset handler disables interrupts, sets VTOR to `0x00000000`, copies
`.data`, zeroes `.bss` and fills the core-1 block. It writes `magic` last and
then rings READY. Core 0 must not write the core-1 block after step 5.

## Commands

Core 0 posts one command at a time.

1. Write the arguments (`open_codec`, `open_size` or `seek_frame`) and `cmd`.
2. Barrier (`dmb`).
3. Write `cmd_seq + 1` to `cmd_seq`.
4. Optionally ring A2B channel 0 with `CE_MB_KICK`. Core 1 polls, so this is
   only a hint.

Core 1 runs the command, writes `cmd_status`, then writes `cmd_ack = cmd_seq`
and rings B2A channel 0 with `CE_MB_EVENT`. Core 0 must not post again until
`cmd_ack == cmd_seq`. While a command is outstanding, core 0 keeps serving the
input ring, because OPEN and SEEK read input.

| Command | Arguments | Valid in | Effect |
|---|---|---|---|
| `CE_CMD_OPEN` (1) | `open_codec`, `open_size`, `open_flags` | any state | Closes any open stream. Asks for input from offset 0 and parses the header. On `CE_OK`, publishes the format, starts a segment at frame 0 and enters `DECODING`. On an error, the state is `IDLE` and no segment starts. |
| `CE_CMD_SEEK` (2) | `seek_frame` | a stream is open | Starts a new segment whose first frame is exactly `seek_frame`. On `CE_OK` the state is `DECODING`. On an error the new segment is empty, `seg_status` holds the error and the state is `FAILED`. `seek_frame` past `total_frames` gives `CE_ERR_RANGE`. Seeking to `total_frames` gives an empty segment that ends at once. |
| `CE_CMD_CLOSE` (3) | none | any state | Closes the stream. The state is `IDLE`. Closing twice is fine. |

Any other value gives `CE_ERR_COMMAND`. SEEK with no open stream gives
`CE_ERR_STATE` and changes nothing.

Core 1 decodes whenever its state is `DECODING`. There is no play or pause
command. Core 0 pauses by not draining the PCM ring. Core 1 then waits for
space.

### States

| `state` | Meaning | Left by |
|---|---|---|
| `BOOT` (0) | core 0 zeroed the block, core 1 has not booted | boot |
| `IDLE` (1) | no stream | OPEN |
| `DECODING` (2) | writing PCM for the current segment | end of stream, error, any command |
| `ENDED` (3) | the segment ended with `CE_END` | OPEN, SEEK, CLOSE |
| `FAILED` (4) | the segment ended with an error | OPEN, SEEK, CLOSE |
| `FAULT` (5) | core 1 took a fault and parked. `fault_pc` holds the stacked PC. | reset only |

## Input ring

Core 0 reads storage. Core 1 never does. Core 1 asks for bytes by file offset,
and core 0 streams them into the input ring.

An epoch is one request. Core 1 starts one by writing `in_want_offset`, a
barrier, then `in_want_epoch + 1` to `in_want_epoch`. OPEN starts an epoch at
offset 0. A codec seek starts one when the target is not already in the ring.

Core 0 serves an epoch like this.

1. Read `in_want_epoch` once. If it equals `in_epoch`, there is nothing new.
2. Barrier. Read `in_want_offset`. Set the file position there.
3. Write `in_epoch_pos = in_head` and `in_status = CE_OK`. Barrier. Write
   `in_epoch = in_want_epoch` (the value read in step 1).
4. From then on, append file bytes at `in_head` while
   `in_head - in_tail < in_ring_bytes`, publishing `in_head` after each copy
   with a barrier before it. Stop at the end of the file.
5. If storage fails, stop writing and set `in_status = CE_ERR_IO`. Core 1
   reports `CE_ERR_IO` once it has read every byte before the failure.

Core 0 writes input only for an epoch it has served since the last OPEN.
Bytes written before that would be discarded and would leave the next epoch
at a random ring offset.

Core 1 waits until `in_epoch` equals its request, sets `in_tail =
in_epoch_pos` and then reads. The byte at ring position `p` is file offset
`in_want_offset + (p - in_epoch_pos)`. A seek forward within the bytes already
in the ring only advances `in_tail` and starts no epoch.

The ring offset of a position is `position & (in_ring_bytes - 1)`, and in
the PCM ring `position & (out_ring_bytes - 1)`. A copy that crosses the end
of a ring is split in two.

## PCM ring

The PCM ring carries little-endian signed samples, interleaved when there are
two channels.

| `bits` | `channels` | Frame | Same bytes as |
|---|---|---|---|
| 16 | 1 or 2 | 2 or 4 bytes | `ffmpeg -f s16le` |
| 24 | 1 or 2 | 3 or 6 bytes | `ffmpeg -f s24le` (packed, not padded to 32 bits) |

Rates run from 8000 to 192000 Hz. The format is fixed for a stream and is
valid in the core-1 block after OPEN returns `CE_OK`. Core 0 duplicates mono
and reformats for I2S when it copies PCM out.

Core 1 publishes `out_head` only at frame boundaries. It never lets
`out_head - out_tail` exceed `out_ring_bytes`, nor `out_lead` when core 0
sets it (never less than one EQ block of 256 frames): the EQ screens keep
core 1 a few milliseconds ahead, so a change is heard sooner. A frame may cross the end of
the ring.

### Segments and end of stream

A segment is a run of frames from one OPEN or SEEK. `seg_id` is the
`cmd_seq` of that command, `seg_start` is the `out_head` value at its first
frame, and `seg_frame` is the stream frame number of that frame.

When the stream ends, core 1 publishes the last frame's `out_head`, a
barrier, then `seg_status = CE_END`. The stream's last byte is the byte
before `out_head` as read after `seg_status`. This makes the end exact to the
sample. A decode error ends the segment the same way with an error in
`seg_status`, and the frames before it are valid.

For gapless playback, core 0 posts OPEN for the next file as soon as it sees
`seg_status = CE_END`, without draining first. The new segment's `seg_start`
equals the old stream's end, so the PCM ring holds the end of one track
followed directly by the start of the next. The program stays loaded, so a
same-codec transition costs only the header parse. A different codec still
needs a reload, and core 0's own DMA buffer must cover that time.

After a SEEK acknowledgement, core 0 discards PCM by setting `out_tail =
seg_start`. While a SEEK is outstanding, core 0 consumes nothing. While an
OPEN is outstanding, it consumes only up to the previous stream's end.

## EQ

An OPEN with `CE_OPEN_EQ` in `open_flags` puts the stream's PCM through a
gain stage and up to `CE_EQ_BANDS_MAX` (31) biquads on core 1, before it
enters the PCM ring. Core 0 designs them; the arithmetic, and the model
core 1 must equal bit for bit, is `firmware/crates/playback/src/dsp.rs`.
Samples run at 24-bit scale in 32 bits (16-bit input shifted up 8), the
gain is Q4.28, the bands are Direct Form I in Q2.30 with `b0 b1 b2 a1 a2`
(feedback added), each band's input history is the previous band's output
history, the remainders of each band's last two shifts are fed back with
weights 2 and -1, every stage saturates at `CE_EQ_LIMIT` (2^29), and the
limiter takes the output to the stream's depth ("Limiter"). No bands, a
unity gain and the limiter at rest pass the PCM as given and leave the
state alone.

Every segment of such a stream waits for its parameters: core 1 writes no
frame of it until the core-0 block's EQ fields name it.

1. Core 0 writes `eq_seq + 1` (odd), a barrier, then `eq_seg` (the
   segment's `seg_id`), `eq_flags`, `eq_gain`, `eq_bands` and
   `eq_coef`, a barrier, then `eq_seq + 2` (even). It does so for the
   segment core 1 writes now, once OPEN or SEEK is acknowledged and
   before it posts another command, and again whenever the EQ or the
   gain changes.
2. Core 1 takes a copy when `eq_seq` is even and has changed, and keeps
   it only if `eq_seq` is the same after the copy. The first copy for a
   new `eq_seg` with `CE_EQ_RESET` clears the filter state. A copy for the
   segment that arrives before any of its frames is installed as it is.
3. A later copy for the same segment crossfades. The parameters heard
   and a copy of the state run on beside the new ones; the new chain runs
   unheard for `eq_warm` frames (`CE_EQ_FADE_WARM`, 256, when 0), then the
   output moves to it in a straight line over 2^`CE_EQ_FADE_SHIFT` (1,024)
   frames. A copy that arrives while the new chain is still unheard
   replaces it; one that arrives during the line waits for it to end.
   Bands that start running take the input history as their output
   history, as if they had passed the signal all along.

The filter state, `x1 x2` of the first band and then `y1 y2 e1 e2` of each
band, per channel, then the count of bands it ran with, lives at
`CE_EQ_STATE` in the core-1 page. With no bands and a unity gain core 1
still keeps `x1 x2` current, so bands that start later warm from the input. Core 0 does
not zero it at a load, so a stream that follows another of the same format
across a program reload filters on from where the last one stopped, as one
program would; core 0 sets `CE_EQ_RESET` for a start, a seek and a change
of format. The rest of the core-1 page after the block is core 1's own
(`runtime/eq.h`). Hosts that never set `CE_OPEN_EQ`, such as the harnesses,
see no change.

## Crossfeed

Between the EQ and the limiter core 1 may cross the channels of a stereo
stream (`runtime/eq.c`, `xf_run`; the model it must equal bit for bit is
`neo_playback::dsp::Crossfeed`). Core 0 writes its strength, Q16 and at most
one, in `xf_level` with the EQ fields and under the same `eq_seq`; 0 is none.

- A frame's side is `(left - right) >> 1`. It passes a one-pole low-pass
  whose coefficient is `CE_XF_CORNER` / (rate + `CE_XF_CORNER`) in Q16, 700
  Hz, with the remainder of its shift fed back. The result times the
  strength comes off the left and goes onto the right.
- So the sum of the channels is as it was, and mono passes as given. At low
  frequencies a strength `k` leaves an ear `1 - k/2` of its own channel and
  gives it `k/2` of the other, some 0.3 ms late.
- The strength in use moves to the one asked for by at most `CE_XF_STEP` a
  frame, so a change makes no click and needs no EQ crossfade. Once it is
  back at 0 the state clears, and with the EQ off too the PCM passes as
  given again.

The strength, the low-passed side and its remainder live at `CE_XF_STATE`,
which core 0 leaves alone at a load as it does `CE_EQ_STATE`. `CE_EQ_RESET`
clears them and takes the strength asked for at once.

## Limiter

After the EQ, on every stream opened with `CE_OPEN_EQ` that is not passed
as given, core 1 runs a look-ahead peak limiter and TPDF dither
(`runtime/limit.c`; the model it must equal bit for bit is
`neo_playback::dsp::Limiter`).

- Each frame enters a line `rate / CE_LIM_RATE_DIV` frames long (2 ms),
  at most the program's `CE_LIM_FRAMES` (`CE_LIM_FRAMES_MAX`, 256, unless
  its linker script says less: 128 in mp4, 96 in wma), and the frame from
  that many before leaves it, times the gain.
- The ceiling is `CE_LIM_CEILING_24` (one 24-bit LSB under full scale)
  or `CE_LIM_CEILING_16` (one 16-bit LSB under). A frame whose larger
  channel is over it sets the gain's floor to ceiling / peak (Q30, within
  2^-16, never above), and the gain falls to the floor in a straight
  line within the line's length, so it is there when the frame leaves.
  It holds for the line's length and one frame after the last frame over
  the ceiling, then rises by 1/2^11 of its distance from unity a frame
  (2^12 above 48 kHz, 2^13 above 96 kHz: about 43 ms at every rate), to
  exactly unity once that step is under one.
- Each sample leaving is rounded to the stream's depth with TPDF dither
  of one LSB of that depth: two uniform values from a xorshift32
  generator, one draw a sample, seeded `CE_LIM_SEED`. A signal under the
  ceiling leaves the line as it came, dithered.

The line delays the output by its length. Core 1 flushes it, zeros in,
when a stream ends (`CE_END`) and before the EQ passes PCM as given
again, so a stream's frames all come out and none of the next stream's
mix with them. The gain and the generator live in the three words after
the EQ's state at `CE_EQ_STATE` (gain, generator, reserved) and run on
across a program reload, as the EQ's state does; `CE_EQ_RESET` resets
them to unity and the seed. The line holds nothing at a reload: a stream
ends with its flush, and a start or a seek resets it.

## Raising

The DAC takes 32, 44.1, 48, 88.2, 96, 176.4 and 192 kHz. An OPEN with
`CE_OPEN_RAISE` in `open_flags` raises a stream at another rate core 1 can
reach by a small factor, before the EQ:

| Stream | Factor | Plays at |
|---|---|---|
| 8, 11.025, 12 kHz | 4 | 32, 44.1, 48 kHz |
| 16, 22.05, 24 kHz | 2 | 32, 44.1, 48 kHz |
| 64 kHz | 3 | 192 kHz |
| 128 kHz | 3/2 | 192 kHz |

Any other rate, such as 37.8 kHz, plays as it is. The format published
after OPEN is the raised one: `sample_rate` is the rate it plays at and
`total_frames` is the source's frames times the factor, rounded up. Every
frame number core 0 sees or sends, `seek_frame` and `seg_frame` included,
counts raised frames. A seek lands exactly on `seek_frame`: core 1 seeks
the codec to the source frame it falls in and restarts the filter from
silence at the right phase.

The filter is a polyphase FIR per factor, Kaiser-windowed sincs cut off
just under the source's Nyquist frequency (images 80 dB down from 0.55
times the source rate), written by `tools/raise_coefs.py` into
`runtime/raise_coefs.h`; `harness/raise_model.py` is the model core 1
must equal bit for bit. Samples run at 24-bit scale (16-bit shifted up 8),
taps are Q30, and the output rounds to the stream's depth, saturating. A
stream that follows one that ended (`CE_END`) in the same format runs on
from its filter state, as one gapless stream would; any other OPEN, and
every SEEK, starts from silence. The state does not outlive a program
reload.

## Errors

| Code | Name | Meaning | Reported in |
|---|---|---|---|
| 0 | `CE_OK` | success, or the segment is still decoding | all three status fields |
| 1 | `CE_END` | the stream ended normally | `seg_status` |
| 2 | `CE_ERR_UNSUPPORTED` | the codec is not in this program, or the stream uses a format the codec does not play (for WAV, 8 or 32 bits, float, more than 2 channels, or a rate outside 8 to 192 kHz) | `cmd_status` of OPEN |
| 3 | `CE_ERR_FORMAT` | the input is malformed | `cmd_status` of OPEN, `seg_status` |
| 4 | `CE_ERR_IO` | core 0 could not read storage | `in_status` (core 0 writes it), `cmd_status` of OPEN, `seg_status` |
| 5 | `CE_ERR_STATE` | SEEK with no open stream, or an OPEN that needs what the program has lent ("Work lent by core 0") | `cmd_status` |
| 6 | `CE_ERR_RANGE` | SEEK past `total_frames` | `cmd_status`, `seg_status` |
| 7 | `CE_ERR_COMMAND` | unknown `cmd` | `cmd_status` |
| 8 | `CE_ERR_INTERNAL` | a codec broke the plugin contract, for example with an invalid format or a partial frame | `cmd_status`, `seg_status` |

## Stop

To end playback, post CLOSE and wait for the acknowledgement. The program
stays loaded and accepts OPEN again. To stop core 1, post CLOSE, then hold it
in reset and power `PD_HIGH` down. Core 1 keeps no state that must survive a
reset. The next start loads the image again.

## Mailbox

The Rockchip mailbox sits at `0x40110000` in both cores' views. Channel 0 is
used in each direction. The sender writes the command register, then the
data register. The receiver clears the status bit by writing 1 to it.

| Direction | Registers | Command | Data |
|---|---|---|---|
| B2A (core 1 to core 0) | `+0x30` command, `+0x34` data, `+0x2C` status | `CE_MB_READY` (1) at boot | `0x01021000` |
| | | `CE_MB_EVENT` (2) after an acknowledgement, a segment end or an input request | `cmd_ack` |
| A2B (core 0 to core 1) | `+0x08` command, `+0x0C` data, `+0x04` status, `+0x00` enable | `CE_MB_KICK` (1) after a command, new input, a hold or its release | `cmd_seq` |

### Sleep

Core 1 sleeps whenever it has nothing to do (`ce_port_wait`): in `wfi`
with interrupts masked, so a pending line wakes it and no handler runs.
Two lines wake it. A2B channel 0 (core 1's NVIC line `CE_MB_A2B_IRQ`, 9)
rises when core 0 kicks it; core 1 enables it at boot and clears the
mailbox status and the NVIC line after each sleep. Its own SysTick, at
`CE_WAKE_CLOCKS` of its clock (1 ms at 480 MHz, 5 ms at 96 MHz), covers
what core 0 does not ring for: PCM taken from the ring and the EQ. So a
kick that is lost, or a line number that is wrong on the chip, costs at
most one SysTick period of delay, never a stall. Core 0 kicks after a
command, after new input, and around a hold.

### Hold

Core 0 changes the clocks only while core 1 sleeps (unit 4p). It writes a
nonzero number to `hold` and kicks. Core 1 copies the number to `held` at
its next wait, even if it still has work, and sleeps until `hold` changes;
then it writes 0 to `held` and goes on. Core 0 changes the clocks once
`held` equals the number it posted, then writes 0 to `hold` and kicks. A
new hold takes a number that `held` does not hold, so a `held` that core 1
has not cleared yet never answers it.

### Work lent by core 0

Only the programs of `./build.sh --city` have this (`HAND=1`,
`runtime/hand.h`). At a wait that is not a hold, core 1 calls the code whose
address core 0 wrote at `0x01020300`, if there is one, and sleeps only if
that returns 0. The code does one piece of work, a tile of the city, and
returns, so core 1 looks at its rings again within a millisecond at 480 MHz.
At boot the program writes three words at `0x01021060`: where its image ends,
and the bounds of its program RAM that nothing uses. The third is 0 while
there is none. Core 0 puts the code at
`0x0001C000` and what it draws from below that, or in that RAM. Core 1 writes
in that RAM only. The words of both sides are `Ask` and `Told` in
`crates/plate/src/hand.rs`, and `device/src/hand.rs` is core 0's side.

HE-AAC fills the MP4 program's room, but AAC-LC needs neither the SBR and PS
code (60,872 bytes, which `mp4.ld.S` links last) nor most of the stream pool
(104,448 bytes). The first AAC-LC stream lends both, by writing the three
words then, and the program never takes them back. A later OPEN of a stream
with SBR gives `CE_ERR_STATE`, and core 0 loads the program again and opens
the same track. `make check-lend` plays every AAC vector with no access to
what was lent.

## Memory ordering

Cortex-M3 has no data cache, but its write buffer can reorder stores to
different addresses. Each side puts a `dmb` between writing data and
publishing the counter that covers it, and between reading a counter and
reading the data it covers. All control-block fields are aligned 32-bit
words, so single reads and writes of them are atomic.

## Versions

- 2, with the crossfeed: `xf_level` extends the core-0 block from 696 to 700
  bytes, and `CE_XF_STATE` takes 16 bytes of the core-1 page; zero in
  `xf_level` behaves as before.
- 2, with sleep: `hold` extends the core-0 block from 692 to 696 bytes and
  `held` the core-1 block from 76 to 80; zero in `hold` behaves as before.
  Core 1 sleeps in `wfi` where it spun (Sleep, Hold).
- 2, with raising: `CE_OPEN_RAISE`; an OPEN without it behaves as before.
- 2, with the EQ crossfade: `out_lead` and `eq_warm` extend the core-0
  block from 684 to 692 bytes; zero in both behaves as before but for the
  crossfade.
- 2, with the EQ: `open_flags` and the EQ fields extend the core-0 block
  from 40 to 684 bytes; an OPEN without `CE_OPEN_EQ` behaves as before.
- 2: each program declares its split of HIGHRAM1 in the image header, which
  grows from 32 to 44 bytes. Version 1 fixed 120 KiB of program RAM and two
  64 KiB rings, too little RAM for HE-AAC and WMA.
- 1: the first ABI.

## Open questions

These are not known yet. The ABI does not depend on them.

- The NVIC line of the mailbox on core 1. Core 1 takes line 9, the RKNanoD
  SDK's number for it, which no hardware run has confirmed yet. If it is
  wrong, core 1 wakes on its own SysTick only (Sleep).
- Which of the two writes (command or data) sets the status bit. Both sides
  write both, command first, as NeoPod's core 1 does.
- Whether core 1's unaligned word loads from HIGHRAM cost more than two
  aligned loads. `memcpy` uses them for misaligned sources, because the
  Cortex-M3 allows them when `CCR.UNALIGN_TRP` is 0, its reset value.
