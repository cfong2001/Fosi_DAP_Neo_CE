# codec.mk: Ogg Vorbis with Tremor (lowmem branch, full precision) and the
# shared Ogg layer in codecs/ogg. PORTING.md lists the variables.
#
# SPDX-License-Identifier: GPL-3.0-or-later

vorbis_up := $(codec_dir)/upstream
codec_src := $(codec_dir)/vorbis.c codecs/ogg/ce_ogg.c $(wildcard $(vorbis_up)/*.c)
codec_includes := codecs/ogg $(vorbis_up)
# Tremor without _LOW_ACCURACY_ (full precision) and in plain C. Its
# allocations go to the glue's pool; alloca comes from <alloca.h>. Tremor
# shifts bytes into the sign bit of int, which GCC defines (its manual,
# "Integers implementation"), so UBSan's shift-base check is off for it.
codec_cflags.$(vorbis_up) := -D_DEFAULT_SOURCE -DHAVE_ALLOCA_H -fno-sanitize=shift-base \
	-Dmalloc=ce_vorbis_malloc -Dcalloc=ce_vorbis_calloc -Dfree=ce_vorbis_free \
	-Wno-missing-prototypes -Wno-shadow -Wno-sign-compare -Wno-unused-parameter \
	-Wno-misleading-indentation -Wno-maybe-uninitialized -Wno-char-subscripts -Wno-shift-negative-value -Wno-type-limits -Wno-unused-label -Wno-unused-variable
codec_programs := vorbis
