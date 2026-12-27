/*
 * wma.c: Windows Media Audio v1 and v2 (standard) in ASF, through Rockbox's
 * fixed-point libwma (codecs/wma/UPSTREAM).
 *
 * The ASF demuxer is this file's. OPEN reads the header objects: File
 * Properties for the packet size and count, Stream Properties for the first
 * audio stream and its WAVEFORMATEX, Data for where the packets start. The
 * packets have one fixed size, so packet k sits at a known offset. Payloads
 * of the audio stream carry pieces of media objects, each one or more
 * superframes of block_align bytes; decode reads them in order straight into
 * one superframe buffer, through padding, other streams and compressed
 * payloads (sub-payloads of one byte length each).
 *
 * The timeline is ffmpeg's. Frame f of the stream (frame_len samples, 2048
 * at 44.1 kHz) leaves libwma as the overlap of frames f - 1 and f and plays
 * at f * frame_len - 2 * frame_len: ffmpeg drops the first two frames'
 * output and, at the end, plays the half frame still in the overlap buffer.
 * A stream of F frames plays (F - 1) * frame_len samples. A media object's
 * first frame is its presentation time in frames from the first object's,
 * which is exact for streams without a bit reservoir (one frame a
 * superframe, all that ffmpeg's encoders write). With a bit reservoir the
 * timestamps are trusted to mark the object's first frame; no vector proves
 * that. OPEN reads the last packet to find the last object and so the length.
 *
 * A seek finds the packet whose first new object starts at or before the
 * frame ahead of the target by bisection on presentation times, decodes from
 * that object with an empty overlap buffer and drops what comes before the
 * target. The noise that libwma adds to noise-coded bands then runs from
 * another point in its table than in a decode from the start.
 *
 * Plays codec ids 0x160 and 0x161, 1 or 2 channels, 8 to 48 kHz, superframes
 * up to 16 KiB, as s24le. WMA Pro (0x162), Lossless (0x163), Voice (0x00A),
 * encrypted streams and audio spread across packets (span above 1) are
 * CE_ERR_UNSUPPORTED.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#include <stddef.h>
#include <string.h>

#include "ce_codec.h"
#include "wmadec.h"

#define SUPERFRAME_MAX MAX_CODED_SUPERFRAME_SIZE
#define PAD 8                /* libwma's bit reader reads a word past where it stops */
#define OUT_FRAMES 256       /* frames per ce_out_write */
#define OUT_SHIFT 6          /* libwma's full scale is 1 << 29, s24le's 1 << 23 */
#define OBJECT_HEADER 24     /* GUID and size */
#define PACKET_HEADER_MAX 40 /* a packet's error correction data and payload parsing information */
#define CODEC_WMAV1 0x160
#define CODEC_WMAV2 0x161
#define NO_PTS 0xFFFFFFFFu

typedef struct guid {
	uint8_t b[16];
} guid;

/* GUIDs as stored: the first three fields little-endian. */
static const guid HEADER = {{0x30, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11, 0xA6, 0xD9, 0x00, 0xAA, 0x00, 0x62,
			     0xCE, 0x6C}};
static const guid FILE_PROPERTIES = {{0xA1, 0xDC, 0xAB, 0x8C, 0x47, 0xA9, 0xCF, 0x11, 0x8E, 0xE4, 0x00, 0xC0, 0x0C,
				      0x20, 0x53, 0x65}};
static const guid STREAM_PROPERTIES = {{0x91, 0x07, 0xDC, 0xB7, 0xB7, 0xA9, 0xCF, 0x11, 0x8E, 0xE6, 0x00, 0xC0,
					0x0C, 0x20, 0x53, 0x65}};
static const guid AUDIO_MEDIA = {{0x40, 0x9E, 0x69, 0xF8, 0x4D, 0x5B, 0xCF, 0x11, 0xA8, 0xFD, 0x00, 0x80, 0x5F, 0x5C,
				  0x44, 0x2B}};
static const guid AUDIO_SPREAD = {{0x50, 0xCD, 0xC3, 0xBF, 0x8F, 0x61, 0xCF, 0x11, 0x8B, 0xB2, 0x00, 0xAA, 0x00,
				   0xB4, 0xE2, 0x20}};
static const guid DATA = {{0x36, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11, 0xA6, 0xD9, 0x00, 0xAA, 0x00, 0x62, 0xCE,
			   0x6C}};
