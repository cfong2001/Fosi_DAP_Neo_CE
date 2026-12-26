/*
 * ce_ogg.c: Ogg pages, packets, links and granule seeking. See ce_ogg.h.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#include <stdlib.h>
#include <string.h>

#include "ce_ogg.h"

#if !__STDC_HOSTED__
/* libopus and Tremor call abs() and labs(); a -nostdlib build has no C
 * library to supply them. */
int abs(int value)
{
	return value < 0 ? -value : value;
}

long labs(long value)
{
	return value < 0 ? -value : value;
}
#endif

#define HEADER_BYTES 27
#define FLAG_CONTINUED 0x01
#define FLAG_BOS 0x02
#define FLAG_EOS 0x04
#define NONE 0xFFFFFFFFu
/* Below this span a bisection reads pages one by one. */
#define BISECT_SPAN 4096u
#define MAX_SERIALS 8

enum { PG_OK, PG_BAD, PG_EOF, PG_ERR };

/* CRC-32 with polynomial 0x04C11DB7, MSB first, initial value 0: four bits
 * per table lookup. */
static const uint32_t crc_nibble[16] = {
	0x00000000, 0x04C11DB7, 0x09823B6E, 0x0D4326D9, 0x130476DC, 0x17C56B6B, 0x1A864DB2, 0x1E475005,
	0x2608EDB8, 0x22C9F00F, 0x2F8AD6D6, 0x2B4BCB61, 0x350C9B64, 0x31CD86D3, 0x3C8EA00A, 0x384FBDBD,
};

static uint32_t crc_update(uint32_t crc, const uint8_t *p, uint32_t n)
{
	while (n-- > 0) {
		uint32_t b = *p++;
		crc = (crc << 4) ^ crc_nibble[(crc >> 28) ^ (b >> 4)];
		crc = (crc << 4) ^ crc_nibble[(crc >> 28) ^ (b & 15)];
	}
	return crc;
}

static uint32_t le32(const uint8_t *p)
{
	return (uint32_t)p[0] | (uint32_t)p[1] << 8 | (uint32_t)p[2] << 16 | (uint32_t)p[3] << 24;
}

static uint32_t smaller(uint32_t a, uint32_t b)
{
	return a < b ? a : b;
}

/* ---- read-ahead over the input ring. The ring's position is always
 * rb_off + rb_len. */

static uint32_t r_tell(const ce_ogg *o)
{
	return o->rb_off + o->rb_pos;
}

static void r_short(ce_ogg *o)
{
	if (ce_in_error() != CE_OK)
		o->err = ce_in_error();
}

static void r_seek(ce_ogg *o, uint32_t offset)
{
	o->err = CE_OK;
	if (offset >= o->rb_off && offset <= o->rb_off + o->rb_len) {
		o->rb_pos = offset - o->rb_off;
		return;
	}
	if (offset > o->size)
		offset = o->size;
	(void)ce_in_seek(offset);
	o->rb_off = offset;
	o->rb_len = o->rb_pos = 0;
}

/* Make n <= CE_OGG_READ_AHEAD bytes available at rb_pos. 0 at the end or on error. */
static int r_need(ce_ogg *o, uint32_t n)
{
	if (o->rb_len - o->rb_pos >= n)
		return 1;
	if (o->err != CE_OK)
		return 0;
	memmove(o->rb, o->rb + o->rb_pos, o->rb_len - o->rb_pos);
	o->rb_off += o->rb_pos;
	o->rb_len -= o->rb_pos;
	o->rb_pos = 0;
	uint32_t want = smaller(CE_OGG_READ_AHEAD - o->rb_len, o->size - (o->rb_off + o->rb_len));
	uint32_t got = want ? ce_in_read(o->rb + o->rb_len, want) : 0;
	o->rb_len += got;
	if (got < want)
		r_short(o);
	return o->rb_len - o->rb_pos >= n;
}

