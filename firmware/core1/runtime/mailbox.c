/*
 * mailbox.c: B2A channel 0 of the Rockchip mailbox.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#include "mailbox.h"

#include "ce_core1_abi.h"

void ce_mb_send(uint32_t cmd, uint32_t data)
{
	volatile uint32_t *mb = (volatile uint32_t *)CE_MB_BASE;
	mb[CE_MB_B2A_CMD0 / 4] = cmd;
	mb[CE_MB_B2A_DAT0 / 4] = data;
}
