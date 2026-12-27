/*
 * mp4demux.c: MP4/M4A boxes, sample tables and gapless trimming for the
 * AAC and ALAC codecs. mp4demux.h describes the model.
 *
 * Every box and table is checked against its parent and the file before it
 * is read, and the tables are read through small caches, so a malformed or
 * huge file costs time, never memory. Offsets are 32-bit because the input
 * is (open_size); 64-bit sizes and co64 entries are accepted when they fit.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#include <string.h>

#include "mp4demux.h"

#define BOX(a, b, c, d) MP4_FOURCC(a, b, c, d)
#define ESDS_BYTES 128   /* an esds holds about 40 bytes; the rest is ignored */
#define SMPB_BYTES 96    /* " 00000000 00000840 000001CA 00000000003F31F6" and more */
#define STTS_BLOCK 32    /* stts entries read at a time in mp4_start */
#define NO_PACKET 0xFFFFFFFFu

static uint8_t *pool;
static uint32_t pool_size;
static uint32_t pool_used;

/* Table caches. Each table has its own, so walking them together does not
 * thrash; a miss reads CACHE_BYTES from the file. */
#define CACHE_BYTES 240
typedef struct cache {
	const mp4_table *table;
	uint32_t entry_bytes;
	uint32_t first;
	uint32_t count;
	uint8_t bytes[CACHE_BYTES];
} cache;

static cache stsc_cache, stco_cache, stsz_cache;

typedef struct box {
	uint32_t type;
	uint32_t body;
	uint32_t end;
} box;

/* What one trak holds while it is parsed. */
typedef struct trak {
	uint32_t handler;
	uint32_t entry;
	int unsupported_table;
} trak;

uint32_t mp4_pool_mark(void)
{
	return pool_used;
}

void mp4_pool_limit(uint32_t bytes)
{
	pool_size = bytes;
}

void mp4_pool_release(uint32_t mark)
{
	if (mark <= pool_used)
		pool_used = mark;
}

void *mp4_alloc(uint32_t bytes)
{
	uint32_t rounded = (bytes + 7u) & ~7u;
	if (bytes > pool_size || rounded > pool_size - pool_used)
		return NULL;
	void *block = pool + pool_used;
	pool_used += rounded;
	return block;
}

static uint32_t be16(const uint8_t *p)
{
	return (uint32_t)p[0] << 8 | p[1];
}

static uint32_t be32(const uint8_t *p)
{
	return be16(p) << 16 | be16(p + 2);
}

static uint64_t be64(const uint8_t *p)
{
	return (uint64_t)be32(p) << 32 | be32(p + 4);
}

static uint64_t smaller64(uint64_t a, uint64_t b)
{
	return a < b ? a : b;
}

static ce_status read_failure(void)
{
	return ce_in_error() == CE_OK ? CE_ERR_FORMAT : ce_in_error();
}

/* Read n bytes at a file offset. CE_ERR_FORMAT when they are not in the file. */
static ce_status read_at(uint32_t offset, void *dst, uint32_t n)
{
	uint32_t size = ce_in_size();
	if (offset > size || n > size - offset)
		return CE_ERR_FORMAT;
	ce_status status = ce_in_seek(offset);
	if (status != CE_OK)
		return status;
	return ce_in_read(dst, n) == n ? CE_OK : read_failure();
}

/* The box at *at inside [*at, end). CE_END when fewer than 8 bytes remain. */
static ce_status next_box(uint32_t *at, uint32_t end, box *b)
{
	uint8_t head[16];
	if (*at >= end || end - *at < 8)
		return CE_END;
	ce_status status = read_at(*at, head, 8);
	if (status != CE_OK)
		return status;
	uint64_t size = be32(head);
	uint32_t header = 8;
	if (size == 1) {
		if (end - *at < 16)
			return CE_ERR_FORMAT;
		status = read_at(*at + 8, head + 8, 8);
		if (status != CE_OK)
			return status;
		size = be64(head + 8);
		header = 16;
	} else if (size == 0) {
		size = end - *at;
	}
	if (size < header || size > end - *at)
		return CE_ERR_FORMAT;
	b->type = be32(head + 4);
	b->body = *at + header;
	b->end = *at + (uint32_t)size;
	*at = b->end;
	return CE_OK;
}

