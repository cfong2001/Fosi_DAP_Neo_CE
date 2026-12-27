/*
 * ape.c: Monkey's Audio through Rockbox's libdemac (upstream/, see UPSTREAM).
 * File versions 3.98 and 3.99 (every Monkey's Audio release since 3.99 in
 * 2004 writes 3.99), at every compression level (fast, normal, high, extra high,
 * insane), 16 or 24 bits, 1 or 2 channels. An ID3v2 tag before the
 * descriptor is skipped.
 *
 * libdemac decodes from a byte buffer and never checks its end, so the glue
 * keeps IN_BYTES of the stream in a buffer and refills it before every call
 * while fewer than CHUNK_BYTES remain: a call of BLOCKS blocks reads at most
 * that much, whatever the data (MAX_BYTES_PER_SAMPLE). Past the end of the
 * file the buffer holds zeros.
 *
 * Frames follow each other in the file, so decoding reads straight on. The
 * seek table is read at open, to find how many whole frames the file holds
 * (a truncated file plays its whole frames and ends there), and at a seek,
 * for the frame that holds the target.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#include <string.h>

#include "ce_codec.h"
#include "demac.h"

#define BLOCKS 256 /* blocks (PCM frames) per decode call */
/* The range decoder normalises at most five times per sample, and each time
 * reads at most 3 bytes: every update leaves the range at 128 or more. */
#define MAX_BYTES_PER_SAMPLE 15
#define CHUNK_BYTES (BLOCKS * 2 * MAX_BYTES_PER_SAMPLE + 16)
#define IN_BYTES 16384
#define SEEK_ENTRIES 256 /* seek table entries read at a time at open */
#define DESCRIPTOR_BYTES 52
#define HEADER_BYTES 24
#define ID3V2_HEADER_BYTES 10
#define MIN_VERSION 3980 /* the descriptor layout; libdemac also plays 3.97 */

_Static_assert(CHUNK_BYTES + 3 <= IN_BYTES, "a refilled buffer holds a whole call");
_Static_assert(SEEK_ENTRIES * 4 <= IN_BYTES, "the seek table is read through the input buffer");

static struct {
	struct ape_ctx_t ctx;
	uint32_t junk;       /* bytes before the descriptor (an ID3v2 tag) */
	uint32_t first;      /* file offset of frame 0: words are aligned to it */
	uint32_t frames;     /* whole frames in the file, the frames we play */
	uint32_t total;      /* PCM frames we play */
	uint32_t position;   /* stream frame of the next PCM frame we write */
	uint32_t skip;       /* decoded PCM frames to drop after a seek */
	uint32_t frame;      /* the APE frame being decoded */
	uint32_t frame_left; /* its blocks not decoded yet; 0 before it starts */
	uint32_t base;       /* file offset of in[0] */
	uint32_t at;         /* offset in in[] of the word the decoder reads, a multiple of 4 */
	uint32_t fill;       /* bytes of in[] read from the file */
	int firstbyte;       /* byte of that word read next, 3 first, as libdemac counts */
	int eof;             /* the file ends at base + fill; zeros follow */
	uint32_t frame_bytes;
	int32_t decoded[2][BLOCKS];
	uint8_t in[IN_BYTES] __attribute__((aligned(4)));
	uint8_t pcm[BLOCKS * 6];
} ape;

static uint32_t le16(const uint8_t *p)
{
	return (uint32_t)p[0] | (uint32_t)p[1] << 8;
}

static uint32_t le32(const uint8_t *p)
{
	return le16(p) | le16(p + 2) << 16;
}

static ce_status read_exact(void *dst, uint32_t n)
{
	if (ce_in_read(dst, n) == n)
		return CE_OK;
	return ce_in_error() == CE_OK ? CE_ERR_FORMAT : ce_in_error();
}

/* Read n bytes at a file offset. */
static ce_status read_at(uint32_t offset, void *dst, uint32_t n)
{
	ce_status status = ce_in_seek(offset);
	return status == CE_OK ? read_exact(dst, n) : CE_ERR_FORMAT;
}

/* Bytes of an ID3v2 tag at the start of the file, 0 when there is none. */
static ce_status skip_id3v2(uint32_t *junk)
{
	uint8_t tag[ID3V2_HEADER_BYTES];
	*junk = 0;
	ce_status status = read_exact(tag, sizeof tag);
	if (status != CE_OK)
		return status;
	if (memcmp(tag, "ID3", 3) != 0)
		return CE_OK;
	if ((tag[6] | tag[7] | tag[8] | tag[9]) & 0x80)
		return CE_ERR_FORMAT;
	uint32_t size = (uint32_t)tag[6] << 21 | (uint32_t)tag[7] << 14 | (uint32_t)tag[8] << 7 | tag[9];
	*junk = ID3V2_HEADER_BYTES + size + (tag[5] & 0x10 ? ID3V2_HEADER_BYTES : 0);
	return CE_OK;
}

/* Fill the fields libdemac and the glue use from the descriptor and the
 * header, which every file from version 3.98 on has. */