/* Read n bytes; fewer at the end or on error (o->err says which). */
static uint32_t r_read(ce_ogg *o, uint8_t *dst, uint32_t n)
{
	if (n == 0)
		return 0;
	uint32_t done = smaller(n, o->rb_len - o->rb_pos);
	memcpy(dst, o->rb + o->rb_pos, done);
	o->rb_pos += done;
	if (done == n || o->err != CE_OK)
		return done;
	uint32_t want = smaller(n - done, o->size - (o->rb_off + o->rb_len));
	o->rb_off += o->rb_len;
	o->rb_len = o->rb_pos = 0;
	uint32_t got = want ? ce_in_read(dst + done, want) : 0;
	o->rb_off += got;
	if (got < want)
		r_short(o);
	return done + got;
}

static void r_skip_to(ce_ogg *o, uint32_t offset)
{
	if (offset != r_tell(o))
		r_seek(o, offset);
}

/* Find the next capture pattern at or after the read position and before
 * limit. 1 when found (the reader is on it), 0 when not, -1 on error. */
static int find_capture(ce_ogg *o, uint32_t limit)
{
	for (;;) {
		if (r_tell(o) >= limit)
			return 0;
		if (!r_need(o, 4))
			return o->err != CE_OK ? -1 : 0;
		const uint8_t *p = o->rb + o->rb_pos;
		const uint8_t *end = o->rb + o->rb_len - 3;
		for (; p < end; p++) {
			if (p[0] == 'O' && p[1] == 'g' && p[2] == 'g' && p[3] == 'S') {
				o->rb_pos = (uint32_t)(p - o->rb);
				return r_tell(o) < limit;
			}
		}
		o->rb_pos = o->rb_len - 3;
	}
}

/* ---- pages */

static void record_heads(ce_ogg *o, const uint16_t *starts, uint32_t at, const uint8_t *p, uint32_t n)
{
	for (uint32_t k = 0; k < o->starts; k++) {
		uint32_t s = starts[k];
		if (s >= at && s - at < n)
			o->head[k][0] = p[s - at];
		if (o->len[k] >= 2 && s + 1 >= at && s + 1 - at < n)
			o->head[k][1] = p[s + 1 - at];
	}
}

/* Read the page at the read position. Up to room bytes of its body go to
 * capture, the rest is streamed through the read-ahead for the CRC. Also
 * fills o->starts, o->len and o->head for the packets that start and end in
 * the page. */
static int read_page(ce_ogg *o, ce_ogg_page *pg, uint8_t *capture, uint32_t room, uint32_t *captured)
{
	uint16_t starts[255];
	pg->offset = r_tell(o);
	*captured = 0;
	if (!r_need(o, HEADER_BYTES))
		return o->err != CE_OK ? PG_ERR : PG_EOF;
	const uint8_t *h = o->rb + o->rb_pos;
	if (memcmp(h, "OggS", 4) != 0 || h[4] != 0)
		return PG_BAD;
	uint32_t segments = h[26];
	if (!r_need(o, HEADER_BYTES + segments))
		return o->err != CE_OK ? PG_ERR : PG_EOF;
	h = o->rb + o->rb_pos;
	static const uint8_t zero[4] = {0, 0, 0, 0};
	uint32_t crc = crc_update(0, h, 22);
	crc = crc_update(crc, zero, 4);
	crc = crc_update(crc, h + 26, 1 + segments);
	uint32_t want_crc = le32(h + 22);
	pg->flags = h[5];
	pg->granule = (int64_t)((uint64_t)le32(h + 6) | (uint64_t)le32(h + 10) << 32);
	pg->serial = le32(h + 14);
	pg->seq = le32(h + 18);
	pg->segments = (uint8_t)segments;
	pg->header = HEADER_BYTES + segments;
	memcpy(pg->lace, h + HEADER_BYTES, segments);
	o->rb_pos += pg->header;

	/* Packets that start and end here. */
	uint32_t body = 0;
	uint32_t start = pg->flags & FLAG_CONTINUED ? NONE : 0;
	o->starts = 0;
	for (uint32_t i = 0; i < segments; i++) {
		body += pg->lace[i];
		if (pg->lace[i] < 255) {
			if (start != NONE) {
				starts[o->starts] = (uint16_t)start;
				o->len[o->starts] = (uint16_t)(body - start);
				o->head[o->starts][0] = o->head[o->starts][1] = 0;
				o->starts++;
			}
			start = body;
		}
	}
	pg->body = body;

	uint32_t keep = smaller(body, room);
	uint32_t got = r_read(o, capture, keep);
	*captured = got;
	if (got < keep)
		return o->err != CE_OK ? PG_ERR : PG_EOF;
	crc = crc_update(crc, capture, keep);
	record_heads(o, starts, 0, capture, keep);
	for (uint32_t at = keep; at < body;) {
		if (!r_need(o, 1))
			return o->err != CE_OK ? PG_ERR : PG_EOF;
		uint32_t n = smaller(body - at, o->rb_len - o->rb_pos);
		const uint8_t *p = o->rb + o->rb_pos;
		crc = crc_update(crc, p, n);
		record_heads(o, starts, at, p, n);
		o->rb_pos += n;
		at += n;
	}
	return crc == want_crc ? PG_OK : PG_BAD;
}

