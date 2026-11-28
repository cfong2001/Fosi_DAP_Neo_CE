# codec.mk: what the Makefile builds for the Monkey's Audio codec. PORTING.md
# lists the variables. Paths start at firmware/core1; codec_dir is codecs/ape.
#
# The vectors need an APE encoder, which ffmpeg lacks: the rules below build
# Monkey's Audio's own command-line tool from its pinned SDK (UPSTREAM lists
# the pin) under $(BUILD)/ape. Set APE_SDK_ZIP to a local copy of the archive
# to build without downloading it; its SHA-256 is checked either way.
#
# SPDX-License-Identifier: GPL-3.0-or-later

ape_dir := $(codec_dir)
ape_upstream := $(ape_dir)/upstream

codec_src := $(ape_dir)/ape.c $(addprefix $(ape_upstream)/,decoder.c entropy.c predictor.c \
	filter_16_11.c filter_32_10.c filter_64_11.c filter_256_13.c filter_1280_15.c)
codec_includes := $(ape_upstream)
# libdemac relies on two's-complement wrapping, as Monkey's Audio does. Its x86
# vector math (the host harness) spells inline assembly "asm".
codec_cflags.$(ape_upstream) := -fwrapv -Wno-shadow -Dasm=__asm__
codec_programs := ape

APE_SDK_URL := https://monkeysaudio.com/files/MAC_1343_SDK.zip
APE_SDK_SHA256 := 3fd1c60f994daba536902f30b1bebc2235099c8b8a039d8b37d9d27d4827e0ca
APE_SDK_ZIP ?= $(BUILD)/ape/MAC_1343_SDK.zip
APE_ENCODER := $(BUILD)/ape/mac

$(BUILD)/ape/MAC_1343_SDK.zip:
	@mkdir -p $(@D)
	curl -fsSL --retry 3 -o $@.part $(APE_SDK_URL)
	mv $@.part $@

$(APE_ENCODER): $(APE_SDK_ZIP) $(ape_dir)/codec.mk
	echo "$(APE_SDK_SHA256)  $(APE_SDK_ZIP)" | sha256sum -c --quiet
	rm -rf $(BUILD)/ape/sdk
	$(PYTHON) -c 'import sys, zipfile; zipfile.ZipFile(sys.argv[1]).extractall(sys.argv[2])' \
		$(APE_SDK_ZIP) $(BUILD)/ape/sdk
	cmake -S $(BUILD)/ape/sdk -B $(BUILD)/ape/sdk/build -G 'Unix Makefiles' -DBUILD_SHARED=OFF \
		-DCMAKE_BUILD_TYPE=Release > $(BUILD)/ape/cmake.log
	$(MAKE) -C $(BUILD)/ape/sdk/build macutil > $(BUILD)/ape/build.log
	cp $(BUILD)/ape/sdk/build/mac $@

codec_vector_deps := $(APE_ENCODER)
# The Makefile's VECTOR_DEPS keeps a reference to codec_vector_deps, which the
# next codec clears, so name the prerequisite here as well.
$(BUILD)/vectors/manifest.json: $(APE_ENCODER)
