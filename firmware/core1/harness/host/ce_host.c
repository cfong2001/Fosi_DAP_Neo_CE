/*
 * ce_host.c: the core-1 runtime and codecs on the host, with core 0 played
 * in-process. Decodes files to raw PCM exactly as core 0 would consume it.
 *
 *   ce_host [--codec NAME] [--seed N] [--seek AT:TO] [--io-error-at OFFSET]
 *           [--split IN:OUT:ARENA] [--open-flags FLAGS] OUT.raw IN [IN ...]
 *
 * The inputs play back to back: core 0 opens the next one as soon as the
 * current one ends, so the PCM ring carries both, as in gapless playback.
 * --seek consumes AT frames of the first input, then seeks to frame TO; a
 * stream that ends first plays whole and then seeks.
 * --io-error-at makes every storage read at that offset fail.
 * --split sets the input ring, PCM ring and arena bytes, which should be
 * those of the core-1 program that carries the codec (default 65536:65536:0).
 * --open-flags sets open_flags for every OPEN (default 0); with
 * CE_OPEN_RAISE the format reported is the raised one.
 * Core 0 fills and drains the rings in pseudo-random chunk sizes and runs at
 * pseudo-random points between core-1 steps, seeded by --seed.
 *
 * Prints one JSON object: the streams with their status and format, and
 * the PCM bytes written. Exits 2 when the protocol breaks.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "ce_runtime.h"
#include "registry.h"

#define MAX_FILES 16
#define NO_OFFSET 0xFFFFFFFFu

static const char *const status_names[] = {
	"OK", "END", "UNSUPPORTED", "FORMAT", "IO", "STATE", "RANGE", "COMMAND", "INTERNAL",
};

typedef struct report {
	const char *path;
	uint32_t open_status;
	uint32_t end_status;
	uint32_t rate;
	uint32_t channels;
	uint32_t bits;
	uint32_t total_frames;
	int opened;
	int ended;
} report;

static struct core0 {
	ce_host_block *host;
	const volatile ce_dsp_block *dsp;
	uint8_t *in_ring;
	const uint8_t *out_ring;
	uint32_t in_size;
	uint32_t out_size;
	uint32_t codec;
	char **paths;
	int count;
	int current;
	uint8_t *file;
	uint32_t file_size;
	uint32_t file_pos;
	int serving;
	uint32_t io_error_at;
	uint32_t open_flags;
	FILE *out;
	uint64_t out_bytes;
	uint32_t rng;
	int pending;
	uint32_t pending_cmd;
	int seek_armed;
	uint32_t seek_at;
	uint32_t seek_to;
	int streaming;
	uint32_t seg_start;
	uint32_t frame_bytes;
	uint32_t end_pos;
	int closed;
	int done;
	report reports[MAX_FILES];
} c0;

static void fail(const char *format, ...)
{
	va_list args;
	va_start(args, format);
	fputs("ce_host: protocol failure: ", stderr);
	vfprintf(stderr, format, args);
	fputc('\n', stderr);
	va_end(args);
	exit(2);
}

static void barrier(void)
{
	__atomic_thread_fence(__ATOMIC_SEQ_CST);
}

static uint32_t next_random(void)
{
	c0.rng ^= c0.rng << 13;
	c0.rng ^= c0.rng >> 17;
	c0.rng ^= c0.rng << 5;
	return c0.rng;
}

static uint32_t smaller(uint32_t a, uint32_t b)
{
	return a < b ? a : b;
}

static uint32_t chunk(uint32_t most)
{
	uint32_t pick = next_random() % 8;
	uint32_t n = pick == 0 ? 1 + next_random() % 7 : pick < 6 ? 1 + next_random() % 6000 : most;
	return smaller(n, most);
}

static uint8_t *load(const char *path, uint32_t *size)
{
	FILE *f = fopen(path, "rb");
	if (f == NULL)
		fail("cannot open %s", path);
	fseek(f, 0, SEEK_END);
	long length = ftell(f);
	fseek(f, 0, SEEK_SET);
	uint8_t *bytes = malloc(length > 0 ? (size_t)length : 1);
	if (bytes == NULL || fread(bytes, 1, (size_t)length, f) != (size_t)length)
		fail("cannot read %s", path);
	fclose(f);
	*size = (uint32_t)length;
	return bytes;
}

static void post(uint32_t cmd)
{
	c0.host->cmd = cmd;
	barrier();
	c0.host->cmd_seq = c0.host->cmd_seq + 1;
	c0.pending = 1;
	c0.pending_cmd = cmd;
}

static void open_next(void)
{
	c0.current++;
	c0.streaming = 0;
	free(c0.file);
	c0.file = NULL;
	c0.serving = 0;
	if (c0.current >= c0.count) {
		post(CE_CMD_CLOSE);
		return;
	}
	c0.file = load(c0.paths[c0.current], &c0.file_size);
	c0.file_pos = 0;
	c0.reports[c0.current].path = c0.paths[c0.current];
	c0.host->open_codec = c0.codec;
	c0.host->open_size = c0.file_size;
	c0.host->open_flags = c0.open_flags;
	post(CE_CMD_OPEN);
}

static int serve_input(void)
{
	int progress = 0;
	uint32_t want = c0.dsp->in_want_epoch;
	if (want != c0.host->in_epoch) {
		barrier();
		c0.file_pos = c0.dsp->in_want_offset;
		if (c0.file != NULL && c0.file_pos > c0.file_size)
			fail("core 1 asked for offset %u of a %u-byte input", c0.file_pos, c0.file_size);
		c0.host->in_epoch_pos = c0.host->in_head;
		c0.host->in_status = CE_OK;
		barrier();
		c0.host->in_epoch = want;
		c0.serving = c0.file != NULL;
		progress = 1;
	}
	if (!c0.serving || c0.host->in_status != CE_OK)
		return progress;
	uint32_t used = c0.host->in_head - c0.dsp->in_tail;
	if (used > c0.in_size)
		fail("input ring holds %u bytes", used);
	uint32_t n = chunk(smaller(c0.in_size - used, c0.file_size - c0.file_pos));
	if (c0.io_error_at >= c0.file_pos && c0.io_error_at - c0.file_pos < n)
		n = c0.io_error_at - c0.file_pos;
	if (n == 0) {
		if (c0.file_pos != c0.io_error_at || c0.file_pos >= c0.file_size)
			return progress;
		c0.host->in_status = CE_ERR_IO;
		return 1;
	}
	uint32_t at = c0.host->in_head & (c0.in_size - 1);
	uint32_t first = smaller(n, c0.in_size - at);
	memcpy(c0.in_ring + at, c0.file + c0.file_pos, first);
	memcpy(c0.in_ring, c0.file + c0.file_pos + first, n - first);
	barrier();
	c0.host->in_head += n;
	c0.file_pos += n;
	return 1;
}

static uint32_t bytes_before_seek(void)
{
	return c0.seek_at * c0.frame_bytes - (c0.host->out_tail - c0.seg_start);
}

static int drain_output(void)
{
	uint32_t tail = c0.host->out_tail;
	uint32_t head = c0.dsp->out_head;
	uint32_t limit = head;
	if (head - tail > c0.out_size)
		fail("PCM ring holds %u bytes", head - tail);
	if (c0.pending)
		limit = c0.pending_cmd == CE_CMD_SEEK ? tail : c0.end_pos;
	else if (!c0.streaming)
		limit = c0.end_pos;
	else if (c0.seek_armed && c0.current == 0)
		limit = tail + smaller(head - tail, bytes_before_seek());
	uint32_t n = chunk(limit - tail);
	if (n == 0)
		return 0;
	barrier();
	uint32_t at = tail & (c0.out_size - 1);
	uint32_t first = smaller(n, c0.out_size - at);
	if (fwrite(c0.out_ring + at, 1, first, c0.out) != first ||
	    fwrite(c0.out_ring, 1, n - first, c0.out) != n - first)
		fail("cannot write the output");
	c0.out_bytes += n;
	barrier();
	c0.host->out_tail = tail + n;
	return 1;
}

static void acknowledged(void)
{
	barrier();
	uint32_t status = c0.dsp->cmd_status;
	report *r = &c0.reports[c0.current < c0.count ? c0.current : 0];
	c0.pending = 0;
	if (c0.pending_cmd == CE_CMD_CLOSE) {
		c0.closed = 1;
	} else if (c0.pending_cmd == CE_CMD_OPEN) {
		r->opened = 1;
		r->open_status = status;
		if (status != CE_OK) {
			open_next();
			return;
		}
		if (c0.dsp->seg_start != c0.end_pos)
			fail("stream %d starts at %u, the last one ended at %u", c0.current, c0.dsp->seg_start,
			     c0.end_pos);
		r->rate = c0.dsp->sample_rate;
		r->channels = c0.dsp->channels;
		r->bits = c0.dsp->bits;
		r->total_frames = c0.dsp->total_frames;
		c0.frame_bytes = r->channels * r->bits / 8;
		c0.seg_start = c0.dsp->seg_start;
		c0.streaming = 1;
	} else if (c0.pending_cmd == CE_CMD_SEEK) {
		if (status != CE_OK)
			fail("seek to %u failed with %u", c0.seek_to, status);
		if (c0.dsp->seg_frame != c0.seek_to)
			fail("segment starts at frame %u, not %u", c0.dsp->seg_frame, c0.seek_to);
		c0.seg_start = c0.dsp->seg_start;
		c0.host->out_tail = c0.seg_start;
		c0.seek_armed = 0;
	}
}

static int run_commands(void)
{
	if (c0.pending) {
		if (c0.dsp->cmd_ack != c0.host->cmd_seq)
			return 0;
		acknowledged();
		return 1;
	}
	if (c0.current < 0) {
		open_next();
		return 1;
	}
	if (!c0.streaming)
		return 0;
	if (c0.seek_armed && c0.current == 0) {
		/* A stream that ends before the seek point plays whole, then seeks. */
		int ended = c0.dsp->seg_status != CE_OK && c0.host->out_tail == c0.dsp->out_head;
		if (bytes_before_seek() != 0 && !ended)
			return 0;
		c0.host->seek_frame = c0.seek_to;
		post(CE_CMD_SEEK);
		return 1;
	}
	uint32_t seg_status = c0.dsp->seg_status;
	if (seg_status == CE_OK)
		return 0;
	barrier();
	c0.end_pos = c0.dsp->out_head;
	if ((c0.end_pos - c0.seg_start) % c0.frame_bytes != 0)
		fail("stream %d ended inside a frame", c0.current);
	c0.reports[c0.current].ended = 1;
	c0.reports[c0.current].end_status = seg_status;
	open_next();
	return 1;
}

