# codec.mk: AAC-LC through FAAD2 (codecs/aac/UPSTREAM), fixed point, LC only.
# PORTING.md lists the variables.
#
# FAAD2 builds with its own options: FIXED_POINT (no FPU on core 1),
# LC_ONLY_DECODER and DISABLE_SBR (see aac.c for HE-AAC), FAAD_PORTABLE_MUL
# (patch 0001: the C multiplies on ARM too, so core 1 and the host agree
# bit for bit) and two syntax elements a frame (patch 0002), which bounds
# what FAAD2 allocates to four channels. -fwrapv defines the signed
# shifts and wrap-around its fixed-point code relies on, and -fsigned-char
# its char, the same way on both.
#
# SPDX-License-Identifier: GPL-3.0-or-later

faad := $(codec_dir)/upstream/libfaad
codec_src := $(codec_dir)/aac.c $(addprefix $(faad)/,bits.c cfft.c common.c decoder.c drc.c error.c \
	filtbank.c huffman.c is.c mdct.c mp4.c ms.c output.c pns.c pulse.c specrec.c syntax.c tns.c)
codec_includes := codecs/mp4demux $(codec_dir)/upstream/include $(faad)
codec_cflags := -DFIXED_POINT -DLC_ONLY_DECODER -DDISABLE_SBR -DFAAD_PORTABLE_MUL -DMAX_SYNTAX_ELEMENTS=2 \
	 -DHAVE_STDINT_H=1 -DHAVE_STRING_H=1
codec_cflags.$(faad) := -DPACKAGE_VERSION='"2.11.4"' -DNDEBUG -fwrapv -fsigned-char -Wno-undef -Wno-unused-parameter \
	-Wno-unused-function -Wno-unused-variable -Wno-implicit-fallthrough
codec_programs := mp4
codec_vector_deps := codecs/mp4demux/mp4edit.py
