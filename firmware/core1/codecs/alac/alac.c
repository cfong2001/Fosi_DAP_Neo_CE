/*
 * alac.c: Apple Lossless in MP4/M4A through Apple's ALAC decoder.
 *
 * codecs/mp4demux finds the track and reads its packets. decode_packet is
 * a C translation of ALACDecoder::Decode (upstream/codec/ALACDecoder.cpp,
 * Apache-2.0, Copyright (c) 2011 Apple Inc.) for one or two channels, with
 * three changes. Every read is checked against the packet first, since the
 * upstream loop trusts the bitstream (its sample count, coefficient shifts
 * and lengths). Channels decode in place into their mix buffers, which
 * unpc_block allows, so there is no predictor buffer. The shifted-off low
 * bits of 24-bit audio stay in the packet and are read as each block of
 * output is written, so there is no shift buffer either. A packet's PCM
 * leaves in blocks of OUT_FRAMES, one block per decode call.
 *
 * Plays 16 and 24-bit ALAC, 1 or 2 channels, 8 to 192 kHz, packets of up
 * to 4096 frames (the encoders' default), as s16le or s24le.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#include <string.h>

#include "ALACBitUtilities.h"
#include "aglib.h"
#include "ce_codec.h"
#include "dplib.h"
#include "matrixlib.h"
#include "mp4demux.h"

#define FRAME_MAX 4096
#define PACKET_MAX (FRAME_MAX * 2 * 3 + 64) /* an uncompressed 24-bit stereo packet and its headers */
#define PAD 16                              /* dyn_decomp reads up to 10 bytes past its last code */
#define OUT_FRAMES 256
#define WINDOW 128                          /* packets per table read, 12 s at 44.1 kHz */

/* The stream pool: what alac_open and mp4_open take, 61008 bytes, and a
 * margin for their rounding. */
#define POOL_BYTES (2 * FRAME_MAX * 4 + PACKET_MAX + PAD + OUT_FRAMES * 10 + WINDOW * 8 + 64)
static _Alignas(8) uint8_t pool[POOL_BYTES];

static struct {
	mp4_track track;
	uint32_t frame_length;
	uint32_t bit_depth;
	uint32_t channels;
	uint32_t pb, mb, kb, max_run;
	int32_t *mix[2];
	uint8_t *packet;
	uint8_t *pcm;
	uint16_t *shift;
	/* The packet being written out. */
	uint32_t from;
	uint32_t left;
	int32_t mix_bits;
	int32_t mix_res;
	uint32_t bytes_shifted;
	BitBuffer shift_bits;
} alac;

static uint32_t be32(const uint8_t *p)
{
	return (uint32_t)p[0] << 24 | (uint32_t)p[1] << 16 | (uint32_t)p[2] << 8 | p[3];
}

/* Bits left in a bit buffer. */
static uint32_t left_bits(const BitBuffer *b)
{
	return b->cur >= b->end ? 0 : (uint32_t)(b->end - b->cur) * 8 - b->bitIndex;
}

/* Read n <= 16 bits, failing past the end of the packet. */
static int get(BitBuffer *b, uint32_t n, uint32_t *value)
{
	if (n > left_bits(b))
		return 0;
	*value = n == 0 ? 0 : BitBufferRead(b, (uint8_t)n);
	return 1;
}

static int skip_bits(BitBuffer *b, uint32_t n)
{
	if (n > left_bits(b))
		return 0;
	BitBufferAdvance(b, n);
	return 1;
}

static int32_t sign_extend(uint32_t value, uint32_t bits)
{
	uint32_t sign = 1u << (bits - 1);
	return (int32_t)((value ^ sign) - sign);
}

/* One channel's prediction parameters. */
typedef struct channel {
	uint32_t mode;
	uint32_t den_shift;
	uint32_t pb_factor;
	uint32_t count;
	int16_t coefs[32];
} channel;

