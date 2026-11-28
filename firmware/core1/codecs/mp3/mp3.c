/*
 * mp3.c: MPEG-1, MPEG-2 and MPEG-2.5 audio, Layers I, II and III, decoded by
 * libmad (upstream/, fixed point). Output is s24le, or s16le when built with
 * -DMP3_PCM_BITS=16, rounded to nearest and clipped.
 *
 * The stream is the bytes between any ID3v2 tags at the start and any APEv2
 * and ID3v1 tags at the end. Open finds the first frame and reads its Xing,
 * Info or VBRI header the way ffmpeg's mp3 demuxer does, so that the output
 * has ffmpeg's sample count:
 *   - A Layer III first frame with a Xing, Info or VBRI header that gives a
 *     frame count or a byte count is not audio and is skipped.
 *   - A LAME tag (encoder "LAME", "Lavf" or "Lavc") gives the encoder delay
 *     and padding. Output drops delay + 529 samples (the decoder delay) at
 *     the start and stops padding - 529 samples before the end of the last
 *     frame the header counts.
 *   - The header's frame count is trusted unless the file is shorter than
 *     its byte count (truncated) or longer by more than 1/16 (ffmpeg takes
 *     that for a concatenation and ignores the count). Without a count, open
 *     reads every frame header to count the frames.
 *   - A last frame cut short by the end of the file still plays, with zeros
 *     for its missing bytes, as long as its 4-byte header is whole.
 * Every frame with the first frame's layer and rate plays as one frame of
 * samples, as silence when its body does not decode. Frames of another layer
 * or rate are skipped, by the decoder and by the frame count alike.
 *
 * Seeking is exact. The decoder keeps a sparse index of frame offsets, filled
 * as frames are read. A seek walks frame headers from the nearest indexed
 * frame to the target, then restarts decoding early enough that the frame
 * before the target decodes in full: two frames early for Layer I (the
 * synthesis filter remembers 16 of its 12-slot frames), one for Layer II,
 * and for Layer III as many as hold the bit reservoir of the frame before
 * the target. Samples before the target are dropped.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#include <stddef.h>
#include <string.h>

#include "ce_codec.h"

#pragma GCC diagnostic push
#pragma GCC diagnostic ignored "-Wstrict-prototypes"
#include "mad.h"
#pragma GCC diagnostic pop

#ifndef MP3_PCM_BITS
#define MP3_PCM_BITS 24
#endif
#if MP3_PCM_BITS != 16 && MP3_PCM_BITS != 24
#error "MP3_PCM_BITS must be 16 or 24"
#endif
#define PCM_SHIFT (MAD_F_FRACBITS + 1 - MP3_PCM_BITS)
#define PCM_MAX ((1 << (MP3_PCM_BITS - 1)) - 1)
#define PCM_MIN (-(1 << (MP3_PCM_BITS - 1)))

#define IN_BYTES 8192        /* input window: two of the largest frames and the guard */
#define SEARCH_BYTES 65536   /* how far open looks for the first frame, as ffmpeg does */
#define DECODER_DELAY 529    /* samples every decoder adds; the LAME tag counts without them */
#define INDEX_SLOTS 1024     /* sparse frame index; the stride doubles when it fills */
#define INDEX_STRIDE 8
#define HISTORY 32           /* frames a seek may decode before its target */
#define MAX_SPF 1152
#define ID3V2_HEADER 10
#define ID3V1_BYTES 128
#define APE_FOOTER 32
#define APE_HAS_HEADER 0x80000000u
#define SAME_STREAM 0xFFFE0C00u /* sync, version, layer and rate bits of a header */
#define FOLLOW 2               /* frames that must repeat the first frame's header */

_Static_assert(MAD_BUFFER_GUARD < IN_BYTES / 2, "the window holds a frame and its guard");

typedef struct seen {
	uint32_t offset;     /* file offset of the frame */
	uint16_t payload;    /* Layer III: bytes after the side information */
	uint16_t reservoir;  /* Layer III: main_data_begin */
} seen;

