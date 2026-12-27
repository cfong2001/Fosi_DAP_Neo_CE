/*
 * eq_band.S: one EQ band over a block of samples, in place (eq.h).
 *
 *   void ce_eq_band(int32_t *end, uint32_t n, const int32_t *coef, int32_t *h);
 *
 * The samples are the n words before `end`, n a multiple of 4, and `end`
 * is on a 1 KiB boundary, so the loop ends when the pointer's bits 4 to 9
 * are clear. coef is b0 b1 b2 a2: the band is an RBJ peak, so a1 is -b1 and
 * b1 x1 + a1 y1 is b1 (x1 - y1), exact since both are within 2^29. h holds
 * x1 x2 y1 y2 e1 e2 and is written back. For each sample, as eq.c's
 * band_any and dsp.rs's Dsp::sample:
 *
 *   acc = b0 x0 + b1 (x1 - y1) + b2 x2 + a2 y2 + (2 e1 - e2)    (64 bits)
 *   y   = acc >> 30, saturated to -2^29 .. 2^29 - 1
 *   e   = acc & (2^30 - 1)
 *
 * The 64-bit shift saturates in two steps: the high word first to 29
 * bits, which leaves every value that does not saturate as it was and puts
 * every one that does beyond 2^29 with its sign, then the result to 30.
 *
 * Registers: r0 the samples, r1-r4 b0 b1 b2 a2, r5:r6 the accumulator,
 * r7 r8 r9 the input history and the next input, r10 r11 the output
 * history, r12 and lr the remainders. Four samples a unit, two units a
 * loop; between units the roles are back where they started.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
	.syntax unified
	.cpu cortex-m3
	.thumb
	.text

/* One sample. x0 is the input (loaded by the caller of the macro), x1 x2
 * the history, y1 y2 the output history (y2 takes the result), e1 e2 the
 * remainders (e2 takes the new one). */
.macro mac x0, x1, x2, y1, y2, e1, e2, load=, pair=
	rsb	r5, \e2, \e1, lsl #1
	asr	r6, r5, #31
	smlal	r5, r6, r3, \x2
	.ifnb \load
	ldrd	\x2, \pair, [r0]
	.endif
	smlal	r5, r6, r1, \x0
	sub	\e2, \x1, \y1
	smlal	r5, r6, r2, \e2
	smlal	r5, r6, r4, \y2
	bic	\e2, r5, #0xC0000000
	lsr	r5, r5, #30
	ssat	r6, #29, r6
	orr	\y2, r5, r6, lsl #2
	ssat	\y2, #30, \y2
.endm

/* Four samples from the roles every unit starts and ends with: x1 in \a,
 * x2 in r8, \b free; y1 r10, y2 r11; e1 r12, e2 lr. */
.macro unit a, b
	/* x0 lands in r8 (over x2, used first), the next input in \b. */
	mac	r8, \a, r8, r10, r11, r12, lr, load=1, pair=\b
	mac	\b, r8, \a, r11, r10, lr, r12
	strd	r11, r10, [r0], #8
	mac	r8, \b, r8, r10, r11, r12, lr, load=1, pair=\a
	mac	\a, r8, \b, r11, r10, lr, r12
	strd	r11, r10, [r0], #8
.endm

	.global	ce_eq_band
	.type	ce_eq_band, %function
	.thumb_func
ce_eq_band:
	push	{r3-r11, lr}
	sub	r0, r0, r1, lsl #2
	tst	r1, #4
	ldm	r3, {r7, r8, r10, r11, r12, lr}
	ldm	r2, {r1-r4}
	bne	2f
1:	unit	r7, r9
2:	unit	r7, r9
	tst	r0, #0x3F0
	bne	1b
	ldr	r1, [sp]
	stm	r1, {r7, r8, r10, r11, r12, lr}
	pop	{r3-r11, pc}
	.size	ce_eq_band, . - ce_eq_band
