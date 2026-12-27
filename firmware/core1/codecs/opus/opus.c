/*
 * opus.c: Ogg Opus (RFC 7845) with libopus's fixed-point decoder.
 *
 * Mapping family 0, and family 1 when it describes one mono or stereo
 * stream. Output is 48 kHz s16le, rounded from libopus's 24-bit resolution.
 * The pre-skip is dropped from the start of each link and the end is cut at
 * its last granule position, so a link plays exactly its granule range.
 * Lost pages are concealed with libopus's packet loss concealment; a seek
 * decodes from 80 ms before the target (RFC 7845 section 4.6).
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#include <string.h>

#include "ce_codec.h"
#include "ce_ogg.h"
#include "opus.h"

#define RATE 48000
#define MAX_FRAME 2880          /* 60 ms, the longest Opus frame */
#define PLC_CHUNK 960           /* 20 ms of concealment per call */
#define PREROLL 3840            /* 80 ms */
#define WINDOW_BYTES (32 * 1024)
#define DECODER_WORDS 7168      /* opus_decoder_get_size(2) is 27 KiB */

static struct {
	ce_ogg ogg;
	uint32_t channels;
	uint32_t pre_skip;
	int16_t gain;
	int64_t pos;      /* granule of the next sample the decoder produces */
	int64_t next_out; /* granule of the next sample to output */
	int64_t conceal_to;
	int pending;      /* pkt waits for the concealment before it */
	ce_ogg_packet pkt;
	const unsigned char *frame[48];
	opus_int16 frame_bytes[48];
	int frames, next_frame;
	unsigned char toc;
	_Alignas(16) opus_int32 decoder[DECODER_WORDS];
	opus_int32 pcm[MAX_FRAME * 2];
	uint8_t window[WINDOW_BYTES];
} op;

static OpusDecoder *decoder(void)
{
	return (OpusDecoder *)(void *)op.decoder;
}

static uint32_t le16(const uint8_t *p)
{
	return (uint32_t)p[0] | (uint32_t)p[1] << 8;
}

static int opus_ident(const uint8_t *packet, uint32_t bytes)
{
	return bytes >= 8 && memcmp(packet, "OpusHead", 8) == 0;
}

static uint32_t opus_samples(void *ctx, const uint8_t *head, uint32_t bytes, const uint8_t *prev)
{
	(void)ctx;
	(void)prev;
	int n = bytes ? opus_packet_get_nb_samples(head, bytes < 2 ? (opus_int32)bytes : 2, RATE) : 0;
	return n > 0 ? (uint32_t)n : 0;
}

/* OpusHead and OpusTags of the link the Ogg layer is starting. */
static ce_status opus_headers(void *ctx, uint32_t *rate, uint32_t *channels, uint32_t *skip)
{
	(void)ctx;
	ce_ogg_packet p;
	ce_status st = ce_ogg_next(&op.ogg, &p);
	if (st != CE_OK)
		return st;
	const uint8_t *h = p.data;
	if (p.bytes < 19 || !opus_ident(h, p.bytes))
		return CE_ERR_FORMAT;
	if (h[8] >> 4 != 0)
		return CE_ERR_UNSUPPORTED;
	uint32_t ch = h[9];
	if (ch == 0)
		return CE_ERR_FORMAT;
	if (h[18] == 1) {
		/* Family 1 plays here only as one plain mono or stereo stream. */
		if (p.bytes < 21 + ch)
			return CE_ERR_FORMAT;
		if (ch > 2 || h[19] != 1 || h[20] != ch - 1 || h[21] != 0 || (ch == 2 && h[22] != 1))
			return CE_ERR_UNSUPPORTED;
	} else if (h[18] != 0 || ch > 2) {
		return CE_ERR_UNSUPPORTED;
	}
	op.channels = ch;
	op.pre_skip = le16(h + 10);
	op.gain = (int16_t)le16(h + 16);
	st = ce_ogg_next(&op.ogg, &p);
	if (st != CE_OK)
		return st;
	if (p.bytes < 8 || memcmp(p.data, "OpusTags", 8) != 0)
		return CE_ERR_FORMAT;
	if ((uint32_t)opus_decoder_get_size((int)ch) > sizeof op.decoder)
		return CE_ERR_INTERNAL;
	if (opus_decoder_init(decoder(), RATE, (int)ch) != OPUS_OK ||
	    opus_decoder_ctl(decoder(), OPUS_SET_GAIN(op.gain)) != OPUS_OK)
		return CE_ERR_INTERNAL;
	*rate = RATE;
	*channels = ch;
	*skip = op.pre_skip;
	return CE_OK;
}

static const ce_ogg_codec opus_ogg = {
	.ident = opus_ident,
	.samples = opus_samples,
	.headers = opus_headers,
};

static const ce_ogg_link *link_now(void)
{
	return &op.ogg.links[op.ogg.link];
}

static void reset_packet(void)
{
	op.frames = op.next_frame = 0;
	op.pending = 0;
	op.conceal_to = 0;
}

static ce_status opus_open(ce_format *format)
{
	uint32_t rate, channels;
	memset(&op, 0, sizeof op);
	ce_status st = ce_ogg_open(&op.ogg, &opus_ogg, NULL, op.window, sizeof op.window, &rate, &channels);
	if (st != CE_OK)
		return st;
	format->sample_rate = rate;
	format->channels = channels;
	format->bits = 16;
	format->total_frames = op.ogg.frames;
	op.next_out = link_now()->lo;
	return CE_OK;
}

