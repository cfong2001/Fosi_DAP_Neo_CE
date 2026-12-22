/*
 * runtime.c: command dispatch, the input and PCM rings, and the codec-facing
 * input and output functions. ABI.md describes the protocol.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#include <string.h>

#include "ce_runtime.h"
#include "eq.h"
#include "limit.h"
#include "raise.h"

typedef struct runtime {
	ce_shared sh;
	const ce_codec *const *codecs;
	const ce_codec *codec;
	uint32_t state;
	uint32_t cmd_seq;
	uint32_t total_frames;
	uint32_t frame_bytes;
	uint32_t file_size;
	uint32_t in_epoch;
	uint32_t in_tail_offset;
	uint32_t in_tail;
	ce_status in_error;
	int in_epoch_started;
	uint32_t out_head;
	uint32_t arena_used;
	uint32_t bytes_per_sample;
	uint32_t channels;
	int eq; /* the stream was opened with CE_OPEN_EQ */
	uint32_t up, down; /* raised by up / down (CE_OPEN_RAISE); 0 when not */
} runtime;

static runtime rt;

static void barrier(void)
{
#if defined(__arm__)
	__asm__ volatile("dmb" ::: "memory");
#else
	__atomic_thread_fence(__ATOMIC_SEQ_CST);
#endif
}

static int interrupted(void)
{
	return rt.sh.host->cmd_seq != rt.cmd_seq;
}

static void set_state(uint32_t state)
{
	rt.state = state;
	rt.sh.dsp->state = state;
}

static ce_status as_abi_error(ce_status status)
{
	return status >= CE_ERR_UNSUPPORTED && status <= CE_ERR_INTERNAL ? status : CE_ERR_INTERNAL;
}

static uint32_t smaller(uint32_t a, uint32_t b)
{
	return a < b ? a : b;
}

static void in_request(uint32_t offset)
{
	rt.in_epoch++;
	rt.in_epoch_started = 0;
	rt.in_tail_offset = offset;
	rt.sh.dsp->in_want_offset = offset;
	barrier();
	rt.sh.dsp->in_want_epoch = rt.in_epoch;
	ce_port_notify();
}

static void in_release(uint32_t bytes)
{
	rt.in_tail += bytes;
	rt.in_tail_offset += bytes;
	barrier();
	rt.sh.dsp->in_tail = rt.in_tail;
}

static uint32_t in_available(void)
{
	const volatile ce_host_block *host = rt.sh.host;
	if (!rt.in_epoch_started) {
		if (host->in_epoch != rt.in_epoch)
			return 0;
		barrier();
		rt.in_tail = host->in_epoch_pos;
		rt.sh.dsp->in_tail = rt.in_tail;
		rt.in_epoch_started = 1;
	}
	uint32_t avail = host->in_head - rt.in_tail;
	barrier();
	return avail;
}

uint32_t ce_in_size(void)
{
	return rt.file_size;
}

uint32_t ce_in_tell(void)
{
	return rt.in_tail_offset;
}

ce_status ce_in_error(void)
{
	return rt.in_error;
}

uint32_t ce_in_read(void *dst, uint32_t n)
{
	uint8_t *out = dst;
	uint32_t done = 0;
	int notified = 0;
	n = smaller(n, rt.file_size - rt.in_tail_offset);
	while (done < n && rt.in_error == CE_OK) {
		uint32_t avail = in_available();
		if (avail == 0) {
			if (rt.in_epoch_started && rt.sh.host->in_status != CE_OK) {
				if (in_available() == 0)
					rt.in_error = CE_ERR_IO;
			} else if (interrupted()) {
				rt.in_error = CE_INTERRUPTED;
			} else {
				if (!notified)
					ce_port_notify();
				notified = 1;
				ce_port_wait();
			}
			continue;
		}
		uint32_t chunk = smaller(avail, n - done);
		uint32_t at = rt.in_tail & (rt.sh.in_ring_bytes - 1);
		uint32_t first = smaller(chunk, rt.sh.in_ring_bytes - at);
		memcpy(out + done, rt.sh.in_ring + at, first);
		memcpy(out + done + first, rt.sh.in_ring, chunk - first);
		in_release(chunk);
		done += chunk;
	}
	return done;
}

