/*
 * dsd.c: DSF and DSDIFF (DFF) to 24-bit PCM for the core-1 runtime.
 *
 * Plays uncompressed DSD, 1 or 2 channels, at 64, 128 and 256 times 44.1 or
 * 48 kHz. DSD64 and DSD128 come out at fs/32 (88.2 or 176.4 kHz, 96 or 192),
 * DSD256 at fs/64 (176.4 or 192 kHz). FILTERS.md describes the filters.
 *
 * A first FIR stage decimates by 16 (DSD64, DSD128) or 32 (DSD256) with
 * byte lookup tables: table j holds the sum of taps 8j..8j+7 for every value
 * of the byte j bytes back, so one output costs one lookup per byte of the
 * window. A 27-tap half-band then decimates by 2. All arithmetic is exact
 * integer arithmetic with one rounding at the end, so gen_vectors.py can
 * model it bit for bit.
 *
 * The stream is decoded as if it had DSD silence (0x69) before and after the
 * data, padded so that output frame f is centred on DSD sample f * 32 (or
 * f * 64). The file plays as floor(bytes per channel / bytes per frame)
 * frames, which ends it on a sample-exact boundary. Every output depends on
 * a finite window of input, so a seek restarts the filters early enough for
 * the first frame after it to equal what continuous playback gives.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#include <stddef.h>
#include <string.h>

#include "ce_codec.h"
#include "dsd_filters.h"

#define SILENCE 0x69
#define CHUNK 4096                      /* bytes per channel per decode call */
#define MAX_BYTES DSD_S1_32_BYTES       /* longest first-stage window */
#define HISTORY (MAX_BYTES - 1)
#define HB_SPAN (4 * DSD_HB_TAPS - 1)   /* 27 first-stage outputs */
#define U_HISTORY (HB_SPAN - 1)
#define OUT_SHIFT (DSD_S1_BITS + DSD_HB_BITS - 23)

_Static_assert(DSD_S1_16_BYTES <= MAX_BYTES, "the tables hold the longer filter");

typedef struct dsd_state {
	uint32_t channels;
	uint32_t msb_first;
	uint32_t data_at;     /* file offset of the first data byte */
	uint32_t block;       /* DSF bytes per channel block, 0 for DFF */
	uint32_t bytes;       /* data bytes per channel that play */
	uint32_t step;        /* bytes per channel per first-stage output: 2 or 4 */
	uint32_t window;      /* bytes in the first-stage window */
	uint32_t lead;        /* silence bytes before the data */
	uint32_t first_out;   /* half-band index of output frame 0 */
	uint32_t frames;      /* output frames */
	uint32_t end;         /* virtual byte where the decode stops */
	/* Position. */
	uint32_t pos;         /* next virtual byte */
	uint32_t restart;     /* virtual byte where the filters were last reset */
	uint32_t next_frame;  /* first frame to write */
	uint32_t u_base;      /* first-stage index of u[c][0] */
	uint32_t u_count;     /* first-stage outputs held in u[c] */
	uint32_t ended;
	/* Tables, built at open for the filter and the bit order. */
	const int32_t *table_taps;
	uint32_t table_msb;
	int32_t table[MAX_BYTES][256];
	uint8_t in[CE_PCM_CHANNELS_MAX][HISTORY + CHUNK];
	int32_t u[CE_PCM_CHANNELS_MAX][U_HISTORY + CHUNK / 2];
	uint8_t out[CHUNK / 4 * 6];
} dsd_state;

static dsd_state ds;

/* ---- filters ---- */

static void build_table(const int32_t *taps, uint32_t bytes, uint32_t msb_first)
{
	if (ds.table_taps == taps && ds.table_msb == msb_first)
		return;
	for (uint32_t j = 0; j < bytes; j++) {
		int32_t base = 0;
		int32_t tap[8];
		for (uint32_t bit = 0; bit < 8; bit++) {
			tap[bit] = taps[8 * j + (msb_first ? bit : 7 - bit)];
			base -= tap[bit];
		}
		ds.table[j][0] = base;
		for (uint32_t b = 1; b < 256; b++) {
			uint32_t low = (uint32_t)__builtin_ctz(b);
			ds.table[j][b] = ds.table[j][b & (b - 1)] + 2 * tap[low];
		}
	}
	ds.table_taps = taps;
	ds.table_msb = msb_first;
}