static struct {
	struct mad_stream stream;
	struct mad_frame frame;
	struct mad_synth synth;
	unsigned char main_data[MAD_BUFFER_MDLEN];
	mad_fixed_t overlap[2][32][18];

	/* Input window: buf[0] is file offset buf_offset, buf_real bytes are
	 * file data and zeros follow when at_end. */
	uint8_t buf[IN_BYTES];
	uint32_t buf_offset;
	uint32_t buf_real;
	int at_end;
	ce_status in_status; /* CE_ERR_IO once a read failed */

	uint32_t audio_start; /* first audio frame */
	uint32_t audio_end;   /* end of the frames, before trailing tags */
	uint32_t layer;
	uint32_t rate;
	uint32_t channels;
	uint32_t spf;          /* samples per frame */
	unsigned long freerate; /* bit/s of a free-format stream, else 0 */
	uint64_t skip;         /* samples dropped at the start */
	uint64_t out_end;      /* skip + total_frames */
	uint64_t out_next;     /* sample (counted from the first frame) to write next */
	uint32_t next_frame;   /* number of the frame the stream reads next */

	uint32_t index[INDEX_SLOTS]; /* offset of frame k * index_stride */
	uint32_t index_used;
	uint32_t index_stride;
	uint32_t known;              /* frames 0 .. known - 1 have been seen */
	seen history[HISTORY];

	uint8_t pcm[MAX_SPF * 2 * 3];
} mp3;

static uint32_t smaller(uint32_t a, uint32_t b)
{
	return a < b ? a : b;
}

static uint32_t be16(const uint8_t *p)
{
	return (uint32_t)p[0] << 8 | p[1];
}

static uint32_t be32(const uint8_t *p)
{
	return be16(p) << 16 | be16(p + 2);
}

static uint32_t le32(const uint8_t *p)
{
	return (uint32_t)p[0] | (uint32_t)p[1] << 8 | (uint32_t)p[2] << 16 | (uint32_t)p[3] << 24;
}

static ce_status end_status(void)
{
	return mp3.in_status != CE_OK ? mp3.in_status : CE_END;
}

/* Read n bytes at offset into dst. CE_OK, CE_END when the file is shorter,
 * or the input error. */
static ce_status read_at(uint32_t offset, uint8_t *dst, uint32_t n)
{
	ce_status status = ce_in_seek(offset);
	if (status != CE_OK)
		return status;
	if (ce_in_read(dst, n) == n)
		return CE_OK;
	return ce_in_error() != CE_OK ? ce_in_error() : CE_END;
}

/* Move the unread part of the window to its start and append file bytes.
 * At the end of the audio, zeros fill the window so that libmad can decode a
 * last frame the file cuts short. After a read error only libmad's guard
 * follows, so that no frame missing a byte decodes. sync says whether the
 * unread part starts with a frame (libmad clears its flag on every failure,
 * running out of bytes included). */
