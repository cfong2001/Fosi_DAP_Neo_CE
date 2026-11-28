/*
 * program.c: the MP4 program, AAC-LC in MP4/M4A. Its codec table is every
 * codec linked into it (see CE_CODEC_REGISTER), on codecs/mp4demux.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#include "ce_codec.h"

__attribute__((section(".ce_header"), used)) const ce_image_header ce_program_header = {
	.magic = CE_IMAGE_MAGIC,
	.abi_version = CE_ABI_VERSION,
	.codec_mask = 1u << CE_CODEC_AAC,
	.name = "mp4",
};