static const guid CONTENT_ENCRYPTION = {{0xFB, 0xB3, 0x11, 0x22, 0x23, 0xBD, 0xD2, 0x11, 0xB4, 0xB7, 0x00, 0xA0,
					 0xC9, 0x55, 0xFC, 0x6E}};
static const guid EXTENDED_CONTENT_ENCRYPTION = {{0x14, 0xE6, 0x8A, 0x29, 0x22, 0x26, 0x17, 0x4C, 0xB9, 0x35,
						  0xDA, 0xE0, 0x7E, 0xE9, 0x28, 0x9C}};

/* One payload of the audio stream, as its header describes it. */
typedef struct payload {
	uint32_t object; /* media object number */
	uint32_t offset; /* of this payload's bytes in the object */
	uint32_t size;   /* of the object */
	uint32_t pts;    /* presentation time of the object, ms */
	uint32_t bytes;  /* in this payload */
} payload;

/* Where the payload parser stands. */
typedef struct cursor {
	uint32_t packet;     /* the packet being read */
	uint32_t at;         /* file offset of the next byte to parse */
	uint32_t area_end;   /* end of this packet's payloads (its padding follows) */
	uint32_t payloads;   /* payload headers still to read in this packet */
	uint32_t multiple;   /* the packet holds a payload count and lengths */
	uint32_t len_type;   /* their length field type */
	uint32_t props;      /* the length types of the payload header fields */
	/* A compressed payload: sub-payloads still to read and their times. */
	uint32_t sub_end;
	uint32_t sub_pts;
	uint32_t sub_delta;
	uint32_t sub_object;
} cursor;

static WMADecodeContext dec;

static struct {
	asf_waveformatex_t wfx;
	uint32_t data_start;  /* offset of packet 0 */
	uint32_t packet_size;
	uint32_t packets;     /* whole packets in the file */
	uint32_t stream;      /* the audio stream's number */
	uint32_t frame_len;
	uint32_t channels;
	uint32_t total;       /* frames that play */
	uint32_t pts0;        /* presentation time of the first object */

	cursor cur;
	payload pl;           /* the payload being read; pl.bytes is what is left of it */
	int in_payload;
	/* The superframe being assembled from the object's bytes. */
	uint32_t object;      /* media object number */
	uint32_t object_size;
	uint32_t object_at;   /* bytes of the object read so far */
	int in_object;
	uint32_t fill;
	uint32_t frames_left; /* frames libwma still has to decode from the superframe */
	/* The timeline. */
	uint32_t frame;       /* stream frame number of the next frame libwma decodes */
	uint32_t pos;         /* next sample to output */
	int flushed;          /* the overlap buffer has been played: the stream ended */
	int resync;           /* the next object sets `frame` from its time (after a seek) */
	uint8_t superframe[SUPERFRAME_MAX + PAD];
	uint8_t pcm[OUT_FRAMES * 2 * 3];
} wma;

static uint32_t le16(const uint8_t *p)
{
	return (uint32_t)p[0] | (uint32_t)p[1] << 8;
}

static uint32_t le32(const uint8_t *p)
{
	return le16(p) | le16(p + 2) << 16;
}

static uint64_t le64(const uint8_t *p)
{
	return (uint64_t)le32(p) | (uint64_t)le32(p + 4) << 32;
}

static int same(const uint8_t *p, const guid *g)
{
	return memcmp(p, g->b, 16) == 0;
}

/* Read n bytes at offset `at`. CE_ERR_FORMAT when the file ends first. */
static ce_status read_at(uint32_t at, void *dst, uint32_t n)
{
	if (at > ce_in_size() || n > ce_in_size() - at)
		return CE_ERR_FORMAT;
	if (ce_in_tell() != at) {
		ce_status status = ce_in_seek(at);
		if (status != CE_OK)
			return status;
	}
	if (ce_in_read(dst, n) == n)
		return CE_OK;
	ce_status error = ce_in_error();
	return error != CE_OK ? error : CE_ERR_FORMAT;
}