static ce_status refill(int sync)
{
	uint32_t drop = 0;
	if (mp3.stream.buffer != NULL)
		drop = smaller((uint32_t)(mp3.stream.next_frame - mp3.buf), mp3.buf_real);
	uint32_t keep = mp3.buf_real - drop;
	if (mp3.at_end && (keep == 0 || drop == 0))
		return end_status();
	if (drop == 0 && keep >= IN_BYTES - MAD_BUFFER_GUARD) {
		/* No frame starting here fits the window: drop a byte and resync. */
		drop = 1;
		keep--;
		sync = 0;
	}
	memmove(mp3.buf, mp3.buf + drop, keep);
	mp3.buf_offset += drop;
	uint32_t real = keep;
	uint32_t padded = keep;
	if (!mp3.at_end) {
		uint32_t at = mp3.buf_offset + keep;
		uint32_t want = smaller(IN_BYTES - MAD_BUFFER_GUARD - keep, mp3.audio_end - at);
		uint32_t got = ce_in_read(mp3.buf + keep, want);
		real += got;
		padded = real;
		if (got < want && ce_in_error() == CE_INTERRUPTED) {
			mp3.buf_real = real;
			mad_stream_buffer(&mp3.stream, mp3.buf, real);
			return CE_INTERRUPTED;
		}
		if (got < want && ce_in_error() != CE_OK) {
			mp3.in_status = ce_in_error();
			mp3.at_end = 1;
			padded = real + MAD_BUFFER_GUARD;
		} else if (got < want || at + got == mp3.audio_end) {
			mp3.at_end = 1;
			padded = IN_BYTES;
		}
	} else {
		padded = mp3.in_status != CE_OK ? real + MAD_BUFFER_GUARD : IN_BYTES;
	}
	memset(mp3.buf + real, 0, padded - real);
	mp3.buf_real = real;
	mad_stream_buffer(&mp3.stream, mp3.buf, padded);
	mp3.stream.sync = sync;
	return CE_OK;
}

/* Restart libmad and the window at the start of frame number frame (sync)
 * or at a point to search from. */
static ce_status go_to(uint32_t offset, uint32_t frame, int sync)
{
	mad_stream_init(&mp3.stream);
	mp3.stream.main_data = &mp3.main_data;
	/* ffmpeg ignores CRCs too; some encoders write wrong ones in every frame. */
	mad_stream_options(&mp3.stream, MAD_OPTION_IGNORECRC);
	/* libmad measures a free-format bitrate from the distance to the next
	 * sync word, which inside audio data can be a false one. Keep the rate
	 * that open measured, and checked against the frames that follow. */
	mp3.stream.freerate = mp3.freerate;
	mad_frame_init(&mp3.frame);
	mp3.frame.overlap = &mp3.overlap;
	mad_frame_mute(&mp3.frame);
	mad_synth_init(&mp3.synth);
	mp3.buf_offset = offset;
	mp3.buf_real = 0;
	mp3.at_end = 0;
	mp3.in_status = CE_OK;
	mp3.next_frame = frame;
	ce_status status = ce_in_seek(offset);
	return status != CE_OK ? status : refill(sync);
}

static uint32_t offset_of(const unsigned char *p)
{
	return mp3.buf_offset + (uint32_t)(p - mp3.buf);
}

/* Remember the offset of the next unseen frame in the sparse index. */
static void note(uint32_t frame, uint32_t offset)
{
	if (frame != mp3.known)
		return;
	mp3.known++;
	if (frame % mp3.index_stride != 0)
		return;
	if (mp3.index_used == INDEX_SLOTS) {
		for (uint32_t i = 0; i < INDEX_SLOTS / 2; i++)
			mp3.index[i] = mp3.index[2 * i];
		mp3.index_used = INDEX_SLOTS / 2;
		mp3.index_stride *= 2;
		if (frame % mp3.index_stride != 0)
			return;
	}
	mp3.index[mp3.index_used++] = offset;
}

/* Decode the next header of a frame of this stream into mp3.frame.header and
 * count the frame. CE_END after the last frame, or an input error. */
static ce_status next_header(uint32_t *frame, uint32_t *offset)
{
	for (;;) {
		int sync = mp3.stream.sync;
		if (mad_header_decode(&mp3.frame.header, &mp3.stream) == 0) {
			const struct mad_header *h = &mp3.frame.header;
			if ((uint32_t)(mp3.stream.this_frame - mp3.buf) + 4 > mp3.buf_real)
				return end_status();
			if (h->layer != mp3.layer || h->samplerate != mp3.rate)
				continue;
			*frame = mp3.next_frame++;
			*offset = offset_of(mp3.stream.this_frame);
			note(*frame, *offset);
			return CE_OK;
		}
		if (mp3.stream.error == MAD_ERROR_BUFLEN) {
			ce_status status = refill(sync);
			if (status != CE_OK)
				return status;
		} else if (!MAD_RECOVERABLE(mp3.stream.error)) {
			return CE_ERR_INTERNAL;
		}
	}
}

