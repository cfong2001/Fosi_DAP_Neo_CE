"""Vorbis vectors: ffmpeg renders the bases with the arguments vectors.json gives
(bitrate, frame size, page duration), and codecs/ogg/oggvectors.py makes the
container edits (damaged pages, chains, cuts) and the invalid files.

SPDX-License-Identifier: GPL-3.0-or-later
"""
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "ogg"))
import oggvectors  # noqa: E402


def make(kind, item, ctx):
    return oggvectors.make(kind, item, ctx)