static int core0_step(void)
{
	int progress = run_commands();
	progress |= serve_input();
	progress |= drain_output();
	if (c0.closed && !c0.pending && c0.host->out_tail == c0.end_pos)
		c0.done = 1;
	return progress || c0.done;
}

void ce_port_wait(void)
{
	if (!core0_step())
		fail("core 1 waits and core 0 has nothing to do");
}

void ce_port_notify(void)
{
}

static void print_report(void)
{
	printf("{\"bytes\": %llu, \"streams\": [", (unsigned long long)c0.out_bytes);
	for (int i = 0; i < c0.count; i++) {
		const report *r = &c0.reports[i];
		printf("%s{\"open\": \"%s\"", i ? ", " : "", status_names[r->open_status]);
		if (r->opened && r->open_status == CE_OK)
			printf(", \"end\": \"%s\", \"rate\": %u, \"channels\": %u, \"bits\": %u, \"total_frames\": %u",
			       r->ended ? status_names[r->end_status] : "NONE", r->rate, r->channels, r->bits,
			       r->total_frames);
		printf("}");
	}
	printf("]}\n");
}

static void *zeroed(size_t bytes)
{
	void *p = calloc(1, bytes);
	if (p == NULL)
		fail("out of memory");
	return p;
}

int main(int argc, char **argv)
{
	const char *codec_name = "wav";
	uint32_t seed = 1;
	uint32_t arena_bytes = 0;
	int arg = 1;
	c0.io_error_at = NO_OFFSET;
	c0.in_size = c0.out_size = 0x10000;
	for (; arg < argc && strncmp(argv[arg], "--", 2) == 0; arg += 2) {
		if (arg + 1 >= argc)
			fail("%s needs a value", argv[arg]);
		if (strcmp(argv[arg], "--codec") == 0)
			codec_name = argv[arg + 1];
		else if (strcmp(argv[arg], "--seed") == 0)
			seed = (uint32_t)strtoul(argv[arg + 1], NULL, 0);
		else if (strcmp(argv[arg], "--seek") == 0 &&
			 sscanf(argv[arg + 1], "%u:%u", &c0.seek_at, &c0.seek_to) == 2)
			c0.seek_armed = 1;
		else if (strcmp(argv[arg], "--io-error-at") == 0)
			c0.io_error_at = (uint32_t)strtoul(argv[arg + 1], NULL, 0);
		else if (strcmp(argv[arg], "--open-flags") == 0)
			c0.open_flags = (uint32_t)strtoul(argv[arg + 1], NULL, 0);
		else if (strcmp(argv[arg], "--split") == 0 &&
			 sscanf(argv[arg + 1], "%u:%u:%u", &c0.in_size, &c0.out_size, &arena_bytes) == 3) {
			if (!CE_RING_OK(c0.in_size) || !CE_RING_OK(c0.out_size) || arena_bytes % 8 != 0)
				fail("--split %s: rings must be CE_RING_OK, the arena whole words", argv[arg + 1]);
		}
		else
			fail("unknown option %s", argv[arg]);
	}
	if (argc - arg < 2 || argc - arg - 1 > MAX_FILES)
		fail("usage: ce_host [options] OUT.raw IN [IN ...]");
	const ce_codec *const *host_codecs = ce_host_codecs();
	const ce_codec *codec = NULL;
	for (const ce_codec *const *c = host_codecs; *c != NULL; c++)
		if (strcmp((*c)->name, codec_name) == 0)
			codec = *c;
	if (codec == NULL)
		fail("no codec %s", codec_name);

	ce_host_block *host = zeroed(sizeof *host);
	/* The whole page: the runtime keeps the EQ after the core-1 block. */
	ce_dsp_block *dsp = zeroed(CE_BLOCK_SIZE);
	uint8_t *in_ring = zeroed(c0.in_size);
	uint8_t *out_ring = zeroed(c0.out_size);
	uint8_t *arena = zeroed(arena_bytes + 1);
	const ce_shared shared = {host, dsp, in_ring, out_ring, arena, c0.in_size, c0.out_size, arena_bytes};
	c0.host = host;
	c0.dsp = dsp;
	c0.in_ring = in_ring;
	c0.out_ring = out_ring;
	c0.codec = codec->id;
	c0.out = fopen(argv[arg], "wb");
	c0.paths = argv + arg + 1;
	c0.count = argc - arg - 1;
	c0.current = -1;
	c0.rng = seed ? seed : 1;
	if (c0.out == NULL)
		fail("cannot create %s", argv[arg]);

	ce_rt_init(&shared, host_codecs);
	if (dsp->magic != CE_DSP_MAGIC || dsp->abi_version != CE_ABI_VERSION ||
	    !(dsp->codec_mask & (1u << codec->id)))
		fail("core 1 did not boot");
	while (!c0.done) {
		int busy = ce_rt_poll();
		if ((!busy || next_random() % 4 == 0) && !core0_step() && !busy)
			fail("both cores are idle before the end");
	}
	if (fclose(c0.out) != 0)
		fail("cannot write the output");
	print_report();
	free(c0.file);
	free(host);
	free(dsp);
	free(in_ring);
	free(out_ring);
	free(arena);
	return 0;
}
