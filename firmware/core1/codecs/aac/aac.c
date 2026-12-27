/*
 * aac.c: AAC-LC and HE-AAC v1 and v2 in MP4/M4A through FAAD2's
 * fixed-point decoder, with its SBR and PS decoders.
 *
 * codecs/mp4demux finds the track and reads its packets. Each packet decodes
 * to 1024 samples of the AAC core, 2048 at twice the rate with SBR, at time
 * frames * packet, including the first one, whose output FAAD2 computes but
 * reports as empty; the edit list or iTunSMPB then trims the encoder delay
 * and padding. An AAC frame overlaps the one before it, so a seek decodes one
 * packet before the target and drops it.
 *
 * Plays object type 2 with 1024-sample frames, 1 or 2 channels, 8 to 96 kHz,
 * with SBR and PS signalled explicitly (object type 5 or 29, or the sync
 * extension) or implicitly, as s16le. The track's timescale is the output
 * rate. Where the AudioSpecificConfig leaves SBR open (an AAC core at 24 kHz
 * or less with no SBR signalled), a timescale of twice the core rate says
 * SBR. OPEN decodes the first packet to learn what the stream holds, keeps
 * its PCM for the first decode call and refuses a stream that does not play
 * at the timescale. Like ffmpeg, a mono core with SBR plays as stereo unless
 * the config rules PS out, since PS may start in any frame (patch 0008).
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#include <stddef.h>
#include <string.h>

#include "ce_codec.h"
#include "mp4demux.h"
#include "neaacdec.h"
#ifdef CE_HAND
#include "hand.h"
#endif

#define FRAME 1024       /* AAC core samples a packet */
#define FRAME_MAX 2048   /* with SBR */
#define PACKET_MAX 3072  /* twice the 6144 bits per channel ISO 14496-3 allows a stereo frame */
#define WINDOW 512       /* packets per table read, 12 s at 44.1 kHz */
#define SBR_PREROLL 10   /* packets an SBR seek decodes first: fdk-aac's SBR and PS header period */

/* The stream pool: an AAC-LC stream takes about 34 KiB in stereo, HE-AAC
 * v1 in stereo 125936 bytes and HE-AAC v2 144328 on core 1, 1080 short of
 * the 142 KiB (the 144th went to the EQ's crossfade, the 143rd to the
 * limiter's line). FAAD2's
 * structures hold pointers, which are 8 bytes on the host: it gets
 * POOL_HOST_EXTRA more. */
#define POOL_HOST_EXTRA (sizeof(void *) > 4 ? 8 * 1024 : 0)
#define POOL_BYTES (142 * 1024 + POOL_HOST_EXTRA)
static _Alignas(8) uint8_t pool[POOL_BYTES];

static struct {
	mp4_track track;
	NeAACDecHandle decoder;
	uint8_t *packet;
	int16_t *pcm;
	uint32_t channels;  /* output channels */
	uint32_t rate;      /* output rate */
	uint32_t frames;    /* output frames a packet */
	int pcm_held;       /* pcm holds the decode of packet held_index */
	int unwound;        /* a FAAD2 call ran the pool out: the decoder is unusable */
	int sbr;            /* SBR expected: a seek starts a new decoder */
	uint32_t pool_mark; /* the pool before the decoder */
	uint32_t held_index;
#ifdef CE_HAND
	int lent;    /* core 0 has the SBR code's room and the pool past LC_POOL */
	int sbr_met; /* a stream has SBR meanwhile */
#endif
} aac;

/* FAAD2's malloc and free are these on both builds (codec.mk renames
 * them), so its heap is the stream pool on the host as on core 1. FAAD2
 * does not check what malloc returns. The pool holds one SBR and PS
 * element; a stream with more than its config allows can run it out, and
 * then the FAAD2 call unwinds to the codec function that made it. */
#if defined(__arm__)
typedef void *faad_jump[5];
#define FAAD_TRY(jump) (__builtin_setjmp(jump) == 0)
#define FAAD_UNWIND(jump) __builtin_longjmp(jump, 1)
#else
#include <setjmp.h>
typedef jmp_buf faad_jump; /* libc's, so that ASan sees the unwind */
#define FAAD_TRY(jump) (setjmp(jump) == 0)
#define FAAD_UNWIND(jump) longjmp(jump, 1)
#endif

static faad_jump out_of_pool;

void *aac_malloc(size_t size);
void aac_free(void *block);

void *aac_malloc(size_t size)
{
	void *block = mp4_alloc((uint32_t)size);
	if (block == NULL)
		FAAD_UNWIND(out_of_pool);
	return block;
}

void aac_free(void *block)
{
	(void)block;
}

#if defined(__arm__)
#include <stdlib.h>

/* The rest of what FAAD2's SBR and PS decoders take from libc. */
int abs(int value)
{
	return value < 0 ? -value : value;
}

