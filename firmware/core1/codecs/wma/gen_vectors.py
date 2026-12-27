"""WMA vectors: ffmpeg's wmav1 and wmav2 encoders in ASF, and edits of those
files through codecs/wma/asf.py.

A base renders `source_frames` of its signal at its bitrate; its reference is
ffmpeg's s24le decode, which holds `frames` frames: ffmpeg's encoder writes
one superframe per 2048 (or 1024, 512) input samples, padding the last, and
its decoder drops the first two frames' output and plays the overlap half
at the end. An edit's reference is ffmpeg's decode of the edited file; edits
that only move bytes between packets must give the base's reference.

SPDX-License-Identifier: GPL-3.0-or-later
"""
import struct
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import asf  # noqa: E402

# Edits that rearrange packets only: their decode must equal the base's.
SAME_AUDIO = {"single_payload", "compressed", "other_stream", "preroll"}


def render(item, ctx, path):
    source = f"aevalsrc=exprs='{item['expr']}':s={item['rate']}"
    ctx.ffmpeg("-f", "lavfi", "-i", source, "-af", f"atrim=end_sample={item['source_frames']}",
               "-c:a", item["codec"], "-b:a", item["bitrate"], "-bitexact", "-f", "asf", str(path))
    return path.read_bytes()


def edit(item, data):
    kind = item["edit"]
    header, packet_size, objects = asf.read(data)
    if kind == "single_payload":
        return asf.write(header, item["packet_size"], objects, multiple=False, error_correction=False)
    if kind == "compressed":
        return asf.write(header, packet_size, objects, compressed=True)
    if kind == "other_stream":
        # Stream 2 (not declared in the header) between every audio object.
        mixed = []
        for i, (stream, pts, body) in enumerate(objects):
            mixed += [(stream, pts, body), (2, pts, bytes((i * 7 + j) & 0xFF for j in range(300)))]
        return asf.write(header, packet_size, mixed)
    if kind == "preroll":
        moved = [(stream, pts + item["preroll"], body) for stream, pts, body in objects]
        return asf.write(header, packet_size, moved, preroll=item["preroll"])
    if kind == "truncated":
        return data[:item["keep"]]
    raise SystemExit(f"wma: unknown edit {kind}")


def invalid(item, data):
    kind = item["edit"]
    out = bytearray(data)
    sp = asf.stream_properties(out)
    wave = sp + 78
    if kind == "codec":
        struct.pack_into("<H", out, wave, item["codec_id"])
    elif kind == "channels":
        struct.pack_into("<H", out, wave + 2, item["channels"])
    elif kind == "encrypted":
        struct.pack_into("<H", out, sp + 72, struct.unpack_from("<H", out, sp + 72)[0] | 0x8000)
    elif kind == "spread":
        assert out[sp + 40:sp + 56] == asf.AUDIO_SPREAD
        out[wave + struct.unpack_from("<I", out, sp + 64)[0]] = item["span"]
    elif kind == "video":
        out[sp + 24:sp + 40] = asf.VIDEO_MEDIA
    elif kind == "not_asf":
        out[0:16] = bytes(16)
    elif kind == "cut_header":
        out = out[:item["keep"]]
    else:
        raise SystemExit(f"wma: unknown invalid edit {kind}")
    return bytes(out)


def make(kind, item, ctx):
    path = ctx.path(item)
    if kind == "base":
        data = render(item, ctx, path)
        return data, ctx.reference(item, path)
    base_data, base_ref, _ = ctx.base(item["base"])
    data = edit(item, base_data) if kind == "edit" else invalid(item, base_data)
    path.write_bytes(data)
    if kind == "invalid":
        return data, b""
    ref = ctx.reference({**item, "bits": 24}, path)
    if item["edit"] in SAME_AUDIO and ref != base_ref:
        raise SystemExit(f"{item['name']}: ffmpeg decodes it unlike {item['base']}")
    return data, ref