static int get_channel(BitBuffer *b, channel *c)
{
	uint32_t byte, coef;
	if (!get(b, 8, &byte))
		return 0;
	c->mode = byte >> 4;
	c->den_shift = byte & 0xF;
	if (!get(b, 8, &byte))
		return 0;
	c->pb_factor = byte >> 5;
	c->count = byte & 0x1F;
	for (uint32_t i = 0; i < c->count; i++) {
		if (!get(b, 16, &coef))
			return 0;
		c->coefs[i] = (int16_t)coef;
	}
	/* unpc_block shifts by den_shift - 1 even when it does not use it. */
	return c->den_shift != 0 || c->count == 0 || c->count == 31;
}

/* dyn_decomp and the predictor for one channel, into out in place. */
static ce_status decode_channel(BitBuffer *b, channel *c, int32_t *out, uint32_t samples, uint32_t chan_bits)
{
	AGParamRec params;
	uint32_t used;
	/* dyn_decomp bounds its reads by byteSize from b->cur, so give it the
	 * bytes left rather than the packet's. */
	BitBuffer view = *b;
	view.byteSize = (uint32_t)(b->end - b->cur);
	set_ag_params(&params, alac.mb, (alac.pb * c->pb_factor) / 4, alac.kb, samples, samples, alac.max_run);
	if (dyn_decomp(&params, &view, out, (int32_t)samples, (int32_t)chan_bits, &used) != ALAC_noErr ||
	    view.cur > b->end)
		return CE_ERR_FORMAT;
	*b = view;
	uint32_t den_shift = c->den_shift != 0 ? c->den_shift : 1;
	if (c->mode != 0)
		unpc_block(out, out, (int32_t)samples, NULL, 31, chan_bits, 1);
	unpc_block(out, out, (int32_t)samples, c->coefs, (int32_t)c->count, chan_bits, den_shift);
	return CE_OK;
}

/* An SCE (one channel) or CPE (two) into the mix buffers. */
static ce_status decode_element(BitBuffer *b, uint32_t pair, uint32_t *samples)
{
	channel c[2];
	uint32_t header, high, low;
	uint32_t count = pair ? 2 : 1;
	if (!get(b, 4, &header) || !get(b, 12, &header) || header != 0 || !get(b, 4, &header))
		return CE_ERR_FORMAT;
	uint32_t partial = header >> 3;
	uint32_t bytes_shifted = header >> 1 & 3;
	uint32_t escape = header & 1;
	if (bytes_shifted == 3 || bytes_shifted * 8 >= alac.bit_depth)
		return CE_ERR_FORMAT;
	if (partial) {
		if (!get(b, 16, &high) || !get(b, 16, &low))
			return CE_ERR_FORMAT;
		*samples = high << 16 | low;
		if (*samples == 0 || *samples > alac.frame_length)
			return CE_ERR_FORMAT;
	}
	uint32_t n = *samples;
	if (escape) {
		/* Uncompressed: interleaved samples of bit_depth bits. */
		if ((uint64_t)n * count * alac.bit_depth > left_bits(b))
			return CE_ERR_FORMAT;
		for (uint32_t i = 0; i < n; i++)
			for (uint32_t ch = 0; ch < count; ch++) {
				uint32_t extra = alac.bit_depth > 16 ? alac.bit_depth - 16 : 0;
				get(b, alac.bit_depth - extra, &high);
				get(b, extra, &low);
				alac.mix[ch][i] = sign_extend(high << extra | low, alac.bit_depth);
			}
		alac.mix_bits = alac.mix_res = 0;
		alac.bytes_shifted = 0;
		return CE_OK;
	}
	uint32_t mix_bits, mix_res;
	if (!get(b, 8, &mix_bits) || !get(b, 8, &mix_res) || mix_bits > 31)
		return CE_ERR_FORMAT;
	for (uint32_t ch = 0; ch < count; ch++)
		if (!get_channel(b, &c[ch]))
			return CE_ERR_FORMAT;
	alac.bytes_shifted = bytes_shifted;
	if (bytes_shifted != 0) {
		alac.shift_bits = *b;
		if (!skip_bits(b, bytes_shifted * 8 * count * n))
			return CE_ERR_FORMAT;
	}
	uint32_t chan_bits = alac.bit_depth - bytes_shifted * 8 + (pair ? 1 : 0);
	for (uint32_t ch = 0; ch < count; ch++) {
		ce_status status = decode_channel(b, &c[ch], alac.mix[ch], n, chan_bits);
		if (status != CE_OK)
			return status;
	}
	alac.mix_bits = (int32_t)mix_bits;
	alac.mix_res = (int8_t)mix_res;
	return CE_OK;
}

