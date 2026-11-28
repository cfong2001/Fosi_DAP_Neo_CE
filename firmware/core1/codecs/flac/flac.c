/*
 * flac.c: a FLAC decoder written from RFC 9639 for the core-1 runtime.
 *
 * Plays native FLAC (optionally behind ID3v2 tags), 1 or 2 channels, 4 to 24
 * bits (output as s16le up to 16 bits and s24le above, left-justified like
 * ffmpeg), 8 to 192 kHz, fixed or variable block sizes up to 16384 samples.
 *
 * Memory is the constraint. libFLAC keeps two int32 arrays per channel at the
 * largest block size (256 KiB for 16384-sample stereo), more than the whole
 * 120 KiB program RAM. This decoder keeps one: the first channel of a stereo
 * frame is decoded into a block buffer, and the last channel is decoded in
 * chunks, decorrelated against that buffer and written out as it goes.
 *
 * Like ffmpeg, it checks each frame header's CRC-8 and does not check the
 * frame CRC-16. Seeking uses a SEEKTABLE when there is one, then bisects the
 * file on frame headers and decodes from the frame that holds the target.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#include <stddef.h>
#include <string.h>

#include "ce_codec.h"

#define MAX_BLOCK 16384
#define MAX_ORDER 32
#define CHUNK 1024 /* samples of the streamed channel per output write */
#define IN_BYTES 4096
#define LINEAR_BYTES 65536 /* below this span, a seek walks frame by frame */
#define MAX_UNARY (1u << 24)

typedef struct header {
	uint32_t block;    /* samples per channel */
	uint32_t assign;   /* channel assignment code: 0-7 independent, 8-10 stereo */
	uint32_t bits;     /* sample size */
	uint64_t number;   /* frame number (fixed blocking) or first sample number */
	uint32_t variable; /* blocking strategy bit */
} header;

typedef struct subframe {
	uint32_t type;  /* 0 constant, 1 verbatim, 2 fixed, 3 lpc */
	uint32_t order;
	uint32_t bits;  /* sample size after removing wasted bits */
	uint32_t wasted;
	uint32_t shift;
	int32_t coef[MAX_ORDER];
	int32_t constant;
	/* Residual state while the streamed channel is decoded in chunks. */
	uint32_t param_bits;
	uint32_t part_order;
	uint32_t part_left;
	uint32_t part_rice;  /* Rice parameter, or 0xFF for an escaped partition */
	uint32_t part_raw;   /* bits per sample of an escaped partition */
	uint32_t part_first; /* the first partition has not started */
} subframe;

typedef struct flac_state {
	uint32_t rate;
	uint32_t channels;
	uint32_t bits;
	uint32_t out_bits;
	uint32_t out_shift;
	uint32_t total; /* CE_FRAMES_UNKNOWN when STREAMINFO does not say */
	uint32_t max_block;
	uint32_t nominal_block; /* fixed blocking: samples per frame but the last */
	uint32_t first_frame;
	uint32_t seektable_at;
	uint32_t seektable_points;
	uint32_t next_sample; /* stream sample number of the next frame */
	uint32_t skip;        /* samples to drop at the start of the next frame */
	uint32_t ended;
	/* Current frame. */
	header hdr;
	uint32_t frame_first; /* sample number of the frame's first sample */
	uint32_t emit_end;    /* samples of the frame that may be written */
	int32_t block[MAX_BLOCK];
	int32_t tail[MAX_ORDER + CHUNK];
	uint8_t out[CHUNK * 6];
} flac_state;

static flac_state fl;

static struct reader {
	uint32_t base; /* file offset of buf[0] */
	uint32_t pos;
	uint32_t len;
	uint32_t cache; /* next bits, most significant first */
	uint32_t bits;  /* valid bits in cache */
	ce_status error; /* CE_OK, CE_END once past the end of the file, or an input error */
	uint32_t over;   /* zero bytes fed to the cache after the input ran out */
	uint8_t crc8;
	uint8_t buf[IN_BYTES];
} rd;

/* ---- input ---- */

static void reader_seek(uint32_t offset)
{
	if (offset >= rd.base && offset <= rd.base + rd.len && rd.error == CE_OK) {
		rd.pos = offset - rd.base;
	} else {
		ce_status status = ce_in_seek(offset);
		rd.base = offset;
		rd.pos = rd.len = 0;
		rd.error = status == CE_OK ? CE_OK : CE_END;
	}
	rd.cache = rd.bits = rd.over = 0;
}