/* The stream properties object of the first audio stream, from its body. */
static ce_status stream_properties(uint32_t body, uint64_t size)
{
	uint8_t b[54];
	if (size < 54 + OBJECT_HEADER)
		return CE_ERR_FORMAT;
	ce_status status = read_at(body, b, 54);
	if (status != CE_OK)
		return status;
	if (!same(b, &AUDIO_MEDIA))
		return CE_OK;
	uint32_t type_bytes = le32(b + 40), ec_bytes = le32(b + 44), flags = le16(b + 48);
	if ((uint64_t)type_bytes + ec_bytes > size - 54 - OBJECT_HEADER || type_bytes < 18)
		return CE_ERR_FORMAT;
	if (flags & 0x8000)
		return CE_ERR_UNSUPPORTED; /* encrypted */
	uint8_t wf[18 + sizeof wma.wfx.data];
	uint32_t wf_bytes = type_bytes < sizeof wf ? type_bytes : sizeof wf;
	status = read_at(body + 54, wf, wf_bytes);
	if (status != CE_OK)
		return status;
	uint32_t extra = le16(wf + 16);
	if (extra > type_bytes - 18)
		return CE_ERR_FORMAT;
	if (same(b + 16, &AUDIO_SPREAD) && ec_bytes >= 1) {
		uint8_t span;
		status = read_at(body + 54 + type_bytes, &span, 1);
		if (status != CE_OK)
			return status;
		if (span > 1)
			return CE_ERR_UNSUPPORTED;
	}
	asf_waveformatex_t *w = &wma.wfx;
	w->codec_id = (uint16_t)le16(wf);
	w->channels = (uint16_t)le16(wf + 2);
	w->rate = le32(wf + 4);
	w->bitrate = le32(wf + 8) * 8;
	w->blockalign = (uint16_t)le16(wf + 12);
	w->bitspersample = (uint16_t)le16(wf + 14);
	w->datalen = (uint16_t)(extra < sizeof w->data ? extra : sizeof w->data);
	memcpy(w->data, wf + 18, w->datalen < wf_bytes - 18 ? w->datalen : wf_bytes - 18);
	wma.stream = flags & 0x7F;
	return CE_OK;
}

/* Parse the header object and find the data object after it. */
static ce_status parse_header(void)
{
	uint8_t b[OBJECT_HEADER + 80];
	ce_status status = read_at(0, b, 30);
	if (status != CE_OK)
		return status;
	if (!same(b, &HEADER))
		return CE_ERR_FORMAT;
	uint64_t header_size = le64(b + 16);
	if (header_size < 30 || header_size > ce_in_size())
		return CE_ERR_FORMAT;
	uint32_t at = 30, end = (uint32_t)header_size;
	uint64_t file_packets = 0;
	int have_file = 0;
	while (at < end) {
		if (end - at < OBJECT_HEADER)
			return CE_ERR_FORMAT;
		status = read_at(at, b, OBJECT_HEADER);
		if (status != CE_OK)
			return status;
		uint64_t size = le64(b + 16);
		if (size < OBJECT_HEADER || size > end - at)
			return CE_ERR_FORMAT;
		if (same(b, &FILE_PROPERTIES)) {
			if (size < OBJECT_HEADER + 80)
				return CE_ERR_FORMAT;
			status = read_at(at + OBJECT_HEADER, b, 80);
			if (status != CE_OK)
				return status;
			uint32_t flags = le32(b + 64), min = le32(b + 68), max = le32(b + 72);
			if (min != max || min < PACKET_HEADER_MAX)
				return CE_ERR_UNSUPPORTED; /* packets of varying size */
			wma.packet_size = min;
			file_packets = flags & 1 ? 0 : le64(b + 32); /* a broadcast file leaves it 0 */
			have_file = 1;
		} else if (same(b, &STREAM_PROPERTIES) && wma.wfx.codec_id == 0) {
			status = stream_properties(at + OBJECT_HEADER, size);
			if (status != CE_OK)
				return status;
		} else if (same(b, &CONTENT_ENCRYPTION) || same(b, &EXTENDED_CONTENT_ENCRYPTION)) {
			return CE_ERR_UNSUPPORTED;
		}
		at += (uint32_t)size;
	}
	if (!have_file)
		return CE_ERR_FORMAT;
	if (wma.wfx.codec_id == 0)
		return CE_ERR_UNSUPPORTED; /* no audio stream */
	if (end > ce_in_size() || ce_in_size() - end < 50)
		return CE_ERR_FORMAT;
	status = read_at(end, b, 50);
	if (status != CE_OK)
		return status;
	if (!same(b, &DATA))
		return CE_ERR_FORMAT;
	uint64_t data_packets = le64(b + 40);
	wma.data_start = end + 50;
	uint32_t in_file = (ce_in_size() - wma.data_start) / wma.packet_size;
	uint64_t packets = in_file;
	if (file_packets && file_packets < packets)
		packets = file_packets;
	if (data_packets && data_packets < packets)
		packets = data_packets;
	wma.packets = (uint32_t)packets;
	return CE_OK;
}

