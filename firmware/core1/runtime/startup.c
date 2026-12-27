/*
 * startup.c: core-1 boot vector table, reset and fault handlers. Core 1
 * leaves reset with its image at address 0, the low alias of CE_CODE_LOAD.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#include <stdint.h>

#include "ce_core1_abi.h"
#include "mailbox.h"

#define SCB_VTOR 0xE000ED08

typedef void (*ce_vector)(void);

extern uint32_t __ce_stack_top[];
extern uint32_t __ce_data_load[];
extern uint32_t __ce_data_start[];
extern uint32_t __ce_data_end[];
extern uint32_t __ce_bss_start[];
extern uint32_t __ce_bss_end[];

void ce_reset(void);
void ce_fault_entry(void);
void ce_fault(const uint32_t *frame);
void ce_main(void);

__attribute__((section(".ce_vectors"), used)) static const ce_vector vectors[16] = {
	(ce_vector)(uintptr_t)__ce_stack_top,
	ce_reset,
	ce_fault_entry, /* NMI */
	ce_fault_entry, /* HardFault */
	ce_fault_entry, /* MemManage */
	ce_fault_entry, /* BusFault */
	ce_fault_entry, /* UsageFault */
	0, 0, 0, 0,
	ce_fault_entry, /* SVCall */
	ce_fault_entry, /* DebugMonitor */
	0,
	ce_fault_entry, /* PendSV */
	ce_fault_entry, /* SysTick */
};

void ce_reset(void)
{
	__asm__ volatile("cpsid i" ::: "memory");
	*(volatile uint32_t *)SCB_VTOR = CE_CODE_EXEC;
	const uint32_t *src = __ce_data_load;
	for (uint32_t *dst = __ce_data_start; dst < __ce_data_end; dst++)
		*dst = *src++;
	for (uint32_t *dst = __ce_bss_start; dst < __ce_bss_end; dst++)
		*dst = 0;
	ce_main();
	for (;;) {
	}
}

__attribute__((naked)) void ce_fault_entry(void)
{
	__asm__ volatile("mrs r0, msp\n\tb ce_fault\n");
}

void ce_fault(const uint32_t *frame)
{
	volatile ce_dsp_block *dsp = (volatile ce_dsp_block *)CE_DSP_BLOCK;
	dsp->fault_pc = frame[6];
	dsp->state = CE_STATE_FAULT;
	__asm__ volatile("dmb" ::: "memory");
	ce_mb_send(CE_MB_EVENT, dsp->cmd_ack);
	for (;;)
		__asm__ volatile("wfi");
}
