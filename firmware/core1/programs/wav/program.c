/*
 * program.c: the WAV program.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#include "codecs.h"

const ce_codec *const ce_program_codecs[] = {
	&ce_codec_wav,
	NULL,
};

__attribute__((section(".ce_header"), used)) const ce_image_header ce_program_header = {
	.magic = CE_IMAGE_MAGIC,
	.abi_version = CE_ABI_VERSION,
	.codec_mask = 1u << CE_CODEC_WAV,
	.name = "wav",
};
