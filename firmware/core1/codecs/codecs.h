/*
 * codecs.h: every codec's table entry. A program lists the ones it carries
 * in its ce_program_codecs table; the host harness carries all of them.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#ifndef CE_CODECS_H
#define CE_CODECS_H

#include "ce_codec.h"

extern const ce_codec ce_codec_wav;

#endif /* CE_CODECS_H */
