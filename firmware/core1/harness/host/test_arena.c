/*
 * test_arena.c: ce_arena_alloc hands out 8-byte aligned blocks, returns NULL
 * when the arena is full, and every OPEN empties it.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

#include "ce_runtime.h"
#include "registry.h"

#define ARENA_BYTES 64

static int checks;
static int failures;

static void expect(int ok, const char *what)
{
	checks++;
	if (!ok) {
		printf("FAIL %s\n", what);
		failures++;
	}
}

void ce_port_wait(void)
{
	puts("FAIL core 1 waited: the test gives it no input");
	exit(1);
}

void ce_port_notify(void)
{
}

int main(void)
{
	static ce_host_block host;
	static union {
		ce_dsp_block block;
		uint8_t page[CE_BLOCK_SIZE];
	} dsp; /* the runtime keeps the EQ after the block, in its page */
	static uint8_t in_ring[CE_RING_MIN];
	static uint8_t out_ring[CE_RING_MIN];
	static _Alignas(8) uint8_t arena[ARENA_BYTES];
	const ce_shared shared = {&host, &dsp.block, in_ring, out_ring, arena, CE_RING_MIN, CE_RING_MIN, ARENA_BYTES};
	ce_rt_init(&shared, ce_host_codecs());

	uint8_t *a = ce_arena_alloc(5);
	uint8_t *b = ce_arena_alloc(8);
	expect(a == arena && b == arena + 8, "blocks are 8-byte aligned and in order");
	expect(ce_arena_alloc(ARENA_BYTES) == NULL, "a request larger than what is left fails");
	expect(ce_arena_alloc(ARENA_BYTES - 16) == arena + 16, "the rest can still be taken");
	expect(ce_arena_alloc(1) == NULL, "a full arena returns NULL");

	host.cmd = CE_CMD_OPEN;
	host.open_codec = CE_CODEC_WAV;
	host.open_size = 0;
	host.cmd_seq = 1;
	ce_rt_poll();
	expect(dsp.block.cmd_ack == 1 && dsp.block.cmd_status == CE_ERR_FORMAT, "OPEN of an empty input fails with FORMAT");
	expect(ce_arena_alloc(ARENA_BYTES) == arena, "OPEN empties the arena");

	printf("arena: %d/%d checks pass\n", checks - failures, checks);
	return failures != 0;
}