ce_status ce_in_seek(uint32_t offset)
{
	if (offset > rt.file_size)
		return CE_ERR_RANGE;
	rt.in_error = CE_OK;
	if (rt.in_epoch_started && offset >= rt.in_tail_offset && offset - rt.in_tail_offset <= in_available()) {
		in_release(offset - rt.in_tail_offset);
		return CE_OK;
	}
	in_request(offset);
	return CE_OK;
}

/* Room in the PCM ring for up to `bytes`, in whole frames; 0 when the ring
 * is full. */
static uint32_t out_space(uint32_t bytes)
{
	/* Core 0 may ask for less than the ring ahead of it (out_lead), never
	 * less than an EQ block. */
	uint32_t room = rt.sh.out_ring_bytes, lead = rt.sh.host->out_lead;
	uint32_t block = CE_EQ_BLOCK * rt.frame_bytes;
	if (lead != 0 && lead < room)
		room = lead > block ? lead : block;
	uint32_t held = rt.out_head - rt.sh.host->out_tail;
	uint32_t space = held < room ? room - held : 0;
	space -= space % rt.frame_bytes;
	return smaller(space, bytes);
}

static void out_publish(uint32_t bytes)
{
	barrier();
	rt.out_head += bytes;
	rt.sh.dsp->out_head = rt.out_head;
}

static ce_status out_copy(const uint8_t *src, uint32_t bytes)
{
	while (bytes > 0) {
		uint32_t chunk = out_space(bytes);
		if (chunk == 0) {
			if (interrupted())
				return CE_INTERRUPTED;
			ce_port_wait();
			continue;
		}
		barrier();
		uint32_t at = rt.out_head & (rt.sh.out_ring_bytes - 1);
		uint32_t first = smaller(chunk, rt.sh.out_ring_bytes - at);
		memcpy(rt.sh.out_ring + at, src, first);
		memcpy(rt.sh.out_ring, src + first, chunk - first);
		out_publish(chunk);
		src += chunk;
		bytes -= chunk;
	}
	return CE_OK;
}

/* The frames the limiter holds, out before a bypass or at the stream's end. */
static ce_status out_flush(void)
{
	uint32_t bytes = ce_eq_held() * rt.frame_bytes;
	while (bytes > 0 && out_space(bytes) < bytes) {
		if (interrupted())
			return CE_INTERRUPTED;
		ce_port_wait();
	}
	if (bytes > 0) {
		barrier();
		out_publish(ce_eq_flush(rt.bytes_per_sample, rt.channels, rt.sh.out_ring, rt.sh.out_ring_bytes - 1,
					rt.out_head & (rt.sh.out_ring_bytes - 1)));
	}
	return CE_OK;
}

/* Through the EQ, a block at a time, each block once the ring has room for
 * all of it, so a command never interrupts a block half filtered. */
static ce_status out_filtered(const uint8_t *src, uint32_t bytes)
{
	while (bytes > 0) {
		uint32_t seg = rt.cmd_seq;
		if (!ce_eq_take(seg)) {
			if (interrupted())
				return CE_INTERRUPTED;
			ce_port_wait();
			continue;
		}
		uint32_t chunk = smaller(bytes, CE_EQ_BLOCK * rt.frame_bytes);
		if (ce_eq_bypass()) {
			/* A block at a time, so a change takes as soon. */
			ce_status st = out_flush();
			if (st == CE_OK)
				st = out_copy(src, chunk);
			if (st != CE_OK)
				return st;
			ce_eq_follow(src, chunk / rt.frame_bytes, rt.bytes_per_sample, rt.channels);
			src += chunk;
			bytes -= chunk;
			continue;
		}
		if (out_space(chunk) < chunk) {
			if (interrupted())
				return CE_INTERRUPTED;
			ce_port_wait();
			continue;
		}
		barrier();
		out_publish(ce_eq_block(src, chunk / rt.frame_bytes, rt.bytes_per_sample, rt.channels, rt.sh.out_ring,
					rt.sh.out_ring_bytes - 1, rt.out_head & (rt.sh.out_ring_bytes - 1)));
		src += chunk;
		bytes -= chunk;
	}
	return CE_OK;
}