static ce_status parse_header(uint32_t *audio_end)
{
	struct ape_ctx_t *c = &ape.ctx;
	uint8_t d[DESCRIPTOR_BYTES];
	uint8_t h[HEADER_BYTES];
	ce_status status = read_at(ape.junk, d, 6);
	if (status != CE_OK)
		return status;
	if (memcmp(d, "MACF", 4) == 0) /* floating-point samples */
		return CE_ERR_UNSUPPORTED;
	if (memcmp(d, "MAC ", 4) != 0)
		return CE_ERR_FORMAT;
	c->fileversion = (int16_t)le16(d + 4);
	if (c->fileversion < MIN_VERSION || c->fileversion > APE_MAX_VERSION)
		return CE_ERR_UNSUPPORTED;
	status = read_exact(d + 6, DESCRIPTOR_BYTES - 6);
	if (status != CE_OK)
		return status;
	c->descriptorlength = le32(d + 8);
	c->headerlength = le32(d + 12);
	c->seektablelength = le32(d + 16);
	c->wavheaderlength = le32(d + 20);
	c->audiodatalength = le32(d + 24);
	c->audiodatalength_high = le32(d + 28);
	uint64_t first = (uint64_t)ape.junk + c->descriptorlength + c->headerlength + c->seektablelength +
	                 c->wavheaderlength;
	if (c->descriptorlength < DESCRIPTOR_BYTES || c->headerlength < HEADER_BYTES || first > ce_in_size())
		return CE_ERR_FORMAT;
	if (c->audiodatalength_high != 0)
		return CE_ERR_UNSUPPORTED;
	status = read_at(ape.junk + c->descriptorlength, h, HEADER_BYTES);
	if (status != CE_OK)
		return status;
	c->compressiontype = (uint16_t)le16(h);
	c->formatflags = (uint16_t)le16(h + 2);
	c->blocksperframe = le32(h + 4);
	c->finalframeblocks = le32(h + 8);
	c->totalframes = le32(h + 12);
	c->bps = (uint16_t)le16(h + 16);
	c->channels = (uint16_t)le16(h + 18);
	c->samplerate = le32(h + 20);
	c->seektablefilepos = (int)(ape.junk + c->descriptorlength + c->headerlength);
	c->firstframe = (uint32_t)first;
	uint64_t end = first + c->audiodatalength;
	*audio_end = end > 0xFFFFFFFFu ? 0xFFFFFFFFu : (uint32_t)end;
	if (c->compressiontype % 1000 != 0 || c->compressiontype < 1000 || c->compressiontype > 5000)
		return CE_ERR_FORMAT;
	if (c->blocksperframe == 0 || c->totalframes == 0 || c->finalframeblocks == 0 ||
	    c->finalframeblocks > c->blocksperframe || c->seektablelength / 4 < c->totalframes)
		return CE_ERR_FORMAT;
	if (c->channels < 1 || c->channels > CE_PCM_CHANNELS_MAX || (c->bps != 16 && c->bps != 24) ||
	    c->samplerate < CE_PCM_RATE_MIN || c->samplerate > CE_PCM_RATE_MAX)
		return CE_ERR_UNSUPPORTED;
	uint64_t total = (uint64_t)(c->totalframes - 1) * c->blocksperframe + c->finalframeblocks;
	if (total >= CE_FRAMES_UNKNOWN)
		return CE_ERR_UNSUPPORTED;
	c->totalsamples = (uint32_t)total;
	return CE_OK;
}

/* Count the whole frames: frame k ends where frame k + 1 starts, and the
 * last one where the audio data ends. */
static ce_status count_frames(uint32_t audio_end)
{
	struct ape_ctx_t *c = &ape.ctx;
	uint32_t size = ce_in_size();
	uint32_t previous = 0;
	ce_status status = ce_in_seek((uint32_t)c->seektablefilepos);
	if (status != CE_OK)
		return CE_ERR_FORMAT;
	ape.frames = 0;
	for (uint32_t k = 0; k < c->totalframes; k += SEEK_ENTRIES) {
		uint32_t n = c->totalframes - k < SEEK_ENTRIES ? c->totalframes - k : SEEK_ENTRIES;
		status = read_exact(ape.in, n * 4);
		if (status != CE_OK)
			return status;
		for (uint32_t i = 0; i < n; i++) {
			uint64_t start = (uint64_t)le32(ape.in + 4 * i) + ape.junk;
			if (k + i == 0) {
				if (start < c->firstframe || start > size)
					return CE_ERR_FORMAT;
				ape.first = (uint32_t)start;
			} else if (start < previous) {
				return CE_ERR_FORMAT;
			} else if (start <= size && ape.frames == k + i - 1) {
				ape.frames = k + i;
			}
			previous = start > size ? size + 1 : (uint32_t)start;
		}
	}
	if (audio_end <= size && previous <= audio_end && ape.frames == c->totalframes - 1)
		ape.frames = c->totalframes;
	ape.total = ape.frames == c->totalframes ? c->totalsamples : ape.frames * c->blocksperframe;
	return CE_OK;
}

