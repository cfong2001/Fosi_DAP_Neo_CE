/*
 * program.c: the WMA program, WMA v1 and v2 in ASF. Its codec table is every
 * codec linked into it (see CE_CODEC_REGISTER): wma.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#include "ce_runtime.h"

CE_PROGRAM("wma", 1u << CE_CODEC_WMA);
