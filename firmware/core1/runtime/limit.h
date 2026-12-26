/*
 * limit.h: the last stage of a filtered stream on core 1, after the EQ: a
 * look-ahead peak limiter, then TPDF dither and rounding to the stream's
 * depth (ABI.md "Limiter").
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#ifndef CE_LIMIT_H
#define CE_LIMIT_H

#include <stdint.h>

/* `page` is the two words after the EQ state's band count: the gain and
 * the generator, which run on across a program reload. */
void ce_lim_init(uint32_t *page);

/* A new stream at `rate`: the look-ahead and the release. A change of
 * look-ahead drops what the line holds. */
void ce_lim_open(uint32_t rate);

/* A segment from silence (CE_EQ_RESET): unity gain, the generator seeded,
 * nothing held. */
void ce_lim_reset(void);

/* 1 at unity gain: a bypass may follow once the line is out. */
int ce_lim_idle(void);

/* Frames in the line. */
uint32_t ce_lim_held(void);

/* `n` frames at 24-bit scale, in `x0` and `x1` (left and right; `x1` is
 * not read for mono), in place: the frames that leave the line, at the
 * output depth (`bytes` 2 or 3), dithered. Returns how many of the first
 * frames left nothing (the line was filling): those are not output. */
uint32_t ce_lim_run(int32_t *x0, int32_t *x1, uint32_t n, uint32_t bytes, uint32_t channels);

/* Every frame the line holds, out into the first ce_lim_held() places of
 * `x0` and `x1` as ce_lim_run gives them, with no new input; then the line
 * is empty. Returns the frames written. */
uint32_t ce_lim_flush(int32_t *x0, int32_t *x1, uint32_t bytes, uint32_t channels);

#endif /* CE_LIMIT_H */