static uint32_t body_bytes(const box *b)
{
	return b->end - b->body;
}

/* A table box: version and flags, an optional constant, the entry count,
 * then count entries of entry_bytes each. */
static ce_status parse_table(const box *b, uint32_t skip, uint32_t entry_bytes, mp4_table *table, uint32_t *constant)
{
	uint8_t head[12];
	uint32_t head_bytes = 8 + skip;
	if (body_bytes(b) < head_bytes)
		return CE_ERR_FORMAT;
	ce_status status = read_at(b->body, head, head_bytes);
	if (status != CE_OK)
		return status;
	if (constant != NULL)
		*constant = be32(head + 4);
	table->count = be32(head + head_bytes - 4);
	table->data = b->body + head_bytes;
	uint64_t need = (uint64_t)table->count * entry_bytes;
	if (constant != NULL && *constant != 0)
		need = 0;
	return need <= b->end - table->data ? CE_OK : CE_ERR_FORMAT;
}

/* mvhd and mdhd share their layout: the timescale follows the dates. */
static ce_status parse_timescale(const box *b, uint32_t *timescale)
{
	uint8_t head[24];
	if (body_bytes(b) < 24)
		return CE_ERR_FORMAT;
	ce_status status = read_at(b->body, head, 24);
	if (status != CE_OK)
		return status;
	*timescale = be32(head + (head[0] == 1 ? 20 : 12));
	return *timescale != 0 ? CE_OK : CE_ERR_FORMAT;
}

/* The first edit that is not empty (media_time -1) gives the trim. */
static ce_status parse_elst(mp4_track *t, const box *b)
{
	uint8_t entry[20];
	mp4_table table;
	ce_status status = parse_table(b, 0, 12, &table, NULL);
	if (status != CE_OK)
		return status;
	status = read_at(b->body, entry, 1);
	if (status != CE_OK)
		return status;
	uint32_t wide = entry[0] == 1;
	uint32_t entry_bytes = wide ? 20 : 12;
	if ((uint64_t)table.count * entry_bytes > b->end - table.data)
		return CE_ERR_FORMAT;
	for (uint32_t i = 0; i < table.count; i++) {
		status = read_at(table.data + i * entry_bytes, entry, entry_bytes);
		if (status != CE_OK)
			return status;
		uint64_t duration = wide ? be64(entry) : be32(entry);
		uint64_t media_time = wide ? be64(entry + 8) : be32(entry + 4);
		if (media_time == (wide ? UINT64_MAX : UINT32_MAX))
			continue;
		if (media_time >> (wide ? 63 : 31))
			return CE_ERR_FORMAT;
		t->has_edit = 1;
		t->edit_media_time = media_time;
		t->edit_duration = duration;
		break;
	}
	return CE_OK;
}

/* Expandable descriptor length (ISO 14496-1). */
static int descriptor(const uint8_t *p, uint32_t n, uint32_t *at, uint32_t tag, uint32_t *length)
{
	if (*at >= n || p[*at] != tag)
		return 0;
	(*at)++;
	*length = 0;
	for (int i = 0; i < 4; i++) {
		if (*at >= n)
			return 0;
		uint8_t byte = p[(*at)++];
		*length = *length << 7 | (byte & 0x7F);
		if (!(byte & 0x80))
			return *length <= n - *at;
	}
	return 0;
}

static ce_status parse_esds(mp4_track *t, const box *b)
{
	uint8_t es[ESDS_BYTES];
	uint32_t n = body_bytes(b) < sizeof es ? body_bytes(b) : sizeof es;
	uint32_t at = 4;
	uint32_t length;
	ce_status status = read_at(b->body, es, n);
	if (status != CE_OK)
		return status;
	if (!descriptor(es, n, &at, 3, &length) || length < 3)
		return CE_ERR_FORMAT;
	uint8_t flags = es[at + 2];
	at += 3;
	if (flags & 0x80)
		at += 2;
	if ((flags & 0x40) && at < n)
		at += 1u + es[at];
	if (flags & 0x20)
		at += 2;
	if (!descriptor(es, n, &at, 4, &length) || length < 13)
		return CE_ERR_FORMAT;
	t->object_type = es[at];
	at += 13;
	/* MP3 and other non-AAC streams in mp4a may have no DecoderSpecificInfo. */
	if (!descriptor(es, n, &at, 5, &length) || length == 0)
		return CE_OK;
	if (length > MP4_CONFIG_MAX)
		return CE_ERR_UNSUPPORTED;
	memcpy(t->config, es + at, length);
	t->config_bytes = length;
	return CE_OK;
}