/* A field of length type t (0, 1, 2 or 4 bytes) at p, advancing p. */
static uint32_t field(const uint8_t **p, uint32_t t)
{
	const uint8_t *q = *p;
	switch (t & 3) {
	case 1:
		*p += 1;
		return q[0];
	case 2:
		*p += 2;
		return le16(q);
	case 3:
		*p += 4;
		return le32(q);
	default:
		return 0;
	}
}

static uint32_t field_bytes(uint32_t t)
{
	static const uint8_t bytes[4] = {0, 1, 2, 4};
	return bytes[t & 3];
}

/* Start reading packet k. */
static ce_status packet_start(cursor *c, uint32_t k)
{
	/* Error correction data (up to 16 bytes), flags, then at most 3 * 4 + 6 + 1. */
	uint8_t b[PACKET_HEADER_MAX];
	uint32_t start = wma.data_start + k * wma.packet_size;
	memset(c, 0, sizeof *c);
	c->packet = k;
	ce_status status = read_at(start, b, sizeof b);
	if (status != CE_OK)
		return status;
	const uint8_t *p = b;
	if (p[0] & 0x80) {
		if (p[0] & 0x60)
			return CE_ERR_FORMAT;
		p += 1 + (p[0] & 0x0F);
	}
	uint32_t flags = p[0];
	c->props = p[1];
	p += 2;
	if (((c->props >> 6) & 3) != 1)
		return CE_ERR_FORMAT;
	uint32_t length = field(&p, flags >> 5);
	field(&p, flags >> 1); /* sequence */
	uint32_t padding = field(&p, flags >> 3);
	p += 6; /* send time and duration */
	if (length == 0 || length > wma.packet_size)
		length = wma.packet_size;
	c->multiple = flags & 1;
	c->payloads = 1;
	if (c->multiple) {
		c->payloads = p[0] & 0x3F;
		c->len_type = p[0] >> 6;
		p++;
	}
	c->at = start + (uint32_t)(p - b);
	if (padding > length || c->at > start + length - padding)
		return CE_ERR_FORMAT;
	c->area_end = start + length - padding;
	return CE_OK;
}

/* Find the next payload of the audio stream at or after the cursor and leave
 * the cursor at its first byte. CE_END after the last packet. */
static ce_status next_payload(cursor *c, payload *pl)
{
	for (;;) {
		if (c->sub_end) {
			/* The next sub-payload of a compressed payload: a size byte and a whole object. */
			if (c->at >= c->sub_end) {
				c->at = c->sub_end;
				c->sub_end = 0;
				continue;
			}
			uint8_t size;
			ce_status status = read_at(c->at, &size, 1);
			if (status != CE_OK)
				return status;
			c->at++;
			if (size > c->sub_end - c->at)
				return CE_ERR_FORMAT;
			pl->object = c->sub_object++;
			pl->offset = 0;
			pl->size = size;
			pl->bytes = size;
			pl->pts = c->sub_pts;
			c->sub_pts += c->sub_delta;
			return CE_OK;
		}
		if (c->payloads == 0) {
			if (c->packet + 1 >= wma.packets)
				return CE_END;
			ce_status status = packet_start(c, c->packet + 1);
			if (status != CE_OK)
				return status;
			continue;
		}
		c->payloads--;
		uint8_t b[1 + 4 + 4 + 4 + 8 + 4];
		uint32_t head = 1 + field_bytes(c->props >> 4) + field_bytes(c->props >> 2) + field_bytes(c->props);
		if (head > c->area_end - c->at)
			return CE_ERR_FORMAT;
		ce_status status = read_at(c->at, b, head);
		if (status != CE_OK)
			return status;
		const uint8_t *p = b + 1;
		uint32_t object = field(&p, c->props >> 4);
		uint32_t offset = field(&p, c->props >> 2);
		uint32_t replicated = field(&p, c->props);
		c->at += head;
		uint32_t after = replicated + (c->multiple ? field_bytes(c->len_type) : 0);
		if (after > c->area_end - c->at || (c->multiple && field_bytes(c->len_type) == 0))
			return CE_ERR_FORMAT;
		uint8_t r[8 + 4];
		uint32_t keep = replicated >= 8 ? 8 : replicated == 1 ? 1 : 0;
		status = read_at(c->at, r, keep);
		if (status != CE_OK)
			return status;
		c->at += replicated;
		uint32_t bytes = c->area_end - c->at;
		if (c->multiple) {
			uint8_t l[4];
			status = read_at(c->at, l, field_bytes(c->len_type));
			if (status != CE_OK)
				return status;
			const uint8_t *q = l;
			bytes = field(&q, c->len_type);
			c->at += field_bytes(c->len_type);
			if (bytes > c->area_end - c->at)
				return CE_ERR_FORMAT;
		}
		uint32_t stream = b[0] & 0x7F;
		if (stream != wma.stream || (replicated != 1 && replicated < 8)) {
			c->at += bytes;
			continue;
		}
		if (replicated == 1) {
			c->sub_end = c->at + bytes;
			c->sub_pts = offset;
			c->sub_delta = r[0];
			c->sub_object = object;
			continue;
		}
		pl->object = object;
		pl->offset = offset;
		pl->size = le32(r);
		pl->pts = le32(r + 4);
		pl->bytes = bytes;
		if (pl->offset > pl->size || pl->bytes > pl->size - pl->offset)
			return CE_ERR_FORMAT;
		return CE_OK;
	}
}

