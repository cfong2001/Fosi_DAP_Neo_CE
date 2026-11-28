/*
 * ce_runtime.h: the portable core-1 runtime, as a platform port sees it.
 *
 * The runtime owns the control blocks and rings. A port gives it their
 * addresses, then calls ce_rt_poll until the end of time. The core-1 port
 * (port_target.c) passes the fixed ABI addresses; the host harness passes
 * heap buffers and plays core 0 in ce_port_wait.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#ifndef CE_RUNTIME_H
#define CE_RUNTIME_H

#include <stdint.h>

#include "ce_codec.h"

typedef struct ce_shared {
	const volatile ce_host_block *host;
	volatile ce_dsp_block *dsp;
	const uint8_t *in_ring; /* CE_IN_RING_SIZE bytes */
	uint8_t *out_ring;      /* CE_OUT_RING_SIZE bytes */
	uint8_t *arena;         /* arena_bytes bytes, 8-byte aligned */
	uint32_t arena_bytes;
} ce_shared;

/* Fill the core-1 block (magic last) for a NULL-terminated codec table. */
void ce_rt_init(const ce_shared *shared, const ce_codec *const *codecs);

/* Handle one command or one decode call. Returns 0 when there was nothing to do. */
int ce_rt_poll(void);

/* Provided by the port. */
void ce_port_wait(void);   /* called in every wait loop; must let core 0 make progress */
void ce_port_notify(void); /* the core-1 block changed */

#endif /* CE_RUNTIME_H */
