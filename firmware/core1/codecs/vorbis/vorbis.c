/*
 * vorbis.c: Ogg Vorbis with Tremor (the lowmem branch at full precision).
 *
 * Mono and stereo, 8 to 192 kHz, s16le output. Tremor's overlap-add rounds
 * to nearest (patches/0001), so the output is the round-to-nearest s16 of
 * its 24-bit fixed-point synthesis. Each link plays exactly its granule
 * range: the decoder's first packet gives no output, a short first page
 * trims the start and the last page's granule cuts the end. Lost pages
 * become silence of their length.
 *
 * Tremor allocates its setup from a fixed pool that each link start empties;
 * a stream whose setup does not fit is refused with CE_ERR_UNSUPPORTED.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#include "ce_codec.h"
#include "ce_ogg.h"
#include "ivorbiscodec.h"
#include "codec_internal.h"

#if !defined(__arm__)
#include <stdlib.h>
#endif
#if defined(__SANITIZE_ADDRESS__)
#include <sanitizer/asan_interface.h>
#endif

#define WINDOW_BYTES (32 * 1024)
#define POOL_BYTES (56 * 1024)
#define PCM_FRAMES 1024

/* Tremor's allocator (codec.mk renames malloc, calloc and free in its
 * sources). Every block counts against POOL_BYTES on both builds; on the
 * host the blocks come from malloc so that ASan sees their bounds. */
void *ce_vorbis_malloc(size_t bytes);
void *ce_vorbis_calloc(size_t count, size_t bytes);
void ce_vorbis_free(void *block);

static struct {
	ce_ogg ogg;
	vorbis_info vi;
	vorbis_comment vc;
	vorbis_dsp_state *dsp;
	uint32_t channels;
	int64_t pos;      /* granule of the next sample the decoder produces */
	int64_t next_out; /* granule of the next sample to output */
	int64_t conceal_to;
	int pending;
	int headers;      /* header packets passed to Tremor */
	ce_ogg_packet pkt;
	uint32_t pool_used;
	void *jump[5];    /* __builtin_setjmp buffer for a full pool */
#if defined(__arm__)
	_Alignas(8) uint8_t pool[POOL_BYTES];
#else
	void *blocks[1024];
	uint32_t nblocks;
#endif
	int16_t pcm[PCM_FRAMES * 2];
	uint8_t window[WINDOW_BYTES];
} vb;

static void pool_full(void)
{
#if defined(__SANITIZE_ADDRESS__)
	__asan_handle_no_return();
#endif
	__builtin_longjmp(vb.jump, 1);
}

void *ce_vorbis_malloc(size_t bytes)
{
	uint32_t size = (uint32_t)((bytes + 7) & ~(size_t)7);
	if (bytes > POOL_BYTES || size > POOL_BYTES - vb.pool_used)
		pool_full();
#if defined(__arm__)
	void *block = vb.pool + vb.pool_used;
#else
	if (vb.nblocks == sizeof vb.blocks / sizeof vb.blocks[0])
		pool_full();
	void *block = malloc(size ? size : 1);
	if (block == NULL)
		pool_full();
	vb.blocks[vb.nblocks++] = block;
#endif
	vb.pool_used += size;
	memset(block, 0, size);
	return block;
}

void *ce_vorbis_calloc(size_t count, size_t bytes)
{
	if (bytes != 0 && count > POOL_BYTES / bytes)
		pool_full();
	return ce_vorbis_malloc(count * bytes);
}

void ce_vorbis_free(void *block)
{
	(void)block;
}

static void pool_reset(void)
{
#if !defined(__arm__)
	for (uint32_t i = 0; i < vb.nblocks; i++)
		free(vb.blocks[i]);
	vb.nblocks = 0;
#endif
	vb.pool_used = 0;
	vb.dsp = NULL;
}

static int vorbis_ident(const uint8_t *packet, uint32_t bytes)
{
	return bytes >= 7 && packet[0] == 1 && memcmp(packet + 1, "vorbis", 6) == 0;
}

/* Blocksize of an audio packet from its first byte, 0 when it has none. */
static long blocksize(const uint8_t *head)
{
	const codec_setup_info *ci = vb.vi.codec_setup;
	if (ci == NULL || (head[0] & 1))
		return 0;
	uint32_t bits = 0;
	for (uint32_t v = (uint32_t)ci->modes - 1; v; v >>= 1)
		bits++;
	uint32_t mode = (head[0] >> 1) & ((1u << bits) - 1);
	if (mode >= (uint32_t)ci->modes)
		return 0;
	return ci->blocksizes[ci->mode_param[mode].blockflag];
}

