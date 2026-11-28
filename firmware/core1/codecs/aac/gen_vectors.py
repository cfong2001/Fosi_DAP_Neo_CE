"""AAC vectors: ffmpeg's aac encoder in MP4, and edits of those files.

harness/gen_vectors.py calls make() for every entry of vectors.json. The
rendering, references and container edits are codecs/mp4demux/mp4edit.py,
which the ALAC vectors share. ffmpeg's encoder primes 1024 samples and its
edit list names them.

SPDX-License-Identifier: GPL-3.0-or-later
"""
import importlib.util
from pathlib import Path

HERE = Path(__file__).resolve().parent
_spec = importlib.util.spec_from_file_location("mp4edit", HERE.parent / "mp4demux" / "mp4edit.py")
mp4edit = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(mp4edit)

VECTORS = mp4edit.Vectors(HERE / "vectors.json", packet_frames=1024, delay=1024)


def explicit_sbr(asc):
    """The AudioSpecificConfig with object type 5 (SBR) in place of LC."""
    return bytes([5 << 3 | asc[0] & 7]) + asc[1:]


def make(kind, item, ctx):
    """Return (input bytes, expected PCM bytes) for one vectors.json entry."""
    if item.get("edit") == "he_aac":
        data = ctx.base(item["base"])[0]
        at, length = mp4edit.esds_config(data)
        return data[:at] + explicit_sbr(data[at:at + length]) + data[at + length:], b""
    return VECTORS.make(kind, item, ctx)
