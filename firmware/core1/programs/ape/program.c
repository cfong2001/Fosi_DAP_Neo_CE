/*
 * program.c: the Monkey's Audio program. Its codec table is every codec
 * linked into it (see CE_CODEC_REGISTER), so this file holds only the image
 * header.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#include "ce_codec.h"

__attribute__((section(".ce_header"), used)) const ce_image_header ce_program_header = {
	.magic = CE_IMAGE_MAGIC,
	.abi_version = CE_ABI_VERSION,
	.codec_mask = 1u << CE_CODEC_APE,
	.name = "ape",
};
