/*
 * mp4.ld.S: budget of the MP4 program. The shared layout asserts it fits.
 *
 * HE-AAC takes smaller rings for 200 KiB of RAM. FAAD2's SBR and PS keep
 * their working set on the stack once the AAC element has left it (patch
 * 0007): the deepest scenario uses about 46.5 KiB of the 52, and AAC-LC's
 * channel pair 45936 bytes. Everything else a stream needs comes from the
 * 143 KiB stream pool in .bss (aac.c); HE-AAC v2 takes 144328 bytes of it.
 * Stack, pool and the rest of .bss fill RAM.
 *
 * The limiter's line holds 128 frames (1 KiB, from the pool), 1.3 ms at
 * 96 kHz, the highest rate AAC plays here but for 64 kHz raised to 192.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#define CE_IN_RING_BYTES 0x4000
#define CE_OUT_RING_BYTES 0x8000
#define CE_STACK_SIZE 0xD000
#define CE_ARENA_SIZE 0
#define CE_LIM_FRAMES 128
#ifdef CE_HAND
/* SBR and PS last, and nothing for core 0 until an AAC-LC stream lends what
 * only they use (aac.c, lend). */
#define CE_LAST_FILES *ps_dec.o *ps_syntax.o *sbr_*.o
#define CE_TOLD_TO 0
#endif
#include "core1.ld.S"
