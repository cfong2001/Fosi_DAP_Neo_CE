/*
 * program.c: the Vorbis program. Its codec table is every codec linked into it
 * (see CE_CODEC_REGISTER), so this file holds only the image header.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#include "ce_runtime.h"

CE_PROGRAM("vorbis", 1u << CE_CODEC_VORBIS);