static uint32_t page_end(const ce_ogg_page *pg)
{
	return pg->offset + pg->header + pg->body;
}

/* Granule of the first output sample of the first packet that starts and
 * ends in the page just read. */
static int64_t page_anchor(ce_ogg *o)
{
	int64_t anchor = o->pg.granule;
	for (uint32_t k = 0; k < o->starts; k++)
		anchor -= o->codec->samples(o->ctx, o->head[k], o->len[k], k ? o->head[k - 1] : NULL);
	return anchor;
}

/* ---- packets */

static void drop_page(ce_ogg *o)
{
	if (o->have_page)
		r_skip_to(o, page_end(&o->pg));
	o->have_page = 0;
	o->frag = o->frag_total = 0;
}

static void hole(ce_ogg *o)
{
	o->frag = o->frag_total = 0;
	if (!o->restart)
		o->restart = CE_OGG_RESTART_HOLE;
}

/* Read the next page of the current link's stream into o->pg. */
static ce_status next_page(ce_ogg *o)
{
	const ce_ogg_link *link = &o->links[o->link];
	for (;;) {
		uint32_t off = r_tell(o);
		if (o->eos || off >= link->end)
			return CE_OGG_LINK_END;
		uint32_t captured;
		int st = read_page(o, &o->pg, o->win + o->frag, o->cap - o->frag, &captured);
		if (st == PG_ERR)
			return o->err;
		if (st == PG_EOF)
			return CE_OGG_LINK_END;
		if (st == PG_BAD) {
			if (o->headers)
				return CE_ERR_FORMAT;
			hole(o);
			r_seek(o, off + 1);
			int found = find_capture(o, link->end);
			if (found < 0)
				return o->err;
			if (found == 0)
				return CE_OGG_LINK_END;
			continue;
		}
		if (o->pg.serial != link->serial)
			continue;
		if (o->seq != NONE && o->pg.seq != o->seq) {
			if (o->headers)
				return CE_ERR_FORMAT;
			hole(o);
		}
		o->seq = o->pg.seq + 1;
		if (o->pg.flags & FLAG_EOS)
			o->eos = 1;
		o->skip_cont = 0;
		if (o->pg.flags & FLAG_CONTINUED) {
			if (o->frag == 0 && o->frag_total == 0) {
				if (o->headers)
					return CE_ERR_FORMAT;
				if (!o->restart)
					o->restart = CE_OGG_RESTART_HOLE;
				o->skip_cont = 1;
			}
		} else if (o->frag_total != 0) {
			if (o->headers)
				return CE_ERR_FORMAT;
			hole(o);
		}
		if (o->restart && !o->headers) {
			if (o->pg.granule == -1 || o->starts == 0) {
				o->have_page = 1;
				drop_page(o);
				continue;
			}
			o->anchor = page_anchor(o);
			o->skip_cont = (o->pg.flags & FLAG_CONTINUED) != 0;
			o->frag = o->frag_total = 0;
		}
		o->have_page = 1;
		o->seg = 0;
		o->seg_pos = 0;
		o->map_body = 0;
		o->map_index = o->frag;
		o->map_end = captured;
		o->rd_body = captured;
		if (captured < o->pg.body)
			r_seek(o, o->pg.offset + o->pg.header + captured);
		return CE_OK;
	}
}