static uint32_t reader_tell(void)
{
	return rd.base + rd.pos - (rd.bits / 8 - rd.over);
}

/* Why decoding must stop: the bits consumed so far ran past the input. */
static ce_status in_status(void)
{
	return rd.error != CE_OK && (rd.error == CE_ERR_FORMAT || rd.bits < rd.over * 8) ? rd.error : CE_OK;
}

static uint32_t next_byte(void)
{
	if (rd.pos == rd.len) {
		if (rd.error != CE_OK) {
			rd.over++;
			return 0;
		}
		rd.base += rd.len;
		rd.pos = 0;
		rd.len = ce_in_read(rd.buf, IN_BYTES);
		if (rd.len == 0) {
			rd.error = ce_in_error() == CE_OK ? CE_END : ce_in_error();
			rd.over++;
			return 0;
		}
	}
	return rd.buf[rd.pos++];
}

static void refill(void)
{
	while (rd.bits <= 24) {
		uint32_t byte = rd.pos < rd.len ? rd.buf[rd.pos++] : next_byte();
		rd.cache |= byte << (24 - rd.bits);
		rd.bits += 8;
	}
}

/* n is 1 to 24. */
static uint32_t get(uint32_t n)
{
	if (rd.bits < n)
		refill();
	uint32_t v = rd.cache >> (32 - n);
	rd.cache <<= n;
	rd.bits -= n;
	return v;
}

/* n is 0 to 32. */
static uint32_t get_long(uint32_t n)
{
	if (n == 0)
		return 0;
	if (n <= 24)
		return get(n);
	uint32_t high = get(n - 16);
	return high << 16 | get(16);
}

static int32_t get_signed(uint32_t n)
{
	if (n == 0)
		return 0;
	uint32_t v = get_long(n);
	return (int32_t)(v << (32 - n)) >> (32 - n);
}

static uint32_t get_unary(void)
{
	uint32_t q = 0;
	for (;;) {
		if (rd.cache != 0) {
			uint32_t zeros = (uint32_t)__builtin_clz(rd.cache);
			rd.cache = rd.cache << zeros << 1;
			rd.bits -= zeros + 1;
			return q + zeros;
		}
		q += rd.bits;
		rd.bits = 0;
		if (rd.error != CE_OK || q > MAX_UNARY) {
			rd.error = rd.error == CE_OK ? CE_ERR_FORMAT : rd.error;
			rd.over = 1;
			return q;
		}
		refill();
	}
}

static void align_byte(void)
{
	get_long(rd.bits % 8);
}

/* ---- frame headers ---- */

static uint32_t crc8_byte(uint32_t crc, uint32_t byte)
{
	crc ^= byte;
	for (int i = 0; i < 8; i++)
		crc = (crc << 1 ^ (crc & 0x80 ? 0x07 : 0)) & 0xFF;
	return crc;
}

static uint32_t header_byte(void)
{
	uint32_t byte = get(8);
	rd.crc8 = (uint8_t)crc8_byte(rd.crc8, byte);
	return byte;
}

static uint32_t header_pair(void)
{
	uint32_t high = header_byte();
	return high << 8 | header_byte();
}

static const uint32_t rate_codes[12] = {
	0, 88200, 176400, 192000, 8000, 16000, 22050, 24000, 32000, 44100, 48000, 96000,
};
static const uint8_t size_codes[8] = {0, 8, 12, 0, 16, 20, 24, 32};

/* Parse a frame header at a byte boundary. CE_OK when it is a plausible frame
 * of this stream: sync, reserved bits, CRC-8 and the stream's format agree. */
