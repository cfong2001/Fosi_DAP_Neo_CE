# codec.mk: the DSD (DSF and DSDIFF) to PCM converter, written for this
# firmware; no vendored source. design_filters.py writes dsd_filters.h.
# PORTING.md lists the variables.
#
# SPDX-License-Identifier: GPL-3.0-or-later

codec_src := $(codec_dir)/dsd.c
# The filter loops are the whole program: favour speed over size.
codec_cflags := -O2
codec_programs := dsd
