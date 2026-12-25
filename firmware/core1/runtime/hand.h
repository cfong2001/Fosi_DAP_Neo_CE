/*
 * hand.h: work that core 0 lends core 1 for the time it would sleep. Only a
 * build with HAND=1 has it (firmware/build.sh --city). The Rust side, which
 * says how it works, is crates/plate/src/hand.rs.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#ifndef CE_HAND_H
#define CE_HAND_H

#include <stdint.h>

#include "ce_core1_abi.h"

/* Core 0's: the address to call, 0 for none, which Link::load leaves. */
#define CE_ASK_ENTRY (*(const volatile uint32_t *)(CE_HOST_BLOCK + 0x300))
/* Core 1's: where its code ends, and its data RAM that nothing uses. Before
 * the EQ's part of the page (eq.h), with four more words of the drawing's. */
#define CE_TOLD ((volatile uint32_t *)(CE_DSP_BLOCK + 0x60))

_Static_assert(CE_HOST_BYTES <= 0x300, "core 0's block and what it asks");
_Static_assert(CE_DSP_BYTES <= 0x60, "core 1's block and what it tells");

#endif