static ce_status parse_header(header *h)
{
	rd.crc8 = 0;
	uint32_t b0 = header_byte();
	uint32_t b1 = header_byte();
	if (b0 != 0xFF || (b1 & 0xFE) != 0xF8)
		return CE_ERR_FORMAT;
	h->variable = b1 & 1;
	uint32_t b2 = header_byte();
	uint32_t b3 = header_byte();
	uint32_t block_code = b2 >> 4;
	uint32_t rate_code = b2 & 15;
	h->assign = b3 >> 4;
	uint32_t size_code = b3 >> 1 & 7;
	if ((b3 & 1) || block_code == 0 || rate_code == 15 || h->assign > 10 || size_code == 3)
		return CE_ERR_FORMAT;
	/* The coded number, UTF-8 style: up to 36 bits. */
	uint32_t lead = header_byte();
	uint32_t extra = 0;
	uint64_t number = lead;
	if (lead & 0x80) {
		while (extra < 7 && (lead << (extra + 1) & 0x80))
			extra++;
		if (extra == 0 || extra > 6 || (extra == 6 && !h->variable))
			return CE_ERR_FORMAT;
		number = lead & (0x3F >> extra);
		for (uint32_t i = 0; i < extra; i++) {
			uint32_t next = header_byte();
			if ((next & 0xC0) != 0x80)
				return CE_ERR_FORMAT;
			number = number << 6 | (next & 0x3F);
		}
	}
	h->number = number;
	if (block_code == 1)
		h->block = 192;
	else if (block_code <= 5)
		h->block = 576u << (block_code - 2);
	else if (block_code == 6)
		h->block = header_byte() + 1;
	else if (block_code == 7)
		h->block = header_pair() + 1;
	else
		h->block = 256u << (block_code - 8);
	uint32_t rate = rate_code < 12 ? rate_codes[rate_code] : 0;
	if (rate_code == 12)
		rate = header_byte() * 1000;
	else if (rate_code >= 13)
		rate = header_pair() * (rate_code == 14 ? 10 : 1);
	uint32_t crc = rd.crc8;
	if (get(8) != crc || in_status() != CE_OK)
		return CE_ERR_FORMAT;
	h->bits = size_code ? size_codes[size_code] : fl.bits;
	uint32_t channels = h->assign < 8 ? h->assign + 1 : 2;
	if ((rate_code != 0 && rate != fl.rate) || h->bits != fl.bits || channels != fl.channels ||
	    h->block > fl.max_block)
		return CE_ERR_FORMAT;
	return CE_OK;
}

static uint64_t first_sample_of(const header *h)
{
	return h->variable ? h->number : h->number * fl.nominal_block;
}

/* Find the first frame header at or after offset and before limit. */
static int scan_frame(uint32_t offset, uint32_t limit, header *h, uint32_t *at)
{
	reader_seek(offset);
	while (reader_tell() < limit && in_status() == CE_OK) {
		uint32_t here = reader_tell();
		if (get(8) != 0xFF)
			continue;
		reader_seek(here);
		if (parse_header(h) == CE_OK) {
			*at = here;
			return 1;
		}
		if (in_status() != CE_OK && in_status() != CE_END)
			return 0;
		reader_seek(here + 1);
	}
	return 0;
}

/* ---- subframes ---- */

static ce_status read_subframe_header(subframe *s, uint32_t bits, uint32_t block)
{
	uint32_t head = get(8);
	uint32_t type = head >> 1 & 0x3F;
	if (head & 0x80)
		return CE_ERR_FORMAT;
	s->wasted = 0;
	if (head & 1) {
		s->wasted = get_unary() + 1;
		if (s->wasted >= bits)
			return CE_ERR_FORMAT;
	}
	s->bits = bits - s->wasted;
	s->order = 0;
	if (type == 0) {
		s->type = 0;
		s->constant = get_signed(s->bits);
	} else if (type == 1) {
		s->type = 1;
	} else if (type >= 8 && type <= 12) {
		s->type = 2;
		s->order = type - 8;
	} else if (type >= 32) {
		s->type = 3;
		s->order = type - 31;
	} else {
		return CE_ERR_FORMAT;
	}
	if (s->order > block)
		return CE_ERR_FORMAT;
	return CE_OK;
}

