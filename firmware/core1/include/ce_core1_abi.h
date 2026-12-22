/*
 * ce_core1_abi.h: the contract between core 0 and a core-1 program.
 *
 * This header is the only source of truth for the core-1 ABI. Core-1 C code
 * includes it, the core-1 linker script is preprocessed from it, and the
 * harnesses read its #define lines. ABI.md explains the protocol.
 *
 * Every number below is a plain literal so that other languages can parse
 * or copy it. The checks at the end of the file tie the literals together.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#ifndef CE_CORE1_ABI_H
#define CE_CORE1_ABI_H

#define CE_ABI_VERSION 2

/* Memory map. Addresses are the same in both cores' views, except that core 1
 * executes its image at CE_CODE_EXEC while core 0 writes it at CE_CODE_LOAD.
 *
 * After the two control blocks, each program splits CE_PROGRAM_SPACE three
 * ways and declares the split in its image header: ram_bytes of program RAM
 * from CE_PROGRAM_RAM, then the input ring of in_ring_bytes, then the PCM
 * ring of out_ring_bytes. ram_bytes is a multiple of CE_PAGE_SIZE and at
 * least CE_PROGRAM_RAM_MIN; each ring is a power of two from CE_RING_MIN to
 * CE_RING_MAX; the three fit CE_PROGRAM_SPACE. */
#define CE_CODE_LOAD 0x01000000           /* HIGHRAM0, core 0 copies the image here */
#define CE_CODE_EXEC 0x00000000           /* the same RAM in core 1's low alias */
#define CE_CODE_SIZE 0x00020000           /* 128 KiB: image limit */
#define CE_RAM_BASE 0x01020000            /* HIGHRAM1 */
#define CE_RAM_SIZE 0x00040000            /* 256 KiB */
#define CE_PAGE_SIZE 0x00001000           /* every region starts on a 4 KiB page */
#define CE_BLOCK_SIZE 0x00001000          /* each control block owns one page */
#define CE_HOST_BLOCK 0x01020000          /* written only by core 0 */
#define CE_DSP_BLOCK 0x01021000           /* written only by core 1 */
#define CE_PROGRAM_RAM 0x01022000         /* the program's .data, .bss, arena and stack, then the rings */
#define CE_PROGRAM_SPACE 0x0003E000       /* 248 KiB, to the end of HIGHRAM1 */
#define CE_PROGRAM_RAM_MIN 0x00001000     /* the smallest stack */
#define CE_RING_MIN 0x00001000            /* 4 KiB */
#define CE_RING_MAX 0x00020000            /* 128 KiB */
#define CE_IMAGE_HEADER_OFFSET 0x00000040 /* after the 16-entry boot vector table */

/* Image header magic "CE1I" and booted-program magic "CE1D", little-endian. */
#define CE_IMAGE_MAGIC 0x49314543
#define CE_DSP_MAGIC 0x44314543

/* Mailbox (Rockchip layout). A2B is core 0 to core 1, B2A is core 1 to core 0.
 * Only channel 0 is used in each direction. Write the command register first,
 * then the data register. A status bit is cleared by writing 1 to it. */
#define CE_MB_BASE 0x40110000
#define CE_MB_A2B_INTEN 0x00
#define CE_MB_A2B_STATUS 0x04
#define CE_MB_A2B_CMD0 0x08
#define CE_MB_A2B_DAT0 0x0C
#define CE_MB_B2A_INTEN 0x28
#define CE_MB_B2A_STATUS 0x2C
#define CE_MB_B2A_CMD0 0x30
#define CE_MB_B2A_DAT0 0x34
#define CE_MB_CHANNEL0 0x1
/* Core 1's NVIC line for A2B channel 0: the RKNanoD SDK's INT_ID_MAILBOX0,
 * vector 25, on the calculation core. Core 1 sleeps in wfi with it enabled
 * and interrupts masked, so a kick wakes it without a handler. */
#define CE_MB_A2B_IRQ 9

/* Mailbox command words. A doorbell carries no data that is not also in a
 * control block; the blocks are the truth and either side may poll them. */
