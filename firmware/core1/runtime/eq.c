/*
 * eq.c: the gain stage and the EQ bands on core 1, in the fixed point core 0
 * designed them for (firmware/crates/playback/src/dsp.rs, whose Dsp is the
 * model this code must equal bit for bit).
 *
 * Samples run at 24-bit scale in an int32_t: 16-bit input is shifted up 8,
 * and every stage saturates at CE_EQ_LIMIT (2^29). The gain is Q4.28. Each
 * band is a Direct Form I biquad in Q2.30 whose input history is the
 * previous band's output history, with the remainders of its last two
 * shifts fed back with weights 2 and -1. The output rounds to the stream's
 * depth and saturates there.
 *
 * Block by band: a block's samples sit in one buffer per channel and pass
 * through each band in turn, so a band's coefficients and state stay in
 * registers for the whole block (eq_band.S). Since a band's input history
 * is the previous band's output history from before the block, it is kept
 * aside as each band starts.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#include <string.h>

#include "eq.h"

#define WORK_OFFSET 0x100
#define BUF_OFFSET 0x400
#define BUF_BYTES (CE_EQ_BLOCK * 4)
#define UNITY (1 << CE_EQ_GAIN_SHIFT)
#define MASK ((1u << CE_EQ_COEF_SHIFT) - 1)
/* Per channel: the first band's input history, then y1 y2 e1 e2 per band. */
#define STATE_WORDS (2 + 4 * CE_EQ_BANDS_MAX)

typedef struct eq_work {
	uint32_t seq;   /* eq_seq copied */
	uint32_t seg;   /* eq_seg of the parameters in use, 0 for none */
	int32_t gain;
	uint32_t bands;
	uint32_t fast;  /* every band has a1 == -b1: eq_band.S runs them */
	int32_t coef[CE_EQ_BANDS_MAX][CE_EQ_COEFS]; /* b0 b1 b2 a2 a1 */
} eq_work;

_Static_assert(WORK_OFFSET >= CE_DSP_BYTES && WORK_OFFSET + sizeof(eq_work) <= BUF_OFFSET, "EQ work fits");
_Static_assert(CE_DSP_BLOCK + BUF_OFFSET + 2 * BUF_BYTES <= CE_EQ_STATE, "EQ buffers fit");
_Static_assert(BUF_BYTES == 1024 && BUF_OFFSET % 1024 == 0, "eq_band.S ends a block on a 1 KiB boundary");

static struct {
	const volatile ce_host_block *host;
	eq_work *work;
	int32_t (*buf)[CE_EQ_BLOCK];
	int32_t (*state)[STATE_WORDS];
} eq;

static void barrier(void)
{
#if defined(__arm__)
	__asm__ volatile("dmb" ::: "memory");
#else
	__atomic_thread_fence(__ATOMIC_SEQ_CST);
#endif
}

void ce_eq_init(const volatile ce_host_block *host, volatile ce_dsp_block *page)
{
	uint8_t *base = (uint8_t *)(uintptr_t)page;
	eq.host = host;
	eq.work = (eq_work *)(void *)(base + WORK_OFFSET);
	eq.buf = (int32_t(*)[CE_EQ_BLOCK])(void *)(base + BUF_OFFSET);
	eq.state = (int32_t(*)[STATE_WORDS])(void *)(base + (CE_EQ_STATE - CE_DSP_BLOCK));
	memset(eq.work, 0, sizeof *eq.work);
}

int ce_eq_take(uint32_t seg)
{
	const volatile ce_host_block *host = eq.host;
	eq_work *w = eq.work;
	uint32_t seq = host->eq_seq;
	if (seq != w->seq && (seq & 1) == 0) {
		barrier();
		uint32_t at = host->eq_seg, flags = host->eq_flags, bands = host->eq_bands;
		int32_t gain = host->eq_gain;
		int32_t coef[CE_EQ_BANDS_MAX][CE_EQ_COEFS];
		bands = bands < CE_EQ_BANDS_MAX ? bands : CE_EQ_BANDS_MAX;
		for (uint32_t k = 0; k < bands; k++)
			for (uint32_t i = 0; i < CE_EQ_COEFS; i++)
				coef[k][i] = host->eq_coef[k * CE_EQ_COEFS + i];
		barrier();
		if (host->eq_seq == seq) {
			/* A whole copy: install it. */
			w->seq = seq;
			if (at != w->seg && (flags & CE_EQ_RESET))
				memset(eq.state, 0, 2 * sizeof eq.state[0]);
			w->seg = at;
			w->gain = gain;
			w->bands = bands;
			w->fast = 1;
			for (uint32_t k = 0; k < bands; k++) {
				const int32_t *c = coef[k];
				w->coef[k][0] = c[0];
				w->coef[k][1] = c[1];
				w->coef[k][2] = c[2];
				w->coef[k][3] = c[4];
				w->coef[k][4] = c[3];
				w->fast &= c[1] != INT32_MIN && c[3] == -c[1];
			}
		}
	}
	return w->seg == seg && seg != 0;
}

