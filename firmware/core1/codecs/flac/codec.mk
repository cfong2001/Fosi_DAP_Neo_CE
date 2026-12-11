# codec.mk: the FLAC decoder (written for this firmware from RFC 9639, no
# vendored source). PORTING.md lists the variables.
#
# SPDX-License-Identifier: GPL-3.0-or-later

codec_src := $(codec_dir)/flac.c
# The decoder is the whole program: favour speed over size in its own source.
codec_cflags := -O2
codec_programs := flac