#define CE_MB_READY 1 /* B2A: program booted, data = CE_DSP_BLOCK */
#define CE_MB_EVENT 2 /* B2A: the core-1 block changed, data = cmd_ack */
#define CE_MB_KICK 1  /* A2B: the core-0 block changed, data = cmd_seq */
/* Core 1 sleeps in wfi between its waits and wakes on a kick or on its own
 * SysTick after this many of its clocks: 1 ms at 480 MHz, 5 ms at 96. */
#define CE_WAKE_CLOCKS 480000

/* Commands (ce_host_block.cmd). */
#define CE_CMD_NONE 0
#define CE_CMD_OPEN 1  /* open_codec, open_size: start a stream at frame 0 */
#define CE_CMD_SEEK 2  /* seek_frame: restart the stream at that frame */
#define CE_CMD_CLOSE 3 /* end the stream; the program stays loaded */
#define CE_CMD_COUNT 4

/* Core-1 state (ce_dsp_block.state). */
#define CE_STATE_BOOT 0     /* not booted yet: core 0 cleared the block */
#define CE_STATE_IDLE 1     /* no stream */
#define CE_STATE_DECODING 2 /* writing PCM for the current segment */
#define CE_STATE_ENDED 3    /* segment ended with CE_END */
#define CE_STATE_FAILED 4   /* segment ended with an error */
#define CE_STATE_FAULT 5    /* core 1 took a fault; fault_pc is set */

/* Status codes, for cmd_status, seg_status and in_status. */
#define CE_OK 0
#define CE_END 1             /* seg_status only: the stream ended normally */
#define CE_ERR_UNSUPPORTED 2 /* codec not in this program, or format it cannot play */
#define CE_ERR_FORMAT 3      /* the input is malformed */
#define CE_ERR_IO 4          /* core 0 could not read the input */
#define CE_ERR_STATE 5       /* the command needs an open stream */
#define CE_ERR_RANGE 6       /* seek past the last frame */
#define CE_ERR_COMMAND 7     /* unknown command */
#define CE_ERR_INTERNAL 8    /* a codec broke the plugin contract */

/* Codec ids (open_codec) and codec_mask bits (1 << id). */
#define CE_CODEC_WAV 0
#define CE_CODEC_FLAC 1
#define CE_CODEC_MP3 2
#define CE_CODEC_AAC 3
#define CE_CODEC_VORBIS 4
#define CE_CODEC_OPUS 5
#define CE_CODEC_ALAC 6
#define CE_CODEC_APE 7
#define CE_CODEC_WMA 8
#define CE_CODEC_DSD 9
#define CE_CODEC_COUNT 10

/* PCM formats in the output ring: little-endian signed, interleaved. 16-bit
 * samples take 2 bytes (s16le), 24-bit samples take 3 bytes (s24le). */
#define CE_PCM_RATE_MIN 8000
#define CE_PCM_RATE_MAX 192000
#define CE_PCM_CHANNELS_MAX 2
#define CE_FRAMES_UNKNOWN 0xFFFFFFFF

/* The EQ on core 1 (ABI.md "EQ"). An OPEN with CE_OPEN_EQ in open_flags
 * puts its stream's PCM through a gain stage and up to CE_EQ_BANDS_MAX
 * biquads before it enters the PCM ring, and every segment of the stream
 * waits for the parameters core 0 publishes for it (eq_seg). Gains are
 * Q4.28, coefficients Q2.30, and every stage saturates at CE_EQ_LIMIT. The
 * filter state lives in the core-1 page at CE_EQ_STATE: core 1 clears it
 * only for parameters with CE_EQ_RESET, and core 0 leaves it alone when it
 * zeroes the core-1 block, so it runs on across a program reload. */