/* First stage, one pass over `count` windows for tables [j0, j0 + G): p
 * points at the newest byte of the first window, windows advance by step.
 * G tables at a time keep every table base in a register, so a lookup is a
 * byte load, a table load and an add. */
#define S1_PASS(G) \
	static void s1_pass##G(int32_t *dst, const uint8_t *p, uint32_t count, uint32_t step, uint32_t j0) \
	{ \
		const int32_t(*t)[256] = ds.table + j0; \
		p -= j0; \
		for (uint32_t k = 0; k < count; k++, p += step) { \
			int32_t sum = j0 ? dst[k] : 0; \
			_Pragma("GCC unroll 8") for (int j = 0; j < G; j++) sum += t[j][p[-j]]; \
			dst[k] = sum; \
		} \
	}
S1_PASS(6)
S1_PASS(7)

_Static_assert(DSD_S1_16_BYTES == 12 && DSD_S1_32_BYTES == 26, "the passes below cover the windows");

static void first_stage(int32_t *dst, const uint8_t *p, uint32_t count, uint32_t step)
{
	s1_pass6(dst, p, count, step, 0);
	s1_pass6(dst, p, count, step, 6);
	if (step == 4) {
		s1_pass7(dst, p, count, step, 12);
		s1_pass7(dst, p, count, step, 19);
	}
}

static int32_t half_band(const int32_t *u)
{
	/* u points at the centre of the 27-tap window. */
	int64_t sum = (int64_t)u[0] * (1 << (DSD_HB_BITS - 1));
	_Pragma("GCC unroll 8") for (int k = 0; k < DSD_HB_TAPS; k++)
		sum += (int64_t)dsd_hb[k] * (u[-(2 * k + 1)] + u[2 * k + 1]);
	int64_t v = (sum + ((int64_t)1 << (OUT_SHIFT - 1))) >> OUT_SHIFT;
	return v > 0x7FFFFF ? 0x7FFFFF : v < -0x800000 ? -0x800000 : (int32_t)v;
}

/* Run the filters over virtual bytes [ds.pos, ds.pos + n), already in
 * ds.in[c][HISTORY...], and write the frames they complete. */
static ce_status filter(uint32_t n)
{
	uint32_t channels = ds.channels, step = ds.step;
	uint32_t v0 = ds.pos;
	/* The newest byte e of each first-stage window has (e + 1) % step == 0. */
	uint32_t e = (v0 + step) / step * step - 1;
	uint32_t first_new = ds.u_count;
	/* Skip windows that would reach before the last reset. */
	if (e + 1 - ds.restart < ds.window)
		e += (ds.restart + ds.window - (e + 1) + step - 1) / step * step;
	if (e < v0 + n) {
		uint32_t count = (v0 + n - 1 - e) / step + 1;
		if (ds.u_count == 0)
			ds.u_base = (e + 1) / step - 1;
		for (uint32_t c = 0; c < channels; c++)
			first_stage(ds.u[c] + ds.u_count, ds.in[c] + HISTORY + (e - v0), count, step);
		ds.u_count += count;
	}
	/* Half-band outputs at odd first-stage indices with a full window. */
	uint8_t *o = ds.out;
	uint32_t i = first_new > HB_SPAN - 1 ? first_new : HB_SPAN - 1;
	i += !((ds.u_base + i) & 1);
	for (; i < ds.u_count; i += 2) {
		uint32_t half = (ds.u_base + i - 1) / 2;
		if (half < ds.first_out + ds.next_frame)
			continue;
		if (half - ds.first_out >= ds.frames)
			break;
		for (uint32_t c = 0; c < channels; c++) {
			uint32_t v = (uint32_t)half_band(ds.u[c] + i - (HB_SPAN - 1) / 2);
			*o++ = (uint8_t)v;
			*o++ = (uint8_t)(v >> 8);
			*o++ = (uint8_t)(v >> 16);
		}
	}
	/* Keep the last bytes and first-stage outputs as history. */
	for (uint32_t c = 0; c < channels; c++) {
		memmove(ds.in[c], ds.in[c] + n, HISTORY);
		if (ds.u_count > U_HISTORY)
			memmove(ds.u[c], ds.u[c] + ds.u_count - U_HISTORY, U_HISTORY * sizeof(int32_t));
	}
	if (ds.u_count > U_HISTORY) {
		ds.u_base += ds.u_count - U_HISTORY;
		ds.u_count = U_HISTORY;
	}
	ds.pos += n;
	return ce_out_write(ds.out, (uint32_t)(o - ds.out));
}

