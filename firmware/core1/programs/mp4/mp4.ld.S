/*
 * mp4.ld.S: budget of the MP4 program. The shared layout asserts it fits.
 *
 * FAAD2 decodes an AAC channel pair on the stack (channel_pair_element,
 * reconstruct_channel_pair, ifilter_bank and faad_imdct keep about 45 KiB of
 * locals between them; the deepest scenario uses 45936 bytes). Everything
 * else a stream needs comes from the 60 KiB MP4_POOL_BYTES pool in .bss,
 * which AAC and ALAC share. Stack and .bss leave about 5 KiB of program RAM.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#define CE_IN_RING_BYTES 0x10000
#define CE_OUT_RING_BYTES 0x10000
#define CE_STACK_SIZE 0xD000
#define CE_ARENA_SIZE 0
#include "core1.ld.S"
