/*
 * program.c: the ALAC program, Apple Lossless in MP4/M4A. Its codec table is
 * every codec linked into it (see CE_CODEC_REGISTER): alac, on the MP4
 * demuxer it shares with the mp4 program. Core 0 tells the two apart by the
 * file's sample entry ('alac' or 'mp4a', ABI.md) before it loads either.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#include "ce_runtime.h"

CE_PROGRAM("alac", 1u << CE_CODEC_ALAC);