#define CE_OPEN_EQ 0x1                /* open_flags: filter this stream */
#define CE_OPEN_RAISE 0x2             /* open_flags: raise a rate the DAC lacks (ABI.md "Raising") */
#define CE_EQ_RESET 0x1               /* eq_flags: the segment starts from silence */
#define CE_EQ_FADE_WARM 256           /* frames a change runs unheard before its crossfade, unless eq_warm says */
#define CE_EQ_FADE_SHIFT 10           /* the crossfade lasts 2^CE_EQ_FADE_SHIFT frames */
#define CE_EQ_BANDS_MAX 31
#define CE_EQ_COEFS 5                 /* b0, b1, b2, a1, a2 per band */
#define CE_EQ_COEF_SHIFT 30
#define CE_EQ_GAIN_SHIFT 28
#define CE_EQ_LIMIT 0x20000000
#define CE_EQ_STATE 0x01021C00        /* in the core-1 page: x1 x2, then y1 y2 e1 e2 per band, per channel; then the bands it ran with, the limiter's gain and the dither's generator */
#define CE_EQ_STATE_BYTES 0x00000400

/* The crossfeed on core 1, between the EQ and the limiter (ABI.md
 * "Crossfeed"). Core 0 gives its strength in xf_level, Q16; 0 is none. Its
 * state, the strength in use, the low-passed side and its remainder, sits
 * just under the EQ's buffers and outlives a reload as the EQ's does. */
#define CE_XF_STATE 0x010213F0
#define CE_XF_STATE_BYTES 0x00000010
#define CE_XF_SHIFT 16
#define CE_XF_CORNER 4398             /* the low-pass corner, 700 Hz, in radians a second */
#define CE_XF_STEP 64                 /* the strength moves this much a frame at most */

/* After the EQ, a filtered stream passes a look-ahead peak limiter, then
 * TPDF dither and rounding to its depth (ABI.md "Limiter"). The limiter
 * holds rate / CE_LIM_RATE_DIV frames (2 ms), at most CE_LIM_FRAMES_MAX
 * and at most what the program's line holds; the frames it holds come out
 * at the stream's end or before a bypass, so a stream gives as many frames
 * as it took. A segment with CE_EQ_RESET starts at unity gain with the
 * generator at CE_LIM_SEED. */
#define CE_LIM_FRAMES_MAX 256         /* one EQ block: a flush fits the PCM ring's least room */
#define CE_LIM_RATE_DIV 500
#define CE_LIM_SEED 0x2545F491        /* xorshift32 state at a reset */
#define CE_LIM_CEILING_24 0x007FFFFE  /* peak at 24-bit scale for 24-bit output: one LSB below full scale, for the dither */
#define CE_LIM_CEILING_16 0x007FFE00  /* for 16-bit output: 32766 */

/* Field offsets. The structs below are checked against these. */
#define CE_HOST_OFS_CMD_SEQ 0x00
#define CE_HOST_OFS_CMD 0x04
#define CE_HOST_OFS_OPEN_CODEC 0x08
#define CE_HOST_OFS_OPEN_SIZE 0x0C
#define CE_HOST_OFS_SEEK_FRAME 0x10
#define CE_HOST_OFS_IN_HEAD 0x14
#define CE_HOST_OFS_IN_EPOCH 0x18
#define CE_HOST_OFS_IN_EPOCH_POS 0x1C
#define CE_HOST_OFS_IN_STATUS 0x20
#define CE_HOST_OFS_OUT_TAIL 0x24
#define CE_HOST_OFS_OPEN_FLAGS 0x28
#define CE_HOST_OFS_EQ_SEQ 0x2C
#define CE_HOST_OFS_EQ_SEG 0x30
#define CE_HOST_OFS_EQ_FLAGS 0x34
#define CE_HOST_OFS_EQ_GAIN 0x38
#define CE_HOST_OFS_EQ_BANDS 0x3C
#define CE_HOST_OFS_EQ_COEF 0x40
#define CE_HOST_OFS_OUT_LEAD 0x2AC
#define CE_HOST_OFS_EQ_WARM 0x2B0
#define CE_HOST_OFS_HOLD 0x2B4
#define CE_HOST_OFS_XF_LEVEL 0x2B8
#define CE_HOST_BYTES 0x2BC

