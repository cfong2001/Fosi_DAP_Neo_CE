/*
 * aac.c: AAC-LC in MP4/M4A through FAAD2's fixed-point decoder.
 *
 * codecs/mp4demux finds the track and reads its packets. Each packet decodes
 * to 1024 samples at time 1024 * packet, including the first one, whose
 * output FAAD2 computes but reports as empty; the edit list or iTunSMPB
 * then trims the encoder delay and padding. An AAC frame overlaps the one
 * before it, so a seek decodes one packet before the target and drops it.
 *
 * Plays AAC-LC (object type 2) with 1024-sample frames, 1 or 2 channels,
 * 8 to 96 kHz, as s16le. HE-AAC (SBR, PS) does not fit core 1: FAAD2's SBR
 * decoder needs about 80 KiB more RAM for a channel pair (sbr_info alone is
 * 28 KiB, its QMF banks 25 KiB) and 44 KiB more code, and the MP4 program
 * has about 5 KiB of RAM left. Explicit SBR or PS signalling is therefore
 * CE_ERR_UNSUPPORTED; implicit SBR plays the AAC-LC core where the track's
 * timescale is the core's rate, and is CE_ERR_UNSUPPORTED where it is not.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#include <stddef.h>
#include <string.h>

#include "ce_codec.h"
#include "mp4demux.h"
#include "neaacdec.h"

#define FRAME 1024
#define PACKET_MAX 3072  /* twice the 6144 bits per channel ISO 14496-3 allows a stereo frame */
#define WINDOW 512       /* packets per table read, 12 s at 44.1 kHz */
#define AOT_LC 2
#define AOT_SBR 5
#define AOT_PS 29

static struct {
	mp4_track track;
	NeAACDecHandle decoder;
	uint8_t *packet;
	int16_t *pcm;
	uint32_t channels;
} aac;

#if defined(__arm__)
#include <stdlib.h>

/* FAAD2 allocates through malloc when it opens a stream and on its first
 * frame. On core 1 that is the stream pool; the host keeps the libc heap,
 * so ASan checks FAAD2's heap accesses there. */
void *malloc(size_t size)
{
	return mp4_alloc((uint32_t)size);
}

void free(void *block)
{
	(void)block;
}
#endif

typedef struct bits {
	const uint8_t *p;
	uint32_t bytes;
	uint32_t at;
} bits;

static uint32_t take(bits *b, uint32_t n, int *ok)
{
	uint32_t value = 0;
	for (uint32_t i = 0; i < n; i++, b->at++) {
		if (b->at >= b->bytes * 8) {
			*ok = 0;
			return 0;
		}
		value = value << 1 | (b->p[b->at >> 3] >> (7 - (b->at & 7)) & 1);
	}
	return value;
}

/* The AudioSpecificConfig fields FAAD2 would accept and core 1 cannot play. */
static ce_status check_config(const uint8_t *config, uint32_t bytes)
{
	bits b = {config, bytes, 0};
	int ok = 1;
	uint32_t aot = take(&b, 5, &ok);
	if (aot == 31)
		aot = 32 + take(&b, 6, &ok);
	if (take(&b, 4, &ok) == 15)
		take(&b, 24, &ok);
	uint32_t channel_config = take(&b, 4, &ok);
	uint32_t frame_length_flag = take(&b, 1, &ok);
	if (!ok)
		return CE_ERR_FORMAT;
	if (aot != AOT_LC || frame_length_flag != 0 || channel_config > 2)
		return CE_ERR_UNSUPPORTED;
	return CE_OK;
}

static void aac_close(void)
{
	if (aac.decoder != NULL)
		NeAACDecClose(aac.decoder);
	aac.decoder = NULL;
}

static ce_status open_decoder(ce_format *format)
{
	mp4_track *t = &aac.track;
	unsigned long rate = 0;
	unsigned char channels = 0;
	/* 0x40 is MPEG-4 audio, 0x66 to 0x68 the MPEG-2 AAC profiles. */
	if (t->object_type != 0x40 && (t->object_type < 0x66 || t->object_type > 0x68))
		return CE_ERR_UNSUPPORTED;
	if (t->config_bytes == 0)
		return CE_ERR_FORMAT;
	ce_status status = check_config(t->config, t->config_bytes);
	if (status != CE_OK)
		return status;
	aac.decoder = NeAACDecOpen();
	if (aac.decoder == NULL)
		return CE_ERR_INTERNAL;
	NeAACDecConfigurationPtr config = NeAACDecGetCurrentConfiguration(aac.decoder);
	config->defObjectType = LC;
	config->outputFormat = FAAD_FMT_16BIT;
	config->downMatrix = 0;
	if (!NeAACDecSetConfiguration(aac.decoder, config))
		return CE_ERR_INTERNAL;
	/* NeAACDecInit2 returns a char, 0 or -1, and char is unsigned on ARM. */
	if (NeAACDecInit2(aac.decoder, t->config, t->config_bytes, &rate, &channels) != 0)
		return CE_ERR_FORMAT;
	if (channels < 1 || channels > 2 || rate < CE_PCM_RATE_MIN || rate > 96000)
		return CE_ERR_UNSUPPORTED;
	status = mp4_start(t, FRAME, (uint32_t)rate, 1);
	if (status != CE_OK)
		return status;
	aac.channels = channels;
	aac.packet = mp4_alloc(PACKET_MAX);
	aac.pcm = mp4_alloc(FRAME * 2 * sizeof(int16_t));
	if (aac.packet == NULL || aac.pcm == NULL)
		return CE_ERR_INTERNAL;
	format->sample_rate = (uint32_t)rate;
	format->channels = channels;
	format->bits = 16;
	format->total_frames = mp4_total_frames(t);
	return CE_OK;
}

static ce_status aac_open(ce_format *format)
{
	aac.decoder = NULL;
	ce_status status = mp4_open(&aac.track, MP4_FORMAT_MP4A, WINDOW);
	if (status == CE_OK)
		status = open_decoder(format);
	if (status != CE_OK)
		aac_close();
	return status;
}

static ce_status aac_decode(void)
{
	NeAACDecFrameInfo info;
	uint32_t bytes, index, skip, count;
	void *out = aac.pcm;
	ce_status status = mp4_read(&aac.track, aac.packet, PACKET_MAX, &bytes, &index);
	if (status != CE_OK)
		return status;
	NeAACDecDecode2(aac.decoder, &info, aac.packet, bytes, &out, FRAME * 2 * sizeof(int16_t));
	if (info.error != 0 || info.channels != aac.channels)
		return CE_ERR_FORMAT;
	mp4_take(&aac.track, index, FRAME, &skip, &count);
	status = ce_out_write(aac.pcm + skip * aac.channels, count * aac.channels * sizeof(int16_t));
	if (status != CE_OK)
		return status;
	return mp4_done(&aac.track) ? CE_END : CE_OK;
}

static ce_status aac_seek(uint32_t frame)
{
	NeAACDecPostSeekReset(aac.decoder, -1);
	return mp4_seek(&aac.track, frame);
}

const ce_codec ce_codec_aac = {
	.id = CE_CODEC_AAC,
	.name = "aac",
	.open = aac_open,
	.decode = aac_decode,
	.seek = aac_seek,
	.close = aac_close,
};
CE_CODEC_REGISTER(ce_codec_aac);