/* ALACDecoder::Decode: elements up to END or until every channel is in. */
static ce_status decode_packet(uint32_t bytes, uint32_t *samples)
{
	BitBuffer b;
	uint32_t tag, value, count;
	uint32_t channels = 0;
	BitBufferInit(&b, alac.packet, bytes);
	memset(alac.packet + bytes, 0, PAD);
	*samples = alac.frame_length;
	alac.bytes_shifted = 0;
	alac.mix_bits = alac.mix_res = 0;
	while (channels < alac.channels) {
		if (!get(&b, 3, &tag))
			return CE_ERR_FORMAT;
		ce_status status = CE_OK;
		switch (tag) {
		case ID_SCE:
		case ID_LFE:
		case ID_CPE:
			/* Mono is one SCE, stereo one CPE, as both encoders write it. */
			if (channels != 0 || (tag == ID_CPE) != (alac.channels == 2))
				return CE_ERR_UNSUPPORTED;
			status = decode_element(&b, tag == ID_CPE, samples);
			channels = alac.channels;
			break;
		case ID_DSE:
			/* Instance tag, align flag, then an 8 or 8+8-bit byte count. */
			if (!get(&b, 4, &value) || !get(&b, 1, &value) || !get(&b, 8, &count))
				return CE_ERR_FORMAT;
			if (count == 255) {
				uint32_t more;
				if (!get(&b, 8, &more))
					return CE_ERR_FORMAT;
				count += more;
			}
			if (value && b.bitIndex != 0 && !skip_bits(&b, 8 - b.bitIndex))
				return CE_ERR_FORMAT;
			if (!skip_bits(&b, count * 8))
				return CE_ERR_FORMAT;
			break;
		case ID_FIL:
			if (!get(&b, 4, &count))
				return CE_ERR_FORMAT;
			if (count == 15) {
				if (!get(&b, 8, &value))
					return CE_ERR_FORMAT;
				count += value - 1;
			}
			if (!skip_bits(&b, count * 8))
				return CE_ERR_FORMAT;
			break;
		case ID_END:
			/* A packet that ends before its channels: silence, as upstream. */
			memset(alac.mix[0], 0, *samples * sizeof(int32_t));
			memset(alac.mix[1], 0, *samples * sizeof(int32_t));
			return CE_OK;
		default:
			return CE_ERR_UNSUPPORTED; /* CCE and PCE, which upstream refuses too */
		}
		if (status != CE_OK)
			return status;
	}
	return CE_OK;
}

/* Interleave `n` frames from `from` into the output block and write them. */
static ce_status write_block(uint32_t from, uint32_t n)
{
	int32_t *u = alac.mix[0] + from;
	int32_t *v = alac.mix[1] + from;
	uint32_t stereo = alac.channels == 2;
	if (alac.bytes_shifted != 0) {
		uint32_t shift = alac.bytes_shifted * 8;
		for (uint32_t i = 0; i < n * alac.channels; i++)
			alac.shift[i] = (uint16_t)BitBufferRead(&alac.shift_bits, (uint8_t)shift);
	}
	if (alac.bit_depth == 16) {
		int16_t *out = (int16_t *)(void *)alac.pcm;
		if (stereo)
			unmix16(u, v, out, 2, (int32_t)n, alac.mix_bits, alac.mix_res);
		else
			for (uint32_t i = 0; i < n; i++)
				out[i] = (int16_t)u[i];
	} else if (stereo) {
		unmix24(u, v, alac.pcm, 2, (int32_t)n, alac.mix_bits, alac.mix_res, alac.shift, (int32_t)alac.bytes_shifted);
	} else if (alac.bytes_shifted != 0) {
		copyPredictorTo24Shift(u, alac.shift, alac.pcm, 1, (int32_t)n, (int32_t)alac.bytes_shifted);
	} else {
		copyPredictorTo24(u, alac.pcm, 1, (int32_t)n);
	}
	return ce_out_write(alac.pcm, n * alac.channels * alac.bit_depth / 8);
}