/* Layer III bookkeeping for a seek: the frame's payload after its side
 * information and its main_data_begin. */
static seen describe(uint32_t offset)
{
	const struct mad_header *h = &mp3.frame.header;
	const unsigned char *p = mp3.stream.this_frame + 4 + (h->flags & MAD_FLAG_PROTECTION ? 2 : 0);
	int lsf = (h->flags & MAD_FLAG_LSF_EXT) != 0;
	int mono = h->mode == MAD_MODE_SINGLE_CHANNEL;
	uint32_t side = lsf ? (mono ? 9 : 17) : (mono ? 17 : 32);
	uint32_t length = (uint32_t)(mp3.stream.next_frame - mp3.stream.this_frame);
	uint32_t used = (uint32_t)(p - mp3.stream.this_frame) + side;
	seen s = {offset, 0, 0};
	if (h->layer == MAD_LAYER_III) {
		s.payload = (uint16_t)(length > used ? length - used : 0);
		s.reservoir = (uint16_t)(lsf ? p[0] : (uint32_t)p[0] << 1 | p[1] >> 7);
	}
	return s;
}

typedef struct vbr_tag {
	int found;
	int lame;
	uint32_t frames;
	uint32_t bytes;
	uint32_t delay;
	uint32_t padding;
} vbr_tag;

/* The Xing, Info or VBRI header of a first frame f of n bytes, read as
 * ffmpeg's mp3 demuxer reads it. */
static vbr_tag parse_tag(const uint8_t *f, uint32_t n, const struct mad_header *h)
{
	vbr_tag tag = {0};
	if (h->layer != MAD_LAYER_III)
		return tag;
	int lsf = (h->flags & MAD_FLAG_LSF_EXT) != 0;
	int mono = h->mode == MAD_MODE_SINGLE_CHANNEL;
	uint32_t at = 4 + (lsf ? (mono ? 9 : 17) : (mono ? 17 : 32));
	if (at + 8 <= n && (memcmp(f + at, "Xing", 4) == 0 || memcmp(f + at, "Info", 4) == 0)) {
		uint32_t flags = be32(f + at + 4);
		uint32_t p = at + 8;
		tag.found = 1;
		if ((flags & 1) && p + 4 <= n) {
			tag.frames = be32(f + p);
			p += 4;
		}
		if ((flags & 2) && p + 4 <= n) {
			tag.bytes = be32(f + p);
			p += 4;
		}
		p += (flags & 4 ? 100 : 0) + (flags & 8 ? 4 : 0);
		if (p + 24 <= n && (memcmp(f + p, "LAME", 4) == 0 || memcmp(f + p, "Lavf", 4) == 0 ||
				    memcmp(f + p, "Lavc", 4) == 0)) {
			uint32_t v = (uint32_t)f[p + 21] << 16 | be16(f + p + 22);
			tag.lame = 1;
			tag.delay = v >> 12;
			tag.padding = v & 0xFFF;
		}
	}
	if (54 <= n && memcmp(f + 36, "VBRI", 4) == 0 && be16(f + 40) == 1) {
		tag.found = 1;
		tag.bytes = be32(f + 46);
		tag.frames = be32(f + 50);
	}
	return tag;
}