/* The stream frame that an object at presentation time pts starts. */
static uint32_t frame_at(uint32_t pts)
{
	uint64_t ms = pts >= wma.pts0 ? pts - wma.pts0 : 0;
	return (uint32_t)((ms * wma.wfx.rate + 500u * wma.frame_len) / (1000u * wma.frame_len));
}

/* The time of the first object that starts in packet k or after it, NO_PTS
 * when none does. */
static ce_status first_object(uint32_t k, uint32_t *pts)
{
	cursor c;
	payload pl;
	ce_status status = packet_start(&c, k);
	while (status == CE_OK) {
		status = next_payload(&c, &pl);
		if (status == CE_OK && pl.offset == 0) {
			*pts = pl.pts;
			return CE_OK;
		}
		c.at += pl.bytes;
	}
	*pts = NO_PTS;
	return status == CE_END ? CE_OK : status;
}

/* Frames in the stream: from the last object whose bytes all lie in the
 * file, the one that starts last, and the superframes in it. */
static ce_status count_frames(uint32_t *frames)
{
	*frames = 0;
	for (uint32_t k = wma.packets; k-- > 0;) {
		cursor c;
		payload pl;
		uint32_t last_pts = NO_PTS, last_size = 0;
		ce_status status = packet_start(&c, k);
		while (status == CE_OK) {
			status = next_payload(&c, &pl);
			if (status == CE_OK && c.packet == k && pl.offset + pl.bytes == pl.size) {
				last_pts = pl.pts;
				last_size = pl.size;
			}
			if (status == CE_OK)
				c.at += pl.bytes;
			if (c.packet != k)
				break;
		}
		if (status != CE_OK && status != CE_END)
			return status;
		if (last_pts != NO_PTS) {
			*frames = frame_at(last_pts) + last_size / wma.wfx.blockalign;
			return CE_OK;
		}
	}
	return CE_OK;
}

/* qsort for libwma's VLC builder (codec.mk renames it): a heapsort, since
 * core 1 has no libc. Its codes are distinct, so any sort gives the same
 * tables. */
void wma_qsort(void *base, size_t count, size_t size, int (*cmp)(const void *, const void *));

static void swap_bytes(uint8_t *a, uint8_t *b, size_t size)
{
	for (size_t i = 0; i < size; i++) {
		uint8_t t = a[i];
		a[i] = b[i];
		b[i] = t;
	}
}

static void sift_down(uint8_t *base, size_t root, size_t count, size_t size,
		      int (*cmp)(const void *, const void *))
{
	for (size_t child; (child = 2 * root + 1) < count; root = child) {
		if (child + 1 < count && cmp(base + child * size, base + (child + 1) * size) < 0)
			child++;
		if (cmp(base + root * size, base + child * size) >= 0)
			return;
		swap_bytes(base + root * size, base + child * size, size);
	}
}