/* Make the packet at body offsets [ps, pe) (with the carried fragment when
 * cont) contiguous in the window. Returns its window index; *stored is how
 * much of it the window holds. */
static ce_status gather(ce_ogg *o, uint32_t ps, uint32_t pe, int cont, uint32_t *index, uint32_t *stored)
{
	uint32_t lead = cont ? o->frag : 0;
	if (!cont && ps >= o->map_end) {
		o->map_body = ps;
		o->map_index = 0;
		o->map_end = ps;
	}
	uint32_t at = o->map_index + (ps - o->map_body) - lead;
	if (pe > o->map_end) {
		uint32_t have = o->map_index + (o->map_end - o->map_body);
		if (at > 0) {
			memmove(o->win, o->win + at, have - at);
			o->map_index -= at;
			have -= at;
			at = 0;
		}
		uint32_t want = smaller(o->map_index + (pe - o->map_body), o->cap) - have;
		if (o->rd_body != o->map_end)
			r_skip_to(o, o->pg.offset + o->pg.header + o->map_end);
		uint32_t got = r_read(o, o->win + have, want);
		o->map_end += got;
		o->rd_body = o->map_end;
		if (got < want)
			return o->err != CE_OK ? o->err : CE_OGG_LINK_END;
		if (o->map_end < pe) {
			r_skip_to(o, o->pg.offset + o->pg.header + pe);
			o->rd_body = pe;
		}
	}
	uint32_t end = o->map_index + (smaller(pe, o->map_end) - o->map_body);
	*index = at;
	*stored = end > at ? end - at : 0;
	return CE_OK;
}

ce_status ce_ogg_next(ce_ogg *o, ce_ogg_packet *p)
{
	for (;;) {
		if (!o->have_page) {
			ce_status st = next_page(o);
			if (st != CE_OK)
				return st;
		}
		const ce_ogg_page *pg = &o->pg;
		if (o->seg == pg->segments) {
			o->have_page = 0;
			o->frag = o->frag_total = 0;
			continue;
		}
		uint32_t ps = o->seg_pos, pe = ps, s = o->seg;
		while (s < pg->segments && pg->lace[s] == 255)
			pe += pg->lace[s++];
		int ends = s < pg->segments;
		if (ends)
			pe += pg->lace[s++];
		int cont = ps == 0 && (pg->flags & FLAG_CONTINUED);
		o->seg = s;
		o->seg_pos = pe;
		if (cont && o->skip_cont) {
			o->skip_cont = 0;
			continue;
		}
		uint32_t index, stored;
		ce_status st = gather(o, ps, pe, cont, &index, &stored);
		if (st != CE_OK)
			return st;
		uint32_t total = (cont ? o->frag_total : 0) + (pe - ps);
		if (!ends) {
			/* Carry the packet into the next page. */
			memmove(o->win, o->win + index, stored);
			o->frag = stored;
			o->frag_total = total;
			o->have_page = 0;
			if (o->eos)
				o->frag = o->frag_total = 0;
			continue;
		}
		o->frag = o->frag_total = 0;
		if (stored < total && !o->headers) {
			drop_page(o);
			hole(o);
			continue;
		}
		p->data = o->win + index;
		p->bytes = stored;
		p->total = total;
		p->restart = o->headers ? 0 : o->restart;
		p->anchor = o->anchor;
		if (!o->headers)
			o->restart = 0;
		return CE_OK;
	}
}