/* The boxes inside a sample entry: esds, alac, or a QuickTime wave that
 * holds them. */
static ce_status parse_entry_children(mp4_track *t, uint32_t at, uint32_t end, uint32_t format, int depth)
{
	box b;
	ce_status status;
	while ((status = next_box(&at, end, &b)) == CE_OK) {
		if (b.type == BOX('e', 's', 'd', 's') && format == MP4_FORMAT_MP4A) {
			status = parse_esds(t, &b);
		} else if (b.type == BOX('a', 'l', 'a', 'c') && format == MP4_FORMAT_ALAC) {
			/* Version and flags, then the 24-byte ALACSpecificConfig. */
			if (body_bytes(&b) < 28)
				return CE_ERR_FORMAT;
			t->config_bytes = 24;
			status = read_at(b.body + 4, t->config, 24);
		} else if (b.type == BOX('w', 'a', 'v', 'e') && depth == 0) {
			status = parse_entry_children(t, b.body, b.end, format, 1);
		}
		if (status != CE_OK)
			return status;
	}
	return status == CE_END ? CE_OK : status;
}

static ce_status parse_stsd(mp4_track *t, trak *tk, const box *b, uint32_t format)
{
	uint8_t fields[28];
	box entry;
	uint32_t at = b->body + 8;
	if (body_bytes(b) < 8)
		return CE_ERR_FORMAT;
	ce_status status = next_box(&at, b->end, &entry);
	if (status != CE_OK)
		return status == CE_END ? CE_ERR_FORMAT : status;
	tk->entry = entry.type;
	if (entry.type != format)
		return CE_OK;
	/* SampleEntry and the QuickTime sound description, version 0, 1 or 2. */
	if (body_bytes(&entry) < sizeof fields)
		return CE_ERR_FORMAT;
	status = read_at(entry.body, fields, sizeof fields);
	if (status != CE_OK)
		return status;
	uint32_t version = be16(fields + 8);
	uint32_t children = entry.body + 28 + (version == 1 ? 16 : version == 2 ? 36 : 0);
	if (version > 2 || children > entry.end)
		return CE_ERR_FORMAT;
	return parse_entry_children(t, children, entry.end, format, 0);
}

static ce_status parse_stbl(mp4_track *t, trak *tk, uint32_t at, uint32_t end, uint32_t format)
{
	box b;
	ce_status status;
	while ((status = next_box(&at, end, &b)) == CE_OK) {
		switch (b.type) {
		case BOX('s', 't', 's', 'd'):
			status = parse_stsd(t, tk, &b, format);
			break;
		case BOX('s', 't', 't', 's'):
			status = parse_table(&b, 0, 8, &t->stts, NULL);
			break;
		case BOX('s', 't', 's', 'c'):
			status = parse_table(&b, 0, 12, &t->stsc, NULL);
			break;
		case BOX('s', 't', 's', 'z'):
			status = parse_table(&b, 4, 4, &t->stsz, &t->sample_size);
			t->packets = t->stsz.count;
			break;
		case BOX('s', 't', 'c', 'o'):
			status = parse_table(&b, 0, 4, &t->stco, NULL);
			t->chunk_bytes = 4;
			break;
		case BOX('c', 'o', '6', '4'):
			status = parse_table(&b, 0, 8, &t->stco, NULL);
			t->chunk_bytes = 8;
			break;
		case BOX('s', 't', 'z', '2'):
			tk->unsupported_table = 1;
			break;
		default:
			break;
		}
		if (status != CE_OK)
			return status;
	}
	return status == CE_END ? CE_OK : status;
}

/* mdia (depth 0) and minf (depth 1): descend to stbl, note the handler and
 * timescale. */
