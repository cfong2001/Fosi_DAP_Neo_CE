/*
 * limit.c: a look-ahead peak limiter after the EQ, then TPDF dither and
 * rounding to the stream's depth (ABI.md "Limiter"). The model this code
 * must equal bit for bit is firmware/crates/playback/src/dsp.rs's Limiter.
 *
 * Samples come in at 24-bit scale from the EQ, up to 2^29. Each frame goes
 * into a line `look` frames long (rate / CE_LIM_RATE_DIV, 2 ms) and the
 * frame from `look` frames before comes out, times the gain (Q30). A frame
 * whose larger channel p is over the ceiling C needs a gain of at most
 * C / p by the time it leaves: if the gain the limiter is heading for (its
 * floor) is not that low already, the floor drops to it and the gain moves
 * down in a straight line, steep enough to get there within `look`
 * frames. The gain then holds until `look` + 1 frames after the last frame
 * over the ceiling, and comes back up by 1/2^release of its distance from
 * unity a frame (about 45 ms), to exactly unity once that step is less
 * than one. Both channels take the same gain. A signal that never passes
 * the ceiling keeps unity gain and leaves the line as it came.
 *
 * The output is rounded to the stream's depth with TPDF dither of one
 * least significant bit of that depth: the sum of two uniform values from
 * a xorshift32 generator, a step per sample. The ceilings leave the one
 * LSB the dither can add, so no sample reaches the saturation.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#include "limit.h"

#include "ce_core1_abi.h"

#define ONE (1 << 30)

#if defined(__arm__)
/* The program's line, from its linker script (core1.ld.S): __ce_lim_frames
 * frames, CE_LIM_FRAMES_MAX unless the program has less RAM. */
extern int32_t __ce_lim_line[][2];
extern char __ce_lim_frames[];
#define LINE __ce_lim_line
#define LINE_FRAMES ((uint32_t)(uintptr_t)__ce_lim_frames)
#else
static int32_t host_line[CE_LIM_FRAMES_MAX][2];
#define LINE host_line
#define LINE_FRAMES CE_LIM_FRAMES_MAX
#endif

static struct {
	uint32_t *page; /* gain (Q30), then the generator */
	int32_t floor;  /* where the gain is heading, Q30 */
	int32_t step;   /* its fall a frame */
	uint32_t hold;  /* frames before it may rise */
	uint32_t fill;  /* frames in the line */
	uint32_t at;    /* the line's oldest frame */
	uint32_t look;  /* the line's length */
	uint32_t release;
} lim;

void ce_lim_init(uint32_t *page)
{
	lim.page = page;
	if (page[0] == 0 || page[0] > ONE)
		page[0] = ONE;
	if (page[1] == 0)
		page[1] = CE_LIM_SEED;
	lim.floor = (int32_t)page[0];
	lim.step = 0;
	lim.hold = 0;
	lim.fill = 0;
	lim.at = 0;
}

void ce_lim_open(uint32_t rate)
{
	uint32_t look = rate / CE_LIM_RATE_DIV, most = LINE_FRAMES;
	look = look < most ? look : most;
	look = look > 0 ? look : 1;
	if (look != lim.look) {
		lim.fill = 0;
		lim.at = 0;
	}
	lim.look = look;
	lim.release = rate <= 48000 ? 11 : rate <= 96000 ? 12 : 13;
}

void ce_lim_reset(void)
{
	lim.page[0] = ONE;
	lim.page[1] = CE_LIM_SEED;
	lim.floor = ONE;
	lim.step = 0;
	lim.hold = 0;
	lim.fill = 0;
	lim.at = 0;
}

int ce_lim_idle(void)
{
	return lim.page[0] == ONE;
}

uint32_t ce_lim_held(void)
{
	return lim.fill;
}

/* A gain in Q30 under c * 2^30 / p for c < 2^23 < p <= 2^29, within
 * 2^-16 of it: p's top bits, rounded up, divide c in two steps of 8 bits. */
static int32_t lim_ratio(uint32_t c, uint32_t p)
{
	uint32_t n = c << 8, d = (p >> 6) + 1;
	uint32_t q1 = n / d, rem = n - q1 * d;
	uint32_t q2 = (rem << 8) / d;
	return (int32_t)((q1 << 16) + (q2 << 8));
}

static int32_t sat(int32_t v, int32_t bits)
{
	int32_t hi = (1 << (bits - 1)) - 1;
	return v > hi ? hi : v < -hi - 1 ? -hi - 1 : v;
}