static uint32_t vorbis_samples(void *ctx, const uint8_t *head, uint32_t bytes, const uint8_t *prev)
{
	(void)ctx;
	if (bytes == 0 || prev == NULL)
		return 0;
	long cur = blocksize(head), before = blocksize(prev);
	return cur && before ? (uint32_t)(before / 4 + cur / 4) : 0;
}

static int headerin(uint8_t *data, uint32_t bytes)
{
	ogg_buffer buffer = {.data = data, .size = (long)bytes, .refcount = 1};
	ogg_reference ref = {.buffer = &buffer, .begin = 0, .length = (long)bytes, .next = NULL};
	ogg_packet op = {.packet = &ref, .bytes = (long)bytes, .b_o_s = vb.headers == 0, .granulepos = -1,
			 .packetno = vb.headers};
	vb.headers++;
	return vorbis_dsp_headerin(&vb.vi, &vb.vc, &op);
}

/* Parse the three headers into a fresh pool. Called inside setjmp. */
static ce_status parse_headers(void)
{
	/* The comments are not needed, and cover art can be large: Tremor reads
	 * an empty comment header instead of the stream's. */
	static const uint8_t no_comments[] = {3, 'v', 'o', 'r', 'b', 'i', 's', 0, 0, 0, 0, 0, 0, 0, 0, 1};
	uint8_t comments[sizeof no_comments];
	ce_ogg_packet p;
	vorbis_info_init(&vb.vi);
	vorbis_comment_init(&vb.vc);
	vb.headers = 0;
	for (int i = 0; i < 3; i++) {
		ce_status st = ce_ogg_next(&vb.ogg, &p);
		if (st != CE_OK)
			return st;
		if (p.bytes < 7 || p.data[0] != 2 * i + 1 || memcmp(p.data + 1, "vorbis", 6) != 0)
			return CE_ERR_FORMAT;
		if (i == 1) {
			memcpy(comments, no_comments, sizeof comments);
			if (headerin(comments, sizeof comments) != 0)
				return CE_ERR_INTERNAL;
			continue;
		}
		if (p.bytes < p.total)
			return CE_ERR_UNSUPPORTED;
		int r = headerin(p.data, p.bytes);
		if (r != 0)
			return r == OV_EVERSION ? CE_ERR_UNSUPPORTED : CE_ERR_FORMAT;
		if (i == 0 && (vb.vi.channels < 1 || vb.vi.channels > 2 || vb.vi.rate < CE_PCM_RATE_MIN ||
			       vb.vi.rate > CE_PCM_RATE_MAX))
			return vb.vi.channels < 1 ? CE_ERR_FORMAT : CE_ERR_UNSUPPORTED;
	}
	vb.dsp = vorbis_dsp_create(&vb.vi);
	return CE_OK;
}

static ce_status vorbis_headers(void *ctx, uint32_t *rate, uint32_t *channels, uint32_t *skip)
{
	(void)ctx;
	pool_reset();
	ce_status st;
	if (__builtin_setjmp(vb.jump) == 0)
		st = parse_headers();
	else
		st = CE_ERR_UNSUPPORTED;
	if (st != CE_OK) {
		memset(&vb.vi, 0, sizeof vb.vi);
		pool_reset();
		return st;
	}
	vb.channels = (uint32_t)vb.vi.channels;
	*rate = (uint32_t)vb.vi.rate;
	*channels = vb.channels;
	*skip = 0;
	return CE_OK;
}

static const ce_ogg_codec vorbis_ogg = {
	.ident = vorbis_ident,
	.samples = vorbis_samples,
	.headers = vorbis_headers,
};

static const ce_ogg_link *link_now(void)
{
	return &vb.ogg.links[vb.ogg.link];
}

static void reset_decode(void)
{
	vb.pending = 0;
	vb.conceal_to = 0;
	if (vb.dsp != NULL)
		vorbis_dsp_restart(vb.dsp);
}