/* Sorts at most a few dozen frequency-band borders: insertion sort. */
void qsort(void *base, size_t count, size_t size, int (*compare)(const void *, const void *))
{
	uint8_t *items = base;
	uint8_t held[8];
	if (size > sizeof held)
		return;
	for (size_t i = 1; i < count; i++) {
		size_t j = i;
		memcpy(held, items + i * size, size);
		for (; j > 0 && compare(items + (j - 1) * size, held) > 0; j--)
			memcpy(items + j * size, items + (j - 1) * size, size);
		memcpy(items + j * size, held, size);
	}
}
#endif

#ifdef CE_HAND
/* An AAC-LC stream needs neither the SBR and PS code, which mp4.ld.S puts
 * last, nor most of the pool: the first one lends both to core 0 for good
 * (hand.h). A stream with SBR then needs the program loaded again, and its
 * OPEN says CE_ERR_STATE. One whose SBR comes after the first packet,
 * unannounced, plays its AAC core. */
#define LC_POOL (40 * 1024)
extern uint8_t __ce_last[];
int aac_sbr_there(void);

/* fill_element asks before it touches SBR (patch 0009). */
int aac_sbr_there(void)
{
	aac.sbr_met = aac.lent;
	return !aac.lent;
}

static void lend(void)
{
	if (aac.lent || mp4_pool_mark() > LC_POOL)
		return;
	aac.lent = 1;
	mp4_pool_limit(LC_POOL);
	CE_TOLD[0] = (uint32_t)__ce_last;
	CE_TOLD[1] = (uint32_t)(pool + LC_POOL);
	__asm__ volatile("dmb" ::: "memory");
	CE_TOLD[2] = (uint32_t)(pool + POOL_BYTES);
}
#define POOL_NOW (aac.lent ? LC_POOL : POOL_BYTES)
#else
#define POOL_NOW POOL_BYTES
#endif

/* What the AudioSpecificConfig says, from FAAD2's own parser. CE_OK when
 * this build plays it. */
static ce_status read_config(const mp4_track *t, mp4AudioSpecificConfig *asc)
{
	/* 0x40 is MPEG-4 audio, 0x66 to 0x68 the MPEG-2 AAC profiles. */
	if (t->object_type != 0x40 && (t->object_type < 0x66 || t->object_type > 0x68))
		return CE_ERR_UNSUPPORTED;
	if (t->config_bytes == 0)
		return CE_ERR_FORMAT;
	/* -1 is an object type this build does not decode. */
	signed char rc = (signed char)NeAACDecAudioSpecificConfig((unsigned char *)t->config, t->config_bytes, asc);
	if (rc != 0)
		return rc == -1 ? CE_ERR_UNSUPPORTED : CE_ERR_FORMAT;
	/* HE_AAC is an LC core with SBR signalled by the sync extension. */
	if ((asc->objectTypeIndex != LC && asc->objectTypeIndex != HE_AAC) || asc->frameLengthFlag != 0 ||
	    asc->channelsConfiguration > 2)
		return CE_ERR_UNSUPPORTED;
	return CE_OK;
}

/* NeAACDecClose would only free into the pool, which the next OPEN empties,
 * and walks state an unwound call may have left half built. */
static void aac_close(void)
{
	aac.decoder = NULL;
}

/* Decode the packet at the cursor into pcm, for the first decode call to
 * write. */
static ce_status decode_first(NeAACDecFrameInfo *info)
{
	uint32_t bytes;
	void *out = aac.pcm;
	ce_status status = mp4_read(&aac.track, aac.packet, PACKET_MAX, &bytes, &aac.held_index);
	if (status != CE_OK)
		return status == CE_END ? CE_ERR_FORMAT : status;
	NeAACDecDecode2(aac.decoder, info, aac.packet, bytes, &out, FRAME_MAX * 2 * sizeof(int16_t));
	if (info->error != 0 || info->channels < 1 || info->channels > 2)
		return CE_ERR_FORMAT;
	aac.pcm_held = 1;
	return CE_OK;
}

/* A new FAAD2 decoder for the track. */
static ce_status start_decoder(unsigned long *rate, unsigned char *channels)
{
	mp4_track *t = &aac.track;
	aac.decoder = NeAACDecOpen();
	if (aac.decoder == NULL)
		return CE_ERR_INTERNAL;
	NeAACDecConfigurationPtr config = NeAACDecGetCurrentConfiguration(aac.decoder);
	config->defObjectType = LC;
	config->outputFormat = FAAD_FMT_16BIT;
	config->downMatrix = 0;
	/* SBR is looked for in every stream; only a timescale says to expect it. */
	config->dontUpSampleImplicitSBR = 1;
	if (!NeAACDecSetConfiguration(aac.decoder, config))
		return CE_ERR_INTERNAL;
	/* NeAACDecInit2 returns a char, 0 or -1, and char is unsigned on ARM. */
	if (NeAACDecInit2(aac.decoder, t->config, t->config_bytes, rate, channels) != 0)
		return CE_ERR_FORMAT;
	return CE_OK;
}

