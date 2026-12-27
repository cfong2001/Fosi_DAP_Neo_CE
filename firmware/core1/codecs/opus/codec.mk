# codec.mk: Ogg Opus with libopus's fixed-point decoder and the shared Ogg
# layer in codecs/ogg. PORTING.md lists the variables.
#
# SPDX-License-Identifier: GPL-3.0-or-later

opus_up := $(codec_dir)/upstream
codec_src := $(codec_dir)/opus.c codecs/ogg/ce_ogg.c \
	$(wildcard $(opus_up)/src/*.c $(opus_up)/celt/*.c $(opus_up)/silk/*.c)
codec_includes := codecs/ogg $(opus_up)/include
# libopus's own configuration: fixed point with 24-bit internal resolution
# (its configure default), no float API, C99 variable-length arrays for its
# scratch memory.
opus_defines := -DOPUS_BUILD -DFIXED_POINT -DENABLE_RES24 -DDISABLE_FLOAT_API -DVAR_ARRAYS -DOPUS_FAST_INT64=1 \
	-I$(opus_up)/celt -I$(opus_up)/silk -I$(opus_up)/src
opus_relax := -Wno-undef -Wno-cpp -Wno-missing-prototypes -Wno-maybe-uninitialized
codec_cflags.$(opus_up)/src := $(opus_defines) $(opus_relax)
codec_cflags.$(opus_up)/celt := $(opus_defines) $(opus_relax)
codec_cflags.$(opus_up)/silk := $(opus_defines) $(opus_relax)
codec_programs := opus