static ce_status alac_decode(void)
{
	if (alac.left == 0) {
		uint32_t bytes, index, samples, skip;
		ce_status status = mp4_read(&alac.track, alac.packet, PACKET_MAX, &bytes, &index);
		if (status != CE_OK)
			return status;
		status = decode_packet(bytes, &samples);
		if (status != CE_OK)
			return status;
		mp4_take(&alac.track, index, samples, &skip, &alac.left);
		alac.from = skip;
		/* The shifted bits of the frames before `skip` do not play. */
		if (alac.bytes_shifted != 0)
			BitBufferAdvance(&alac.shift_bits, skip * alac.channels * alac.bytes_shifted * 8);
	}
	uint32_t n = alac.left < OUT_FRAMES ? alac.left : OUT_FRAMES;
	if (n > 0) {
		ce_status status = write_block(alac.from, n);
		if (status != CE_OK)
			return status;
		alac.from += n;
		alac.left -= n;
	}
	return alac.left == 0 && mp4_done(&alac.track) ? CE_END : CE_OK;
}

/* The ALACSpecificConfig, ALACMagicCookieDescription.txt. */
static ce_status parse_config(const uint8_t *c, uint32_t *rate)
{
	alac.frame_length = be32(c);
	alac.bit_depth = c[5];
	alac.pb = c[6];
	alac.mb = c[7];
	alac.kb = c[8];
	alac.channels = c[9];
	alac.max_run = (uint32_t)c[10] << 8 | c[11];
	*rate = be32(c + 20);
	if (alac.frame_length == 0 || alac.channels == 0 || alac.bit_depth == 0 || alac.bit_depth > 32 ||
	    alac.kb == 0 || alac.kb > 31)
		return CE_ERR_FORMAT;
	if (c[4] != 0 || alac.frame_length > FRAME_MAX || alac.channels > 2 ||
	    (alac.bit_depth != 16 && alac.bit_depth != 24) || *rate < CE_PCM_RATE_MIN || *rate > CE_PCM_RATE_MAX)
		return CE_ERR_UNSUPPORTED;
	return CE_OK;
}

static ce_status alac_open(ce_format *format)
{
	uint32_t rate;
	ce_status status = mp4_open(&alac.track, MP4_FORMAT_ALAC, WINDOW, pool, sizeof pool);
	if (status != CE_OK)
		return status;
	status = parse_config(alac.track.config, &rate);
	if (status != CE_OK)
		return status;
	status = mp4_start(&alac.track, alac.frame_length, rate, 0);
	if (status != CE_OK)
		return status;
	alac.mix[0] = mp4_alloc(FRAME_MAX * sizeof(int32_t));
	alac.mix[1] = mp4_alloc(FRAME_MAX * sizeof(int32_t));
	alac.packet = mp4_alloc(PACKET_MAX + PAD);
	alac.pcm = mp4_alloc(OUT_FRAMES * 6);
	alac.shift = mp4_alloc(OUT_FRAMES * 2 * sizeof(uint16_t));
	if (alac.mix[0] == NULL || alac.mix[1] == NULL || alac.packet == NULL || alac.pcm == NULL ||
	    alac.shift == NULL)
		return CE_ERR_INTERNAL;
	alac.left = 0;
	format->sample_rate = rate;
	format->channels = alac.channels;
	format->bits = alac.bit_depth;
	format->total_frames = mp4_total_frames(&alac.track);
	return CE_OK;
}

static ce_status alac_seek(uint32_t frame)
{
	alac.left = 0;
	return mp4_seek(&alac.track, frame);
}

static void alac_close(void)
{
}

const ce_codec ce_codec_alac = {
	.id = CE_CODEC_ALAC,
	.name = "alac",
	.open = alac_open,
	.decode = alac_decode,
	.seek = alac_seek,
	.close = alac_close,
};
CE_CODEC_REGISTER(ce_codec_alac);