static ce_status parse_media(mp4_track *t, trak *tk, uint32_t at, uint32_t end, uint32_t format, int depth)
{
	uint8_t hdlr[12];
	box b;
	ce_status status;
	while ((status = next_box(&at, end, &b)) == CE_OK) {
		if (b.type == BOX('m', 'd', 'h', 'd')) {
			status = parse_timescale(&b, &t->timescale);
		} else if (b.type == BOX('h', 'd', 'l', 'r')) {
			if (body_bytes(&b) < sizeof hdlr)
				return CE_ERR_FORMAT;
			status = read_at(b.body, hdlr, sizeof hdlr);
			tk->handler = be32(hdlr + 8);
		} else if (b.type == BOX('m', 'i', 'n', 'f') && depth == 0) {
			status = parse_media(t, tk, b.body, b.end, format, 1);
		} else if (b.type == BOX('s', 't', 'b', 'l') && depth == 1) {
			status = parse_stbl(t, tk, b.body, b.end, format);
		}
		if (status != CE_OK)
			return status;
	}
	return status == CE_END ? CE_OK : status;
}

static void clear_trak(mp4_track *t)
{
	t->object_type = 0;
	t->config_bytes = 0;
	t->timescale = 0;
	t->packets = 0;
	t->sample_size = 0;
	t->stts.count = t->stsc.count = t->stsz.count = t->stco.count = 0;
	t->stts.data = t->stsc.data = t->stsz.data = t->stco.data = 0;
	t->chunk_bytes = 0;
	t->has_edit = 0;
	t->edit_media_time = 0;
	t->edit_duration = 0;
}

/* Returns CE_OK with *found set when the trak is a sound track in format. */
static ce_status parse_trak(mp4_track *t, const box *trak_box, uint32_t format, int *found, int *other_audio)
{
	trak tk = {0};
	box b;
	uint32_t at = trak_box->body;
	ce_status status;
	clear_trak(t);
	while ((status = next_box(&at, trak_box->end, &b)) == CE_OK) {
		if (b.type == BOX('m', 'd', 'i', 'a')) {
			status = parse_media(t, &tk, b.body, b.end, format, 0);
		} else if (b.type == BOX('e', 'd', 't', 's')) {
			uint32_t inner = b.body;
			box e;
			while ((status = next_box(&inner, b.end, &e)) == CE_OK)
				if (e.type == BOX('e', 'l', 's', 't') && !t->has_edit && (status = parse_elst(t, &e)) != CE_OK)
					break;
			if (status == CE_END)
				status = CE_OK;
		}
		if (status != CE_OK)
			return status;
	}
	if (status != CE_END)
		return status;
	if (tk.handler != BOX('s', 'o', 'u', 'n'))
		return CE_OK;
	if (tk.entry != format) {
		*other_audio = 1;
		return CE_OK;
	}
	if (tk.unsupported_table)
		return CE_ERR_UNSUPPORTED;
	if ((t->config_bytes == 0 && t->object_type == 0) || t->timescale == 0 || t->chunk_bytes == 0 || t->stts.data == 0 ||
	    t->stsc.data == 0 || t->stsz.data == 0)
		return CE_ERR_FORMAT;
	*found = 1;
	return CE_OK;
}

static int hex_field(const uint8_t *s, uint32_t n, uint32_t *at, uint64_t *value)
{
	uint32_t digits = 0;
	*value = 0;
	while (*at < n && s[*at] == ' ')
		(*at)++;
	for (; *at < n && digits < 16; (*at)++, digits++) {
		uint8_t c = s[*at];
		uint32_t d = c >= '0' && c <= '9' ? c - '0' : c >= 'a' && c <= 'f' ? c - 'a' + 10 :
			     c >= 'A' && c <= 'F' ? c - 'A' + 10 : 16;
		if (d == 16)
			break;
		*value = *value << 4 | d;
	}
	return digits > 0 && (*at == n || s[*at] == ' ' || s[*at] == 0);
}

/* iTunSMPB: reserved, priming, padding, original sample count, in hex. */
static void parse_smpb(mp4_track *t, const uint8_t *s, uint32_t n)
{
	uint64_t field[4];
	uint32_t at = 0;
	for (int i = 0; i < 4; i++)
		if (!hex_field(s, n, &at, &field[i]))
			return;
	if (field[1] > UINT32_MAX || field[2] > UINT32_MAX)
		return;
	t->has_smpb = 1;
	t->smpb_priming = (uint32_t)field[1];
	t->smpb_padding = (uint32_t)field[2];
	t->smpb_frames = field[3];
}