/* Skip the ID3v2 tags at the start; find the APEv2 and ID3v1 tags at the end. */
static ce_status find_audio(void)
{
	uint8_t t[APE_FOOTER];
	uint32_t size = ce_in_size();
	uint32_t start = 0;
	ce_status status = read_at(0, t, 8);
	/* WAV, AIFF, FLAC, Ogg and MP4 files are not MPEG streams, though their
	 * samples can pass for a run of frames (a steady tone repeats bytes). */
	if (status == CE_OK && (memcmp(t, "RIFF", 4) == 0 || memcmp(t, "FORM", 4) == 0 || memcmp(t, "fLaC", 4) == 0 ||
				memcmp(t, "OggS", 4) == 0 || memcmp(t + 4, "ftyp", 4) == 0))
		return CE_ERR_FORMAT;
	while ((status = read_at(start, t, ID3V2_HEADER)) == CE_OK && memcmp(t, "ID3", 3) == 0 && t[3] != 0xFF &&
	       t[4] != 0xFF && ((t[6] | t[7] | t[8] | t[9]) & 0x80) == 0) {
		uint32_t tag = (uint32_t)t[6] << 21 | (uint32_t)t[7] << 14 | (uint32_t)t[8] << 7 | t[9];
		tag += ID3V2_HEADER + (t[5] & 0x10 ? ID3V2_HEADER : 0);
		start = tag < size - start ? start + tag : size;
	}
	if (status != CE_OK && status != CE_END)
		return status;
	uint32_t end = size;
	if (end - start >= ID3V1_BYTES) {
		status = read_at(end - ID3V1_BYTES, t, 3);
		if (status != CE_OK)
			return status;
		if (memcmp(t, "TAG", 3) == 0)
			end -= ID3V1_BYTES;
	}
	if (end - start >= APE_FOOTER) {
		status = read_at(end - APE_FOOTER, t, APE_FOOTER);
		if (status != CE_OK)
			return status;
		uint32_t tag = le32(t + 12) + (le32(t + 20) & APE_HAS_HEADER ? APE_FOOTER : 0);
		if (memcmp(t, "APETAGEX", 8) == 0 && tag <= end - start)
			end -= tag;
	}
	mp3.audio_start = start;
	mp3.audio_end = end;
	return CE_OK;
}

/* Whether the FOLLOW frames after the one just decoded repeat its version,
 * layer and rate, or the data ends first. */
static int frames_follow(void)
{
	struct mad_stream peek = mp3.stream;
	struct mad_header header;
	uint32_t first = be32(mp3.stream.this_frame);
	for (int i = 0; i < FOLLOW; i++) {
		if ((uint32_t)(peek.next_frame - mp3.buf) + 4 > mp3.buf_real)
			return 1;
		peek.sync = 1;
		if (mad_header_decode(&header, &peek) != 0)
			return peek.error == MAD_ERROR_BUFLEN && mp3.at_end;
		if (((be32(peek.this_frame) ^ first) & SAME_STREAM) != 0)
			return 0;
	}
	return 1;
}

/* The first frame that the next FOLLOW frames repeat (or that ends the
 * file), within SEARCH_BYTES of the start of the audio. */
static ce_status find_first_frame(void)
{
	ce_status status = go_to(mp3.audio_start, 0, 1);
	while (status == CE_OK) {
		mp3.stream.sync = 1;
		if (mad_header_decode(&mp3.frame.header, &mp3.stream) == 0) {
			const unsigned char *at = mp3.stream.this_frame;
			if ((uint32_t)(at - mp3.buf) + 4 > mp3.buf_real)
				return CE_ERR_FORMAT;
			if (at - mp3.buf > IN_BYTES / 2 && !mp3.at_end) {
				/* Check the frames that follow with a full window. */
				mp3.stream.next_frame = at;
				status = refill(1);
				continue;
			}
			if (frames_follow())
				return CE_OK;
			mp3.stream.next_frame = at + 1;
		} else if (mp3.stream.error == MAD_ERROR_BUFLEN) {
			status = refill(1);
		} else if (!MAD_RECOVERABLE(mp3.stream.error)) {
			return CE_ERR_INTERNAL;
		}
		if (offset_of(mp3.stream.next_frame) - mp3.audio_start > SEARCH_BYTES)
			return CE_ERR_FORMAT;
	}
	return status == CE_END ? CE_ERR_FORMAT : status;
}