static ce_status out_write(const uint8_t *src, uint32_t bytes)
{
	return rt.eq ? out_filtered(src, bytes) : out_copy(src, bytes);
}

/* Raised a few frames at a time, each lot written before the next. */
static ce_status out_raised(const uint8_t *src, uint32_t bytes)
{
	static uint8_t raised[CE_RAISE_OUT_MAX * 2 * 3];
	uint32_t frames = bytes / rt.frame_bytes;
	while (frames > 0) {
		uint32_t n = smaller(frames, CE_RAISE_CHUNK);
		uint32_t out = ce_raise_run(src, n, raised);
		ce_status st = out_write(raised, out * rt.frame_bytes);
		if (st != CE_OK)
			return st;
		src += n * rt.frame_bytes;
		frames -= n;
	}
	return CE_OK;
}

ce_status ce_out_write(const void *pcm, uint32_t bytes)
{
	if (rt.frame_bytes == 0 || bytes % rt.frame_bytes != 0)
		return CE_ERR_INTERNAL;
	return rt.up != 0 ? out_raised(pcm, bytes) : out_write(pcm, bytes);
}

void *ce_arena_alloc(uint32_t bytes)
{
	uint32_t free_bytes = rt.sh.arena_bytes - rt.arena_used;
	if (bytes > free_bytes)
		return NULL;
	void *block = rt.sh.arena + rt.arena_used;
	rt.arena_used += smaller((bytes + 7u) & ~7u, free_bytes);
	return block;
}

static const ce_codec *find_codec(uint32_t id)
{
	for (const ce_codec *const *codec = rt.codecs; *codec != NULL; codec++)
		if ((*codec)->id == id)
			return *codec;
	return NULL;
}

static int format_ok(const ce_format *f)
{
	return f->sample_rate >= CE_PCM_RATE_MIN && f->sample_rate <= CE_PCM_RATE_MAX &&
	       (f->channels == 1 || f->channels == 2) && (f->bits == 16 || f->bits == 24);
}

static void start_segment(uint32_t frame, ce_status status)
{
	volatile ce_dsp_block *dsp = rt.sh.dsp;
	dsp->seg_id = rt.cmd_seq;
	dsp->seg_start = rt.out_head;
	dsp->seg_frame = frame;
	dsp->seg_status = status;
}

static void close_stream(void)
{
	if (rt.codec != NULL)
		rt.codec->close();
	rt.codec = NULL;
	rt.frame_bytes = 0;
	set_state(CE_STATE_IDLE);
}

static ce_status cmd_open(void)
{
	const volatile ce_host_block *host = rt.sh.host;
	volatile ce_dsp_block *dsp = rt.sh.dsp;
	/* A raised stream that ended runs on into the next, if it matches. */
	int follow = rt.state == CE_STATE_ENDED && rt.up != 0;
	close_stream();
	rt.up = 0;
	const ce_codec *codec = find_codec(host->open_codec);
	if (codec == NULL)
		return CE_ERR_UNSUPPORTED;
	rt.file_size = host->open_size;
	rt.eq = (host->open_flags & CE_OPEN_EQ) != 0;
	rt.arena_used = 0;
	in_request(0);
	ce_format format = {0};
	ce_status status = codec->open(&format);
	if (status != CE_OK)
		return as_abi_error(status);
	if (!format_ok(&format)) {
		codec->close();
		return CE_ERR_INTERNAL;
	}
	uint32_t rate = format.sample_rate, total = format.total_frames;
	if (host->open_flags & CE_OPEN_RAISE)
		ce_raise_factor(rate, &rt.up, &rt.down);
	if (rt.up != 0) {
		ce_raise_open(rate, format.channels, format.bits / 8, follow);
		rate = rate * rt.up / rt.down;
		if (total != CE_FRAMES_UNKNOWN) {
			uint64_t raised = ((uint64_t)total * rt.up + rt.down - 1) / rt.down;
			total = raised < CE_FRAMES_UNKNOWN ? (uint32_t)raised : CE_FRAMES_UNKNOWN - 1;
		}
	}
	ce_lim_open(rate);
	ce_eq_open(rate, format.channels);
	dsp->sample_rate = rate;
	dsp->channels = format.channels;
	dsp->bits = format.bits;
	dsp->total_frames = total;
	rt.codec = codec;
	rt.total_frames = total;
	rt.frame_bytes = format.channels * format.bits / 8;
	rt.bytes_per_sample = format.bits / 8;
	rt.channels = format.channels;
	start_segment(0, CE_OK);
	set_state(CE_STATE_DECODING);
	return CE_OK;
}