/* ---- input ---- */

static ce_status read_data(uint32_t real, uint32_t n)
{
	uint32_t channels = ds.channels;
	if (ds.block) {
		uint32_t group = real / ds.block, offset = real % ds.block;
		for (uint32_t c = 0; c < channels; c++) {
			ce_status status = ce_in_seek(ds.data_at + (group * channels + c) * ds.block + offset);
			if (status != CE_OK)
				return status;
			if (ce_in_read(ds.in[c] + HISTORY, n) != n)
				return ce_in_error() == CE_OK ? CE_ERR_FORMAT : ce_in_error();
		}
		return CE_OK;
	}
	ce_status status = ce_in_seek(ds.data_at + real * channels);
	if (status != CE_OK)
		return status;
	uint8_t *raw = ds.in[0] + HISTORY;
	if (ce_in_read(raw, n * channels) != n * channels)
		return ce_in_error() == CE_OK ? CE_ERR_FORMAT : ce_in_error();
	if (channels == 2)
		for (uint32_t i = 0; i < n; i++) {
			uint8_t left = raw[2 * i], right = raw[2 * i + 1];
			ds.in[1][HISTORY + i] = right;
			raw[i] = left;
		}
	return CE_OK;
}

static ce_status dsd_decode(void)
{
	if (ds.ended || ds.pos >= ds.end)
		return CE_END;
	uint32_t v = ds.pos, n;
	uint32_t data_end = ds.lead + ds.bytes;
	if (v >= ds.lead && v < data_end) {
		uint32_t real = v - ds.lead;
		n = data_end - v;
		uint32_t limit = ds.block ? ds.block - real % ds.block : CHUNK / ds.channels;
		n = n < limit ? n : limit;
		n = n < CHUNK ? n : CHUNK;
		ce_status status = read_data(real, n);
		if (status != CE_OK)
			return status;
	} else {
		uint32_t stop = v < ds.lead ? ds.lead : ds.end;
		n = stop - v < CHUNK ? stop - v : CHUNK;
		for (uint32_t c = 0; c < ds.channels; c++)
			memset(ds.in[c] + HISTORY, SILENCE, n);
	}
	ce_status status = filter(n);
	if (status != CE_OK)
		return status;
	return ds.pos >= ds.end ? CE_END : CE_OK;
}

static ce_status dsd_seek(uint32_t frame)
{
	ds.ended = frame >= ds.frames;
	ds.next_frame = frame;
	/* The first window that frame needs starts here. */
	uint32_t index = 2 * (frame + ds.first_out) + 1 - (HB_SPAN - 1);
	int64_t start = (int64_t)(index + 1) * ds.step - ds.window;
	ds.restart = ds.pos = start > 0 ? (uint32_t)start : 0;
	ds.u_count = 0;
	return CE_OK;
}

/* ---- headers ---- */

static uint32_t le32(const uint8_t *p)
{
	return (uint32_t)p[0] | (uint32_t)p[1] << 8 | (uint32_t)p[2] << 16 | (uint32_t)p[3] << 24;
}

static uint32_t be32(const uint8_t *p)
{
	return (uint32_t)p[0] << 24 | (uint32_t)p[1] << 16 | (uint32_t)p[2] << 8 | p[3];
}

