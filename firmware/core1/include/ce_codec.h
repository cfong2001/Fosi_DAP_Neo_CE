/*
 * ce_codec.h: the plugin interface between the core-1 runtime and a codec.
 *
 * A codec is one ce_codec table entry. The runtime calls it, and it calls the
 * runtime's input and output functions below. It never sees the rings, the
 * control blocks or the mailbox, so the same codec source builds for core 1
 * and for the host harness.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#ifndef CE_CODEC_H
#define CE_CODEC_H

#include <stdint.h>

#include "ce_core1_abi.h"

/* CE_OK, CE_END or CE_ERR_* from ce_core1_abi.h, or CE_INTERRUPTED. */
typedef uint32_t ce_status;

/* Never published. The input or output call stopped because core 0 posted a
 * command; the codec returns any status and the runtime handles the command. */
#define CE_INTERRUPTED 0x100

/* What open reports. The runtime checks it against the ABI limits. */
typedef struct ce_format {
	uint32_t sample_rate;  /* CE_PCM_RATE_MIN to CE_PCM_RATE_MAX */
	uint32_t channels;     /* 1 or 2 */
	uint32_t bits;         /* 16 or 24 */
	uint32_t total_frames; /* or CE_FRAMES_UNKNOWN */
} ce_format;

typedef struct ce_codec {
	uint32_t id;       /* CE_CODEC_* */
	const char *name;
	/* Read the stream header from offset 0 and fill format. Leave nothing to
	 * clean up on failure: close is called only after a successful open. */
	ce_status (*open)(ce_format *format);
	/* Write a bounded amount of PCM with ce_out_write (one block or frame).
	 * Return CE_OK to be called again, CE_END after the last frame. */
	ce_status (*decode)(void);
	/* Make the next decoded frame exactly `frame` (frame <= total_frames).
	 * Called after an interrupted decode too, so reset all decode state. */
	ce_status (*seek)(uint32_t frame);
	void (*close)(void);
} ce_codec;

/* Registers a table entry. The linker collects the entries of every object it
 * links into section ce_codecs: a core-1 program carries the codecs it links,
 * the host harness all of them. No shared list names a codec. */
#define CE_CODEC_REGISTER(entry) \
	__attribute__((used, section("ce_codecs"))) static const ce_codec *const ce_codec_slot_##entry = &(entry)

/* Input: the stream's bytes, read through the ring core 0 fills. */
uint32_t ce_in_size(void);                    /* stream length in bytes */
uint32_t ce_in_tell(void);                    /* offset of the next byte */
uint32_t ce_in_read(void *dst, uint32_t n);   /* bytes read; fewer only at the end or on error */
ce_status ce_in_error(void);                  /* why the last read was short: CE_OK at the end */
ce_status ce_in_seek(uint32_t offset);        /* CE_OK or CE_ERR_RANGE (offset > size) */

/* Output: whole frames in the format open reported. Blocks while the PCM ring
 * is full. Returns CE_OK, CE_INTERRUPTED, or CE_ERR_INTERNAL for a partial frame. */
ce_status ce_out_write(const void *pcm, uint32_t bytes);

/* Fixed arena for codecs that need a heap. The size is declared in the
 * program's linker script; every OPEN empties it. NULL when it is full. */
void *ce_arena_alloc(uint32_t bytes);

#endif /* CE_CODEC_H */
