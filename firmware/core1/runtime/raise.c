/*
 * raise.c: a stream's rate raised by an integer factor, or by 3/2, through
 * a polyphase FIR (raise.h).
 *
 * Output n * up + p of the upsampled stream is the dot product of phase p
 * with the last `taps` input samples. With `down` 2, every other upsampled
 * sample is dropped and never computed. Each channel keeps its last `taps`
 * samples in a circle; the window is its two runs, oldest first.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#include <string.h>

#include "raise.h"
#include "raise_coefs.h"

#define TAPS_MAX CE_RAISE_TAPS_2

_Static_assert(CE_RAISE_TAPS_3 <= TAPS_MAX && CE_RAISE_TAPS_4 <= TAPS_MAX, "raise history too small");

static const struct {
	uint32_t rate;
	uint8_t up, down;
} factors[] = {
	{8000, 4, 1},  {11025, 4, 1}, {12000, 4, 1}, {16000, 2, 1},
	{22050, 2, 1}, {24000, 2, 1}, {64000, 3, 1}, {128000, 3, 2},
};

static struct {
	const int32_t *coefs; /* `up` phases of `taps` taps */
	uint32_t rate, up, down, taps, channels, bytes;
	uint32_t at;   /* where each history takes its next sample */
	uint32_t skip; /* upsampled samples to drop before the next output */
	int32_t history[2][TAPS_MAX];
} rs;

void ce_raise_factor(uint32_t rate, uint32_t *up, uint32_t *down)
{
	*up = *down = 0;
	for (uint32_t i = 0; i < sizeof factors / sizeof factors[0]; i++)
		if (factors[i].rate == rate) {
			*up = factors[i].up;
			*down = factors[i].down;
		}
}

void ce_raise_reset(uint32_t phase)
{
	memset(rs.history, 0, sizeof rs.history);
	rs.at = 0;
	rs.skip = phase;
}

void ce_raise_open(uint32_t rate, uint32_t channels, uint32_t bytes_per_sample, int follow)
{
	int same = rate == rs.rate && channels == rs.channels && bytes_per_sample == rs.bytes;
	ce_raise_factor(rate, &rs.up, &rs.down);
	rs.rate = rate;
	rs.channels = channels;
	rs.bytes = bytes_per_sample;
	if (rs.up == 2) {
		rs.coefs = &ce_raise_coefs_2[0][0];
		rs.taps = CE_RAISE_TAPS_2;
	} else if (rs.up == 3) {
		rs.coefs = &ce_raise_coefs_3[0][0];
		rs.taps = CE_RAISE_TAPS_3;
	} else {
		rs.coefs = &ce_raise_coefs_4[0][0];
		rs.taps = CE_RAISE_TAPS_4;
	}
	if (!(follow && same))
		ce_raise_reset(0);
}

static int32_t sample_in(const uint8_t *s)
{
	if (rs.bytes == 2)
		return (int32_t)(int16_t)(s[0] | s[1] << 8) * 256;
	return (int32_t)((uint32_t)s[0] << 8 | (uint32_t)s[1] << 16 | (uint32_t)s[2] << 24) >> 8;
}

static void sample_out(uint8_t *d, int64_t acc)
{
	/* Q30 taps on 24-bit samples; 16 bits drop 8 more. */
	uint32_t shift = rs.bytes == 2 ? 38 : 30;
	int32_t limit = rs.bytes == 2 ? 0x7FFF : 0x7FFFFF;
	int64_t v = (acc + ((int64_t)1 << (shift - 1))) >> shift;
	int32_t s = v > limit ? limit : v < -limit - 1 ? -limit - 1 : (int32_t)v;
	d[0] = (uint8_t)s;
	d[1] = (uint8_t)(s >> 8);
	if (rs.bytes == 3)
		d[2] = (uint8_t)(s >> 16);
}

uint32_t ce_raise_run(const uint8_t *src, uint32_t frames, uint8_t *dst)
{
	uint8_t *out = dst;
	uint32_t taps = rs.taps;
	for (uint32_t f = 0; f < frames; f++) {
		for (uint32_t c = 0; c < rs.channels; c++) {
			int32_t x = sample_in(src);
			src += rs.bytes;
			rs.history[c][rs.at] = x;
		}
		rs.at = rs.at + 1 == taps ? 0 : rs.at + 1;
		for (uint32_t p = 0; p < rs.up; p++) {
			if (rs.skip != 0) {
				rs.skip--;
				continue;
			}
			rs.skip = rs.down - 1;
			const int32_t *h = rs.coefs + p * taps;
			/* The oldest sample is at `at`, the one just taken before it. */
			uint32_t older = taps - rs.at;
			for (uint32_t c = 0; c < rs.channels; c++) {
				const int32_t *w = rs.history[c];
				int64_t acc = 0;
				for (uint32_t j = 0; j < older; j++)
					acc += (int64_t)h[j] * w[rs.at + j];
				for (uint32_t j = older; j < taps; j++)
					acc += (int64_t)h[j] * w[j - older];
				sample_out(out, acc);
				out += rs.bytes;
			}
		}
	}
	return (uint32_t)(out - dst) / (rs.bytes * rs.channels);
}