static ce_status open_decoder(ce_format *format)
{
	mp4_track *t = &aac.track;
	mp4AudioSpecificConfig asc;
	unsigned long rate = 0;
	unsigned char channels = 0;
	ce_status status = read_config(t, &asc);
	if (status != CE_OK)
		return status;
	/* samplingFrequency is the SBR rate where SBR is signalled, and twice the
	 * core rate where FAAD2 assumes it (forceUpSampling): an AAC core at
	 * 24 kHz or less with SBR left open, where the timescale decides. The
	 * flags are plain char, unsigned on ARM, so "open" (-1) is only != 0. */
	uint32_t core_rate = asc.samplingFrequency;
	int sbr = 0;
	if (asc.sbr_present_flag == 1)
		sbr = asc.downSampledSBR != 1;
	else if (asc.forceUpSampling == 1)
		sbr = t->timescale == asc.samplingFrequency;
	if (sbr || asc.forceUpSampling == 1)
		core_rate /= 2;
	aac.packet = mp4_alloc(PACKET_MAX);
	aac.pcm = mp4_alloc(FRAME_MAX * 2 * sizeof(int16_t));
	if (aac.packet == NULL || aac.pcm == NULL)
		return CE_ERR_INTERNAL;
	aac.pool_mark = mp4_pool_mark();
	status = start_decoder(&rate, &channels);
	if (status != CE_OK)
		return status;
	if (channels < 1 || channels > 2)
		return CE_ERR_UNSUPPORTED;
	aac.rate = sbr ? 2 * core_rate : core_rate;
	aac.frames = FRAME * (aac.rate / core_rate);
	if (core_rate < CE_PCM_RATE_MIN || aac.rate > 96000)
		return CE_ERR_UNSUPPORTED;
	/* SBR's state, its noise generator above all, carries over from every
	 * frame before: OPEN decodes from the first packet, as ffmpeg does. A
	 * seek starts a new decoder SBR_PREROLL packets early, so that it has
	 * met an SBR and a PS header by the target: until then it plays the
	 * core only. */
	status = mp4_start(t, aac.frames, aac.rate, sbr ? UINT32_MAX : 1);
	if (status != CE_OK)
		return status;
	t->preroll = sbr ? SBR_PREROLL : 1;
	aac.sbr = sbr;
	NeAACDecFrameInfo info;
	status = decode_first(&info);
	if (status != CE_OK)
		return status;
	if (info.samplerate != aac.rate)
		return CE_ERR_UNSUPPORTED;
	aac.channels = info.channels;
	format->sample_rate = aac.rate;
	format->channels = aac.channels;
	format->bits = 16;
	format->total_frames = mp4_total_frames(t);
#ifdef CE_HAND
	if (!sbr && info.sbr == NO_SBR && !aac.sbr_met)
		lend();
#endif
	return CE_OK;
}

static ce_status aac_open(ce_format *format)
{
	aac.decoder = NULL;
	aac.pcm_held = 0;
	aac.unwound = 0;
#ifdef CE_HAND
	aac.sbr_met = 0;
#endif
	ce_status status = mp4_open(&aac.track, MP4_FORMAT_MP4A, WINDOW, pool, POOL_NOW);
	if (status == CE_OK)
		status = FAAD_TRY(out_of_pool) ? open_decoder(format) : CE_ERR_UNSUPPORTED;
#ifdef CE_HAND
	if (aac.lent && (status != CE_OK || aac.sbr_met))
		status = CE_ERR_STATE;
#endif
	if (status != CE_OK)
		aac_close();
	return status;
}

static ce_status aac_decode(void)
{
	NeAACDecFrameInfo info;
	uint32_t bytes, index, skip, count;
	void *out = aac.pcm;
	ce_status status;
	if (aac.pcm_held) {
		index = aac.held_index;
	} else {
		status = mp4_read(&aac.track, aac.packet, PACKET_MAX, &bytes, &index);
		if (status != CE_OK)
			return status;
		if (aac.unwound || !FAAD_TRY(out_of_pool)) {
			aac.unwound = 1;
			return CE_ERR_FORMAT;
		}
		NeAACDecDecode2(aac.decoder, &info, aac.packet, bytes, &out, FRAME_MAX * 2 * sizeof(int16_t));
		if (info.error != 0 || info.samplerate != aac.rate || info.channels != aac.channels)
			return CE_ERR_FORMAT;
	}
	aac.pcm_held = 0;
	mp4_take(&aac.track, index, aac.frames, &skip, &count);
	status = ce_out_write(aac.pcm + skip * aac.channels, count * aac.channels * sizeof(int16_t));
	if (status != CE_OK)
		return status;
	return mp4_done(&aac.track) ? CE_END : CE_OK;
}

static ce_status aac_seek(uint32_t frame)
{
	aac.pcm_held = 0;
	if (aac.unwound)
		return CE_ERR_FORMAT;
	if (aac.sbr) {
		/* PostSeekReset leaves SBR and PS state that depends on how far
		 * the decoder ran ahead of the seek. A new decoder does not. */
		unsigned long rate;
		unsigned char channels;
		mp4_pool_release(aac.pool_mark);
		if (!FAAD_TRY(out_of_pool) || start_decoder(&rate, &channels) != CE_OK) {
			aac.unwound = 1;
			return CE_ERR_FORMAT;
		}
		return mp4_seek(&aac.track, frame);
	}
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
