/*
 * program.c: the MP4 program, AAC (LC, HE-AAC v1 and v2) in MP4/M4A. Its
 * codec table is every codec linked into it (see CE_CODEC_REGISTER): aac,
 * on the MP4 demuxer it shares with the alac program. Core 0 tells the two
 * apart by the file's sample entry ('mp4a' or 'alac', ABI.md) before it
 * loads either.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#include "ce_runtime.h"

CE_PROGRAM("mp4", 1u << CE_CODEC_AAC);
