/*
 * eq.c: the gain stage and the EQ bands on core 1, in the fixed point core 0
 * designed them for (firmware/crates/playback/src/dsp.rs, whose Dsp is the
 * model this code must equal bit for bit).
 *
 * Samples run at 24-bit scale in an int32_t: 16-bit input is shifted up 8,
 * and every stage saturates at CE_EQ_LIMIT (2^29). The gain is Q4.28. Each
 * band is a Direct Form I biquad in Q2.30 whose input history is the
 * previous band's output history, with the remainders of its last two
 * shifts fed back with weights 2 and -1. The limiter then rounds the output
 * to the stream's depth with dither (limit.c).
 *
 * Block by band: a block's samples sit in one buffer per channel and pass
 * through each band in turn, so a band's coefficients and state stay in
 * registers for the whole block (eq_band.S). Since a band's input history
 * is the previous band's output history from before the block, it is kept
 * aside as each band starts.
 *
 * A change within a segment that has passed audio crossfades (before
 * that, as at a segment's start, it is installed outright): the parameters it replaces and a
 * copy of the filter state run on beside the new ones, and the output
 * moves from the old chain's to the new one's over 2^CE_EQ_FADE_SHIFT
 * frames, after eq_warm frames (CE_EQ_FADE_WARM unless core 0 asks) in which
 * the new chain settles unheard: a Direct Form I band with poles near 1
 * started from another filter's state rings for tens of milliseconds. A
 * change published while the new chain settles replaces it; one published
 * during the crossfade waits for it to end. A band
 * that starts running takes the input history as its output history, as
 * if it had passed the signal all along, and the bypass keeps that
 * history current.
 *
 * The crossfeed follows, on both channels at once: the side, half of left
 * less right, through a one-pole low-pass, times the strength, off the left
 * and onto the right. So each ear hears some of the other channel's low
 * frequencies, a little late as the low-pass delays them, the sum of the
 * channels is as it was, and mono passes as given.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#include <string.h>

#include "eq.h"
#include "limit.h"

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

typedef struct xf_state {
	int32_t level; /* the strength in use, Q16 */
	int32_t side;  /* the low-passed side, at 24-bit scale */
	int32_t rest;  /* the remainder of its last shift */
} xf_state;

_Static_assert(WORK_OFFSET >= CE_DSP_BYTES && CE_DSP_BLOCK + WORK_OFFSET + sizeof(eq_work) <= CE_XF_STATE, "EQ work fits");
_Static_assert(sizeof(xf_state) <= CE_XF_STATE_BYTES, "the crossfeed's state fits");
_Static_assert(CE_DSP_BLOCK + BUF_OFFSET + 2 * BUF_BYTES <= CE_EQ_STATE, "EQ buffers fit");
_Static_assert((2 * STATE_WORDS + 3) * 4 <= CE_EQ_STATE_BYTES, "the state keeps its band count and the limiter's two words");
_Static_assert(BUF_BYTES == 1024 && BUF_OFFSET % 1024 == 0, "eq_band.S ends a block on a 1 KiB boundary");

static struct {
	const volatile ce_host_block *host;
	eq_work *work;
	int32_t (*buf)[CE_EQ_BLOCK];
	int32_t (*state)[STATE_WORDS];
	uint32_t *live; /* the bands the state was last run with */
	uint32_t fading; /* a crossfade runs */
	uint32_t fade_at; /* its frames so far */
	uint32_t warm; /* its frames before the output moves */
	xf_state *xf;
	int32_t xf_want; /* the strength core 0 asks for */
	int32_t xf_corner; /* the low-pass's coefficient, Q16; 0 for mono */
	uint32_t ran; /* the segment has passed audio */
} eq;

#define FADE_FRAMES (1u << CE_EQ_FADE_SHIFT)

/* What a crossfade leaves: the old parameters and their filter state. */
static eq_work old_work;
static int32_t old_state[2][STATE_WORDS];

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
	eq.xf = (xf_state *)(void *)(base + (CE_XF_STATE - CE_DSP_BLOCK));
	eq.live = (uint32_t *)(void *)(eq.state[2]);
	eq.fading = 0;
	memset(eq.work, 0, sizeof *eq.work);
	ce_lim_init(eq.live + 1);
}

