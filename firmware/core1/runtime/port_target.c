/*
 * port_target.c: the runtime on core 1, at the fixed ABI addresses.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#include "ce_runtime.h"
#include "mailbox.h"

extern const ce_codec *const ce_program_codecs[];
extern const ce_image_header ce_program_header;
extern uint8_t __ce_in_ring[];
extern uint8_t __ce_out_ring[];
extern uint8_t __ce_arena_start[];
extern uint8_t __ce_arena_end[];

void ce_main(void);

__attribute__((noinline)) void ce_port_wait(void)
{
	__asm__ volatile("" ::: "memory");
}

void ce_port_notify(void)
{
	ce_mb_send(CE_MB_EVENT, ((volatile ce_dsp_block *)CE_DSP_BLOCK)->cmd_ack);
}

void ce_main(void)
{
	const ce_shared shared = {
		.host = (const volatile ce_host_block *)CE_HOST_BLOCK,
		.dsp = (volatile ce_dsp_block *)CE_DSP_BLOCK,
		.in_ring = __ce_in_ring,
		.out_ring = __ce_out_ring,
		.arena = __ce_arena_start,
		.in_ring_bytes = ce_program_header.in_ring_bytes,
		.out_ring_bytes = ce_program_header.out_ring_bytes,
		.arena_bytes = (uint32_t)(__ce_arena_end - __ce_arena_start),
	};
	ce_rt_init(&shared, ce_program_codecs);
	ce_mb_send(CE_MB_READY, CE_DSP_BLOCK);
	for (;;)
		if (!ce_rt_poll())
			ce_port_wait();
}