/* ---- links */

static void reset_reader(ce_ogg *o, uint32_t offset, int restart)
{
	r_seek(o, offset);
	o->have_page = 0;
	o->frag = o->frag_total = 0;
	o->eos = 0;
	o->skip_cont = 0;
	o->restart = restart;
}

/* Read the BOS pages at the read position: the link's serials and the one
 * whose first packet the codec identifies. */
static ce_status link_streams(ce_ogg *o, uint32_t *serial, uint32_t *set, uint32_t *nset)
{
	ce_ogg_page pg;
	*nset = 0;
	*serial = NONE;
	for (;;) {
		uint32_t captured;
		int st = read_page(o, &pg, o->win, o->cap, &captured);
		if (st == PG_ERR)
			return o->err;
		if (st != PG_OK || !(pg.flags & FLAG_BOS))
			break;
		if (*nset < MAX_SERIALS)
			set[(*nset)++] = pg.serial;
		if (*serial == NONE && o->starts >= 1 && captured >= o->len[0] && o->codec->ident(o->win, o->len[0]))
			*serial = pg.serial;
	}
	return CE_OK;
}

static int in_set(uint32_t serial, const uint32_t *set, uint32_t nset)
{
	for (uint32_t i = 0; i < nset; i++)
		if (set[i] == serial)
			return 1;
	return 0;
}

/* Read pages from `from` until `to` or the first page outside set. Keeps the
 * granule of the last page of `serial` and the offset of that outsider. */
static ce_status walk(ce_ogg *o, uint32_t from, uint32_t to, uint32_t serial, const uint32_t *set, uint32_t nset,
		      int64_t *last, uint32_t *outsider)
{
	ce_ogg_page pg;
	*outsider = NONE;
	r_seek(o, from);
	for (;;) {
		int found = find_capture(o, to);
		if (found < 0)
			return o->err;
		if (found == 0)
			return CE_OK;
		uint32_t off = r_tell(o), captured;
		int st = read_page(o, &pg, NULL, 0, &captured);
		if (st == PG_ERR)
			return o->err;
		if (st == PG_EOF)
			return CE_OK;
		if (st == PG_BAD) {
			r_seek(o, off + 1);
			continue;
		}
		if (!in_set(pg.serial, set, nset)) {
			*outsider = off;
			return CE_OK;
		}
		if (pg.serial == serial && pg.granule != -1)
			*last = pg.granule;
	}
}

/* The first good page at or after the read position, before limit. */
static int probe(ce_ogg *o, uint32_t limit, ce_ogg_page *pg)
{
	for (;;) {
		int found = find_capture(o, limit);
		if (found <= 0)
			return found;
		uint32_t off = r_tell(o), captured;
		int st = read_page(o, pg, NULL, 0, &captured);
		if (st == PG_ERR)
			return -1;
		if (st == PG_EOF)
			return 0;
		if (st == PG_OK)
			return 1;
		r_seek(o, off + 1);
	}
}

/* The last good page that starts in [lo, end), searching backwards from end
 * one read-ahead at a time. 1 when found, 0 when not, -1 on error. */
static int prev_page(ce_ogg *o, uint32_t end, uint32_t lo, ce_ogg_page *pg)
{
	while (end > lo) {
		uint32_t start = end - lo > CE_OGG_READ_AHEAD - 3 ? end - (CE_OGG_READ_AHEAD - 3) : lo;
		uint32_t len = smaller(end + 3, o->size) - start;
		r_seek(o, start);
		if (!r_need(o, len))
			return o->err != CE_OK ? -1 : 0;
		for (uint32_t i = end - start; i-- > 0;) {
			const uint8_t *p = o->rb + o->rb_pos + i;
			if (i + 4 > len || p[0] != 'O' || p[1] != 'g' || p[2] != 'g' || p[3] != 'S')
				continue;
			uint32_t captured;
			r_seek(o, start + i);
			int st = read_page(o, pg, NULL, 0, &captured);
			if (st == PG_OK)
				return 1;
			if (st == PG_ERR)
				return -1;
			r_seek(o, start);
			if (!r_need(o, len))
				return o->err != CE_OK ? -1 : 0;
		}
		end = start;
	}
	return 0;
}