#define CE_DSP_OFS_MAGIC 0x00
#define CE_DSP_OFS_ABI_VERSION 0x04
#define CE_DSP_OFS_CODEC_MASK 0x08
#define CE_DSP_OFS_STATE 0x0C
#define CE_DSP_OFS_CMD_ACK 0x10
#define CE_DSP_OFS_CMD_STATUS 0x14
#define CE_DSP_OFS_SAMPLE_RATE 0x18
#define CE_DSP_OFS_CHANNELS 0x1C
#define CE_DSP_OFS_BITS 0x20
#define CE_DSP_OFS_TOTAL_FRAMES 0x24
#define CE_DSP_OFS_IN_TAIL 0x28
#define CE_DSP_OFS_IN_WANT_EPOCH 0x2C
#define CE_DSP_OFS_IN_WANT_OFFSET 0x30
#define CE_DSP_OFS_OUT_HEAD 0x34
#define CE_DSP_OFS_SEG_ID 0x38
#define CE_DSP_OFS_SEG_START 0x3C
#define CE_DSP_OFS_SEG_FRAME 0x40
#define CE_DSP_OFS_SEG_STATUS 0x44
#define CE_DSP_OFS_FAULT_PC 0x48
#define CE_DSP_OFS_HELD 0x4C
#define CE_DSP_BYTES 0x50

#define CE_IMG_OFS_MAGIC 0x00
#define CE_IMG_OFS_ABI_VERSION 0x04
#define CE_IMG_OFS_IMAGE_BYTES 0x08
#define CE_IMG_OFS_IMAGE_CRC32 0x0C
#define CE_IMG_OFS_CODEC_MASK 0x10
#define CE_IMG_OFS_RAM_BYTES 0x14
#define CE_IMG_OFS_IN_RING_BYTES 0x18
#define CE_IMG_OFS_OUT_RING_BYTES 0x1C
#define CE_IMG_OFS_NAME 0x20
#define CE_IMG_NAME_BYTES 12
#define CE_IMG_BYTES 0x2C

/* A program's split is valid when CE_SPLIT_OK(ram, in, out) is 1. Core 0
 * checks the image header with it and the linker the program's budget, so it
 * uses only operators both C and linker scripts have, and cannot overflow. */
#define CE_POW2(x) (((x) & ((x) - 1)) == 0)
#define CE_RING_OK(x) ((x) >= CE_RING_MIN && (x) <= CE_RING_MAX && CE_POW2(x))
#define CE_SPLIT_OK(ram, in, out) \
	((ram) % CE_PAGE_SIZE == 0 && (ram) >= CE_PROGRAM_RAM_MIN && (ram) <= CE_PROGRAM_SPACE && \
	 CE_RING_OK(in) && CE_RING_OK(out) && (in) + (out) <= CE_PROGRAM_SPACE - (ram))

#ifndef __ASSEMBLER__
#include <stddef.h>
#include <stdint.h>

/*
 * Written only by core 0. Core 0 zeroes it while core 1 is held in reset.
 * Counters (in_head, out_tail and their core-1 partners) count bytes since
 * boot and wrap at 2^32; a ring offset is the counter modulo the ring size.
 */
typedef struct ce_host_block {
	uint32_t cmd_seq;      /* bumped last when a command is posted */
	uint32_t cmd;          /* CE_CMD_* */
	uint32_t open_codec;   /* OPEN: CE_CODEC_* */
	uint32_t open_size;    /* OPEN: input length in bytes */
	uint32_t seek_frame;   /* SEEK: first frame wanted */
	uint32_t in_head;      /* bytes written into the input ring */
	uint32_t in_epoch;     /* last input request served (copies in_want_epoch) */
	uint32_t in_epoch_pos; /* in_head at which the bytes for in_want_offset start */
	uint32_t in_status;    /* CE_OK, or CE_ERR_IO: no more bytes will come this epoch */
	uint32_t out_tail;     /* bytes consumed from the PCM ring */
	uint32_t open_flags;   /* OPEN: CE_OPEN_EQ, CE_OPEN_RAISE */
	uint32_t eq_seq;       /* odd while core 0 writes the EQ fields below, even after */
	uint32_t eq_seg;       /* seg_id of the segment the EQ fields are for */
	uint32_t eq_flags;     /* CE_EQ_RESET */
	int32_t eq_gain;       /* Q4.28, applied before the bands */
	uint32_t eq_bands;     /* bands in use, 0 to CE_EQ_BANDS_MAX */
	int32_t eq_coef[CE_EQ_BANDS_MAX * CE_EQ_COEFS]; /* b0 b1 b2 a1 a2 per band, Q2.30 */
	uint32_t out_lead;     /* most PCM bytes core 1 keeps ahead of out_tail, 0 for the whole ring */
	uint32_t eq_warm;      /* frames a change within a segment runs unheard first, 0 for CE_EQ_FADE_WARM */
	uint32_t hold;         /* nonzero: core 1 sleeps at its next wait until it is 0 again (a clock change) */
	uint32_t xf_level;     /* the crossfeed's strength, Q16, 0 for none; written with the EQ fields */
} ce_host_block;

