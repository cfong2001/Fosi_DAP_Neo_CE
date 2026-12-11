/*
 * codeclib.h: what libwma takes from Rockbox's codec library (MDCT and
 * av_log2), for the core-1 build. Not Rockbox's file.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#ifndef WMA_COMPAT_CODECLIB_H
#define WMA_COMPAT_CODECLIB_H

#include "codecs.h"
#include "mdct.h"
#include "fft.h"

void ff_imdct_half(unsigned int nbits, int32_t *output, const int32_t *input);
void ff_imdct_calc(unsigned int nbits, int32_t *output, const int32_t *input);
void ff_fft_calc_c(int nbits, FFTComplex *z);

static inline unsigned int av_log2(unsigned int v)
{
	return v ? 31 - (unsigned int)__builtin_clz(v) : 0;
}

#endif
