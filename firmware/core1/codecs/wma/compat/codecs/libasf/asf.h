/*
 * asf.h: the stream description libwma's wma_decode_init reads, for the
 * core-1 build. wma.c fills it from the ASF header. Not Rockbox's file.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#ifndef WMA_COMPAT_ASF_H
#define WMA_COMPAT_ASF_H

#include <stdint.h>

#define ASF_CODEC_ID_WMAV1 0x160
#define ASF_CODEC_ID_WMAV2 0x161
#define ASF_CODEC_ID_WMAPRO 0x162
#define ASF_CODEC_ID_WMAVOICE 0x00A
#define ASF_CODEC_ID_MP3 0x055

typedef struct asf_waveformatex_s {
	uint32_t packet_size;
	int audiostream;
	uint16_t codec_id;
	uint16_t channels;
	uint32_t rate;
	uint32_t bitrate;
	uint16_t blockalign;
	uint16_t bitspersample;
	uint16_t datalen;
	uint64_t numpackets;
	uint8_t data[46];
} asf_waveformatex_t;

#endif