static int read_exact(void *dst, uint32_t n)
{
	return ce_in_read(dst, n) == n;
}

static ce_status read_failure(void)
{
	return ce_in_error() == CE_OK ? CE_ERR_FORMAT : ce_in_error();
}

static ce_status open_dsf(uint32_t *rate)
{
	uint8_t h[92];
	if (!read_exact(h + 4, 24))
		return read_failure();
	if (le32(h + 4) != 28 || le32(h + 8) != 0 || ce_in_seek(28) != CE_OK || !read_exact(h + 28, 12))
		return read_failure();
	uint32_t fmt_size = le32(h + 32);
	if (memcmp(h + 28, "fmt ", 4) != 0 || le32(h + 36) != 0 || fmt_size < 52 || fmt_size > 4096)
		return CE_ERR_FORMAT;
	if (!read_exact(h + 40, 40))
		return read_failure();
	uint32_t data = 28 + fmt_size;
	if (ce_in_seek(data) != CE_OK || !read_exact(h, 12))
		return read_failure();
	if (memcmp(h, "data", 4) != 0 || le32(h + 8) != 0 || le32(h + 4) < 12)
		return CE_ERR_FORMAT;
	uint32_t version = le32(h + 40), format = le32(h + 44), channels = le32(h + 52);
	uint32_t bits = le32(h + 60), block = le32(h + 72);
	uint64_t samples = le32(h + 64) | (uint64_t)le32(h + 68) << 32;
	*rate = le32(h + 56);
	if (version != 1 || (bits != 1 && bits != 8) || block == 0 || block > (1u << 20))
		return CE_ERR_FORMAT;
	if (format != 0 || channels == 0 || channels > CE_PCM_CHANNELS_MAX)
		return CE_ERR_UNSUPPORTED;
	ds.channels = channels;
	ds.msb_first = bits == 8;
	ds.block = block;
	ds.data_at = data + 12;
	/* Play what the sample count says, at most the whole blocks present. */
	uint32_t size = ce_in_size();
	uint64_t present = size > ds.data_at ? (size - ds.data_at) / (block * channels) * block : 0;
	uint64_t declared = (le32(h + 4) - 12) / (block * channels) * block;
	uint64_t bytes = samples / 8;
	bytes = bytes < present ? bytes : present;
	ds.bytes = (uint32_t)(bytes < declared ? bytes : declared);
	return CE_OK;
}

/* DSDIFF chunk header: 4-byte id, 8-byte big-endian size. */
static ce_status chunk(uint32_t at, uint8_t *id, uint32_t *size)
{
	uint8_t h[12];
	ce_status status = ce_in_seek(at);
	if (status != CE_OK)
		return status;
	if (!read_exact(h, 12))
		return read_failure();
	if (be32(h + 4) != 0)
		return CE_ERR_FORMAT; /* larger than 4 GiB */
	memcpy(id, h, 4);
	*size = be32(h + 8);
	return CE_OK;
}

