/*
 * program.c: the MP3 program (MPEG-1, 2 and 2.5 audio, Layers I to III). Its
 * codec table is every codec linked into it (see CE_CODEC_REGISTER), so this
 * file holds only the image header.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#include "ce_runtime.h"

CE_PROGRAM("mp3", 1u << CE_CODEC_MP3);