/* Written only by core 1, except that core 0 zeroes it while core 1 is in reset. */
typedef struct ce_dsp_block {
	uint32_t magic;          /* CE_DSP_MAGIC, written last at boot */
	uint32_t abi_version;    /* CE_ABI_VERSION */
	uint32_t codec_mask;     /* codecs in this program, bit (1 << CE_CODEC_*) */
	uint32_t state;          /* CE_STATE_* */
	uint32_t cmd_ack;        /* cmd_seq of the last finished command */
	uint32_t cmd_status;     /* CE_OK or CE_ERR_* for that command */
	uint32_t sample_rate;    /* stream format, valid after OPEN returns CE_OK */
	uint32_t channels;       /* 1 or 2 */
	uint32_t bits;           /* 16 or 24 */
	uint32_t total_frames;   /* or CE_FRAMES_UNKNOWN */
	uint32_t in_tail;        /* bytes consumed from the input ring */
	uint32_t in_want_epoch;  /* bumped to ask for input from in_want_offset */
	uint32_t in_want_offset; /* file offset wanted */
	uint32_t out_head;       /* bytes written into the PCM ring */
	uint32_t seg_id;         /* cmd_seq of the OPEN or SEEK that started the segment */
	uint32_t seg_start;      /* out_head at the segment's first frame */
	uint32_t seg_frame;      /* stream frame number of that first frame */
	uint32_t seg_status;     /* CE_OK while decoding, then CE_END or CE_ERR_* */
	uint32_t fault_pc;       /* stacked PC when state is CE_STATE_FAULT */
	uint32_t held;           /* the hold core 1 sleeps for, 0 once it runs again */
} ce_dsp_block;

/* At CE_IMAGE_HEADER_OFFSET in every image. Core 0 checks it before loading. */
typedef struct ce_image_header {
	uint32_t magic;                  /* CE_IMAGE_MAGIC */
	uint32_t abi_version;            /* CE_ABI_VERSION */
	uint32_t image_bytes;            /* bytes to copy to CE_CODE_LOAD, stamped after link */
	uint32_t image_crc32;            /* CRC-32 (zlib) of the image with this field zero */
	uint32_t codec_mask;             /* codecs in this program */
	uint32_t ram_bytes;              /* program RAM from CE_PROGRAM_RAM */
	uint32_t in_ring_bytes;          /* input ring, right after program RAM */
	uint32_t out_ring_bytes;         /* PCM ring, right after the input ring */
	char name[CE_IMG_NAME_BYTES];    /* program name, NUL-padded */
} ce_image_header;

