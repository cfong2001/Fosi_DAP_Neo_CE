/*
 * wma.ld.S: budget of the WMA program. The shared layout asserts it fits.
 *
 * libwma keeps everything in .bss: its context (50 KiB, the bit reservoir
 * and exponents among it), the coefficient, overlap and IMDCT buffers
 * (64 KiB), the MDCT windows (16 KiB), the VLC tables (45 KiB) and the
 * VLC builder's work buffer (9 KiB). With wma.c's 16 KiB superframe buffer
 * that is 200.5 KiB; its noise table (32 KiB, patch 0001) and the other
 * tables stay in the image. The deepest scenario uses 840 bytes of the
 * stack. The 8 KiB input ring is 200 ms at 320 kbit/s, the 32 KiB PCM ring
 * 124 ms at 44.1 kHz in 24-bit stereo.
 *
 * The limiter's line holds 96 frames, 2 ms at 48 kHz, the highest rate
 * WMA plays.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#define CE_IN_RING_BYTES 0x2000
#define CE_OUT_RING_BYTES 0x8000
#define CE_STACK_SIZE 0x1000
#define CE_ARENA_SIZE 0
#define CE_LIM_FRAMES 96
#include "core1.ld.S"