/* Read the LPC parameters and the residual header after the warm-up samples. */
static ce_status read_predictor(subframe *s, uint32_t block)
{
	if (s->type == 3) {
		uint32_t precision = get(4) + 1;
		int32_t shift = get_signed(5);
		if (precision == 16 || shift < 0)
			return CE_ERR_FORMAT;
		s->shift = (uint32_t)shift;
		for (uint32_t i = 0; i < s->order; i++)
			s->coef[i] = get_signed(precision);
		/* A 32-bit sum is exact when no prediction can leave int32. */
		uint64_t gain = 0;
		for (uint32_t i = 0; i < s->order; i++)
			gain += (uint32_t)(s->coef[i] < 0 ? -s->coef[i] : s->coef[i]);
		s->type = gain << (s->bits - 1) < 1u << 31 ? 3 : 4;
	}
	uint32_t method = get(2);
	if (method > 1)
		return CE_ERR_FORMAT;
	s->param_bits = method ? 5 : 4;
	s->part_order = get(4);
	uint32_t per_part = block >> s->part_order;
	if (per_part << s->part_order != block || per_part < s->order)
		return CE_ERR_FORMAT;
	s->part_left = 0;
	s->part_first = 1;
	return CE_OK;
}

static void rice_slow(int32_t *dst, uint32_t n, uint32_t k)
{
	for (uint32_t i = 0; i < n; i++) {
		uint32_t q = get_unary();
		uint32_t u = q << k | get_long(k);
		dst[i] = (int32_t)(u >> 1 ^ (0u - (u & 1)));
	}
}

/* Rice-coded residuals read straight from the buffer at a bit position: one
 * big-endian word holds at least 25 bits, so the quotient and remainder of a
 * typical sample come from one load. A quotient that runs past the word, or
 * a buffer that is nearly empty, takes the slow path for that sample. */
__attribute__((noinline)) static void rice(int32_t *dst, uint32_t n, uint32_t k)
{
	if (k > 24) {
		rice_slow(dst, n, k);
		return;
	}
	const uint8_t *buf = rd.buf;
	uint32_t i = 0;
	while (i < n) {
		/* Bits in the cache may still come from the previous buffer fill. */
		if (rd.bits > rd.pos * 8 || rd.over) {
			rice_slow(dst + i, 1, k);
			i++;
			continue;
		}
		uint32_t bit = rd.pos * 8 - rd.bits;
		uint32_t limit = rd.len >= 8 ? (rd.len - 8) * 8 : 0;
		for (; i < n && bit <= limit; i++) {
			uint32_t word;
			__builtin_memcpy(&word, buf + (bit >> 3), 4);
			word = __builtin_bswap32(word) << (bit & 7);
			if (word == 0)
				break;
			uint32_t zeros = (uint32_t)__builtin_clz(word);
			uint32_t used = zeros + 1 + k;
			uint32_t rest;
			if (used <= 25) {
				rest = (word << zeros << 1 >> 1) >> (31 - k);
			} else {
				uint32_t at = bit + zeros + 1;
				__builtin_memcpy(&word, buf + (at >> 3), 4);
				rest = (__builtin_bswap32(word) << (at & 7) >> 1) >> (31 - k);
			}
			bit += used;
			uint32_t u = zeros << k | rest;
			dst[i] = (int32_t)(u >> 1 ^ (0u - (u & 1)));
		}
		/* Back to the byte reader, with the rest of a partial byte in the cache. */
		rd.pos = bit >> 3;
		rd.cache = rd.bits = 0;
		if (bit & 7) {
			rd.cache = (uint32_t)(uint8_t)(buf[rd.pos] << (bit & 7)) << 24;
			rd.bits = 8 - (bit & 7);
			rd.pos++;
		}
		if (i < n) {
			rice_slow(dst + i, 1, k);
			i++;
		}
	}
}

static ce_status read_residual(subframe *s, int32_t *dst, uint32_t count, uint32_t block)
{
	while (count > 0) {
		if (s->part_left == 0) {
			uint32_t param = get(s->param_bits);
			s->part_left = (block >> s->part_order) - (s->part_first ? s->order : 0);
			s->part_first = 0;
			s->part_rice = param;
			if (param == (1u << s->param_bits) - 1) {
				s->part_rice = 0xFF;
				s->part_raw = get(5);
			}
			if (in_status() != CE_OK)
				return in_status();
			continue;
		}
		uint32_t n = s->part_left < count ? s->part_left : count;
		s->part_left -= n;
		count -= n;
		if (s->part_rice == 0xFF) {
			for (uint32_t i = 0; i < n; i++)
				*dst++ = get_signed(s->part_raw);
		} else {
			rice(dst, n, s->part_rice);
			dst += n;
		}
		if (in_status() != CE_OK)
			return in_status();
	}
	return CE_OK;
}