/* A '----' item: mean, name, data. Only name iTunSMPB is read. */
static ce_status parse_freeform(mp4_track *t, const box *item)
{
	uint8_t name[12];
	uint8_t value[SMPB_BYTES];
	uint32_t at = item->body;
	uint32_t value_bytes = 0;
	int is_smpb = 0;
	box b;
	ce_status status;
	while ((status = next_box(&at, item->end, &b)) == CE_OK) {
		if (b.type == BOX('n', 'a', 'm', 'e') && body_bytes(&b) == sizeof name) {
			status = read_at(b.body, name, sizeof name);
			is_smpb = status == CE_OK && memcmp(name + 4, "iTunSMPB", 8) == 0;
		} else if (b.type == BOX('d', 'a', 't', 'a') && body_bytes(&b) > 8) {
			value_bytes = body_bytes(&b) - 8 < sizeof value ? body_bytes(&b) - 8 : sizeof value;
			status = read_at(b.body + 8, value, value_bytes);
		}
		if (status != CE_OK)
			return status;
	}
	if (status != CE_END)
		return status;
	if (is_smpb && value_bytes > 0)
		parse_smpb(t, value, value_bytes);
	return CE_OK;
}

/* udta > meta > ilst. Every other box, a large covr included, is skipped
 * by offset without being read. */
static ce_status parse_udta(mp4_track *t, const box *udta)
{
	uint8_t peek[8];
	uint32_t at = udta->body;
	box meta, ilst, item;
	ce_status status;
	while ((status = next_box(&at, udta->end, &meta)) == CE_OK) {
		if (meta.type != BOX('m', 'e', 't', 'a'))
			continue;
		/* ISO meta is a full box; QuickTime meta starts with its hdlr. */
		uint32_t inner = meta.body;
		if (body_bytes(&meta) >= sizeof peek) {
			status = read_at(meta.body, peek, sizeof peek);
			if (status != CE_OK)
				return status;
			if (be32(peek + 4) != BOX('h', 'd', 'l', 'r'))
				inner += 4;
		}
		while ((status = next_box(&inner, meta.end, &ilst)) == CE_OK) {
			if (ilst.type != BOX('i', 'l', 's', 't'))
				continue;
			uint32_t items = ilst.body;
			while ((status = next_box(&items, ilst.end, &item)) == CE_OK)
				if (item.type == BOX('-', '-', '-', '-') && (status = parse_freeform(t, &item)) != CE_OK)
					return status;
			if (status != CE_END)
				return status;
		}
		if (status != CE_END)
			return status;
	}
	return status == CE_END ? CE_OK : status;
}

static ce_status parse_moov(mp4_track *t, const box *moov, uint32_t format)
{
	uint32_t at = moov->body;
	int found = 0;
	int other_audio = 0;
	box b;
	ce_status status;
	while ((status = next_box(&at, moov->end, &b)) == CE_OK) {
		if (b.type == BOX('m', 'v', 'h', 'd')) {
			status = parse_timescale(&b, &t->movie_timescale);
		} else if (b.type == BOX('t', 'r', 'a', 'k')) {
			/* Each trak overwrites the last one's fields until one matches. */
			if (!found)
				status = parse_trak(t, &b, format, &found, &other_audio);
		} else if (b.type == BOX('u', 'd', 't', 'a')) {
			status = parse_udta(t, &b);
		}
		if (status != CE_OK)
			return status;
	}
	if (status != CE_END)
		return status;
	if (!found)
		return other_audio ? CE_ERR_UNSUPPORTED : CE_ERR_FORMAT;
	if (t->has_edit && t->movie_timescale == 0)
		return CE_ERR_FORMAT;
	return CE_OK;
}

static int printable(uint32_t type)
{
	for (int shift = 0; shift < 32; shift += 8) {
		uint32_t c = type >> shift & 0xFF;
		if (c < 0x20 || c > 0x7E)
			return 0;
	}
	return 1;
}

static void cache_init(cache *c, const mp4_table *table, uint32_t entry_bytes)
{
	c->table = table;
	c->entry_bytes = entry_bytes;
	c->first = 0;
	c->count = 0;
}

