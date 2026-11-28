"""WAV vectors: the chunk edits of codecs/wav/vectors.json.

harness/gen_vectors.py calls make() for every entry. Entries without an
"edit" are rendered by ffmpeg as usual. An edit rewrites a base file's RIFF
chunks and derives its reference from the base reference.

SPDX-License-Identifier: GPL-3.0-or-later
"""
import hashlib
import struct


def chunks(data):
    """Split a RIFF WAVE file into [(id, payload)]."""
    assert data[:4] == b"RIFF" and data[8:12] == b"WAVE"
    out, at = [], 12
    while at + 8 <= len(data):
        cid, size = data[at:at + 4], struct.unpack_from("<I", data, at + 4)[0]
        out.append((cid, data[at + 8:at + 8 + size]))
        at += 8 + size + (size & 1)
    return out


def riff(parts, riff_size=None):
    body = b"WAVE"
    for cid, payload in parts:
        body += cid + struct.pack("<I", len(payload)) + payload + b"\0" * (len(payload) & 1)
    return b"RIFF" + struct.pack("<I", len(body) if riff_size is None else riff_size) + body


def part(parts, cid):
    return next(payload for c, payload in parts if c == cid)


def extensible(fmt):
    tag, channels, rate, byte_rate, align, bits = struct.unpack_from("<HHIIHH", fmt)
    guid = bytes.fromhex("0100000000001000800000aa00389b71")
    mask = 0x4 if channels == 1 else 0x3
    return struct.pack("<HHIIHHHHI", 0xFFFE, channels, rate, byte_rate, align, bits, 22, bits, mask) + guid


def edit(name, base_wav, base_ref):
    """Return (wav bytes, expected PCM bytes) for an edit of a base vector."""
    parts = chunks(base_wav) if base_wav else []
    fmt = part(parts, b"fmt ") if parts else b""
    data = part(parts, b"data") if parts else b""
    others = [p for p in parts if p[0] not in (b"fmt ", b"data")]
    if name == "junk_odd_chunk":
        return riff([(b"fmt ", fmt), (b"junk", b"abc"), *others, (b"data", data)]), base_ref
    if name == "fmt_after_data":
        return riff([(b"data", data), *others, (b"fmt ", fmt)]), base_ref
    if name == "trailing_chunk":
        return riff([(b"fmt ", fmt), (b"data", data), (b"LIST", b"INFOISFT\x05\0\0\0test\0")]), base_ref
    if name == "streaming_size":
        wav = bytearray(riff([(b"fmt ", fmt), (b"data", data)], riff_size=0xFFFFFFFF))
        struct.pack_into("<I", wav, wav.index(b"data") + 4, 0xFFFFFFFF)
        return bytes(wav), base_ref
    if name == "truncated":
        align = struct.unpack_from("<H", fmt, 12)[0]
        keep = 1000 * align + 5
        wav = riff([(b"fmt ", fmt), (b"data", data)])
        return wav[:wav.index(b"data") + 8 + keep], base_ref[:1000 * align]
    if name == "extensible":
        return riff([(b"fmt ", extensible(fmt)), (b"data", data)]), base_ref
    if name == "empty_data":
        return riff([(b"fmt ", fmt), (b"data", b"")]), b""
    if name == "no_data":
        return riff([(b"fmt ", fmt)]), b""
    if name == "short_fmt":
        return riff([(b"fmt ", fmt[:14]), (b"data", data)]), b""
    if name == "not_riff":
        return hashlib.sha256(b"not riff").digest() * 32, b""
    if name == "empty_file":
        return b"", b""
    raise SystemExit(f"unknown edit {name}")


def make(kind, item, ctx):
    """Return (input bytes, expected PCM bytes) for one vectors.json entry."""
    if "edit" not in item:
        return ctx.default(kind, item)
    base_wav, base_ref, _ = ctx.base(item["base"]) if "base" in item else (b"", b"", None)
    return edit(item["edit"], base_wav, base_ref if kind == "edit" else b"")
