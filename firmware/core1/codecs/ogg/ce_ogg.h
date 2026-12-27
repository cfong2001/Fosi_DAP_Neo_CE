/*
 * ce_ogg.h: the Ogg container layer shared by the Opus and Vorbis codecs.
 *
 * It reads pages through ce_in_read, checks every page's CRC, resyncs on the
 * capture pattern after damage, assembles packets for one logical stream and
 * walks chained links. It also seeks by granule position, bisecting the file
 * with offset requests to the input ring.
 *
 * The codec supplies a window that holds the packet being delivered (and a
 * whole page when it fits). A page larger than the window is checked in one
 * pass and its packets are read again afterwards, so the window bounds the
 * packet size, not the page size.
 *
 * Positions are granule positions of the logical stream. After every
 * (re)start the first packet carries `restart` and `anchor`: the granule of
 * the first sample the decoder produces from that packet on (for Opus the
 * packet's first sample, for Vorbis the first sample of the overlap the next
 * packet completes, since a Vorbis decoder outputs nothing for its first).
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#ifndef CE_OGG_H
#define CE_OGG_H

#include <stdint.h>

#include "ce_codec.h"

#define CE_OGG_MAX_LINKS 16
#define CE_OGG_READ_AHEAD 1024

/* What ce_ogg_next returns besides CE_OK and the CE_ERR_* codes. */
#define CE_OGG_LINK_END 0x200 /* the link ended; start the next or stop */

enum {
	CE_OGG_RESTART_START = 1, /* link start: the codec resets */
	CE_OGG_RESTART_SEEK = 2,  /* after ce_ogg_seek: the codec resets */
	CE_OGG_RESTART_HOLE = 3,  /* after lost data: the codec conceals the gap */
};

typedef struct ce_ogg_packet {
	uint8_t *data;      /* in the codec's window, which it may modify */
	uint32_t bytes;    /* bytes in data; less than total when truncated */
	uint32_t total;    /* the packet's length in the stream */
	int restart;       /* 0 or CE_OGG_RESTART_* */
	int64_t anchor;    /* with restart: see above */
} ce_ogg_packet;

/* What the codec tells the Ogg layer. */
typedef struct ce_ogg_codec {
	/* Is this BOS packet the first header of the codec's stream? */
	int (*ident)(const uint8_t *packet, uint32_t bytes);
	/* Granule increment of a packet from its first bytes (head, up to 2) and
	 * length, given the previous packet's head or NULL when it is unknown. */
	uint32_t (*samples)(void *ctx, const uint8_t *head, uint32_t bytes, const uint8_t *prev);
	/* Read the link's header packets with ce_ogg_next (they come before the
	 * first audio page) and set up the decoder for it. Fills rate and
	 * channels, and returns the granule offset `lo` adds to the link's first
	 * sample (Opus: its pre-skip) through *skip. */
	ce_status (*headers)(void *ctx, uint32_t *rate, uint32_t *channels, uint32_t *skip);
} ce_ogg_codec;

typedef struct ce_ogg_link {
	uint32_t start;       /* offset of the link's first page */
	uint32_t data;        /* offset of the page after the headers */
	uint32_t end;         /* offset after the link's last page */
	uint32_t serial;
	int64_t lo;           /* granule of the link's first output sample */
	int64_t hi;           /* granule after its last (from its last page) */
	uint32_t first_frame; /* stream frame of granule lo */
} ce_ogg_link;

typedef struct ce_ogg_page {
	uint32_t offset;
	uint32_t header;     /* header bytes, 27 + segments */
	uint32_t body;       /* body bytes */
	uint32_t serial;
	uint32_t seq;
	int64_t granule;
	uint8_t flags;
	uint8_t segments;
	uint8_t lace[255];
} ce_ogg_page;

typedef struct ce_ogg {
	const ce_ogg_codec *codec;
	void *ctx;
	uint8_t *win;
	uint32_t cap;
	uint32_t size;
	ce_status err;

	/* read-ahead over ce_in_read */
	uint32_t rb_off, rb_len, rb_pos;
	uint8_t rb[CE_OGG_READ_AHEAD];

	/* links */
	ce_ogg_link links[CE_OGG_MAX_LINKS];
	uint32_t nlinks;
	uint32_t link;       /* current link */
	uint32_t frames;     /* total frames of all links */

	/* packet assembly over the current page */
	ce_ogg_page pg;
	int have_page;       /* pg holds a checked page of our stream */
	uint32_t seg;        /* next segment of pg */
	uint32_t seg_pos;    /* body offset of that segment */
	uint32_t body_in;    /* body bytes [0, body_in) in the window after frag */
	uint32_t map_body;   /* body offset held at window index map_index */
	uint32_t map_index;
	uint32_t map_end;    /* body offset after the last body byte in the window */
	uint32_t rd_body;    /* body offset of the read position */
	uint32_t frag;       /* bytes of the packet carried over from earlier pages */
	uint32_t frag_total; /* its length in the stream when truncated */
	uint32_t seq;        /* expected page sequence number */
	int in_link;         /* reading the current link */
	int eos;             /* the stream's EOS page was read */
	int skip_cont;       /* drop the continued packet that starts pg */
	int restart;         /* pending CE_OGG_RESTART_* for the next packet */
	int64_t anchor;      /* its anchor */
	int headers;         /* headers mode: deliver packets before any granule */
	uint32_t starts;     /* packets that start and end in pg */
	uint8_t head[255][2];
	uint16_t len[255];
} ce_ogg;

/* Open the stream at offset 0: find the codec's stream in each link, run the
 * codec's headers callback for the first link and scan the links for their
 * granule ranges. Leaves the reader at the first link's audio. */
ce_status ce_ogg_open(ce_ogg *o, const ce_ogg_codec *codec, void *ctx, uint8_t *window, uint32_t window_bytes,
		      uint32_t *rate, uint32_t *channels);

/* The next packet of the current link, or CE_OGG_LINK_END, CE_ERR_*. */
ce_status ce_ogg_next(ce_ogg *o, ce_ogg_packet *p);

/* Start link `link` (after CE_OGG_LINK_END, or for a seek): reads its
 * headers through the codec's callback. */
ce_status ce_ogg_start_link(ce_ogg *o, uint32_t link);

/* Position the reader so that decoding from the next packet reaches stream
 * frame `frame` (pre-roll granules before it at least). Starts the link that
 * holds it. The next packet carries restart and its anchor. */
ce_status ce_ogg_seek(ce_ogg *o, uint32_t frame, uint32_t preroll);

#endif /* CE_OGG_H */