/* Count the frames from the first audio frame to the end. */
static ce_status count_frames(uint32_t *frames)
{
	uint32_t frame;
	uint32_t offset;
	ce_status status = go_to(mp3.audio_start, 0, 1);
	while (status == CE_OK)
		status = next_header(&frame, &offset);
	*frames = mp3.next_frame;
	return status == CE_END ? CE_OK : status;
}

static ce_status mp3_open(ce_format *format)
{
	memset(&mp3, 0, sizeof mp3);
	mp3.index_stride = INDEX_STRIDE;
	ce_status status = find_audio();
	if (status == CE_OK)
		status = find_first_frame();
	if (status != CE_OK)
		return status;
	const struct mad_header *h = &mp3.frame.header;
	const uint8_t *first = mp3.stream.this_frame;
	uint32_t first_offset = offset_of(first);
	uint32_t length = (uint32_t)(mp3.stream.next_frame - first);
	vbr_tag tag = parse_tag(first, length, h);
	mp3.layer = h->layer;
	mp3.rate = h->samplerate;
	mp3.channels = MAD_NCHANNELS(h);
	mp3.spf = 32 * MAD_NSBSAMPLES(h);
	mp3.freerate = mp3.stream.freerate;
	mp3.audio_start = first_offset + (tag.found && (tag.frames || tag.bytes) ? length : 0);

	uint32_t size = ce_in_size();
	uint32_t after = size - first_offset >= 4 ? size - first_offset - 4 : 0;
	if (tag.bytes && after > tag.bytes && after - tag.bytes > tag.bytes >> 4)
		tag.frames = 0; /* ffmpeg reads this as a concatenation of files */
	uint32_t frames = tag.frames;
	if (frames == 0 || (tag.bytes && size - first_offset < tag.bytes)) {
		status = count_frames(&frames);
		if (status != CE_OK)
			return status;
	}
	if (frames == 0)
		return CE_ERR_FORMAT;
	uint64_t end = (uint64_t)frames * mp3.spf;
	if (tag.lame) {
		mp3.skip = tag.delay + DECODER_DELAY;
		uint64_t counted = (uint64_t)tag.frames * mp3.spf + DECODER_DELAY;
		uint64_t last = counted > tag.padding ? counted - tag.padding : 0;
		if (tag.frames && last < end)
			end = last;
	}
	uint64_t total = end > mp3.skip ? end - mp3.skip : 0;
	if (total >= CE_FRAMES_UNKNOWN)
		total = CE_FRAMES_UNKNOWN - 1;
	mp3.out_end = mp3.skip + total;
	mp3.out_next = mp3.skip;
	format->sample_rate = mp3.rate;
	format->channels = mp3.channels;
	format->bits = MP3_PCM_BITS;
	format->total_frames = (uint32_t)total;
	return go_to(mp3.audio_start, 0, 1);
}

static int32_t pcm_sample(mad_fixed_t x)
{
	if (x >= MAD_F_ONE)
		return PCM_MAX;
	if (x < -MAD_F_ONE)
		return PCM_MIN;
	int32_t s = (x + (1 << (PCM_SHIFT - 1))) >> PCM_SHIFT;
	return s > PCM_MAX ? PCM_MAX : s;
}