/* LPC with a 32-bit sum, unrolled for the orders encoders use most. */
#define LPC32_ORDER(n) \
	case n: \
		for (int i = (int)from; i < (int)to; i++) { \
			const uint32_t *h = u + i; \
			uint32_t sum = 0; \
			_Pragma("GCC unroll 32") \
			for (int j = 0; j < n; j++) \
				sum += c[j] * h[-1 - j]; \
			u[i] += (uint32_t)((int32_t)sum >> shift); \
		} \
		break;

static void lpc32(const subframe *s, uint32_t *u, uint32_t from, uint32_t to)
{
	const uint32_t *c = (const uint32_t *)s->coef;
	uint32_t shift = s->shift;
	switch (s->order) {
		LPC32_ORDER(1)
		LPC32_ORDER(2)
		LPC32_ORDER(3)
		LPC32_ORDER(4)
		LPC32_ORDER(5)
		LPC32_ORDER(6)
		LPC32_ORDER(7)
		LPC32_ORDER(8)
		LPC32_ORDER(9)
		LPC32_ORDER(10)
		LPC32_ORDER(11)
		LPC32_ORDER(12)
	default:
		for (int i = (int)from; i < (int)to; i++) {
			const uint32_t *h = u + i;
			uint32_t sum = 0;
			for (int j = 0; j < (int)s->order; j++)
				sum += c[j] * h[-1 - j];
			u[i] += (uint32_t)((int32_t)sum >> shift);
		}
		break;
	}
}

#define LPC64_ORDER(n) \
	case n: \
		for (int i = (int)from; i < (int)to; i++) { \
			const int32_t *h = d + i; \
			int64_t sum = 0; \
			_Pragma("GCC unroll 32") \
			for (int j = 0; j < n; j++) \
				sum += (int64_t)c[j] * h[-1 - j]; \
			d[i] = (int32_t)((uint32_t)d[i] + (uint32_t)(sum >> shift)); \
		} \
		break;

static void lpc64(const subframe *s, int32_t *d, uint32_t from, uint32_t to)
{
	const int32_t *c = s->coef;
	uint32_t shift = s->shift;
	switch (s->order) {
		LPC64_ORDER(1)
		LPC64_ORDER(2)
		LPC64_ORDER(4)
		LPC64_ORDER(6)
		LPC64_ORDER(8)
		LPC64_ORDER(12)
	default:
		for (int i = (int)from; i < (int)to; i++) {
			const int32_t *h = d + i;
			int64_t sum = 0;
			for (int j = 0; j < (int)s->order; j++)
				sum += (int64_t)c[j] * h[-1 - j];
			d[i] = (int32_t)((uint32_t)d[i] + (uint32_t)(sum >> shift));
		}
		break;
	}
}

/* Turn residuals in d[from, to) into samples; d[-order, from) hold samples. */
static void predict(const subframe *s, int32_t *d, uint32_t from, uint32_t to)
{
	uint32_t *u = (uint32_t *)d;
	switch (s->type == 2 ? s->order : 5 + (s->type == 4)) {
	case 0:
		break;
	case 1:
		for (int i = (int)from; i < (int)to; i++)
			u[i] += u[i - 1];
		break;
	case 2:
		for (int i = (int)from; i < (int)to; i++)
			u[i] += 2 * u[i - 1] - u[i - 2];
		break;
	case 3:
		for (int i = (int)from; i < (int)to; i++)
			u[i] += 3 * (u[i - 1] - u[i - 2]) + u[i - 3];
		break;
	case 4:
		for (int i = (int)from; i < (int)to; i++)
			u[i] += 4 * (u[i - 1] + u[i - 3]) - 6 * u[i - 2] - u[i - 4];
		break;
	case 5:
		lpc32(s, u, from, to);
		break;
	default:
		lpc64(s, d, from, to);
		break;
	}
}

/* Decode samples [done, done + n) of a subframe into d[0, n). d[-MAX_ORDER, 0)
 * hold the samples before them. */
static ce_status decode_samples(subframe *s, int32_t *d, uint32_t done, uint32_t n, uint32_t block)
{
	if (s->type == 0) {
		for (uint32_t i = 0; i < n; i++)
			d[i] = s->constant;
		return in_status();
	}
	if (s->type == 1) {
		for (uint32_t i = 0; i < n; i++)
			d[i] = get_signed(s->bits);
		return in_status();
	}
	uint32_t from = 0;
	if (done == 0) {
		for (; from < s->order; from++)
			d[from] = get_signed(s->bits);
		ce_status status = read_predictor(s, block);
		if (status != CE_OK)
			return status;
	}
	ce_status status = read_residual(s, d + from, n - from, block);
	if (status != CE_OK)
		return status;
	predict(s, d, from, n);
	return CE_OK;
}