void wma_qsort(void *base, size_t count, size_t size, int (*cmp)(const void *, const void *))
{
	uint8_t *b = base;
	for (size_t i = count / 2; i-- > 0;)
		sift_down(b, i, count, size, cmp);
	for (size_t end = count; end > 1; end--) {
		swap_bytes(b, b + (end - 1) * size, size);
		sift_down(b, 0, end - 1, size, cmp);
	}
}

static void reset_decoder(void)
{
	dec.last_superframe_len = 0;
	dec.last_bitoffset = 0;
	memset(dec.frame_out, 0, sizeof *dec.frame_out);
	wma.in_payload = 0;
	wma.in_object = 0;
	wma.fill = 0;
	wma.frames_left = 0;
	wma.flushed = 0;
	/* Where the noise table is read from: in a decode from the start it
	 * depends on every frame before, so a seek restarts it, the same way
	 * whatever frame the seek came from. */
	dec.noise_index = 0;
}

static ce_status wma_open(ce_format *format)
{
	memset(&wma, 0, sizeof wma);
	memset(&dec, 0, sizeof dec);
	ce_status status = parse_header();
	if (status != CE_OK)
		return status;
	asf_waveformatex_t *w = &wma.wfx;
	if (w->codec_id != CODEC_WMAV1 && w->codec_id != CODEC_WMAV2)
		return CE_ERR_UNSUPPORTED;
	if (w->channels < 1 || w->channels > 2 || w->rate < CE_PCM_RATE_MIN || w->rate > 48000 ||
	    w->blockalign == 0 || w->blockalign > SUPERFRAME_MAX || w->bitrate == 0)
		return CE_ERR_UNSUPPORTED;
	if (wma_decode_init(&dec, w) < 0)
		return CE_ERR_UNSUPPORTED;
	wma.frame_len = (uint32_t)dec.frame_len;
	wma.channels = w->channels;
	uint32_t pts0 = NO_PTS;
	if (wma.packets) {
		status = first_object(0, &pts0);
		if (status != CE_OK)
			return status;
	}
	uint32_t frames = 0;
	if (pts0 != NO_PTS) {
		wma.pts0 = pts0;
		status = count_frames(&frames);
		if (status != CE_OK)
			return status;
	}
	wma.total = frames > 1 ? (frames - 1) * wma.frame_len : 0;
	status = packet_start(&wma.cur, 0);
	if (wma.packets == 0)
		wma.cur.payloads = 0;
	else if (status != CE_OK)
		return status;
	format->sample_rate = w->rate;
	format->channels = wma.channels;
	format->bits = 24;
	format->total_frames = wma.total;
	return CE_OK;
}

/* Assemble the next superframe. CE_END after the last one. */
static ce_status next_superframe(void)
{
	uint32_t align = wma.wfx.blockalign;
	for (;;) {
		if (!wma.in_payload) {
			ce_status status = next_payload(&wma.cur, &wma.pl);
			if (status != CE_OK)
				return status;
			wma.in_payload = 1;
			payload *pl = &wma.pl;
			if (pl->offset == 0) {
				/* A new object; a superframe the last one left unfinished is lost. */
				wma.in_object = 1;
				wma.object = pl->object;
				wma.object_size = pl->size;
				wma.object_at = 0;
				wma.fill = 0;
				if (wma.resync) {
					wma.frame = frame_at(pl->pts) + (dec.use_bit_reservoir ? 1u : 0u);
					wma.resync = 0;
				}
			} else if (!wma.in_object || pl->object != wma.object || pl->offset != wma.object_at ||
				   pl->size != wma.object_size) {
				/* A piece of an object whose start was not read (after a seek, say): skip it. */
				wma.in_object = 0;
				wma.cur.at += pl->bytes;
				wma.in_payload = 0;
				continue;
			}
		}
		payload *pl = &wma.pl;
		/* Bytes of this payload that belong to whole superframes of the object. */
		uint32_t whole = wma.object_size - wma.object_size % align;
		uint32_t n = pl->bytes;
		if (wma.object_at < whole) {
			uint32_t want = align - wma.fill;
			if (n > want)
				n = want;
			ce_status status = read_at(wma.cur.at, wma.superframe + wma.fill, n);
			if (status != CE_OK)
				return status;
			wma.fill += n;
		} else if (n > 0) {
			/* The object's tail, shorter than block_align: ffmpeg drops it too. */
			wma.fill = 0;
		}
		wma.cur.at += n;
		wma.object_at += n;
		pl->bytes -= n;
		if (pl->bytes == 0)
			wma.in_payload = 0;
		if (wma.object_at >= wma.object_size)
			wma.in_object = 0;
		if (wma.fill == align) {
			wma.fill = 0;
			wma_decode_superframe_init(&dec, wma.superframe, (int)align);
			if (dec.nb_frames > 0) {
				wma.frames_left = (uint32_t)dec.nb_frames;
				return CE_OK;
			}
		}
	}
}

