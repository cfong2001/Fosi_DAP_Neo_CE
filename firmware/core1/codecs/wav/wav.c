/*
 * wav.c: RIFF WAVE with integer PCM, 16 or 24 bits, 1 or 2 channels,
 * CE_PCM_RATE_MIN to CE_PCM_RATE_MAX. WAVE_FORMAT_PCM and
 * WAVE_FORMAT_EXTENSIBLE with the PCM subformat. Chunks may come in any
 * order. The samples are already s16le or s24le, so decoding is a copy.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#include <string.h>

#include "ce_codec.h"

#define TAG_PCM 0x0001
#define TAG_EXTENSIBLE 0xFFFE
#define FMT_BYTES 16
#define FMT_EXTENSIBLE_BYTES 40
#define STREAMING_SIZE 0xFFFFFFFF /* data size written by a writer that could not seek back */
#define COPY_BYTES 6144

_Static_assert(COPY_BYTES % 12 == 0, "COPY_BYTES holds whole frames of 2, 3, 4 and 6 bytes");

static const uint8_t pcm_subformat[16] = {
	0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
};

static struct {
	uint32_t data_start;
	uint32_t data_bytes;
	uint32_t block_align;
	uint32_t bytes_left;
	uint8_t copy[COPY_BYTES];
} wav;

static uint32_t le16(const uint8_t *p)
{
	return (uint32_t)p[0] | (uint32_t)p[1] << 8;
}

static uint32_t le32(const uint8_t *p)
{
	return le16(p) | le16(p + 2) << 16;
}

static int read_exact(void *dst, uint32_t n)
{
	return ce_in_read(dst, n) == n;
}

static ce_status read_failure(void)
{
	return ce_in_error() == CE_OK ? CE_ERR_FORMAT : ce_in_error();
}

static ce_status parse_fmt(const uint8_t *fmt, uint32_t size, ce_format *format)
{
	uint32_t tag = le16(fmt);
	uint32_t channels = le16(fmt + 2);
	uint32_t rate = le32(fmt + 4);
	uint32_t block_align = le16(fmt + 12);
	uint32_t bits = le16(fmt + 14);
	if (tag == TAG_EXTENSIBLE) {
		if (size < FMT_EXTENSIBLE_BYTES || le16(fmt + 16) < 22)
			return CE_ERR_FORMAT;
		if (memcmp(fmt + 24, pcm_subformat, sizeof pcm_subformat) != 0 || le16(fmt + 18) != bits)
			return CE_ERR_UNSUPPORTED;
	} else if (tag != TAG_PCM) {
		return CE_ERR_UNSUPPORTED;
	}
	if (channels == 0 || bits == 0 || block_align != channels * ((bits + 7) / 8))
		return CE_ERR_FORMAT;
	if (channels > CE_PCM_CHANNELS_MAX || (bits != 16 && bits != 24) || rate < CE_PCM_RATE_MIN ||
	    rate > CE_PCM_RATE_MAX)
		return CE_ERR_UNSUPPORTED;
	format->sample_rate = rate;
	format->channels = channels;
	format->bits = bits;
	wav.block_align = block_align;
	return CE_OK;
}

static ce_status wav_open(ce_format *format)
{
	uint8_t head[12];
	uint8_t fmt[FMT_EXTENSIBLE_BYTES];
	uint32_t size = ce_in_size();
	uint32_t data_size = 0;
	int have_fmt = 0;
	int have_data = 0;
	if (!read_exact(head, sizeof head))
		return read_failure();
	if (memcmp(head, "RIFF", 4) != 0 || memcmp(head + 8, "WAVE", 4) != 0)
		return CE_ERR_FORMAT;
	for (uint64_t at = sizeof head; at + 8 <= size && !(have_fmt && have_data);) {
		uint8_t chunk[8];
		ce_status status = ce_in_seek((uint32_t)at);
		if (status != CE_OK)
			return status;
		if (!read_exact(chunk, sizeof chunk))
			return read_failure();
		uint32_t chunk_size = le32(chunk + 4);
		if (memcmp(chunk, "fmt ", 4) == 0 && !have_fmt) {
			if (chunk_size < FMT_BYTES)
				return CE_ERR_FORMAT;
			uint32_t want = chunk_size < sizeof fmt ? chunk_size : sizeof fmt;
			if (!read_exact(fmt, want))
				return read_failure();
			status = parse_fmt(fmt, want, format);
			if (status != CE_OK)
				return status;
			have_fmt = 1;
		} else if (memcmp(chunk, "data", 4) == 0 && !have_data) {
			wav.data_start = (uint32_t)at + 8;
			data_size = chunk_size;
			have_data = 1;
		}
		at += 8 + (uint64_t)chunk_size + (chunk_size & 1);
	}
	if (!have_fmt || !have_data)
		return CE_ERR_FORMAT;
	uint32_t available = size - wav.data_start;
	if (data_size == STREAMING_SIZE || data_size > available)
		data_size = available;
	format->total_frames = data_size / wav.block_align;
	wav.data_bytes = format->total_frames * wav.block_align;
	wav.bytes_left = wav.data_bytes;
	return ce_in_seek(wav.data_start);
}

static ce_status wav_decode(void)
{
	uint32_t want = wav.bytes_left < COPY_BYTES ? wav.bytes_left : COPY_BYTES;
	uint32_t got = ce_in_read(wav.copy, want);
	got -= got % wav.block_align;
	ce_status status = ce_out_write(wav.copy, got);
	if (status != CE_OK)
		return status;
	wav.bytes_left -= got;
	if (got < want && ce_in_error() != CE_OK)
		return ce_in_error();
	return got < want || wav.bytes_left == 0 ? CE_END : CE_OK;
}

static ce_status wav_seek(uint32_t frame)
{
	uint32_t offset = frame * wav.block_align;
	wav.bytes_left = wav.data_bytes - offset;
	return ce_in_seek(wav.data_start + offset);
}

static void wav_close(void)
{
}

const ce_codec ce_codec_wav = {
	.id = CE_CODEC_WAV,
	.name = "wav",
	.open = wav_open,
	.decode = wav_decode,
	.seek = wav_seek,
	.close = wav_close,
};
CE_CODEC_REGISTER(ce_codec_wav);