static void unwaste(const subframe *s, int32_t *d, uint32_t n)
{
	if (s->wasted)
		for (uint32_t i = 0; i < n; i++)
			d[i] = (int32_t)((uint32_t)d[i] << s->wasted);
}

/* ---- output ---- */

static uint8_t *put(uint8_t *o, uint32_t v, uint32_t bytes)
{
	o[0] = (uint8_t)v;
	o[1] = (uint8_t)(v >> 8);
	if (bytes == 3)
		o[2] = (uint8_t)(v >> 16);
	return o + bytes;
}

/* One output loop per stereo mode: a and b are the left and right samples
 * computed from x (first channel) and y (last channel). */
#define EMIT_LOOP(a, b) \
	for (uint32_t i = start; i < end; i++) { \
		uint32_t x = (uint32_t)ch0[i], y = (uint32_t)ch1[i]; \
		(void)x; \
		o = put(o, (a) << shift, bytes); \
		if (stereo) \
			o = put(o, (b) << shift, bytes); \
	}

/* Write frame samples [at, at + n): ch1 holds the last channel's samples. */
static ce_status emit(const int32_t *ch1, uint32_t at, uint32_t n)
{
	uint32_t start = at < fl.skip ? (fl.skip - at < n ? fl.skip - at : n) : 0;
	uint32_t end = at + n > fl.emit_end ? (fl.emit_end > at ? fl.emit_end - at : 0) : n;
	uint8_t *o = fl.out;
	uint32_t shift = fl.out_shift;
	uint32_t bytes = fl.out_bits / 8;
	int stereo = fl.channels == 2;
	const int32_t *ch0 = fl.block + at;
	if (!stereo) {
		EMIT_LOOP(y, 0)
	} else if (fl.hdr.assign == 8) { /* left, side */
		EMIT_LOOP(x, x - y)
	} else if (fl.hdr.assign == 9) { /* side, right */
		EMIT_LOOP(x + y, y)
	} else if (fl.hdr.assign == 10) { /* mid, side */
		EMIT_LOOP((uint32_t)((int32_t)((x << 1 | (y & 1)) + y) >> 1),
			  (uint32_t)((int32_t)((x << 1 | (y & 1)) - y) >> 1))
	} else {
		EMIT_LOOP(x, y)
	}
	return ce_out_write(fl.out, (uint32_t)(o - fl.out));
}

/* ---- frames ---- */

static ce_status decode_frame(void)
{
	header *h = &fl.hdr;
	uint32_t block = h->block;
	uint32_t channels = fl.channels;
	subframe s;
	for (uint32_t ch = 0; ch < channels; ch++) {
		int side = (h->assign == 8 && ch == 1) || (h->assign == 9 && ch == 0) || (h->assign == 10 && ch == 1);
		ce_status status = read_subframe_header(&s, h->bits + (uint32_t)side, block);
		if (status != CE_OK)
			return status;
		if (ch + 1 < channels) {
			status = decode_samples(&s, fl.block, 0, block, block);
			if (status != CE_OK)
				return status;
			unwaste(&s, fl.block, block);
			continue;
		}
		/* The last channel: decode in chunks and write as it goes. */
		int32_t *d = fl.tail + MAX_ORDER;
		for (uint32_t done = 0; done < block;) {
			uint32_t n = block - done < CHUNK ? block - done : CHUNK;
			status = decode_samples(&s, d, done, n, block);
			if (status != CE_OK)
				return status;
			memmove(fl.tail, d + n - MAX_ORDER, MAX_ORDER * sizeof *d);
			unwaste(&s, d, n);
			status = emit(d, done, n);
			if (status != CE_OK)
				return status;
			done += n;
		}
	}
	align_byte();
	get(16); /* CRC-16, not checked */
	return CE_OK;
}

