# codec.mk: what the Makefile builds for the WAV codec. PORTING.md lists the
# variables. Paths start at firmware/core1; codec_dir is codecs/wav.
#
# SPDX-License-Identifier: GPL-3.0-or-later

codec_src := $(codec_dir)/wav.c
codec_programs := wav
