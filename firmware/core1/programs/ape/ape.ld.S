/*
 * ape.ld.S: budget of the Monkey's Audio program. The shared layout asserts
 * it fits.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#define CE_IN_RING_BYTES 0x10000
#define CE_OUT_RING_BYTES 0x10000
#define CE_STACK_SIZE 0x1000
#define CE_ARENA_SIZE 0
#include "core1.ld.S"
