"""ALAC vectors: ffmpeg's alac encoder in MP4, and edits of those files.

harness/gen_vectors.py calls make() for every entry of vectors.json. The
rendering, references and container edits are codecs/mp4demux/mp4edit.py,
which the AAC vectors share. ffmpeg's ALAC has no priming, and its packets
hold 4096 frames.

SPDX-License-Identifier: GPL-3.0-or-later
"""
import importlib.util
import struct
from pathlib import Path

HERE = Path(__file__).resolve().parent
_spec = importlib.util.spec_from_file_location("mp4edit", HERE.parent / "mp4demux" / "mp4edit.py")
mp4edit = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(mp4edit)

VECTORS = mp4edit.Vectors(HERE / "vectors.json", packet_frames=4096, delay=0)

# The 'alac' box inside the sample entry: size 36, type, version and flags,
# then the 24-byte ALACSpecificConfig. Offsets are from its size field.
COOKIE_BOX = b"\x00\x00\x00\x24alac"
COOKIE = {"frame_length": (12, ">I"), "bit_depth": (17, ">B"), "channels": (21, ">B")}


def make(kind, item, ctx):
    """Return (input bytes, expected PCM bytes) for one vectors.json entry."""
    if item.get("edit") == "cookie":
        offset, form = COOKIE[item["field"]]
        data = ctx.base(item["base"])[0]
        return mp4edit.patch(data, COOKIE_BOX, offset, struct.pack(form, item["value"])), b""
    if item.get("edit") == "short_cookie":
        data = ctx.base(item["base"])[0]
        return mp4edit.patch(data, COOKIE_BOX, 0, struct.pack(">I", 20)), b""
    return VECTORS.make(kind, item, ctx)