int ce_eq_bypass(void)
{
	return eq.work->bands == 0 && eq.work->gain == UNITY;
}

static int32_t eq_clamp(int64_t v, int32_t lo, int32_t hi)
{
	return v < lo ? lo : v > hi ? hi : (int32_t)v;
}

/* One band over `n` samples, any coefficients: dsp.rs's Dsp::sample. */
static void eq_band_any(int32_t *x, uint32_t n, const int32_t *c, int32_t *h)
{
	int32_t x1 = h[0], x2 = h[1], y1 = h[2], y2 = h[3], e1 = h[4], e2 = h[5];
	for (uint32_t i = 0; i < n; i++) {
		int32_t x0 = x[i];
		int64_t acc = (int64_t)c[0] * x0 + (int64_t)c[1] * x1 + (int64_t)c[2] * x2 + (int64_t)c[4] * y1 +
			      (int64_t)c[3] * y2 + (int64_t)(2 * e1 - e2);
		int32_t y = eq_clamp(acc >> CE_EQ_COEF_SHIFT, -CE_EQ_LIMIT, CE_EQ_LIMIT - 1);
		e2 = e1;
		e1 = (int32_t)((uint32_t)acc & MASK);
		x2 = x1;
		x1 = x0;
		y2 = y1;
		y1 = y;
		x[i] = y;
	}
	h[0] = x1;
	h[1] = x2;
	h[2] = y1;
	h[3] = y2;
	h[4] = e1;
	h[5] = e2;
}

#if !defined(__arm__)
/* The host has no eq_band.S: the same arithmetic in C. */
void ce_eq_band(int32_t *end, uint32_t n, const int32_t *coef, int32_t *h)
{
	const int32_t c[CE_EQ_COEFS] = {coef[0], coef[1], coef[2], coef[3], -coef[1]};
	eq_band_any(end - n, n, c, h);
}
#endif

/* The bands over channel `ch`'s `n` samples, which end its buffer. */
static void eq_cascade(uint32_t ch, uint32_t n)
{
	const eq_work *w = eq.work;
	int32_t *end = eq.buf[ch] + CE_EQ_BLOCK, *x = end - n;
	int32_t *st = eq.state[ch];
	uint32_t head = n % 4;
	if (w->bands == 0) {
		/* The first band's input history still follows the gain stage. */
		st[1] = n >= 2 ? end[-2] : st[0];
		st[0] = end[-1];
		return;
	}
	int32_t carry[2] = {st[0], st[1]};
	for (uint32_t k = 0; k < w->bands; k++) {
		int32_t *band = st + 2 + 4 * k;
		int32_t h[6] = {carry[0], carry[1], band[0], band[1], band[2], band[3]};
		carry[0] = band[0];
		carry[1] = band[1];
		/* The first n % 4 samples in C, the rest in eq_band.S. */
		uint32_t slow = w->fast ? head : n;
		if (slow)
			eq_band_any(x, slow, w->coef[k], h);
		if (n > slow)
			ce_eq_band(end, n - slow, w->coef[k], h);
		if (k == 0) {
			st[0] = h[0];
			st[1] = h[1];
		}
		band[0] = h[2];
		band[1] = h[3];
		band[2] = h[4];
		band[3] = h[5];
	}
}

#if defined(__ARM_FEATURE_SAT)
#include <arm_acle.h>
#define SAT(x, bits) __ssat((x), (bits))
#else
#define SAT(x, bits) eq_clamp((x), -(1 << ((bits) - 1)), (1 << ((bits) - 1)) - 1)
#endif

static int32_t le16(const uint8_t *s)
{
	int16_t v;
	__builtin_memcpy(&v, s, 2);
	return v;
}

/* Three bytes and the one after them: the caller owns all four. */
static int32_t le24(const uint8_t *s)
{
	uint32_t v;
	__builtin_memcpy(&v, s, 4);
	return (int32_t)(v << 8) >> 8;
}

/* The gain stage. Input is within 2^23 and the gain below 2^31, so the
 * product stays under 2^54 and the result under 2^26: nothing saturates. */
