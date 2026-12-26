/*
 * eq.h: the EQ core 0 hands to core 1 (ABI.md "EQ"), as the runtime uses it.
 *
 * Core 1's page (CE_DSP_BLOCK, 4 KiB) holds the core-1 block, then the EQ:
 *   +0x100  the parameters in use, copied from the core-0 block
 *   +0x3F0  the crossfeed's state (CE_XF_STATE), which outlives a reload
 *   +0x400  two 1 KiB sample buffers, one per channel
 *   +0xC00  the filter state (CE_EQ_STATE), which outlives a reload
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#ifndef CE_EQ_H
#define CE_EQ_H

#include <stdint.h>

#include "ce_core1_abi.h"

/* Frames one ce_eq_block call filters at most: one buffer. */
#define CE_EQ_BLOCK 256

/* `page` is core 1's page, the core-1 block at its start. */
void ce_eq_init(const volatile ce_host_block *host, volatile ce_dsp_block *page);

/* A stream opened: the crossfeed's corner at its rate, and none for mono. */
void ce_eq_open(uint32_t rate, uint32_t channels);

/* Takes the parameters core 0 has published, if they changed. 1 when those
 * in use are for segment `seg`; the first time for a segment, applies its
 * CE_EQ_RESET. */
int ce_eq_take(uint32_t seg);

/* 1 when the parameters in use change nothing: no bands, unity gain, no
 * crossfade, no crossfeed and the limiter at unity gain. Frames the limiter still holds
 * (ce_eq_held) go out with ce_eq_flush before the bypass passes more. */
int ce_eq_bypass(void);

/* Frames the limiter holds. */
uint32_t ce_eq_held(void);

/* The limiter's frames out to the ring at `at`, as ce_eq_block writes
 * them. Returns the bytes written, ce_eq_held() frames. */
uint32_t ce_eq_flush(uint32_t bytes, uint32_t channels, uint8_t *ring, uint32_t ring_mask, uint32_t at);

/* The bypass passed `frames` frames of `src`: the first band's input history
 * follows them, so bands that start later start from the signal. */
void ce_eq_follow(const uint8_t *src, uint32_t frames, uint32_t bytes, uint32_t channels);

/* Filters `frames` (1 to CE_EQ_BLOCK) frames of `src`, `bytes` (2 or 3) a
 * sample and `channels` (1 or 2) a frame, through the limiter into the ring
 * of `ring_mask + 1` bytes at offset `at`. Returns the bytes written: fewer
 * than the frames given while the limiter's line fills. */
uint32_t ce_eq_block(const uint8_t *src, uint32_t frames, uint32_t bytes, uint32_t channels, uint8_t *ring,
		 uint32_t ring_mask, uint32_t at);

/* One band over the `n` samples before `end`, in place, n a multiple of 4
 * and `end` on a 1 KiB boundary. `coef` is b0 b1 b2 a2 (a1 is -b1), `h` is
 * x1 x2 y1 y2 e1 e2 before and after. eq_band.S on core 1. */
void ce_eq_band(int32_t *end, uint32_t n, const int32_t *coef, int32_t *h);

#endif /* CE_EQ_H */
