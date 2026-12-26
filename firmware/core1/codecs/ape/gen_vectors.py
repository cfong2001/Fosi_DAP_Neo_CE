"""Monkey's Audio vectors: encode with Monkey's Audio, check against ffmpeg.

harness/gen_vectors.py calls make() for every entry of codecs/ape/vectors.json.
ffmpeg has no APE encoder. A base renders its signal to WAV with ffmpeg
("codec" is the PCM format of that WAV) and encodes it with Monkey's Audio's
own tool at compression "level"; codecs/ape/codec.mk builds the tool as
$(BUILD)/ape/mac. The reference is ffmpeg's decode of the APE file, which
must equal the WAV's samples, since the codec is lossless. An entry with
"ffmpeg_differs" names a case where ffmpeg's decode does not: there the
reference is the WAV's samples, and ffmpeg must still differ, so that a
fixed ffmpeg shows up here. An edit rewrites a base file; an invalid entry
is a file the decoder must refuse.

SPDX-License-Identifier: GPL-3.0-or-later
"""
import hashlib
import struct
import subprocess

DESCRIPTOR = 52


def encode(item, ctx):
    """Render the entry's signal and encode it at its level. Returns the APE path."""
    wav = ctx.out / f"{item['name']}.src.wav"
    ctx.render({**item, "format": "wav"}, wav)
    ape = ctx.out / f"{item['name']}.ape"
    subprocess.run([str(ctx.build / "ape" / "mac"), str(wav), str(ape), f"-c{item['level']}"],
                   check=True, capture_output=True)
    return wav, ape


def header(data):
    """(descriptor length, header length, blocks per frame, seek table) of an APE file."""
    dlen, hlen, stlen = struct.unpack_from("<III", data, 8)
    bpf = struct.unpack_from("<I", data, dlen + 4)[0]
    table = struct.unpack_from(f"<{stlen // 4}I", data, dlen + hlen)
    return dlen, hlen, bpf, table


def id3v2(size):
    """An ID3v2.4 tag holding one TXXX frame, `size` bytes of tag body."""
    body = b"TXXX" + struct.pack(">I", size - 10) + b"\0\0" + b"\3" + b"x" * (size - 11)
    synchsafe = bytes((size >> s) & 0x7F for s in (21, 14, 7, 0))
    return b"ID3\4\0\0" + synchsafe + body


def apev2_tag():
    """An APEv2 footer-only tag with one item, as taggers append it."""
    item = struct.pack("<II", 4, 0) + b"Name\0test"
    footer = b"APETAGEX" + struct.pack("<IIII", 2000, len(item) + 32, 1, 0) + b"\0" * 8
    return item + footer


def edit(item, ctx):
    kind = item["edit"]
    if kind == "not_ape":
        return hashlib.sha256(b"not ape").digest() * 32, b""
    if kind == "empty_file":
        return b"", b""
    data, ref, fmt = ctx.base(item["base"])
    frame = fmt["channels"] * fmt["bits"] // 8
    if kind == "truncated":
        # Cut inside frame `keep_frames`: the frames before it play.
        _, _, bpf, table = header(data)
        keep = item["keep_frames"]
        return data[:table[keep] + 1000], ref[:keep * bpf * frame]
    if kind == "id3v2":
        return id3v2(item["tag_bytes"]) + data, ref
    if kind == "apev2_tag":
        return data + apev2_tag(), ref
    if kind == "version_3970":
        bad = bytearray(data)
        struct.pack_into("<H", bad, 4, 3970)
        return bytes(bad), b""
    if kind == "short_header":
        return data[:DESCRIPTOR + 10], b""
    if kind == "no_seek_table":
        bad = bytearray(data)
        struct.pack_into("<I", bad, 16, 0)
        return bytes(bad), b""
    raise SystemExit(f"ape: unknown edit {kind}")


def make(kind, item, ctx):
    """Return (input bytes, expected PCM bytes) for one vectors.json entry."""
    if "edit" in item:
        return edit(item, ctx)
    wav, ape = encode(item, ctx)
    data = ape.read_bytes()
    if kind == "invalid":
        return data, b""
    source = ctx.reference(item, wav)
    decoded = ctx.reference(item, ape)
    wav.unlink()
    if "ffmpeg_differs" not in item and decoded != source:
        raise SystemExit(f"{item['name']}: ffmpeg's decode differs from the encoded samples")
    if "ffmpeg_differs" in item and decoded == source:
        raise SystemExit(f"{item['name']}: ffmpeg now decodes it right; drop ffmpeg_differs")
    return data, source
