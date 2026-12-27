# codec.mk: WMA v1 and v2 in ASF through Rockbox's libwma (codecs/wma/UPSTREAM).
# wma.c holds the ASF demuxer and the glue. compat/ stands in for the Rockbox
# headers the vendored files include. PORTING.md lists the variables.
#
# libwma's own sources build with ROCKBOX defined (codec-library tables and
# quiet logging) and neither CPU_ARM nor CPU_COLDFIRE, so their C arithmetic
# runs on core 1 and the host alike. -fwrapv defines the signed wrap-around
# its fixed-point code relies on, the same way on both. Its VLC builder's
# qsort is wma.c's wma_qsort: core 1 has no libc.
#
# SPDX-License-Identifier: GPL-3.0-or-later

wma_up := $(codec_dir)/upstream
codec_src := $(codec_dir)/wma.c $(addprefix $(wma_up)/libwma/,wmadeci.c wmafixed.c) \
	$(addprefix $(wma_up)/lib/,ffmpeg_bitstream.c fft-ffmpeg.c mdct.c mdct_lookup.c)
codec_includes := $(codec_dir)/compat $(wma_up)/lib $(wma_up)/libwma
wma_vendor_cflags := -DROCKBOX -Dqsort=wma_qsort -fwrapv -Wno-undef -Wno-shadow -Wno-unused-parameter -Wno-unused-function \
	-Wno-unused-variable -Wno-unused-but-set-variable -Wno-sign-compare -Wno-missing-prototypes \
	-Wno-strict-prototypes -Wno-cast-align -Wno-implicit-fallthrough -Wno-pointer-sign
codec_cflags.$(wma_up)/libwma := $(wma_vendor_cflags)
codec_cflags.$(wma_up)/lib := $(wma_vendor_cflags)
codec_programs := wma
