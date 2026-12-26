/*
 * mp3.ld.S: budget of the MP3 program. The shared layout asserts it fits.
 * libmad's Layer III decoder keeps its 4.5 KiB spectrum on the stack.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#define CE_IN_RING_BYTES 0x10000
#define CE_OUT_RING_BYTES 0x10000
#define CE_STACK_SIZE 0x3000
#define CE_ARENA_SIZE 0
#include "core1.ld.S"