ce_status mp4_open(mp4_track *t, uint32_t format, uint32_t window, uint8_t *stream_pool, uint32_t pool_bytes)
{
	uint32_t at = 0;
	box b;
	ce_status status;
	pool = stream_pool;
	pool_size = pool_bytes;
	pool_used = 0;
	memset(t, 0, sizeof *t);
	while ((status = next_box(&at, ce_in_size(), &b)) == CE_OK) {
		if (!printable(b.type))
			return CE_ERR_FORMAT;
		if (b.type == BOX('m', 'o', 'o', 'v'))
			break;
	}
	if (status != CE_OK)
		return status == CE_END ? CE_ERR_FORMAT : status;
	status = parse_moov(t, &b, format);
	if (status != CE_OK)
		return status;
	t->win_cap = window;
	t->win_off = mp4_alloc(window * 4);
	t->win_size = mp4_alloc(window * 4);
	if (t->win_off == NULL || t->win_size == NULL)
		return CE_ERR_INTERNAL;
	cache_init(&stsc_cache, &t->stsc, 12);
	cache_init(&stco_cache, &t->stco, t->chunk_bytes);
	cache_init(&stsz_cache, &t->stsz, 4);
	t->cur_packet = NO_PACKET;
	return CE_OK;
}

/* Entry `index` of a table, read through its cache. */
static ce_status entry(cache *c, uint32_t index, const uint8_t **out)
{
	const mp4_table *table = c->table;
	if (index >= table->count)
		return CE_ERR_FORMAT;
	if (index < c->first || index - c->first >= c->count) {
		uint32_t per = CACHE_BYTES / c->entry_bytes;
		uint32_t count = table->count - index < per ? table->count - index : per;
		ce_status status = read_at(table->data + index * c->entry_bytes, c->bytes, count * c->entry_bytes);
		if (status != CE_OK) {
			c->count = 0;
			return status;
		}
		c->first = index;
		c->count = count;
	}
	*out = c->bytes + (index - c->first) * c->entry_bytes;
	return CE_OK;
}

static ce_status packet_size(mp4_track *t, uint32_t packet, uint32_t *size)
{
	const uint8_t *e;
	if (t->sample_size != 0) {
		*size = t->sample_size;
		return CE_OK;
	}
	ce_status status = entry(&stsz_cache, packet, &e);
	if (status == CE_OK)
		*size = be32(e);
	return status;
}

static ce_status chunk_offset(mp4_track *t, uint32_t chunk, uint64_t *offset)
{
	const uint8_t *e;
	ce_status status = entry(&stco_cache, chunk, &e);
	if (status == CE_OK)
		*offset = t->chunk_bytes == 8 ? be64(e) : be32(e);
	return status;
}

/* Load stsc entry r for a run that starts at chunk `first_chunk` (0-based). */
static ce_status load_run(mp4_track *t, uint32_t r, uint32_t first_chunk)
{
	const uint8_t *e;
	ce_status status = entry(&stsc_cache, r, &e);
	if (status != CE_OK)
		return status;
	uint32_t chunk = be32(e);
	uint32_t per_chunk = be32(e + 4);
	if (chunk != first_chunk + 1 || per_chunk == 0 || first_chunk >= t->stco.count)
		return CE_ERR_FORMAT;
	uint32_t end = t->stco.count;
	if (r + 1 < t->stsc.count) {
		status = entry(&stsc_cache, r + 1, &e);
		if (status != CE_OK)
			return status;
		if (be32(e) <= chunk)
			return CE_ERR_FORMAT;
		if (be32(e) - 1 < end)
			end = be32(e) - 1;
	}
	t->run = r;
	t->run_first_chunk = first_chunk;
	t->run_per_chunk = per_chunk;
	t->run_end_chunk = end;
	return CE_OK;
}

static ce_status enter_chunk(mp4_track *t, uint32_t chunk, uint32_t first_packet)
{
	t->cur_chunk = chunk;
	t->cur_chunk_first = first_packet;
	t->cur_chunk_count = t->run_per_chunk;
	return chunk_offset(t, chunk, &t->cur_offset);
}