/* One sample leaving the line: times the gain, dithered, rounded. */
static int32_t lim_out(int32_t x, int32_t g, uint32_t *seed, uint32_t bytes)
{
	/* Q8 of the 24-bit LSB; under 2^31 since the gain keeps x g under C 2^30. */
	int32_t v = (int32_t)(((int64_t)x * g) >> 22);
	uint32_t r = *seed;
	r ^= r << 13;
	r ^= r >> 17;
	r ^= r << 5;
	*seed = r;
	if (bytes == 2)
		return sat((v + (int32_t)(r >> 16) + (int32_t)(r & 0xFFFF) - 0xFFFF + 0x8000) >> 16, 16);
	return sat((v + (int32_t)(r >> 24) + (int32_t)(r >> 16 & 0xFF) - 0xFF + 0x80) >> 8, 24);
}

/* `n` frames through the line. With `in`, frame i comes from x[i] and the
 * frame leaving goes back to x[i]; without, silence goes in (a flush) and
 * the frame leaving goes to x[i - skip]. The first `skip` leave nothing.
 * At O3, GCC makes a loop for each depth and channel count: at -Os the
 * worst block took 66 instructions a sample, 5.3 % of core 1 at 192 kHz
 * stereo; at O3 55, 4.4 %, for 1,236 bytes more code. CE_LIM_SMALL (the
 * mp4 program, short of code room and at most 96 kHz) keeps -Os. */
#if defined(CE_LIM_SMALL)
__attribute__((noinline))
#else
__attribute__((noinline, optimize("O3")))
#endif
static void lim_frames(int32_t *x0, int32_t *x1, uint32_t n, uint32_t skip,
						 uint32_t bytes, uint32_t channels, int in)
{
	const uint32_t c = bytes == 2 ? CE_LIM_CEILING_16 : CE_LIM_CEILING_24;
	const uint32_t look = lim.look, release = lim.release, stereo = channels == 2;
	int32_t g = (int32_t)lim.page[0], floor = lim.floor, step = lim.step;
	uint32_t hold = lim.hold, at = lim.at, seed = lim.page[1];
	for (uint32_t i = 0; i < n; i++) {
		int32_t a = in ? x0[i] : 0, b = in && stereo ? x1[i] : 0;
		uint32_t pa = a < 0 ? -(uint32_t)a : (uint32_t)a, pb = b < 0 ? -(uint32_t)b : (uint32_t)b;
		uint32_t p = pa > pb ? pa : pb;
		if (p > c) {
			if ((int64_t)p * floor > (int64_t)c << 30) {
				int32_t r = lim_ratio(c, p);
				int32_t need = (int32_t)(((uint32_t)(g - r) + look - 1) / look);
				step = need > step ? need : step;
				floor = r;
			}
			hold = look + 1;
		}
		/* The gain for the frame leaving now. */
		if (g > floor) {
			g -= step;
			if (g <= floor) {
				g = floor;
				step = 0;
			}
		} else if (hold > 0) {
			hold--;
		} else if (g < ONE) {
			int32_t up = (ONE - g) >> release;
			g = up > 0 ? g + up : ONE;
			floor = g;
		}
		int32_t *slot = LINE[at];
		int32_t ya = slot[0], yb = slot[1];
		slot[0] = a;
		slot[1] = b;
		at = at + 1 == look ? 0 : at + 1;
		if (i < skip)
			continue;
		uint32_t o = in ? i : i - skip;
		x0[o] = lim_out(ya, g, &seed, bytes);
		if (stereo)
			x1[o] = lim_out(yb, g, &seed, bytes);
	}
	lim.page[0] = (uint32_t)g;
	lim.page[1] = seed;
	lim.floor = floor;
	lim.step = step;
	lim.hold = hold;
	lim.at = at;
}

uint32_t ce_lim_run(int32_t *x0, int32_t *x1, uint32_t n, uint32_t bytes, uint32_t channels)
{
	uint32_t skip = lim.look - lim.fill;
	skip = skip < n ? skip : n;
	lim.fill += skip;
	lim_frames(x0, x1, n, skip, bytes, channels, 1);
	return skip;
}

uint32_t ce_lim_flush(int32_t *x0, int32_t *x1, uint32_t bytes, uint32_t channels)
{
	uint32_t held = lim.fill;
	if (held == 0)
		return 0;
	lim_frames(x0, x1, lim.look, lim.look - held, bytes, channels, 0);
	/* What is left to do is the same after any reload: rise from here. */
	lim.fill = 0;
	lim.at = 0;
	lim.floor = (int32_t)lim.page[0];
	lim.step = 0;
	lim.hold = 0;
	return held;
}
