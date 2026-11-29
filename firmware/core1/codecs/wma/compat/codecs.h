/*
 * codecs.h: the few Rockbox codec-API definitions libwma and the codec
 * library parts in upstream/ use, for the core-1 build. Not Rockbox's file.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#ifndef WMA_COMPAT_CODECS_H
#define WMA_COMPAT_CODECS_H

#include <stddef.h>
#include <stdint.h>
#include <string.h>

#define ROCKBOX_LITTLE_ENDIAN 1
/* Rockbox's config.h names the CPUs wmadec.h tests for; this build is none of them. */
#define PP5022 1
#define PP5024 2
#define MCF5250 3
#define S5L8702 4
#define CONFIG_CPU 0
#define ICODE_ATTR
#define ICONST_ATTR
#define IBSS_ATTR
#define IDATA_ATTR
#define MEM_ALIGN_ATTR __attribute__((aligned(16)))
#define LIKELY(x) __builtin_expect(!!(x), 1)
#define UNLIKELY(x) __builtin_expect(!!(x), 0)
#define DEBUGF(...) ((void)0)
#define LOGF(...) ((void)0)
#define swap16(x) __builtin_bswap16(x)
#define swap32(x) __builtin_bswap32(x)

#endif