/* Position the chunk cursor at packet k from the start of the tables. */
static ce_status locate(mp4_track *t, uint32_t k)
{
	uint64_t first_packet = 0;
	uint32_t first_chunk = 0;
	ce_status status;
	if (k >= t->packets)
		return CE_ERR_FORMAT;
	for (uint32_t r = 0;; r++) {
		if (r >= t->stsc.count)
			return CE_ERR_FORMAT;
		status = load_run(t, r, first_chunk);
		if (status != CE_OK)
			return status;
		uint64_t run_packets = (uint64_t)(t->run_end_chunk - first_chunk) * t->run_per_chunk;
		if (k < first_packet + run_packets)
			break;
		first_packet += run_packets;
		first_chunk = t->run_end_chunk;
	}
	uint32_t into = (uint32_t)(k - first_packet) / t->run_per_chunk;
	status = enter_chunk(t, first_chunk + into, (uint32_t)first_packet + into * t->run_per_chunk);
	for (uint32_t p = t->cur_chunk_first; status == CE_OK && p < k; p++) {
		uint32_t size;
		status = packet_size(t, p, &size);
		t->cur_offset += size;
	}
	t->cur_packet = k;
	return status;
}

static ce_status next_chunk(mp4_track *t)
{
	uint32_t chunk = t->cur_chunk + 1;
	if (chunk >= t->stco.count)
		return CE_ERR_FORMAT;
	if (chunk == t->run_end_chunk) {
		ce_status status = load_run(t, t->run + 1, chunk);
		if (status != CE_OK)
			return status;
	}
	return enter_chunk(t, chunk, t->cur_chunk_first + t->cur_chunk_count);
}

static ce_status packet_end(mp4_track *t, uint32_t k, uint64_t *end)
{
	uint32_t size;
	ce_status status = locate(t, k);
	if (status == CE_OK)
		status = packet_size(t, k, &size);
	*end = t->cur_offset + size;
	return status;
}

/* Fill the window from packet t->next. */
static ce_status fill(mp4_track *t)
{
	uint32_t k = t->next;
	uint32_t n = t->packets_in_file - k < t->win_cap ? t->packets_in_file - k : t->win_cap;
	ce_status status = CE_OK;
	t->win_count = 0;
	if (t->cur_packet != k && (status = locate(t, k)) != CE_OK)
		return status;
	if (t->sample_size != 0) {
		for (uint32_t i = 0; i < n; i++)
			t->win_size[i] = t->sample_size;
	} else {
		uint8_t *bytes = (uint8_t *)t->win_size;
		status = read_at(t->stsz.data + k * 4, bytes, n * 4);
		if (status != CE_OK)
			return status;
		for (uint32_t i = 0; i < n; i++)
			t->win_size[i] = be32(bytes + i * 4);
	}
	for (uint32_t i = 0; i < n; i++) {
		if (k + i == t->cur_chunk_first + t->cur_chunk_count && (status = next_chunk(t)) != CE_OK)
			return status;
		if (t->cur_offset + t->win_size[i] > ce_in_size())
			return CE_ERR_FORMAT;
		t->win_off[i] = (uint32_t)t->cur_offset;
		t->cur_offset += t->win_size[i];
	}
	t->cur_packet = k + n;
	t->win_first = k;
	t->win_count = n;
	return CE_OK;
}

/* Sum the stts runs, checking that every packet but the last lasts
 * packet_frames and the last no longer. */
static ce_status media_duration(mp4_track *t, uint64_t *duration)
{
	uint8_t block[STTS_BLOCK * 8];
	uint64_t packets = 0;
	*duration = 0;
	for (uint32_t i = 0; i < t->stts.count; i += STTS_BLOCK) {
		uint32_t n = t->stts.count - i < STTS_BLOCK ? t->stts.count - i : STTS_BLOCK;
		ce_status status = read_at(t->stts.data + i * 8, block, n * 8);
		if (status != CE_OK)
			return status;
		for (uint32_t j = 0; j < n; j++) {
			uint32_t count = be32(block + j * 8);
			uint32_t delta = be32(block + j * 8 + 4);
			if (count == 0)
				continue;
			int last = packets + count == t->packets;
			if (packets + count > t->packets)
				return CE_ERR_FORMAT;
			if (delta != t->packet_frames && !(last && count == 1 && delta < t->packet_frames))
				return CE_ERR_UNSUPPORTED;
			packets += count;
			*duration += (uint64_t)count * delta;
		}
	}
	return packets == t->packets ? CE_OK : CE_ERR_FORMAT;
}

