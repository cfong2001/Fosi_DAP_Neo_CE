# codec.mk: ALAC through Apple's decoder (codecs/alac/UPSTREAM). alac.c holds
# the decode loop, translated from upstream's C++ ALACDecoder.cpp, which is
# vendored for reference and not built. PORTING.md lists the variables.
#
# -fwrapv defines the signed shifts and wrap-around upstream's predictor and
# matrix code rely on, the same way on core 1 and the host.
#
# SPDX-License-Identifier: GPL-3.0-or-later

alac := $(codec_dir)/upstream/codec
codec_src := $(codec_dir)/alac.c $(addprefix $(alac)/,ALACBitUtilities.c ag_dec.c dp_dec.c matrix_dec.c)
codec_includes := codecs/mp4demux $(alac)
codec_cflags.$(alac) := -fwrapv -Wno-undef -Wno-shadow -Wno-unused-parameter -Wno-multichar -Wno-sign-compare
codec_programs := alac
codec_vector_deps := codecs/mp4demux/mp4edit.py