static int32_t gained(int32_t v, int32_t gain)
{
	return (int32_t)(((int64_t)v * gain + (1 << (CE_EQ_GAIN_SHIFT - 1))) >> CE_EQ_GAIN_SHIFT);
}

/* Channel `ch`'s samples, `stride` bytes apart, into its buffer at
 * 24-bit scale, through the gain stage. */
static void eq_load(uint32_t ch, const uint8_t *s, uint32_t frames, uint32_t bytes, uint32_t stride)
{
	int32_t *x = eq.buf[ch] + CE_EQ_BLOCK - frames;
	const int32_t gain = eq.work->gain;
	if (bytes == 2) {
		if (gain == UNITY)
			for (uint32_t i = 0; i < frames; i++, s += stride)
				x[i] = le16(s) * 256;
		else
			for (uint32_t i = 0; i < frames; i++, s += stride)
				x[i] = gained(le16(s) * 256, gain);
		return;
	}
	/* Words, but for the block's last sample, whose fourth byte may be past
	 * the codec's buffer. */
	uint32_t i = 0;
	if (gain == UNITY)
		for (; i + 1 < frames; i++, s += stride)
			x[i] = le24(s);
	else
		for (; i + 1 < frames; i++, s += stride)
			x[i] = gained(le24(s), gain);
	x[i] = gained((int32_t)((uint32_t)s[0] << 8 | (uint32_t)s[1] << 16 | (uint32_t)s[2] << 24) >> 8, gain);
}

/* Frames `from` to `to` of the buffers, at the stream's depth, to `d`. */
static void eq_store(uint8_t *d, uint32_t from, uint32_t to, uint32_t frames, uint32_t bytes, uint32_t channels)
{
	const int32_t *x0 = eq.buf[0] + CE_EQ_BLOCK - frames, *x1 = eq.buf[1] + CE_EQ_BLOCK - frames;
	if (bytes == 2 && channels == 2) {
		for (uint32_t i = from; i < to; i++, d += 4) {
			uint32_t w = (uint16_t)SAT((x0[i] + 128) >> 8, 16) | (uint32_t)SAT((x1[i] + 128) >> 8, 16) << 16;
			__builtin_memcpy(d, &w, 4);
		}
	} else if (bytes == 2) {
		for (uint32_t i = from; i < to; i++, d += 2) {
			int16_t h = (int16_t)SAT((x0[i] + 128) >> 8, 16);
			__builtin_memcpy(d, &h, 2);
		}
	} else if (channels == 2) {
		/* Left's three bytes and right's first as a word, then right's other two. */
		for (uint32_t i = from; i < to; i++, d += 6) {
			uint32_t left = (uint32_t)SAT(x0[i], 24), right = (uint32_t)SAT(x1[i], 24);
			uint32_t w = (left & 0xFFFFFF) | right << 24;
			uint16_t h = (uint16_t)(right >> 8);
			__builtin_memcpy(d, &w, 4);
			__builtin_memcpy(d + 4, &h, 2);
		}
	} else {
		for (uint32_t i = from; i < to; i++, d += 3) {
			uint32_t y = (uint32_t)SAT(x0[i], 24);
			uint16_t h = (uint16_t)y;
			__builtin_memcpy(d, &h, 2);
			d[2] = (uint8_t)(y >> 16);
		}
	}
}

void ce_eq_block(const uint8_t *src, uint32_t frames, uint32_t bytes, uint32_t channels, uint8_t *ring,
		 uint32_t ring_mask, uint32_t at)
{
	const uint32_t frame_bytes = bytes * channels;
	for (uint32_t ch = 0; ch < channels; ch++) {
		eq_load(ch, src + ch * bytes, frames, bytes, frame_bytes);
		eq_cascade(ch, frames);
	}
	/* Out to the ring: the frames before its end, one that may cross it,
	 * then the rest from its start. */
	uint32_t before = (ring_mask + 1 - at) / frame_bytes;
	before = before < frames ? before : frames;
	eq_store(ring + at, 0, before, frames, bytes, channels);
	if (before < frames) {
		uint8_t frame[6];
		at += before * frame_bytes;
		eq_store(frame, before, before + 1, frames, bytes, channels);
		for (uint32_t b = 0; b < frame_bytes; b++)
			ring[(at + b) & ring_mask] = frame[b];
		at = (at + frame_bytes) & ring_mask;
		eq_store(ring + at, before + 1, frames, frames, bytes, channels);
	}
}