static ce_status mp3_decode(void)
{
	uint32_t frame;
	uint32_t offset;
	if (mp3.out_next >= mp3.out_end)
		return CE_END;
	ce_status status = next_header(&frame, &offset);
	if (status != CE_OK)
		return status;
	const unsigned char *next = mp3.stream.next_frame;
	if (mad_frame_decode(&mp3.frame, &mp3.stream) != 0) {
		/* The header decoded, so the frame plays, as silence, and the
		 * next one starts where the header says. */
		mad_frame_mute(&mp3.frame);
		mp3.stream.next_frame = next;
		mp3.stream.sync = 1;
	}
	mad_synth_frame(&mp3.synth, &mp3.frame);

	uint64_t start = (uint64_t)frame * mp3.spf;
	uint64_t from = mp3.out_next > start ? mp3.out_next : start;
	uint64_t to = start + mp3.synth.pcm.length < mp3.out_end ? start + mp3.synth.pcm.length : mp3.out_end;
	if (from >= to)
		return CE_OK;
	/* A frame whose channel count differs from the first frame's is
	 * duplicated to stereo or mixed down to mono. */
	const mad_fixed_t *left = mp3.synth.pcm.samples[0];
	const mad_fixed_t *right = mp3.synth.pcm.samples[mp3.synth.pcm.channels > 1 ? 1 : 0];
	int mix = mp3.channels == 1 && mp3.synth.pcm.channels > 1;
	uint8_t *out = mp3.pcm;
	for (uint32_t i = (uint32_t)(from - start); i < (uint32_t)(to - start); i++) {
		int32_t s[2] = {pcm_sample(mix ? left[i] / 2 + right[i] / 2 : left[i]), pcm_sample(right[i])};
		for (uint32_t ch = 0; ch < mp3.channels; ch++) {
			*out++ = (uint8_t)s[ch];
			*out++ = (uint8_t)(s[ch] >> 8);
#if MP3_PCM_BITS == 24
			*out++ = (uint8_t)(s[ch] >> 16);
#endif
		}
	}
	status = ce_out_write(mp3.pcm, (uint32_t)(out - mp3.pcm));
	if (status != CE_OK)
		return status;
	mp3.out_next = to;
	return to == mp3.out_end ? CE_END : CE_OK;
}

static ce_status mp3_seek(uint32_t frame)
{
	mp3.out_next = mp3.skip + frame;
	if (mp3.out_next >= mp3.out_end)
		return CE_OK;
	uint32_t target = (uint32_t)(mp3.out_next / mp3.spf);
	uint32_t earliest = target > HISTORY - 1 ? target - (HISTORY - 1) : 0;
	uint32_t slot = mp3.index_used == 0 ? 0 : smaller(earliest / mp3.index_stride, mp3.index_used - 1);
	uint32_t from = mp3.index_used == 0 ? 0 : slot * mp3.index_stride;
	ce_status status = go_to(mp3.index_used == 0 ? mp3.audio_start : mp3.index[slot], from, 1);
	uint32_t n = from;
	uint32_t offset = 0;
	while (status == CE_OK && n < target + 1) {
		status = next_header(&n, &offset);
		if (status == CE_OK && n >= earliest)
			mp3.history[n % HISTORY] = describe(offset);
		n = mp3.next_frame;
	}
	if (status == CE_END)
		return CE_OK; /* fewer frames than the header said: decode ends at once */
	if (status != CE_OK)
		return status;

	/* The frames before the target that must decode in full: the synthesis
	 * filter remembers 16 slots, which is two Layer I frames (12 slots) or
	 * one frame of 18 or 36, and the one granule of an MPEG-2 Layer III
	 * frame also carries the IMDCT overlap of the frame before it. */
	uint32_t back = mp3.layer == MAD_LAYER_I || (mp3.layer == MAD_LAYER_III && mp3.spf == 576) ? 2 : 1;
	uint32_t start = target - earliest > back ? target - back : earliest;
	if (mp3.layer == MAD_LAYER_III) {
		/* Their bit reservoir lies in the payloads of the frames before. */
		uint32_t need = mp3.history[start % HISTORY].reservoir;
		while (need > 0 && start > earliest) {
			start--;
			need -= smaller(need, mp3.history[start % HISTORY].payload);
		}
	}
	return go_to(mp3.history[start % HISTORY].offset, start, 1);
}

static void mp3_close(void)
{
}

const ce_codec ce_codec_mp3 = {
	.id = CE_CODEC_MP3,
	.name = "mp3",
	.open = mp3_open,
	.decode = mp3_decode,
	.seek = mp3_seek,
	.close = mp3_close,
};
CE_CODEC_REGISTER(ce_codec_mp3);
