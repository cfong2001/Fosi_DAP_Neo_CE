/*
 * raise.h: raising a stream's rate to one the DAC takes (ABI.md "Raising").
 *
 * The DAC runs at 32, 44.1, 48, 88.2, 96, 176.4 and 192 kHz and nothing
 * under 32 kHz. A stream at 8, 11.025 or 12 kHz is raised 4 times, one at
 * 16, 22.05 or 24 kHz twice, one at 64 kHz 3 times and one at 128 kHz by
 * 3/2, each through a polyphase FIR (raise_coefs.h). Samples run at 24-bit
 * scale (16-bit input shifted up 8) and the output rounds to the stream's
 * depth, saturating.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#ifndef CE_RAISE_H
#define CE_RAISE_H

#include <stdint.h>

/* Input frames one ce_raise_run call takes at most. */
#define CE_RAISE_CHUNK 4
/* Output frames one ce_raise_run call gives at most. */
#define CE_RAISE_OUT_MAX (4 * CE_RAISE_CHUNK)

/* The factor `rate` is raised by: up / down, 0 / 0 for a rate that plays as
 * it is. */
void ce_raise_factor(uint32_t rate, uint32_t *up, uint32_t *down);

/* Starts raising a stream at `rate` (one ce_raise_factor raises). With
 * `follow`, a stream in the same format as the last one runs on from its
 * filter state, as one gapless stream; otherwise it starts from silence. */
void ce_raise_open(uint32_t rate, uint32_t channels, uint32_t bytes_per_sample, int follow);

/* After a seek: from silence, the first output `phase` upsampled samples
 * into the next input frame. */
void ce_raise_reset(uint32_t phase);

/* Raises `frames` (at most CE_RAISE_CHUNK) frames at `src` into `dst`;
 * returns the frames written. */
uint32_t ce_raise_run(const uint8_t *src, uint32_t frames, uint8_t *dst);

#endif /* CE_RAISE_H */