/* Point the decoder at the start of the frame at file offset `start`. */
static ce_status start_at(uint32_t start)
{
	uint32_t phase = (start - ape.first) & 3;
	ape.base = start - phase;
	ape.at = 0;
	ape.fill = 0;
	ape.eof = 0;
	ape.firstbyte = 3 - (int)phase;
	ape.frame_left = 0;
	return ce_in_seek(ape.base) == CE_OK ? CE_OK : CE_ERR_FORMAT;
}

/* Keep at least CHUNK_BYTES after the decoder's word, or the rest of the
 * file followed by zeros. */
static ce_status refill(void)
{
	uint32_t have = ape.fill - ape.at;
	if (have >= CHUNK_BYTES || ape.eof)
		return CE_OK;
	memmove(ape.in, ape.in + ape.at, have);
	ape.base += ape.at;
	ape.at = 0;
	uint32_t want = IN_BYTES - have;
	uint32_t got = ce_in_read(ape.in + have, want);
	ape.fill = have + got;
	if (got < want) {
		if (ce_in_error() != CE_OK)
			return ce_in_error();
		ape.eof = 1;
		memset(ape.in + ape.fill, 0, IN_BYTES - ape.fill);
	}
	return CE_OK;
}

static ce_status ape_open(ce_format *format)
{
	uint32_t audio_end;
	ce_status status = skip_id3v2(&ape.junk);
	if (status == CE_OK)
		status = parse_header(&audio_end);
	if (status == CE_OK)
		status = count_frames(audio_end);
	if (status != CE_OK)
		return status;
	format->sample_rate = ape.ctx.samplerate;
	format->channels = ape.ctx.channels;
	format->bits = ape.ctx.bps;
	format->total_frames = ape.total;
	ape.frame_bytes = ape.ctx.channels * ape.ctx.bps / 8;
	ape.position = 0;
	ape.skip = 0;
	ape.frame = 0;
	return start_at(ape.first);
}

/* Interleave decoded blocks [from, to) into ape.pcm as s16le or s24le. */
static uint32_t pack(uint32_t from, uint32_t to)
{
	uint8_t *out = ape.pcm;
	uint32_t channels = ape.ctx.channels;
	for (uint32_t i = from; i < to; i++) {
		for (uint32_t ch = 0; ch < channels; ch++) {
			uint32_t v = (uint32_t)ape.decoded[ch][i];
			*out++ = (uint8_t)v;
			*out++ = (uint8_t)(v >> 8);
			if (ape.ctx.bps == 24)
				*out++ = (uint8_t)(v >> 16);
		}
	}
	return (uint32_t)(out - ape.pcm);
}

static ce_status ape_decode(void)
{
	struct ape_ctx_t *c = &ape.ctx;
	int consumed;
	if (ape.position >= ape.total)
		return CE_END;
	ce_status status = refill();
	if (status != CE_OK)
		return status;
	if (ape.frame_left == 0) {
		c->currentframeblocks = (int)(ape.frame == c->totalframes - 1 ? c->finalframeblocks : c->blocksperframe);
		init_frame_decoder(c, ape.in + ape.at, &ape.firstbyte, &consumed);
		ape.at += (uint32_t)consumed;
		ape.frame_left = (uint32_t)c->currentframeblocks;
	}
	uint32_t n = ape.frame_left < BLOCKS ? ape.frame_left : BLOCKS;
	decode_chunk(c, ape.in + ape.at, &ape.firstbyte, &consumed, ape.decoded[0], ape.decoded[1], (int)n);
	ape.at += (uint32_t)consumed;
	ape.frame_left -= n;
	if (ape.frame_left == 0)
		ape.frame++;
	uint32_t dropped = ape.skip < n ? ape.skip : n;
	ape.skip -= dropped;
	ape.position += n - dropped;
	status = ce_out_write(ape.pcm, pack(dropped, n));
	if (status != CE_OK)
		return status;
	return ape.position >= ape.total ? CE_END : CE_OK;
}

static ce_status ape_seek(uint32_t frame)
{
	struct ape_ctx_t *c = &ape.ctx;
	uint8_t entry[4];
	ape.position = frame;
	if (frame >= ape.total)
		return CE_OK;
	ape.frame = frame / c->blocksperframe;
	ape.skip = frame - ape.frame * c->blocksperframe;
	ce_status status = read_at((uint32_t)c->seektablefilepos + 4 * ape.frame, entry, sizeof entry);
	if (status != CE_OK)
		return status;
	return start_at(le32(entry) + ape.junk);
}

static void ape_close(void)
{
}

const ce_codec ce_codec_ape = {
	.id = CE_CODEC_APE,
	.name = "ape",
	.open = ape_open,
	.decode = ape_decode,
	.seek = ape_seek,
	.close = ape_close,
};
CE_CODEC_REGISTER(ce_codec_ape);