static ce_status open_dff(uint32_t *rate)
{
	uint8_t id[4], b[12];
	uint32_t size, end, file = ce_in_size();
	if (!read_exact(b, 12))
		return read_failure();
	if (memcmp(b + 8, "DSD ", 4) != 0)
		return CE_ERR_FORMAT;
	end = file;
	int have_prop = 0, compressed = 0;
	*rate = 0;
	for (uint32_t at = 16; at + 12 <= end;) {
		ce_status status = chunk(at, id, &size);
		if (status != CE_OK)
			return status;
		uint32_t body = at + 12;
		if (memcmp(id, "PROP", 4) == 0) {
			if (!read_exact(b, 4))
				return read_failure();
			if (memcmp(b, "SND ", 4) != 0)
				return CE_ERR_FORMAT;
			uint32_t prop_end = body + size;
			for (uint32_t sub = body + 4; sub + 12 <= prop_end;) {
				uint32_t sub_size;
				status = chunk(sub, id, &sub_size);
				if (status != CE_OK)
					return status;
				if (memcmp(id, "FS  ", 4) == 0 || memcmp(id, "CMPR", 4) == 0 ||
				    memcmp(id, "CHNL", 4) == 0) {
					if (sub_size < 4 || !read_exact(b, 4))
						return sub_size < 4 ? CE_ERR_FORMAT : read_failure();
					if (memcmp(id, "FS  ", 4) == 0)
						*rate = be32(b);
					else if (memcmp(id, "CMPR", 4) == 0)
						compressed = memcmp(b, "DSD ", 4) != 0;
					else
						ds.channels = (uint32_t)b[0] << 8 | b[1];
				}
				sub += 12 + sub_size + (sub_size & 1);
			}
			have_prop = 1;
		} else if (memcmp(id, "DSD ", 4) == 0 || memcmp(id, "DST ", 4) == 0) {
			if (!have_prop)
				return CE_ERR_FORMAT;
			if (compressed || memcmp(id, "DST ", 4) == 0)
				return CE_ERR_UNSUPPORTED;
			if (ds.channels == 0 || ds.channels > CE_PCM_CHANNELS_MAX)
				return ds.channels ? CE_ERR_UNSUPPORTED : CE_ERR_FORMAT;
			uint32_t present = file - body < size ? file - body : size;
			ds.data_at = body;
			ds.bytes = present / ds.channels;
			ds.msb_first = 1;
			ds.block = 0;
			return CE_OK;
		}
		if (size > end - body)
			break;
		at = body + size + (size & 1);
	}
	return CE_ERR_FORMAT;
}

static ce_status dsd_open(ce_format *format)
{
	uint8_t magic[4];
	const int32_t *taps = ds.table_taps;
	uint32_t table_msb = ds.table_msb;
	memset(&ds, 0, offsetof(dsd_state, table));
	ds.table_taps = taps;
	ds.table_msb = table_msb;
	if (!read_exact(magic, 4))
		return read_failure();
	uint32_t rate = 0;
	ce_status status = memcmp(magic, "DSD ", 4) == 0 ? open_dsf(&rate)
			   : memcmp(magic, "FRM8", 4) == 0 ? open_dff(&rate)
							      : CE_ERR_FORMAT;
	if (status != CE_OK)
		return status;
	uint32_t base = rate % 48000 == 0 ? 48000 : 44100;
	uint32_t multiple = rate / (64 * base);
	if (rate != 64 * base * multiple || (multiple != 1 && multiple != 2 && multiple != 4))
		return CE_ERR_UNSUPPORTED;
	const int32_t *s1 = multiple == 4 ? dsd_s1_32 : dsd_s1_16;
	ds.step = multiple == 4 ? 4 : 2;
	ds.window = multiple == 4 ? DSD_S1_32_BYTES : DSD_S1_16_BYTES;
	build_table(s1, ds.window, ds.msb_first);
	/* first_out is the first half-band output whose window holds no byte
	 * before the stream. First-stage output n is centred on virtual bit
	 * 8 * step * (n + 1) - 4 * window and half-band output i on first-stage
	 * output 2i - 12, so this lead puts frame f = i - first_out on DSD bit
	 * 16 * step * f of the data. */
	uint32_t first_u = (ds.window + ds.step - 1) / ds.step - 1;
	ds.first_out = (first_u + HB_SPAN - 1) / 2;
	ds.lead = 2 * ds.step * ds.first_out - 11 * ds.step - ds.window / 2;
	ds.frames = ds.bytes / (2 * ds.step);
	ds.end = 2 * ds.step * (ds.first_out + ds.frames);
	format->sample_rate = rate / (16 * ds.step);
	format->channels = ds.channels;
	format->bits = 24;
	format->total_frames = ds.frames;
	return dsd_seek(0);
}

static void dsd_close(void)
{
}

const ce_codec ce_codec_dsd = {
	.id = CE_CODEC_DSD,
	.name = "dsd",
	.open = dsd_open,
	.decode = dsd_decode,
	.seek = dsd_seek,
	.close = dsd_close,
};
CE_CODEC_REGISTER(ce_codec_dsd);