/* Read the next frame header, skipping anything that is not one. */
static ce_status next_header(void)
{
	uint32_t at = reader_tell();
	if (parse_header(&fl.hdr) == CE_OK)
		return CE_OK;
	uint32_t found;
	if (!scan_frame(at + 1, ce_in_size(), &fl.hdr, &found))
		return in_status() == CE_ERR_IO ? CE_ERR_IO : CE_END;
	return CE_OK;
}

static ce_status flac_decode(void)
{
	if (fl.ended || (fl.total != CE_FRAMES_UNKNOWN && fl.next_sample >= fl.total))
		return CE_END;
	ce_status status = next_header();
	if (status != CE_OK)
		return status;
	uint32_t block = fl.hdr.block;
	fl.frame_first = fl.next_sample;
	fl.emit_end = block;
	if (fl.total != CE_FRAMES_UNKNOWN && fl.total - fl.next_sample < block)
		fl.emit_end = fl.total - fl.next_sample;
	status = decode_frame();
	if (status != CE_OK)
		return status;
	fl.next_sample += block;
	fl.skip = 0;
	return CE_OK;
}

/* ---- seeking ---- */

static int read_exact(void *dst, uint32_t n)
{
	return ce_in_read(dst, n) == n;
}

static ce_status read_failure(void)
{
	return ce_in_error() == CE_OK ? CE_ERR_FORMAT : ce_in_error();
}

static uint32_t be(const uint8_t *p, uint32_t n)
{
	uint32_t v = 0;
	while (n--)
		v = v << 8 | *p++;
	return v;
}

/* Narrow [lo, hi) with the SEEKTABLE: lo is a frame at or before target. */
static ce_status seektable_bounds(uint32_t target, uint32_t *lo, uint32_t *lo_sample, uint32_t *hi)
{
	ce_status status = ce_in_seek(fl.seektable_at);
	if (status != CE_OK)
		return status;
	for (uint32_t i = 0; i < fl.seektable_points; i++) {
		uint8_t point[18];
		if (!read_exact(point, sizeof point))
			return read_failure();
		if (be(point, 4) != 0)
			continue; /* a placeholder or a sample number past 2^32 */
		uint32_t sample = be(point + 4, 4);
		if (be(point + 8, 4) != 0 || be(point + 12, 4) > ce_in_size() - fl.first_frame)
			continue;
		uint32_t offset = fl.first_frame + be(point + 12, 4);
		if (sample <= target && offset >= *lo) {
			*lo = offset;
			*lo_sample = sample;
		} else if (sample > target && offset < *hi) {
			*hi = offset;
		}
	}
	return CE_OK;
}

static ce_status flac_seek(uint32_t target)
{
	fl.ended = 0;
	if (fl.total != CE_FRAMES_UNKNOWN && target >= fl.total) {
		fl.ended = 1;
		return CE_OK;
	}
	uint32_t lo = fl.first_frame;
	uint32_t lo_sample = 0;
	uint32_t hi = ce_in_size();
	if (fl.seektable_points) {
		ce_status status = seektable_bounds(target, &lo, &lo_sample, &hi);
		if (status != CE_OK)
			return status;
	}
	header h;
	uint32_t at;
	uint64_t first;
	/* Bisect on frame headers. A header whose sample number cannot lie in
	 * [lo_sample, total) is a false sync inside frame data: look past it. */
	while (hi - lo > LINEAR_BYTES) {
		uint32_t mid = lo + (hi - lo) / 2;
		int found;
		for (uint32_t from = mid;; from = at + 1) {
			found = scan_frame(from, hi, &h, &at);
			first = first_sample_of(&h);
			if (!found || (first >= lo_sample && first < fl.total))
				break;
		}
		if (in_status() == CE_ERR_IO)
			return CE_ERR_IO;
		if (!found || first > target) {
			hi = found ? at : mid;
			continue;
		}
		lo = at;
		lo_sample = (uint32_t)first;
		if (target - first < h.block)
			break;
	}
	/* Walk from lo to the frame that holds target, frame by frame. */
	uint32_t expect = lo_sample;
	int walking = 0;
	for (uint32_t from = lo;; from = at + 1) {
		if (!scan_frame(from, ce_in_size(), &h, &at))
			return in_status() == CE_ERR_IO ? CE_ERR_IO : CE_ERR_RANGE;
		first = first_sample_of(&h);
		if (walking ? first != expect : first < lo_sample || first > target)
			continue; /* a false sync inside a frame */
		walking = 1;
		if (target - first < h.block) {
			reader_seek(at);
			fl.next_sample = (uint32_t)first;
			fl.skip = target - (uint32_t)first;
			return CE_OK;
		}
		expect = (uint32_t)first + h.block;
	}
}

