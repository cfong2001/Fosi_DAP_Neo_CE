/*
 * mailbox.h: core 1's side of the Rockchip mailbox at CE_MB_BASE.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#ifndef CE_MAILBOX_H
#define CE_MAILBOX_H

#include <stdint.h>

/* Ring core 0's B2A channel-0 doorbell: command word, then data word. */
void ce_mb_send(uint32_t cmd, uint32_t data);

#endif /* CE_MAILBOX_H */
