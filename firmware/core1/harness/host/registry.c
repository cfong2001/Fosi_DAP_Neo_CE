/*
 * registry.c: the host harness's codec table, built from section ce_codecs,
 * which the linker fills with every CE_CODEC_REGISTER entry it links.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#include <stdio.h>
#include <stdlib.h>

#include "registry.h"

extern const ce_codec *const __start_ce_codecs[];
extern const ce_codec *const __stop_ce_codecs[];

const ce_codec *const *ce_host_codecs(void)
{
	static const ce_codec *list[CE_CODEC_COUNT + 1];
	uint32_t seen = 0;
	size_t count = 0;
	for (const ce_codec *const *entry = __start_ce_codecs; entry < __stop_ce_codecs; entry++) {
		uint32_t id = (*entry)->id;
		if (id >= CE_CODEC_COUNT || (seen & (1u << id))) {
			fprintf(stderr, "codec %s: id %u is out of range or taken\n", (*entry)->name, id);
			exit(2);
		}
		seen |= 1u << id;
		list[count++] = *entry;
	}
	return list;
}
