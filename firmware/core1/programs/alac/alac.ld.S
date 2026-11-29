/*
 * alac.ld.S: budget of the ALAC program. The shared layout asserts it fits.
 *
 * ALAC takes the large rings again: 64 KiB of PCM is 114 ms at 192 kHz,
 * 24-bit stereo. Its stream pool (alac.c) is 61072 bytes of .bss and the
 * deepest scenario uses about 1 KiB of the stack.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#define CE_IN_RING_BYTES 0x10000
#define CE_OUT_RING_BYTES 0x10000
#define CE_STACK_SIZE 0x2000
#define CE_ARENA_SIZE 0
#include "core1.ld.S"