static ce_status vorbis_open(ce_format *format)
{
	uint32_t rate, channels;
	pool_reset();
	memset(&vb, 0, offsetof(__typeof__(vb), pool_used));
	ce_status st = ce_ogg_open(&vb.ogg, &vorbis_ogg, NULL, vb.window, sizeof vb.window, &rate, &channels);
	if (st != CE_OK) {
		pool_reset();
		return st;
	}
	format->sample_rate = rate;
	format->channels = channels;
	format->bits = 16;
	format->total_frames = vb.ogg.frames;
	vb.next_out = link_now()->lo;
	return CE_OK;
}

/* n samples at granule pos in vb.pcm: write the part in [next_out, hi). */
static ce_status emit(uint32_t n)
{
	int64_t from = vb.pos > vb.next_out ? vb.pos : vb.next_out;
	int64_t to = vb.pos + n < link_now()->hi ? vb.pos + n : link_now()->hi;
	ce_status st = CE_OK;
	if (to > from) {
		st = ce_out_write(vb.pcm + (uint32_t)(from - vb.pos) * vb.channels,
				  (uint32_t)(to - from) * vb.channels * sizeof(int16_t));
		if (st == CE_OK)
			vb.next_out = to;
	}
	vb.pos += n;
	return st;
}

static ce_status conceal(void)
{
	int64_t gap = vb.conceal_to - vb.pos;
	uint32_t n = gap < PCM_FRAMES ? (uint32_t)gap : PCM_FRAMES;
	memset(vb.pcm, 0, n * vb.channels * sizeof vb.pcm[0]);
	return emit(n);
}

static ce_status next_link(void)
{
	if (vb.ogg.link + 1 >= vb.ogg.nlinks)
		return CE_END;
	ce_status st = ce_ogg_start_link(&vb.ogg, vb.ogg.link + 1);
	if (st != CE_OK)
		return st;
	vb.next_out = link_now()->lo;
	reset_decode();
	return CE_OK;
}

static ce_status vorbis_decode(void)
{
	if (vb.next_out >= link_now()->hi)
		return next_link();
	if (vb.pos < vb.conceal_to)
		return conceal();
	int n = vorbis_dsp_pcmout(vb.dsp, vb.pcm, PCM_FRAMES);
	if (n > 0) {
		vorbis_dsp_read(vb.dsp, n);
		return emit((uint32_t)n);
	}
	if (vb.pending) {
		vb.pending = 0;
	} else {
		ce_status st = ce_ogg_next(&vb.ogg, &vb.pkt);
		if (st == CE_OGG_LINK_END) {
			vb.pos = vb.next_out;
			vb.conceal_to = link_now()->hi;
			return CE_OK;
		}
		if (st != CE_OK)
			return st;
		if (vb.pkt.restart) {
			vorbis_dsp_restart(vb.dsp);
			if (vb.pkt.restart == CE_OGG_RESTART_HOLE && vb.pkt.anchor > vb.pos) {
				vb.conceal_to = vb.pkt.anchor;
				vb.pending = 1;
				return CE_OK;
			}
			vb.pos = vb.pkt.anchor;
		}
	}
	if (vb.pkt.bytes == 0)
		return CE_OK;
	ogg_buffer buffer = {.data = vb.pkt.data, .size = (long)vb.pkt.bytes, .refcount = 1};
	ogg_reference ref = {.buffer = &buffer, .begin = 0, .length = (long)vb.pkt.bytes, .next = NULL};
	ogg_packet op = {.packet = &ref, .bytes = (long)vb.pkt.bytes, .granulepos = -1, .packetno = 3};
	/* A packet Tremor rejects adds nothing; the stream goes on. */
	(void)vorbis_dsp_synthesis(vb.dsp, &op, 1);
	return CE_OK;
}

static ce_status vorbis_seek(uint32_t frame)
{
	reset_decode();
	ce_status st = ce_ogg_seek(&vb.ogg, frame, 0);
	if (st != CE_OK)
		return st;
	const ce_ogg_link *link = link_now();
	vb.next_out = link->lo + (frame - link->first_frame);
	vb.pos = vb.next_out;
	return CE_OK;
}

static void vorbis_close(void)
{
	pool_reset();
}

const ce_codec ce_codec_vorbis = {
	.id = CE_CODEC_VORBIS,
	.name = "vorbis",
	.open = vorbis_open,
	.decode = vorbis_decode,
	.seek = vorbis_seek,
	.close = vorbis_close,
};
CE_CODEC_REGISTER(ce_codec_vorbis);
