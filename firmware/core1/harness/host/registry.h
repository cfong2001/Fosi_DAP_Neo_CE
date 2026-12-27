/*
 * registry.h: the host harness's codec table, every codec it links.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */
#ifndef CE_HOST_REGISTRY_H
#define CE_HOST_REGISTRY_H

#include "ce_codec.h"

/* The registered codecs, NULL-terminated, as ce_rt_init takes them. Exits
 * when two share an id or an id is out of range. */
const ce_codec *const *ce_host_codecs(void);

#endif /* CE_HOST_REGISTRY_H */
