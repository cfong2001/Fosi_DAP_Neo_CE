/*
 * program.c: the MP4 program, AAC (LC, HE-AAC v1 and v2) and ALAC in MP4/M4A. Its codec table
 * is every codec linked into it (see CE_CODEC_REGISTER): aac and alac, which
 * share codecs/mp4demux and its stream pool. Core 0 cannot tell an AAC .m4a
 * from an ALAC one without parsing it, so one program holds both: when OPEN
 * with one id fails with CE_ERR_UNSUPPORTED, core 0 retries with the other
 * without reloading.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#include "ce_runtime.h"

CE_PROGRAM("mp4", 1u << CE_CODEC_AAC | 1u << CE_CODEC_ALAC);