#define CE_CHECK_OFS(type, field, ofs) _Static_assert(offsetof(type, field) == (ofs), #type "." #field)
CE_CHECK_OFS(ce_host_block, cmd_seq, CE_HOST_OFS_CMD_SEQ);
CE_CHECK_OFS(ce_host_block, cmd, CE_HOST_OFS_CMD);
CE_CHECK_OFS(ce_host_block, open_codec, CE_HOST_OFS_OPEN_CODEC);
CE_CHECK_OFS(ce_host_block, open_size, CE_HOST_OFS_OPEN_SIZE);
CE_CHECK_OFS(ce_host_block, seek_frame, CE_HOST_OFS_SEEK_FRAME);
CE_CHECK_OFS(ce_host_block, in_head, CE_HOST_OFS_IN_HEAD);
CE_CHECK_OFS(ce_host_block, in_epoch, CE_HOST_OFS_IN_EPOCH);
CE_CHECK_OFS(ce_host_block, in_epoch_pos, CE_HOST_OFS_IN_EPOCH_POS);
CE_CHECK_OFS(ce_host_block, in_status, CE_HOST_OFS_IN_STATUS);
CE_CHECK_OFS(ce_host_block, out_tail, CE_HOST_OFS_OUT_TAIL);
CE_CHECK_OFS(ce_host_block, open_flags, CE_HOST_OFS_OPEN_FLAGS);
CE_CHECK_OFS(ce_host_block, eq_seq, CE_HOST_OFS_EQ_SEQ);
CE_CHECK_OFS(ce_host_block, eq_seg, CE_HOST_OFS_EQ_SEG);
CE_CHECK_OFS(ce_host_block, eq_flags, CE_HOST_OFS_EQ_FLAGS);
CE_CHECK_OFS(ce_host_block, eq_gain, CE_HOST_OFS_EQ_GAIN);
CE_CHECK_OFS(ce_host_block, eq_bands, CE_HOST_OFS_EQ_BANDS);
CE_CHECK_OFS(ce_host_block, eq_coef, CE_HOST_OFS_EQ_COEF);
CE_CHECK_OFS(ce_host_block, out_lead, CE_HOST_OFS_OUT_LEAD);
CE_CHECK_OFS(ce_host_block, eq_warm, CE_HOST_OFS_EQ_WARM);
CE_CHECK_OFS(ce_host_block, hold, CE_HOST_OFS_HOLD);
CE_CHECK_OFS(ce_host_block, xf_level, CE_HOST_OFS_XF_LEVEL);
_Static_assert(sizeof(ce_host_block) == CE_HOST_BYTES, "ce_host_block size");

CE_CHECK_OFS(ce_dsp_block, magic, CE_DSP_OFS_MAGIC);
CE_CHECK_OFS(ce_dsp_block, abi_version, CE_DSP_OFS_ABI_VERSION);
CE_CHECK_OFS(ce_dsp_block, codec_mask, CE_DSP_OFS_CODEC_MASK);
CE_CHECK_OFS(ce_dsp_block, state, CE_DSP_OFS_STATE);
CE_CHECK_OFS(ce_dsp_block, cmd_ack, CE_DSP_OFS_CMD_ACK);
CE_CHECK_OFS(ce_dsp_block, cmd_status, CE_DSP_OFS_CMD_STATUS);
CE_CHECK_OFS(ce_dsp_block, sample_rate, CE_DSP_OFS_SAMPLE_RATE);
CE_CHECK_OFS(ce_dsp_block, channels, CE_DSP_OFS_CHANNELS);
CE_CHECK_OFS(ce_dsp_block, bits, CE_DSP_OFS_BITS);
CE_CHECK_OFS(ce_dsp_block, total_frames, CE_DSP_OFS_TOTAL_FRAMES);
CE_CHECK_OFS(ce_dsp_block, in_tail, CE_DSP_OFS_IN_TAIL);
CE_CHECK_OFS(ce_dsp_block, in_want_epoch, CE_DSP_OFS_IN_WANT_EPOCH);
CE_CHECK_OFS(ce_dsp_block, in_want_offset, CE_DSP_OFS_IN_WANT_OFFSET);
CE_CHECK_OFS(ce_dsp_block, out_head, CE_DSP_OFS_OUT_HEAD);
CE_CHECK_OFS(ce_dsp_block, seg_id, CE_DSP_OFS_SEG_ID);
CE_CHECK_OFS(ce_dsp_block, seg_start, CE_DSP_OFS_SEG_START);
CE_CHECK_OFS(ce_dsp_block, seg_frame, CE_DSP_OFS_SEG_FRAME);
CE_CHECK_OFS(ce_dsp_block, seg_status, CE_DSP_OFS_SEG_STATUS);
CE_CHECK_OFS(ce_dsp_block, fault_pc, CE_DSP_OFS_FAULT_PC);
CE_CHECK_OFS(ce_dsp_block, held, CE_DSP_OFS_HELD);
_Static_assert(sizeof(ce_dsp_block) == CE_DSP_BYTES, "ce_dsp_block size");

