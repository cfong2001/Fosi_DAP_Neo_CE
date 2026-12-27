/*
 * vorbis.ld.S: budget of the Vorbis program. The shared layout asserts it fits.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#ifdef CE_HAND
/* Leaves room for what the drawing takes (runtime/hand.h). */
#define CE_IN_RING_BYTES 0x4000
#else
#define CE_IN_RING_BYTES 0x10000
#endif
#define CE_OUT_RING_BYTES 0x10000
#define CE_STACK_SIZE 0x4000
#define CE_ARENA_SIZE 0
#include "core1.ld.S"
