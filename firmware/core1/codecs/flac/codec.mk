# codec.mk: the FLAC decoder (written for this firmware from RFC 9639, no
# vendored source). PORTING.md lists the variables.
#
# SPDX-License-Identifier: GPL-3.0-or-later

codec_src := $(codec_dir)/flac.c
codec_programs := flac