CE_CHECK_OFS(ce_image_header, magic, CE_IMG_OFS_MAGIC);
CE_CHECK_OFS(ce_image_header, abi_version, CE_IMG_OFS_ABI_VERSION);
CE_CHECK_OFS(ce_image_header, image_bytes, CE_IMG_OFS_IMAGE_BYTES);
CE_CHECK_OFS(ce_image_header, image_crc32, CE_IMG_OFS_IMAGE_CRC32);
CE_CHECK_OFS(ce_image_header, codec_mask, CE_IMG_OFS_CODEC_MASK);
CE_CHECK_OFS(ce_image_header, ram_bytes, CE_IMG_OFS_RAM_BYTES);
CE_CHECK_OFS(ce_image_header, in_ring_bytes, CE_IMG_OFS_IN_RING_BYTES);
CE_CHECK_OFS(ce_image_header, out_ring_bytes, CE_IMG_OFS_OUT_RING_BYTES);
CE_CHECK_OFS(ce_image_header, name, CE_IMG_OFS_NAME);
_Static_assert(sizeof(ce_image_header) == CE_IMG_BYTES, "ce_image_header size");
#undef CE_CHECK_OFS

_Static_assert(CE_DSP_BLOCK == CE_HOST_BLOCK + CE_BLOCK_SIZE, "blocks are adjacent pages");
_Static_assert(CE_PROGRAM_RAM == CE_DSP_BLOCK + CE_BLOCK_SIZE, "program RAM follows the blocks");
_Static_assert(CE_PROGRAM_RAM + CE_PROGRAM_SPACE == CE_RAM_BASE + CE_RAM_SIZE, "program space fills HIGHRAM1");
_Static_assert(CE_HOST_BLOCK == CE_RAM_BASE, "layout starts at HIGHRAM1");
_Static_assert(CE_CODE_LOAD + CE_CODE_SIZE == CE_RAM_BASE, "HIGHRAM0 ends where HIGHRAM1 starts");
_Static_assert(CE_BLOCK_SIZE == CE_PAGE_SIZE && CE_PROGRAM_SPACE % CE_PAGE_SIZE == 0, "regions are whole pages");
_Static_assert(CE_RING_MIN % CE_PAGE_SIZE == 0 && CE_PROGRAM_RAM_MIN % CE_PAGE_SIZE == 0, "minimums are whole pages");
_Static_assert(CE_POW2(CE_RING_MIN) && CE_POW2(CE_RING_MAX) && CE_RING_MIN <= CE_RING_MAX, "ring bounds");
_Static_assert(CE_SPLIT_OK(CE_PROGRAM_SPACE - 2 * CE_RING_MIN, CE_RING_MIN, CE_RING_MIN), "smallest rings fit");
_Static_assert(CE_SPLIT_OK(CE_PROGRAM_SPACE - CE_RING_MAX - CE_RING_MAX / 2, CE_RING_MAX, CE_RING_MAX / 2),
	       "the largest rings leave program RAM");
_Static_assert(!CE_SPLIT_OK(CE_PROGRAM_SPACE, CE_RING_MIN, CE_RING_MIN), "a split must fit the space");
_Static_assert(CE_HOST_BYTES <= CE_BLOCK_SIZE && CE_DSP_BYTES <= CE_BLOCK_SIZE, "blocks fit a page");
_Static_assert(CE_CODEC_COUNT <= 32, "codec_mask has 32 bits");
_Static_assert(CE_EQ_STATE >= CE_DSP_BLOCK + CE_DSP_BYTES && CE_EQ_STATE + CE_EQ_STATE_BYTES <= CE_DSP_BLOCK + CE_BLOCK_SIZE,
	       "the EQ state sits in the core-1 page, after the core-1 block");
_Static_assert(CE_XF_STATE >= CE_DSP_BLOCK + CE_DSP_BYTES && CE_XF_STATE + CE_XF_STATE_BYTES <= CE_EQ_STATE,
	       "the crossfeed's state sits in the core-1 page, under the EQ's");
_Static_assert(CE_EQ_STATE_BYTES >= 2 * 4 * (2 + 4 * CE_EQ_BANDS_MAX) + 3 * 4,
	       "the EQ state holds two channels, the bands, the limiter's gain and the dither's generator");
#endif /* __ASSEMBLER__ */
#endif /* CE_CORE1_ABI_H */