/* Output what of frame `f` (its samples in `out[ch][from..]`) plays. */
static ce_status emit(uint32_t f, uint32_t from)
{
	uint32_t len = wma.frame_len;
	/* Timeline position of the frame's first sample: f * len - 2 * len. */
	uint64_t start = (uint64_t)f * len, first = (uint64_t)wma.pos + 2 * len, end = (uint64_t)wma.total + 2 * len;
	uint32_t skip = first > start ? (uint32_t)(first - start < len ? first - start : len) : 0;
	uint32_t stop = end > start ? (uint32_t)(end - start < len ? end - start : len) : 0;
	for (uint32_t i = skip; i < stop;) {
		uint32_t n = stop - i < OUT_FRAMES ? stop - i : OUT_FRAMES;
		uint8_t *q = wma.pcm;
		for (uint32_t k = 0; k < n; k++) {
			for (uint32_t ch = 0; ch < wma.channels; ch++) {
				/* libwma's MDCT flips the sign. Round to 24 bits. */
				int64_t x = -(int64_t)(*dec.frame_out)[ch][from + i + k];
				int32_t y = (int32_t)((x + (1 << (OUT_SHIFT - 1))) >> OUT_SHIFT);
				if (y > 0x7FFFFF)
					y = 0x7FFFFF;
				else if (y < -0x800000)
					y = -0x800000;
				q[0] = (uint8_t)y;
				q[1] = (uint8_t)(y >> 8);
				q[2] = (uint8_t)(y >> 16);
				q += 3;
			}
		}
		ce_status status = ce_out_write(wma.pcm, n * wma.channels * 3);
		if (status != CE_OK)
			return status;
		i += n;
		wma.pos += n;
	}
	return CE_OK;
}

static ce_status wma_decode(void)
{
	if (wma.pos >= wma.total || wma.flushed)
		return CE_END;
	if (wma.frames_left == 0) {
		ce_status status = next_superframe();
		if (status == CE_END) {
			/* The half frame still in the overlap buffer. */
			wma.flushed = 1;
			status = emit(wma.frame, wma.frame_len);
			return status == CE_OK ? CE_END : status;
		}
		if (status != CE_OK)
			return status;
	}
	if (wma_decode_superframe_frame(&dec, wma.superframe, (int)wma.wfx.blockalign) < 0)
		return CE_ERR_FORMAT;
	wma.frames_left--;
	uint32_t f = wma.frame++;
	ce_status status = emit(f, 0);
	if (status != CE_OK)
		return status;
	return wma.pos >= wma.total ? CE_END : CE_OK;
}

static ce_status wma_seek(uint32_t frame)
{
	reset_decoder();
	wma.pos = frame;
	wma.resync = 0;
	ce_status status = packet_start(&wma.cur, 0);
	if (status != CE_OK)
		return status;
	wma.frame = 0;
	uint32_t len = wma.frame_len;
	uint32_t target = (uint32_t)(((uint64_t)frame + 2 * len) / len) - 1; /* the frame before the target's */
	if (frame >= wma.total || target == 0)
		return CE_OK;
	/* The last packet whose first new object starts at or before `target`. */
	uint32_t lo = 0, hi = wma.packets;
	while (hi - lo > 1) {
		uint32_t mid = lo + (hi - lo) / 2, pts;
		status = first_object(mid, &pts);
		if (status != CE_OK)
			return status;
		if (pts != NO_PTS && frame_at(pts) <= target)
			lo = mid;
		else
			hi = mid;
	}
	if (lo == 0)
		return CE_OK;
	status = packet_start(&wma.cur, lo);
	if (status != CE_OK)
		return status;
	wma.resync = 1;
	return CE_OK;
}

static void wma_close(void)
{
}

const ce_codec ce_codec_wma = {
	.id = CE_CODEC_WMA,
	.name = "wma",
	.open = wma_open,
	.decode = wma_decode,
	.seek = wma_seek,
	.close = wma_close,
};
CE_CODEC_REGISTER(ce_codec_wma);
