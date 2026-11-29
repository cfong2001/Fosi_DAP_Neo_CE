# codec.mk: the MP4 demuxer the AAC and ALAC codecs share, in the mp4 and alac
# programs. It registers no codec of its own. PORTING.md lists the variables.
#
# SPDX-License-Identifier: GPL-3.0-or-later

codec_src := $(codec_dir)/mp4demux.c
codec_programs := mp4 alac
