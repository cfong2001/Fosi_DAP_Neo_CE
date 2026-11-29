/*
 * libc.c: the four memory functions GCC may call in a -nostdlib build.
 * Built with -fno-tree-loop-distribute-patterns so that these loops are not
 * turned back into calls to themselves.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#include <stddef.h>
#include <stdint.h>
#include <string.h>

/* Cortex-M3 loads a word from any address (CCR.UNALIGN_TRP is 0 after reset),
 * so memcpy aligns the destination and loads source words as they come.
 * memset aligns the destination too and stores words. */
typedef uint32_t __attribute__((aligned(1), may_alias)) any_word;
typedef uint32_t __attribute__((may_alias)) word;

void *memcpy(void *dst, const void *src, size_t n)
{
	uint8_t *d = dst;
	const uint8_t *s = src;
	while (n > 0 && ((uintptr_t)d & 3) != 0) {
		*d++ = *s++;
		n--;
	}
	uint32_t *dw = (uint32_t *)(void *)d;
	const any_word *sw = (const any_word *)(const void *)s;
	for (; n >= 16; n -= 16) {
		dw[0] = sw[0];
		dw[1] = sw[1];
		dw[2] = sw[2];
		dw[3] = sw[3];
		dw += 4;
		sw += 4;
	}
	for (; n >= 4; n -= 4)
		*dw++ = *sw++;
	d = (uint8_t *)dw;
	s = (const uint8_t *)sw;
	while (n-- > 0)
		*d++ = *s++;
	return dst;
}

void *memmove(void *dst, const void *src, size_t n)
{
	uint8_t *d = dst;
	const uint8_t *s = src;
	if (d <= s || d >= s + n)
		return memcpy(dst, src, n);
	while (n-- > 0)
		d[n] = s[n];
	return dst;
}

void *memset(void *dst, int value, size_t n)
{
	uint8_t *d = dst;
	uint8_t byte = (uint8_t)value;
	while (n > 0 && ((uintptr_t)d & 3) != 0) {
		*d++ = byte;
		n--;
	}
	uint32_t fill = byte * 0x01010101u;
	word *dw = (word *)(void *)d;
	for (; n >= 16; n -= 16) {
		dw[0] = fill;
		dw[1] = fill;
		dw[2] = fill;
		dw[3] = fill;
		dw += 4;
	}
	for (; n >= 4; n -= 4)
		*dw++ = fill;
	d = (uint8_t *)dw;
	while (n-- > 0)
		*d++ = byte;
	return dst;
}

int memcmp(const void *a, const void *b, size_t n)
{
	const uint8_t *x = a;
	const uint8_t *y = b;
	for (size_t i = 0; i < n; i++)
		if (x[i] != y[i])
			return x[i] - y[i];
	return 0;
}
