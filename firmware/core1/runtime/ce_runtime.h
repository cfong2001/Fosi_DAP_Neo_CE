/*
 * ce_runtime.h: the portable core-1 runtime, as a platform port sees it.
 *
 * The runtime owns the control blocks and rings. A port gives it their
 * addresses and sizes, then calls ce_rt_poll until the end of time. The
 * core-1 port (port_target.c) passes the program's split of HIGHRAM1; the
 * host harness passes heap buffers of the same sizes and plays core 0 in
 * ce_port_wait.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#ifndef CE_RUNTIME_H
#define CE_RUNTIME_H

#include <stdint.h>

#include "ce_codec.h"

typedef struct ce_shared {
	const volatile ce_host_block *host;
	volatile ce_dsp_block *dsp;            /* the start of a CE_BLOCK_SIZE page: the EQ (eq.h) keeps the rest */
	const uint8_t *in_ring; /* in_ring_bytes bytes */
	uint8_t *out_ring;      /* out_ring_bytes bytes */
	uint8_t *arena;         /* arena_bytes bytes, 8-byte aligned */
	uint32_t in_ring_bytes; /* each ring a power of two, CE_RING_OK */
	uint32_t out_ring_bytes;
	uint32_t arena_bytes;
} ce_shared;

/* Fill the core-1 block (magic last) for a NULL-terminated codec table. */
void ce_rt_init(const ce_shared *shared, const ce_codec *const *codecs);

/* Handle one command or one decode call. Returns 0 when there was nothing to do. */
int ce_rt_poll(void);

/* Provided by the port. */
void ce_port_wait(void);   /* called in every wait loop; must let core 0 make progress */
void ce_port_notify(void); /* the core-1 block changed */

/* A core-1 program's image header. The split comes from the symbols that
 * ld/core1.ld.S derives from the program's linker script and checks. */
extern const uint8_t __ce_ram_bytes[], __ce_in_ring_bytes[], __ce_out_ring_bytes[];
#define CE_PROGRAM(program_name, mask)                                                           \
	__attribute__((section(".ce_header"), used)) const ce_image_header ce_program_header = { \
		.magic = CE_IMAGE_MAGIC,                                                          \
		.abi_version = CE_ABI_VERSION,                                                    \
		.codec_mask = (mask),                                                             \
		.ram_bytes = (uint32_t)(uintptr_t)__ce_ram_bytes,                                 \
		.in_ring_bytes = (uint32_t)(uintptr_t)__ce_in_ring_bytes,                         \
		.out_ring_bytes = (uint32_t)(uintptr_t)__ce_out_ring_bytes,                       \
		.name = program_name,                                                             \
	}

#endif /* CE_RUNTIME_H */
