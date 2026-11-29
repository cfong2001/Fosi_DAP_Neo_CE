/*
 * mp4demux.h: the MP4/M4A demuxer the AAC and ALAC codecs share.
 *
 * mp4_open parses the boxes from offset 0, with moov before or after mdat,
 * and picks the first sound track whose sample entry is the requested
 * format. The sample tables (stts, stsc, stsz, stco or co64) stay in the
 * file: the demuxer keeps their offsets and reads a window of packet
 * offsets and sizes at a time, so a table of any length costs the same RAM.
 * mp4_start then lays out the timeline: packet k decodes to `packet_frames`
 * samples at time k * packet_frames, and the edit list (or iTunSMPB when
 * no edit trims anything) gives the window [trim_start, trim_end) that
 * plays. Packets past the end of a truncated file do not count.
 *
 * Every stream allocates its buffers from one pool that mp4_open empties,
 * so the codecs of a program share the same RAM.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#ifndef MP4DEMUX_H
#define MP4DEMUX_H

#include <stdint.h>

#include "ce_codec.h"

/* Bytes in the shared stream pool. An ALAC stream takes 61008 (alac.c checks
 * it fits), an AAC-LC stream about 34 KiB in stereo, HE-AAC v1 in stereo
 * 125936 and HE-AAC v2 144328 on core 1. FAAD2's structures hold pointers,
 * which are 8 bytes on the host: it gets MP4_POOL_HOST_EXTRA more. */
#define MP4_POOL_HOST_EXTRA (sizeof(void *) > 4 ? 8 * 1024 : 0)
#define MP4_POOL_BYTES (144 * 1024 + MP4_POOL_HOST_EXTRA)

#define MP4_FOURCC(a, b, c, d) ((uint32_t)(a) << 24 | (uint32_t)(b) << 16 | (uint32_t)(c) << 8 | (uint32_t)(d))
#define MP4_FORMAT_MP4A MP4_FOURCC('m', 'p', '4', 'a')
#define MP4_FORMAT_ALAC MP4_FOURCC('a', 'l', 'a', 'c')
#define MP4_CONFIG_MAX 64

/* A table that stays in the file: entry_count entries from offset `data`. */
typedef struct mp4_table {
	uint32_t data;
	uint32_t count;
} mp4_table;

typedef struct mp4_track {
	/* What the codec reads after mp4_open. */
	uint32_t object_type;           /* esds objectTypeIndication (mp4a only) */
	uint8_t config[MP4_CONFIG_MAX]; /* AudioSpecificConfig or ALACSpecificConfig */
	uint32_t config_bytes;
	uint32_t timescale;             /* mdhd */
	uint32_t packets;               /* stsz sample count */

	/* The timeline, set by mp4_start. */
	uint32_t packet_frames;
	uint32_t preroll;
	uint32_t packets_in_file;       /* packets that end inside the file */
	uint64_t trim_start;            /* first timeline sample that plays */
	uint64_t trim_end;              /* one past the last one */
	uint64_t pos;                   /* next timeline sample to output */

	/* Private. */
	uint32_t movie_timescale;
	uint32_t sample_size;           /* stsz constant size, 0 when the table holds sizes */
	mp4_table stts, stsc, stsz, stco;
	uint32_t chunk_bytes;           /* 4 (stco) or 8 (co64) */
	int has_edit;
	uint64_t edit_media_time;
	uint64_t edit_duration;         /* movie timescale, 0 for the rest of the media */
	int has_smpb;
	uint32_t smpb_priming;
	uint32_t smpb_padding;
	uint64_t smpb_frames;
	/* Packet cursor and window. */
	uint32_t next;                  /* packet read by the next mp4_read */
	uint32_t win_first;             /* packet in win_off[0] */
	uint32_t win_count;
	uint32_t win_cap;
	uint32_t *win_off;
	uint32_t *win_size;
	/* Chunk cursor, positioned for packet `cur_packet`. */
	uint32_t cur_packet;
	uint32_t cur_chunk;
	uint32_t cur_chunk_first;       /* first packet of cur_chunk */
	uint32_t cur_chunk_count;       /* packets in cur_chunk */
	uint64_t cur_offset;            /* file offset of cur_packet */
	uint32_t run;                   /* stsc entry for cur_chunk */
	uint32_t run_first_chunk;       /* its first chunk, 0-based */
	uint32_t run_first_packet;
	uint32_t run_per_chunk;
	uint32_t run_end_chunk;         /* first chunk of the next entry, or the chunk count */
} mp4_track;

/* Empty the pool and parse the file. CE_ERR_FORMAT for a malformed file,
 * CE_ERR_UNSUPPORTED when it has no sound track in `format`. The window
 * holds `window` packets and comes from the pool. */
ce_status mp4_open(mp4_track *t, uint32_t format, uint32_t window);

/* Lay out the timeline for packets of `packet_frames` samples at `rate` Hz.
 * CE_ERR_UNSUPPORTED when the track's timescale is not the rate or its
 * packets do not all last packet_frames. A packet's output depends on the
 * `preroll` packets before it. Positions the cursor at frame 0, preroll
 * packets early or at the first packet. A codec may change t->preroll
 * afterwards for the seeks that follow. */
ce_status mp4_start(mp4_track *t, uint32_t packet_frames, uint32_t rate, uint32_t preroll);

/* Frames between trim_start and trim_end. */
uint32_t mp4_total_frames(const mp4_track *t);

/* Make frame `frame` of the trimmed stream the next to output, and read from
 * the preroll packets before the one that holds it. */
ce_status mp4_seek(mp4_track *t, uint32_t frame);

/* Read the next packet into buf. CE_END after the last packet that plays,
 * CE_ERR_FORMAT for a packet larger than `capacity`. *index is its number. */
ce_status mp4_read(mp4_track *t, uint8_t *buf, uint32_t capacity, uint32_t *bytes, uint32_t *index);

/* Of `frames` samples decoded from packet `index`, the ones that play start
 * at *skip and number *count. Advances the output position past them. */
void mp4_take(mp4_track *t, uint32_t index, uint32_t frames, uint32_t *skip, uint32_t *count);

/* 1 once the output position reached trim_end. */
int mp4_done(const mp4_track *t);

/* An 8-byte aligned block from the stream pool, NULL when it is full. */
void *mp4_alloc(uint32_t bytes);

/* The pool's fill level, and a return to it that frees what came after. */
uint32_t mp4_pool_mark(void);
void mp4_pool_release(uint32_t mark);

#endif /* MP4DEMUX_H */
