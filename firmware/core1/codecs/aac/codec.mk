# codec.mk: AAC-LC and HE-AAC v1 and v2 through FAAD2 (codecs/aac/UPSTREAM),
# fixed point, with its SBR and PS decoders.
# PORTING.md lists the variables.
#
# FAAD2 builds with its own options: FIXED_POINT (no FPU on core 1),
# LC_ONLY_DECODER (no Main, LTP, LD or ER), FAAD_PORTABLE_MUL (patch 0001:
# the C multiplies on ARM too, so core 1 and the host agree bit for bit),
# two syntax elements a frame (patch 0002), FAAD_QUIET (patch 0004: PS
# warns on no stderr) and malloc and free renamed to aac.c's, which take
# the stream pool on both builds. -fwrapv defines the signed shifts and
# wrap-around its fixed-point code relies on, and -fsigned-char its char,
# the same way on both. The -Wno flags quiet warnings in the SBR and PS
# sources, among them a maybe-uninitialized in ps_dec.c whose reads sit
# under the same condition as its writes.
#
# SPDX-License-Identifier: GPL-3.0-or-later

faad := $(codec_dir)/upstream/libfaad
codec_src := $(codec_dir)/aac.c $(addprefix $(faad)/,bits.c cfft.c common.c decoder.c drc.c error.c \
	filtbank.c huffman.c is.c mdct.c mp4.c ms.c output.c pns.c pulse.c specrec.c syntax.c tns.c \
	ps_dec.c ps_syntax.c sbr_dct.c sbr_dec.c sbr_e_nf.c sbr_fbt.c sbr_hfadj.c sbr_hfgen.c sbr_huff.c \
	sbr_qmf.c sbr_syntax.c sbr_tf_grid.c)
codec_includes := codecs/mp4demux $(codec_dir)/upstream/include $(faad)
codec_cflags := -DFIXED_POINT -DLC_ONLY_DECODER -DFAAD_PORTABLE_MUL -DMAX_SYNTAX_ELEMENTS=2 \
	 -DHAVE_STDINT_H=1 -DHAVE_STRING_H=1
codec_cflags.$(faad) := -DPACKAGE_VERSION='"2.11.4"' -DNDEBUG -DFAAD_QUIET -Dmalloc=aac_malloc -Dfree=aac_free -fwrapv -fsigned-char -Wno-undef -Wno-unused-parameter \
	-Wno-unused-function -Wno-unused-variable -Wno-implicit-fallthrough \
	-Wno-old-style-declaration -Wno-missing-field-initializers -Wno-type-limits -Wno-maybe-uninitialized
ifeq ($(HAND),1)
codec_cflags.$(faad) += -DFAAD_SBR_THERE=aac_sbr_there
endif
codec_programs := mp4

# The HE-AAC vectors need an HE-AAC encoder, which ffmpeg lacks: the rules
# below build aac-enc, the example encoder of Fraunhofer's fdk-aac, from
# Ubuntu's copy of its 2.0.2 source under $(BUILD)/fdk-aac. Its licence is
# not GPL-compatible: it only makes test files and nothing of it reaches an
# image. Set FDK_AAC_TAR to a local copy to build without downloading; its
# SHA-256 is checked either way.
FDK_AAC_URL := https://archive.ubuntu.com/ubuntu/pool/multiverse/f/fdk-aac/fdk-aac_2.0.2.orig.tar.gz
FDK_AAC_SHA256 := 7812b4f0cf66acda0d0fe4302545339517e702af7674dd04e5fe22a5ade16a90
FDK_AAC_TAR ?= $(BUILD)/fdk-aac/fdk-aac_2.0.2.orig.tar.gz
FDK_AAC_ENCODER := $(BUILD)/fdk-aac/aac-enc

$(BUILD)/fdk-aac/fdk-aac_2.0.2.orig.tar.gz:
	@mkdir -p $(@D)
	curl -fsSL --retry 3 -o $@.part $(FDK_AAC_URL)
	mv $@.part $@

$(FDK_AAC_ENCODER): $(FDK_AAC_TAR) $(codec_dir)/codec.mk
	echo "$(FDK_AAC_SHA256)  $(FDK_AAC_TAR)" | sha256sum -c --quiet
	rm -rf $(BUILD)/fdk-aac/src
	mkdir -p $(BUILD)/fdk-aac/src
	tar -xzf $(FDK_AAC_TAR) -C $(BUILD)/fdk-aac/src --strip-components=1
	cmake -S $(BUILD)/fdk-aac/src -B $(BUILD)/fdk-aac/src/build -G 'Unix Makefiles' -DBUILD_SHARED_LIBS=OFF \
		-DBUILD_PROGRAMS=ON -DCMAKE_BUILD_TYPE=Release > $(BUILD)/fdk-aac/cmake.log
	$(MAKE) -C $(BUILD)/fdk-aac/src/build aac-enc > $(BUILD)/fdk-aac/build.log
	cp $(BUILD)/fdk-aac/src/build/aac-enc $@

codec_vector_deps := codecs/mp4demux/mp4edit.py $(FDK_AAC_ENCODER)