/* Find where link k ends and the granule of its stream's last page. Reads
 * the file's last page; only a chained file needs more than that. */
static ce_status link_end(ce_ogg *o, ce_ogg_link *link, const uint32_t *set, uint32_t nset)
{
	ce_ogg_page pg;
	uint32_t lo = link->data, hi = o->size, back = link->data, outsider;
	int64_t last = -1;
	ce_status st;
	int found = prev_page(o, o->size, link->data, &pg);
	if (found < 0)
		return o->err;
	if (found && !in_set(pg.serial, set, nset)) {
		/* Chained: bisect for the first page of a later link. */
		uint32_t limit = hi = pg.offset;
		while (limit - lo > BISECT_SPAN) {
			uint32_t mid = lo + (limit - lo) / 2;
			r_seek(o, mid);
			found = probe(o, limit, &pg);
			if (found < 0)
				return o->err;
			if (found == 0) {
				limit = mid;
			} else if (in_set(pg.serial, set, nset)) {
				lo = page_end(&pg);
				if (pg.serial == link->serial && pg.granule != -1)
					last = pg.granule;
			} else {
				hi = limit = pg.offset;
			}
		}
		st = walk(o, lo, hi, link->serial, set, nset, &last, &outsider);
		if (st != CE_OK)
			return st;
		if (outsider != NONE)
			hi = outsider;
		back = lo;
	} else if (found) {
		if (pg.serial == link->serial && pg.granule != -1)
			last = pg.granule;
		back = pg.offset;
	}
	/* Multiplexed streams: the stream's last page may come earlier. */
	while (last == -1 && back > link->data) {
		found = prev_page(o, back, link->data, &pg);
		if (found < 0)
			return o->err;
		if (found == 0)
			break;
		if (pg.serial == link->serial && pg.granule != -1)
			last = pg.granule;
		back = pg.offset;
	}
	link->end = hi;
	link->hi = last;
	return CE_OK;
}

/* Read link k's streams and headers. Leaves the reader at its first audio
 * page, with a START restart pending. */
static ce_status begin_link(ce_ogg *o, uint32_t k, uint32_t *rate, uint32_t *channels, uint32_t *skip, uint32_t *set,
			    uint32_t *nset)
{
	ce_ogg_link *link = &o->links[k];
	uint32_t serial;
	reset_reader(o, link->start, 0);
	ce_status st = link_streams(o, &serial, set, nset);
	if (st != CE_OK)
		return st;
	if (serial == NONE)
		return *nset == 0 ? CE_ERR_FORMAT : CE_ERR_UNSUPPORTED;
	link->serial = serial;
	o->link = k;
	reset_reader(o, link->start, CE_OGG_RESTART_START);
	o->seq = NONE;
	o->headers = 1;
	st = o->codec->headers(o->ctx, rate, channels, skip);
	o->headers = 0;
	if (st != CE_OK)
		return st == CE_OGG_LINK_END ? CE_ERR_FORMAT : st;
	link->data = o->have_page ? page_end(&o->pg) : r_tell(o);
	reset_reader(o, link->data, CE_OGG_RESTART_START);
	return CE_OK;
}

ce_status ce_ogg_start_link(ce_ogg *o, uint32_t k)
{
	uint32_t rate, channels, skip, set[MAX_SERIALS], nset;
	ce_status st = begin_link(o, k, &rate, &channels, &skip, set, &nset);
	o->seq = NONE;
	return st;
}

