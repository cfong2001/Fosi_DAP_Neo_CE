# codec.mk: what the Makefile builds for the MP3 codec (libmad, MPEG-1, 2 and
# 2.5 Layers I, II and III). PORTING.md lists the variables. Paths start at
# firmware/core1; codec_dir is codecs/mp3.
#
# libmad runs with FPM_64BIT: every product is a 64-bit multiply rounded to
# 28 fraction bits (OPT_ACCURACY), the same C on core 1 and on the host, so
# both harnesses compute identical samples. FPM_ARM would be faster on core 1
# but has no bit-identical host twin.
#
# SPDX-License-Identifier: GPL-3.0-or-later

mp3_libmad := $(codec_dir)/upstream
mp3_include := $(BUILD)/codecs/mp3/include

codec_src := $(codec_dir)/mp3.c \
	$(addprefix $(mp3_libmad)/src/,bit.c frame.c huffman.c layer12.c layer3.c stream.c synth.c timer.c)
codec_includes := $(mp3_include) $(mp3_libmad)/src
codec_cflags := -DFPM_64BIT -DOPT_ACCURACY -DNDEBUG -DHAVE_LIMITS_H
codec_cflags.$(mp3_libmad)/src := -Wno-shadow -Wno-cast-align -Wno-missing-prototypes -Wno-strict-prototypes \
	-Wno-sign-compare -Wno-unused-parameter -Wno-implicit-fallthrough
codec_programs := mp3

# mad.h is generated from include/mad.h.in the way libmad's CMake build does,
# with every FPM_* left to the -D above.
$(mp3_include)/mad.h: $(mp3_libmad)/include/mad.h.in codecs/mp3/codec.mk
	@mkdir -p $(@D)
	sed -e 's|^#cmakedefine \(.*\)|/* #undef \1 */|' -e 's|@SIZEOF_INT@|4|' \
		-e 's|@CMAKE_PROJECT_VERSION_MAJOR@|0|' -e 's|@CMAKE_PROJECT_VERSION_MINOR@|16|' \
		-e 's|@CMAKE_PROJECT_VERSION_PATCH@|5|' -e 's|@MAD_VERSION_EXTRA@||' $< > $@

$(patsubst %.c,$(BUILD)/target/%.o,$(codec_src)) $(patsubst %.c,$(BUILD)/host/obj/%.o,$(codec_src)): \
	$(mp3_include)/mad.h