ce_status mp4_start(mp4_track *t, uint32_t packet_frames, uint32_t rate, uint32_t preroll)
{
	uint64_t media, end;
	if (t->timescale != rate || packet_frames == 0)
		return CE_ERR_UNSUPPORTED;
	t->packet_frames = packet_frames;
	t->preroll = preroll;
	ce_status status = media_duration(t, &media);
	if (status != CE_OK)
		return status;
	/* Packets past the end of a truncated file do not play. Offsets grow
	 * with the packet number in every file this plays, so search for the
	 * first packet that ends past the file. */
	t->packets_in_file = t->packets;
	if (t->packets > 0) {
		status = packet_end(t, t->packets - 1, &end);
		if (status != CE_OK)
			return status;
		if (end > ce_in_size()) {
			uint32_t lo = 0, hi = t->packets - 1;
			while (lo < hi) {
				uint32_t mid = lo + (hi - lo) / 2;
				status = packet_end(t, mid, &end);
				if (status != CE_OK)
					return status;
				if (end > ce_in_size())
					hi = mid;
				else
					lo = mid + 1;
			}
			t->packets_in_file = lo;
			media = (uint64_t)lo * packet_frames;
		}
	}
	uint64_t start = 0;
	end = media;
	int trimmed = 0;
	if (t->has_edit) {
		uint64_t edit_end = media;
		if (t->edit_duration != 0 && t->edit_duration <= UINT32_MAX)
			edit_end = t->edit_media_time +
				   (t->edit_duration * t->timescale + t->movie_timescale / 2) / t->movie_timescale;
		if (t->edit_media_time > 0 || edit_end < media) {
			start = t->edit_media_time;
			end = edit_end;
			trimmed = 1;
		}
	}
	if (!trimmed && t->has_smpb) {
		start = t->smpb_priming;
		/* The padding counts from the end of the last packet decoded whole. */
		uint64_t decoded = (uint64_t)t->packets * packet_frames;
		end = t->smpb_frames != 0 ? start + t->smpb_frames :
		      decoded > t->smpb_padding ? decoded - t->smpb_padding : 0;
	}
	end = smaller64(end, media);
	start = smaller64(start, end);
	if (end - start >= CE_FRAMES_UNKNOWN)
		return CE_ERR_UNSUPPORTED;
	t->trim_start = start;
	t->trim_end = end;
	return mp4_seek(t, 0);
}

uint32_t mp4_total_frames(const mp4_track *t)
{
	return (uint32_t)(t->trim_end - t->trim_start);
}

ce_status mp4_seek(mp4_track *t, uint32_t frame)
{
	uint64_t target = t->trim_start + frame;
	if (target > t->trim_end)
		return CE_ERR_RANGE;
	t->pos = target;
	t->win_count = 0;
	if (target == t->trim_end) {
		t->next = t->packets_in_file;
		return CE_OK;
	}
	uint32_t p = (uint32_t)(target / t->packet_frames);
	t->next = p > t->preroll ? p - t->preroll : 0;
	return CE_OK;
}

int mp4_done(const mp4_track *t)
{
	return t->pos >= t->trim_end;
}

ce_status mp4_read(mp4_track *t, uint8_t *buf, uint32_t capacity, uint32_t *bytes, uint32_t *index)
{
	if (mp4_done(t) || t->next >= t->packets_in_file)
		return CE_END;
	if (t->next < t->win_first || t->next - t->win_first >= t->win_count) {
		ce_status status = fill(t);
		if (status != CE_OK)
			return status;
	}
	uint32_t i = t->next - t->win_first;
	if (t->win_size[i] > capacity)
		return CE_ERR_FORMAT;
	ce_status status = read_at(t->win_off[i], buf, t->win_size[i]);
	if (status != CE_OK)
		return status;
	*bytes = t->win_size[i];
	*index = t->next++;
	return CE_OK;
}

void mp4_take(mp4_track *t, uint32_t index, uint32_t frames, uint32_t *skip, uint32_t *count)
{
	uint64_t at = (uint64_t)index * t->packet_frames;
	uint64_t from = t->pos > at ? t->pos : at;
	uint64_t to = smaller64(t->trim_end, at + frames);
	*skip = 0;
	*count = 0;
	if (to <= from)
		return;
	*skip = (uint32_t)(from - at);
	*count = (uint32_t)(to - from);
	t->pos = to;
}