ce_status ce_ogg_open(ce_ogg *o, const ce_ogg_codec *codec, void *ctx, uint8_t *window, uint32_t window_bytes,
		      uint32_t *rate, uint32_t *channels)
{
	memset(o, 0, sizeof *o);
	o->codec = codec;
	o->ctx = ctx;
	o->win = window;
	o->cap = window_bytes;
	o->size = ce_in_size();
	o->links[0].end = o->size;
	uint32_t start = 0, begun = 0;
	for (uint32_t k = 0; k < CE_OGG_MAX_LINKS && start < o->size; k++) {
		ce_ogg_link *link = &o->links[k];
		uint32_t r, c, skip, set[MAX_SERIALS], nset;
		link->start = start;
		link->end = o->size;
		begun = k;
		ce_status st = begin_link(o, k, &r, &c, &skip, set, &nset);
		if (st != CE_OK) {
			if (k == 0)
				return st;
			if (st == CE_ERR_IO || st == CE_INTERRUPTED)
				return st;
			break;
		}
		if (k == 0) {
			*rate = r;
			*channels = c;
		} else if (r != *rate || c != *channels) {
			break;
		}
		/* The first audio page gives the link's first granule. */
		ce_ogg_packet p;
		st = ce_ogg_next(o, &p);
		if (st != CE_OK && st != CE_OGG_LINK_END)
			return st;
		int64_t base = st == CE_OK ? p.anchor : 0;
		link->lo = (base > 0 ? base : 0) + skip;
		st = link_end(o, link, set, nset);
		if (st != CE_OK)
			return st;
		if (link->hi < link->lo)
			link->hi = link->lo;
		if (link->hi - link->lo > (int64_t)(CE_FRAMES_UNKNOWN - 1 - o->frames))
			return CE_ERR_UNSUPPORTED;
		link->first_frame = o->frames;
		o->frames += (uint32_t)(link->hi - link->lo);
		o->nlinks = k + 1;
		start = link->end;
	}
	if (o->nlinks == 0)
		return CE_ERR_FORMAT;
	if (begun == 0) {
		/* The codec still holds link 0's headers. */
		o->link = 0;
		reset_reader(o, o->links[0].data, CE_OGG_RESTART_START);
		o->seq = NONE;
		return CE_OK;
	}
	return ce_ogg_start_link(o, 0);
}

ce_status ce_ogg_seek(ce_ogg *o, uint32_t frame, uint32_t preroll)
{
	uint32_t k = 0;
	while (k + 1 < o->nlinks && o->links[k + 1].first_frame <= frame)
		k++;
	if (k != o->link) {
		ce_status st = ce_ogg_start_link(o, k);
		if (st != CE_OK)
			return st;
	}
	const ce_ogg_link *link = &o->links[k];
	int64_t target = link->lo + (frame - link->first_frame) - (int64_t)preroll;
	uint32_t lo = link->data, hi = link->end, best = link->data;
	ce_ogg_page pg;
	if (target > link->lo) {
		while (hi - lo > BISECT_SPAN) {
			uint32_t mid = lo + (hi - lo) / 2;
			r_seek(o, mid);
			int found;
			for (;;) {
				found = probe(o, hi, &pg);
				if (found <= 0 || (pg.serial == link->serial && pg.granule != -1 && o->starts > 0))
					break;
			}
			if (found < 0)
				return o->err;
			if (found == 0 || pg.granule > target) {
				hi = mid;
			} else {
				best = pg.offset;
				lo = page_end(&pg);
			}
		}
		r_seek(o, lo);
		for (;;) {
			int found = probe(o, hi, &pg);
			if (found < 0)
				return o->err;
			if (found == 0)
				break;
			if (pg.serial != link->serial || pg.granule == -1 || o->starts == 0)
				continue;
			if (pg.granule > target)
				break;
			best = pg.offset;
		}
	}
	reset_reader(o, best, CE_OGG_RESTART_SEEK);
	o->seq = NONE;
	return CE_OK;
}