static ce_status cmd_seek(void)
{
	if (rt.codec == NULL)
		return CE_ERR_STATE;
	uint32_t frame = rt.sh.host->seek_frame;
	ce_status status = CE_ERR_RANGE;
	if (rt.total_frames == CE_FRAMES_UNKNOWN || frame <= rt.total_frames) {
		uint32_t source = frame;
		if (rt.up != 0) {
			/* The source frame the output frame falls in, and its phase
			 * there; a raised stream restarts from silence. */
			uint64_t upsampled = (uint64_t)frame * rt.down;
			source = (uint32_t)(upsampled / rt.up);
			ce_raise_reset((uint32_t)(upsampled % rt.up));
		}
		status = rt.codec->seek(source);
		status = status == CE_OK ? CE_OK : as_abi_error(status);
	}
	start_segment(frame, status);
	set_state(status == CE_OK ? CE_STATE_DECODING : CE_STATE_FAILED);
	return status;
}

static ce_status cmd_close(void)
{
	close_stream();
	return CE_OK;
}

static ce_status (*const commands[CE_CMD_COUNT])(void) = {
	[CE_CMD_OPEN] = cmd_open,
	[CE_CMD_SEEK] = cmd_seek,
	[CE_CMD_CLOSE] = cmd_close,
};

static void decode_once(void)
{
	ce_status status = rt.codec->decode();
	/* A filtered stream ends with what the limiter holds. */
	if (status == CE_END && rt.eq && out_flush() != CE_OK)
		return;
	if (status == CE_OK || interrupted())
		return;
	barrier();
	rt.sh.dsp->seg_status = status == CE_END ? CE_END : as_abi_error(status);
	set_state(status == CE_END ? CE_STATE_ENDED : CE_STATE_FAILED);
	ce_port_notify();
}

int ce_rt_poll(void)
{
	uint32_t seq = rt.sh.host->cmd_seq;
	if (seq != rt.cmd_seq) {
		barrier();
		rt.cmd_seq = seq;
		rt.in_error = CE_OK;
		uint32_t cmd = rt.sh.host->cmd;
		ce_status status = cmd < CE_CMD_COUNT && commands[cmd] != NULL ? commands[cmd]() : CE_ERR_COMMAND;
		rt.sh.dsp->cmd_status = status;
		barrier();
		rt.sh.dsp->cmd_ack = seq;
		ce_port_notify();
		return 1;
	}
	if (rt.state != CE_STATE_DECODING)
		return 0;
	decode_once();
	return 1;
}

void ce_rt_init(const ce_shared *shared, const ce_codec *const *codecs)
{
	volatile ce_dsp_block *dsp = shared->dsp;
	uint32_t mask = 0;
	memset(&rt, 0, sizeof rt);
	rt.sh = *shared;
	rt.codecs = codecs;
	ce_eq_init(shared->host, shared->dsp);
	for (const ce_codec *const *codec = codecs; *codec != NULL; codec++)
		mask |= 1u << (*codec)->id;
	for (uint32_t word = 0; word < CE_DSP_BYTES / 4; word++)
		((volatile uint32_t *)dsp)[word] = 0;
	dsp->abi_version = CE_ABI_VERSION;
	dsp->codec_mask = mask;
	set_state(CE_STATE_IDLE);
	barrier();
	dsp->magic = CE_DSP_MAGIC;
}