void ce_eq_open(uint32_t rate, uint32_t channels)
{
	eq.xf_corner = channels == 2 ? (int32_t)(((uint32_t)CE_XF_CORNER << CE_XF_SHIFT) / (rate + CE_XF_CORNER)) : 0;
}

/* Bands `from` to `to` start running: their output history is the input
 * history, as if they had passed the signal. */
static void eq_warm(uint32_t from, uint32_t to)
{
	for (uint32_t ch = 0; ch < 2; ch++) {
		int32_t *st = eq.state[ch];
		for (uint32_t k = from; k < to; k++) {
			int32_t *band = st + 2 + 4 * k;
			band[0] = st[0];
			band[1] = st[1];
			band[2] = 0;
			band[3] = 0;
		}
	}
}

int ce_eq_take(uint32_t seg)
{
	const volatile ce_host_block *host = eq.host;
	eq_work *w = eq.work;
	uint32_t seq = host->eq_seq;
	/* A change within the segment waits out a crossfade's ramp. */
	int ramp = eq.fading && eq.fade_at >= eq.warm && host->eq_seg == w->seg;
	if (!ramp && seq != w->seq && (seq & 1) == 0) {
		barrier();
		uint32_t at = host->eq_seg, flags = host->eq_flags, bands = host->eq_bands, warm = host->eq_warm;
		uint32_t level = host->xf_level;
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
			eq.xf_want = level < 1u << CE_XF_SHIFT ? (int32_t)level : 1 << CE_XF_SHIFT;
			/* The bands the state ran with, which a reload keeps. */
			uint32_t had = *eq.live;
			if (at != w->seg)
				eq.ran = 0;
			if (at == w->seg && at != 0 && eq.ran) {
				/* A change within the segment: crossfade from what
				 * plays, which a change still settling replaces. */
				const eq_work *heard = eq.fading ? &old_work : w;
				int same = gain == heard->gain && bands == heard->bands;
				for (uint32_t k = 0; same && k < bands; k++)
					same = coef[k][0] == heard->coef[k][0] && coef[k][1] == heard->coef[k][1] &&
					       coef[k][2] == heard->coef[k][2] && coef[k][4] == heard->coef[k][3] &&
					       coef[k][3] == heard->coef[k][4];
				if (eq.fading) {
					/* Back to what plays, the settling chain dropped. */
					*w = old_work;
					w->seq = seq;
					memcpy(eq.state, old_state, sizeof old_state);
					eq.fading = 0;
					had = w->bands;
				}
				if (same)
					return 1;
				old_work = *w;
				memcpy(old_state, eq.state, sizeof old_state);
				eq.fading = 1;
				eq.fade_at = 0;
				eq.warm = warm ? warm : CE_EQ_FADE_WARM;
			} else {
				/* A new segment, or none heard yet: outright. */
				eq.fading = 0;
				if (at != w->seg && (flags & CE_EQ_RESET)) {
					memset(eq.state, 0, 2 * sizeof eq.state[0]);
					had = bands;
					ce_lim_reset();
					*eq.xf = (xf_state){eq.xf_want, 0, 0};
				}
			}
			if (bands > had)
				eq_warm(had, bands);
			*eq.live = bands;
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

/* The crossfeed has nothing to do: mono, or none asked for and none left. */
static int xf_idle(void)
{
	return eq.xf_corner == 0 || (eq.xf_want | eq.xf->level) == 0;
}

int ce_eq_bypass(void)
{
	return !eq.fading && xf_idle() && eq.work->bands == 0 && eq.work->gain == UNITY && ce_lim_idle();
}

uint32_t ce_eq_held(void)
{
	return ce_lim_held();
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

/* The bands of `w` with state `st` over the `n` samples that end `buf`. */
static void eq_cascade(const eq_work *w, int32_t *st, int32_t *buf, uint32_t n)
{
	int32_t *end = buf + CE_EQ_BLOCK, *x = end - n;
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

void ce_eq_follow(const uint8_t *src, uint32_t frames, uint32_t bytes, uint32_t channels)
{
	eq.ran = 1;
	if (frames < 2)
		return;
	const uint32_t frame_bytes = bytes * channels;
	for (uint32_t ch = 0; ch < channels; ch++) {
		int32_t *st = eq.state[ch];
		for (uint32_t i = 0; i < 2; i++) {
			const uint8_t *s = src + (frames - 1 - i) * frame_bytes + ch * bytes;
			st[i] = bytes == 2 ? le16(s) * 256
					   : (int32_t)((uint32_t)s[0] << 8 | (uint32_t)s[1] << 16 | (uint32_t)s[2] << 24) >> 8;
		}
	}
}

/* The gain stage. Input is within 2^23 and the gain below 2^31, so the
 * product stays under 2^54 and the result under 2^26: nothing saturates. */
static int32_t gained(int32_t v, int32_t gain)
{
	return (int32_t)(((int64_t)v * gain + (1 << (CE_EQ_GAIN_SHIFT - 1))) >> CE_EQ_GAIN_SHIFT);
}

/* A channel's samples, `stride` bytes apart, into the end of `buf` at
 * 24-bit scale, through the gain stage. */
static void eq_load(int32_t *buf, const uint8_t *s, uint32_t frames, uint32_t bytes, uint32_t stride, int32_t gain)
{
	int32_t *x = buf + CE_EQ_BLOCK - frames;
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

/* Frames `from` to `to` of the buffers, already at the stream's depth, to `d`. */
static void eq_store(uint8_t *d, uint32_t from, uint32_t to, uint32_t frames, uint32_t bytes, uint32_t channels)
{
	const int32_t *x0 = eq.buf[0] + CE_EQ_BLOCK - frames, *x1 = eq.buf[1] + CE_EQ_BLOCK - frames;
	if (bytes == 2 && channels == 2) {
		for (uint32_t i = from; i < to; i++, d += 4) {
			uint32_t w = (uint16_t)SAT(x0[i], 16) | (uint32_t)SAT(x1[i], 16) << 16;
			__builtin_memcpy(d, &w, 4);
		}
	} else if (bytes == 2) {
		for (uint32_t i = from; i < to; i++, d += 2) {
			int16_t h = (int16_t)SAT(x0[i], 16);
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

/* The crossfade over the `n` samples that end `buf`, the new chain's, with
 * the old chain's at the end of `old`: none of the new for eq.warm frames,
 * then a straight line to all of it. */
static void eq_mix(int32_t *buf, const int32_t *old, uint32_t n)
{
	int32_t *x = buf + CE_EQ_BLOCK - n;
	const int32_t *o = old + CE_EQ_BLOCK - n;
	for (uint32_t i = 0; i < n; i++) {
		uint32_t t = eq.fade_at + i;
		int64_t r = t < eq.warm ? 0
			    : t - eq.warm >= FADE_FRAMES ? 1 << 16 : (int64_t)(t - eq.warm) << (16 - CE_EQ_FADE_SHIFT);
		x[i] = o[i] + (int32_t)(((int64_t)(x[i] - o[i]) * r) >> 16);
	}
}

/* `n` bytes between `buf` and the ring at `at`, either way. */
static void eq_ring_copy(uint8_t *ring, uint32_t ring_mask, uint32_t at, uint8_t *buf, uint32_t n, int to_ring)
{
	for (uint32_t i = 0; i < n; i++) {
		uint8_t *r = ring + ((at + i) & ring_mask);
		if (to_ring)
			*r = buf[i];
		else
			buf[i] = *r;
	}
}

/* Frames `from` to `frames` of the buffers' last `frames` out to the ring
 * at `at`: those before its end, one that may cross it, then the rest from
 * its start. Returns the bytes written. */
static uint32_t eq_out(uint32_t from, uint32_t frames, uint32_t bytes, uint32_t channels, uint8_t *ring,
		       uint32_t ring_mask, uint32_t at)
{
	const uint32_t frame_bytes = bytes * channels;
	uint32_t before = (ring_mask + 1 - at) / frame_bytes + from;
	before = before < frames ? before : frames;
	eq_store(ring + at, from, before, frames, bytes, channels);
	if (before < frames) {
		uint8_t frame[6];
		at += (before - from) * frame_bytes;
		eq_store(frame, before, before + 1, frames, bytes, channels);
		for (uint32_t b = 0; b < frame_bytes; b++)
			ring[(at + b) & ring_mask] = frame[b];
		at = (at + frame_bytes) & ring_mask;
		eq_store(ring + at, before + 1, frames, frames, bytes, channels);
	}
	return (frames - from) * frame_bytes;
}

/* The crossfeed over `n` frames in place; dsp.rs's Crossfeed::frame. */
static void xf_run(int32_t *x0, int32_t *x1, uint32_t n)
{
	const int32_t corner = eq.xf_corner, want = eq.xf_want;
	int32_t level = eq.xf->level, side = eq.xf->side;
	uint32_t rest = (uint32_t)eq.xf->rest;
	for (uint32_t i = 0; i < n && (level | want) != 0; i++) {
		int32_t left = x0[i], right = x1[i];
		if (level != want) {
			int32_t gap = want - level;
			level += gap > CE_XF_STEP ? CE_XF_STEP : gap < -CE_XF_STEP ? -CE_XF_STEP : gap;
		}
		int64_t acc = (int64_t)(((left - right) >> 1) - side) * corner + rest;
		side += (int32_t)(acc >> CE_XF_SHIFT);
		rest = (uint32_t)acc & ((1u << CE_XF_SHIFT) - 1);
		int32_t cross = (int32_t)(((int64_t)side * level) >> CE_XF_SHIFT);
		x0[i] = SAT(left - cross, 30);
		x1[i] = SAT(right + cross, 30);
	}
	/* Once off it forgets, so it starts again from silence. */
	*eq.xf = (level | want) != 0 ? (xf_state){level, side, (int32_t)rest} : (xf_state){0, 0, 0};
}

uint32_t ce_eq_block(const uint8_t *src, uint32_t frames, uint32_t bytes, uint32_t channels, uint8_t *ring,
		     uint32_t ring_mask, uint32_t at)
{
	const uint32_t frame_bytes = bytes * channels;
	eq.ran = 1;
	for (uint32_t ch = 0; ch < channels; ch++) {
		const uint8_t *s = src + ch * bytes;
		if (eq.fading) {
			/* The old chain runs in the other channel's buffer. The
			 * first channel's output waits meanwhile where the block
			 * goes in the ring: a stereo frame takes at least 4 bytes. */
			int32_t *other = eq.buf[ch ^ 1];
			uint8_t *aside = (uint8_t *)(other + CE_EQ_BLOCK - frames);
			if (ch == 1)
				eq_ring_copy(ring, ring_mask, at, aside, frames * 4, 1);
			eq_load(other, s, frames, bytes, frame_bytes, old_work.gain);
			eq_cascade(&old_work, old_state[ch], other, frames);
			eq_load(eq.buf[ch], s, frames, bytes, frame_bytes, eq.work->gain);
			eq_cascade(eq.work, eq.state[ch], eq.buf[ch], frames);
			eq_mix(eq.buf[ch], other, frames);
			if (ch == 1)
				eq_ring_copy(ring, ring_mask, at, aside, frames * 4, 0);
		} else {
			eq_load(eq.buf[ch], s, frames, bytes, frame_bytes, eq.work->gain);
			eq_cascade(eq.work, eq.state[ch], eq.buf[ch], frames);
		}
	}
	if (eq.fading) {
		eq.fade_at += frames;
		eq.fading = eq.fade_at < eq.warm + FADE_FRAMES;
	}
	int32_t *x0 = eq.buf[0] + CE_EQ_BLOCK - frames, *x1 = eq.buf[1] + CE_EQ_BLOCK - frames;
	if (!xf_idle())
		xf_run(x0, x1, frames);
	uint32_t skip = ce_lim_run(x0, x1, frames, bytes, channels);
	return eq_out(skip, frames, bytes, channels, ring, ring_mask, at);
}

uint32_t ce_eq_flush(uint32_t bytes, uint32_t channels, uint8_t *ring, uint32_t ring_mask, uint32_t at)
{
	uint32_t held = ce_lim_held();
	int32_t *x0 = eq.buf[0] + CE_EQ_BLOCK - held, *x1 = eq.buf[1] + CE_EQ_BLOCK - held;
	ce_lim_flush(x0, x1, bytes, channels);
	return eq_out(0, held, bytes, channels, ring, ring_mask, at);
}