/* ---- open ---- */

static ce_status skip_to(uint32_t offset)
{
	if (offset > ce_in_size())
		return CE_ERR_FORMAT;
	return ce_in_seek(offset);
}

static ce_status flac_open(ce_format *format)
{
	uint8_t b[34];
	uint32_t at = 0;
	memset(&fl, 0, offsetof(flac_state, block));
	memset(&rd, 0, offsetof(struct reader, buf));
	for (;;) {
		if (!read_exact(b, 4))
			return read_failure();
		if (memcmp(b, "ID3", 3) != 0)
			break;
		if (!read_exact(b + 4, 6))
			return read_failure();
		uint32_t size = (uint32_t)b[6] << 21 | (uint32_t)b[7] << 14 | (uint32_t)b[8] << 7 | b[9];
		at += 10 + size + (b[5] & 0x10 ? 10 : 0);
		ce_status status = skip_to(at);
		if (status != CE_OK)
			return status;
	}
	if (memcmp(b, "fLaC", 4) != 0)
		return CE_ERR_FORMAT;
	at += 4;
	int have_info = 0;
	for (int last = 0; !last;) {
		if (!read_exact(b, 4))
			return read_failure();
		last = b[0] >> 7;
		uint32_t type = b[0] & 0x7F;
		uint32_t length = be(b + 1, 3);
		at += 4;
		if (!have_info && type != 0)
			return CE_ERR_FORMAT;
		if (type == 0 && !have_info) {
			if (length < 34)
				return CE_ERR_FORMAT;
			if (!read_exact(b, 34))
				return read_failure();
			uint32_t min_block = be(b, 2);
			fl.max_block = be(b + 2, 2);
			fl.rate = be(b + 10, 3) >> 4;
			fl.channels = (b[12] >> 1 & 7) + 1;
			fl.bits = ((uint32_t)(b[12] & 1) << 4 | b[13] >> 4) + 1;
			uint64_t total = (uint64_t)(b[13] & 15) << 32 | be(b + 14, 4);
			if (fl.max_block < 16 || min_block > fl.max_block)
				return CE_ERR_FORMAT;
			if (fl.max_block > MAX_BLOCK || fl.channels > CE_PCM_CHANNELS_MAX || fl.bits > 24 ||
			    fl.bits < 4 || fl.rate < CE_PCM_RATE_MIN || fl.rate > CE_PCM_RATE_MAX ||
			    total >= CE_FRAMES_UNKNOWN)
				return CE_ERR_UNSUPPORTED;
			fl.total = total ? (uint32_t)total : CE_FRAMES_UNKNOWN;
			fl.nominal_block = min_block == fl.max_block ? fl.max_block : 0;
			have_info = 1;
		} else if (type == 3) {
			fl.seektable_at = at;
			fl.seektable_points = length / 18;
		} else if (type == 127) {
			return CE_ERR_FORMAT;
		}
		at += length;
		ce_status status = skip_to(at);
		if (status != CE_OK)
			return status;
	}
	fl.first_frame = at;
	fl.out_bits = fl.bits <= 16 ? 16 : 24;
	fl.out_shift = fl.out_bits - fl.bits;
	rd.base = at;
	if (fl.nominal_block == 0) {
		/* Fixed blocking with varying STREAMINFO sizes: the first frame's size. */
		header h;
		reader_seek(at);
		if (parse_header(&h) != CE_OK)
			return rd.error != CE_OK && rd.error != CE_END ? rd.error : CE_ERR_FORMAT;
		fl.nominal_block = h.block;
		reader_seek(at);
	}
	format->sample_rate = fl.rate;
	format->channels = fl.channels;
	format->bits = fl.out_bits;
	format->total_frames = fl.total;
	return CE_OK;
}

static void flac_close(void)
{
}

const ce_codec ce_codec_flac = {
	.id = CE_CODEC_FLAC,
	.name = "flac",
	.open = flac_open,
	.decode = flac_decode,
	.seek = flac_seek,
	.close = flac_close,
};
CE_CODEC_REGISTER(ce_codec_flac);