/* Round libopus's 24-bit samples to s16 in place, as RES2INT16 does. */
static int16_t *to_s16(uint32_t samples)
{
	int16_t *out = (int16_t *)(void *)op.pcm;
	for (uint32_t i = 0; i < samples; i++) {
		opus_int32 v = (op.pcm[i] >> 8) + ((op.pcm[i] >> 7) & 1);
		out[i] = (int16_t)(v > 32767 ? 32767 : v < -32768 ? -32768 : v);
	}
	return out;
}

/* n decoded samples at granule pos: write the part in [next_out, hi). */
static ce_status emit(uint32_t n)
{
	int64_t from = op.pos > op.next_out ? op.pos : op.next_out;
	int64_t to = op.pos + n < link_now()->hi ? op.pos + n : link_now()->hi;
	int16_t *pcm = to_s16(n * op.channels);
	ce_status st = CE_OK;
	if (to > from) {
		st = ce_out_write(pcm + (uint32_t)(from - op.pos) * op.channels,
				  (uint32_t)(to - from) * op.channels * sizeof(int16_t));
		if (st == CE_OK)
			op.next_out = to;
	}
	op.pos += n;
	return st;
}

static ce_status conceal(void)
{
	int64_t gap = op.conceal_to - op.pos;
	uint32_t n = gap < PLC_CHUNK ? (uint32_t)gap : PLC_CHUNK;
	uint32_t round = (n + RATE / 400 - 1) / (RATE / 400) * (RATE / 400);
	int got = opus_decode24(decoder(), NULL, 0, op.pcm, (int)round, 0);
	if (got < (int)n)
		memset(op.pcm, 0, n * op.channels * sizeof op.pcm[0]);
	return emit(n);
}

static ce_status start_packet(void)
{
	ce_ogg_packet *p = &op.pkt;
	int n = opus_packet_parse(p->data, (opus_int32)p->bytes, &op.toc, op.frame, op.frame_bytes, NULL);
	if (n <= 0) {
		/* A malformed packet counts as lost for its duration when it has one. */
		int lost = opus_packet_get_nb_samples(p->data, (opus_int32)p->bytes, RATE);
		if (lost > 0)
			op.conceal_to = op.pos + lost;
		return CE_OK;
	}
	op.frames = n;
	op.next_frame = 0;
	return CE_OK;
}

/* Decode the next frame of the current packet as a one-frame packet: its
 * TOC with code 0 goes in the byte before the frame, which is already used. */
static ce_status decode_frame(void)
{
	int i = op.next_frame++;
	unsigned char *at = (unsigned char *)(uintptr_t)(op.frame[i] - 1);
	*at = op.toc & 0xFC;
	int got = opus_decode24(decoder(), at, op.frame_bytes[i] + 1, op.pcm, MAX_FRAME, 0);
	if (got < 0) {
		int lost = opus_packet_get_samples_per_frame(at, RATE);
		op.conceal_to = op.pos + lost;
		return CE_OK;
	}
	return emit((uint32_t)got);
}

static ce_status next_link(void)
{
	if (op.ogg.link + 1 >= op.ogg.nlinks)
		return CE_END;
	ce_status st = ce_ogg_start_link(&op.ogg, op.ogg.link + 1);
	if (st != CE_OK)
		return st;
	op.next_out = link_now()->lo;
	reset_packet();
	return CE_OK;
}

static ce_status opus_decode_block(void)
{
	if (op.next_out >= link_now()->hi)
		return next_link();
	if (op.pos < op.conceal_to)
		return conceal();
	if (op.next_frame < op.frames)
		return decode_frame();
	if (op.pending) {
		op.pending = 0;
	} else {
		ce_status st = ce_ogg_next(&op.ogg, &op.pkt);
		if (st == CE_OGG_LINK_END) {
			/* Data ran out before the last granule: conceal up to it. */
			op.pos = op.next_out;
			op.conceal_to = link_now()->hi;
			return CE_OK;
		}
		if (st != CE_OK)
			return st;
		if (op.pkt.restart == CE_OGG_RESTART_HOLE) {
			if (op.pkt.anchor > op.pos) {
				op.conceal_to = op.pkt.anchor;
				op.pending = 1;
				return CE_OK;
			}
			op.pos = op.pkt.anchor;
		} else if (op.pkt.restart) {
			opus_decoder_ctl(decoder(), OPUS_RESET_STATE);
			op.pos = op.pkt.anchor;
		}
	}
	if (op.pkt.bytes == 0)
		return CE_OK;
	return start_packet();
}

static ce_status opus_seek(uint32_t frame)
{
	reset_packet();
	ce_status st = ce_ogg_seek(&op.ogg, frame, PREROLL);
	if (st != CE_OK)
		return st;
	const ce_ogg_link *link = link_now();
	op.next_out = link->lo + (frame - link->first_frame);
	op.pos = op.next_out;
	return CE_OK;
}

static void opus_close(void)
{
}

const ce_codec ce_codec_opus = {
	.id = CE_CODEC_OPUS,
	.name = "opus",
	.open = opus_open,
	.decode = opus_decode_block,
	.seek = opus_seek,
	.close = opus_close,
};
CE_CODEC_REGISTER(ce_codec_opus);
