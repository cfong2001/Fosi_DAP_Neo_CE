/*
 * port_target.c: the runtime on core 1, at the fixed ABI addresses.
 *
 * Core 1 sleeps whenever it waits (ce_port_wait): in wfi with interrupts
 * masked, so a pending line wakes it and no handler runs. Two lines wake
 * it: A2B channel 0, which core 0 rings after a command, input, a hold and
 * its release, and its own SysTick every CE_WAKE_CLOCKS of its clock, which
 * covers the rest (PCM taken, the EQ): 1 ms at 480 MHz, 5 ms at 96 MHz,
 * against a PCM ring of a few hundred. A hold (ce_host_block.hold) keeps it
 * asleep at its next wait while core 0 changes the clocks.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#include "ce_runtime.h"
#include "mailbox.h"
#ifdef CE_HAND
#include "hand.h"
#endif

#define REG(address) (*(volatile uint32_t *)(address))
#define SYST_CSR REG(0xE000E010)
#define SYST_RVR REG(0xE000E014)
#define SYST_CVR REG(0xE000E018)
#define NVIC_ISER0 REG(0xE000E100)
#define NVIC_ICPR0 REG(0xE000E280)
#define SCB_ICSR REG(0xE000ED04)
#define ICSR_PENDSTCLR (1u << 25)
/* Enabled, pending its exception, counting the core's own clock. */
#define SYST_RUN 7u
#define MAILBOX(offset) REG(CE_MB_BASE + (offset))

extern const ce_codec *const ce_program_codecs[];
extern const ce_image_header ce_program_header;
extern uint8_t __ce_in_ring[];
extern uint8_t __ce_out_ring[];
extern uint8_t __ce_arena_start[];
extern uint8_t __ce_arena_end[];
#ifdef CE_HAND
extern uint8_t __ce_image_end[];
extern uint8_t __ce_stack_bottom[];
#endif

void ce_main(void);
void ce_port_sleep(void);

/* One sleep: until a kick or the next SysTick, then both cleared, the
 * mailbox's status before its NVIC line, since the line follows the status.
 * A kick that comes after the caller looked leaves the line pending, so
 * this wfi does not sleep and the caller looks again. The emulators stop at
 * its entry and take it as returning a millisecond later. */
__attribute__((noinline, aligned(4))) void ce_port_sleep(void)
{
	__asm__ volatile("wfi" ::: "memory");
	MAILBOX(CE_MB_A2B_STATUS) = CE_MB_CHANNEL0;
	NVIC_ICPR0 = 1u << CE_MB_A2B_IRQ;
	SCB_ICSR = ICSR_PENDSTCLR;
}

__attribute__((noinline)) void ce_port_wait(void)
{
	const volatile ce_host_block *host = (const volatile ce_host_block *)CE_HOST_BLOCK;
	volatile ce_dsp_block *dsp = (volatile ce_dsp_block *)CE_DSP_BLOCK;
	uint32_t hold = host->hold;
	if (hold != 0) {
		dsp->held = hold;
		while (host->hold == hold)
			ce_port_sleep();
		dsp->held = 0;
		return;
	}
#ifdef CE_HAND
	/* A piece of half a millisecond or so, and the caller looks again. */
	uint32_t entry = CE_ASK_ENTRY;
	if (entry != 0 && ((uint32_t(*)(void))entry)() != 0)
		return;
#endif
	ce_port_sleep();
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
#ifdef CE_HAND
	CE_TOLD[0] = (uint32_t)__ce_image_end;
	CE_TOLD[1] = (uint32_t)__ce_arena_end;
	CE_TOLD[2] = (uint32_t)__ce_stack_bottom;
#endif
	MAILBOX(CE_MB_A2B_INTEN) = CE_MB_CHANNEL0;
	NVIC_ISER0 = 1u << CE_MB_A2B_IRQ;
	SYST_RVR = CE_WAKE_CLOCKS - 1;
	SYST_CVR = 0;
	SYST_CSR = SYST_RUN;
	ce_mb_send(CE_MB_READY, CE_DSP_BLOCK);
	/* A hold stops it after the step under way, even while it has work. */
	for (;;)
		if (!ce_rt_poll() || shared.host->hold != 0)
			ce_port_wait();
}
