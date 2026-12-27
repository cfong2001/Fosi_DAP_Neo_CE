"""MP3 vectors: encoder options, references from ffmpeg's float decoders,
container edits and a Layer I stream.

harness/gen_vectors.py calls make() for every entry of codecs/mp3/vectors.json.

- A base entry is rendered from its aevalsrc expression with its ffmpeg
  encoder ("codec", libmp3lame or mp2) and that encoder's options ("args").
  Entries with "codec": "layer1" are built here instead (no ffmpeg encoder
  writes Layer I): fixed tones in a few subbands, quantized and packed into
  frames; their "expr" only gives the channel count.
- Every reference is ffmpeg's decode with its floating-point decoder for the
  layer (mp1float, mp2float, mp3float). ffmpeg picks its 16-bit fixed-point
  decoders for Layers I and II by default, which are not accurate enough to
  judge a 24-bit decoder.
- An edit rewrites a base file (see edit()). Its reference is ffmpeg's
  decode of the edited file, except for free format, which ffmpeg cannot
  decode: that stream carries the base's frames bit for bit, so its
  reference is the base's.

SPDX-License-Identifier: GPL-3.0-or-later
"""
import hashlib
import math
import struct

FLOAT_DECODERS = {1: "mp1float", 2: "mp2float", 3: "mp3float"}
LAYER_OF_CODEC = {"libmp3lame": 3, "mp2": 2, "layer1": 1}

BITRATES = {  # kbit/s by (MPEG-1, layer)
    (True, 1): [0, 32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448],
    (True, 2): [0, 32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384],
    (True, 3): [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320],
    (False, 1): [0, 32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256],
    (False, 2): [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160],
    (False, 3): [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160],
}
RATES = {3: [44100, 48000, 32000], 2: [22050, 24000, 16000], 0: [11025, 12000, 8000]}


def id3v2_size(data):
    if data[:3] != b"ID3":
        return 0
    return 10 + (data[6] << 21 | data[7] << 14 | data[8] << 7 | data[9])


def frame_length(header):
    version, layer = header >> 19 & 3, 4 - (header >> 17 & 3)
    mpeg1 = version == 3
    kbps = BITRATES[(mpeg1, layer)][header >> 12 & 15]
    rate = RATES[version][header >> 10 & 3]
    pad = header >> 9 & 1
    if layer == 1:
        return (12000 * kbps // rate + pad) * 4
    return (144000 if mpeg1 or layer != 3 else 72000) * kbps // rate + pad


def frames(data):
    """[(offset, length)] of the MPEG frames after the ID3v2 tag, in order."""
    out, at = [], id3v2_size(data)
    while at + 4 <= len(data) and data[at] == 0xFF and data[at + 1] & 0xE0 == 0xE0:
        length = frame_length(struct.unpack_from(">I", data, at)[0])
        out.append((at, length))
        at += length
    return out


def syncsafe(n):
    return bytes([n >> 21 & 0x7F, n >> 14 & 0x7F, n >> 7 & 0x7F, n & 0x7F])


def tags(data):
    """The base with a real ID3v2 tag (a title, then padding) for ffmpeg's
    empty one, and an APEv2 tag and an ID3v1 tag at the end."""
    title = b"\x03mp3 vector\x00"
    frame = b"TIT2" + syncsafe(len(title)) + b"\x00\x00" + title
    body = frame + b"\x00" * 300
    id3v2 = b"ID3\x04\x00\x00" + syncsafe(len(body)) + body
    item = b"\x05\x00\x00\x00\x00\x00\x00\x00Title\x00vecto"
    def ape(flags):
        return b"APETAGEX" + struct.pack("<IIII", 2000, 32 + len(item), 1, flags) + b"\x00" * 8
    apev2 = ape(0xA0000000) + item + ape(0x80000000)
    id3v1 = b"TAG" + b"mp3 vector".ljust(30, b"\x00") + b"\x00" * 94 + b"\xff"
    return id3v2 + data[id3v2_size(data):] + apev2 + id3v1


def edit(name, item, data):
    """Return the edited file for one edit of a base MP3 file."""
    fs = frames(data)
    if name == "freeformat":
        out = bytearray(data)
        for at, _ in fs:
            out[at + 2] &= 0x0F  # bitrate index 0: free format, same frame sizes
        return bytes(out)
    if name == "truncate":
        at, _ = fs[item["frame"]]
        return data[:at + item["keep"]]
    if name == "tags":
        return tags(data)
    if name == "no_xing":
        at, length = fs[0]
        return data[:at] + data[at + length:]
    if name == "vbri":
        at, length = fs[0]
        audio = fs[1:]
        payload = b"VBRI" + struct.pack(">HHHII", 1, 1105, 75, sum(n for _, n in audio) + length, len(audio))
        payload += struct.pack(">HHHH", 0, 1, 2, 1)  # an empty table of contents
        vbri = data[at:at + 4] + b"\x00" * 32 + payload
        return data[:at] + vbri.ljust(length, b"\x00") + data[at + length:]
    raise SystemExit(f"mp3: unknown edit {name}")


def layer1(item):
    """A Layer I stream: tones in four subbands, MPEG-1, 48 kHz, 256 kbit/s."""
    channels = item["expr"].count("|") + 1
    rate, kbps = item["rate"], 256
    assert rate == 48000 and item["frames"] % 384 == 0
    header = 0xFFE00000 | 3 << 19 | 3 << 17 | 1 << 16 | 8 << 12 | 1 << 10 | (0 if channels == 2 else 3) << 6
    length = 12000 * kbps // rate * 4
    alloc = {1: 7, 2: 7, 4: 5, 7: 3}  # subband: allocation (bits per sample - 1)
    scale = {1: 6, 2: 9, 4: 12, 7: 20}
    out = b""
    for f in range(item["frames"] // 384):
        bits = []

        def put(value, n):
            bits.extend((value >> (n - 1 - i)) & 1 for i in range(n))
        put(header, 32)
        for sb in range(32):
            for ch in range(channels):
                put(alloc.get(sb, 0), 4)
        for sb in sorted(alloc):
            for ch in range(channels):
                put(scale[sb] + ch, 6)
        for s in range(12):
            slot = f * 12 + s
            for sb in sorted(alloc):
                nb = alloc[sb] + 1
                for ch in range(channels):
                    x = 0.9 * math.sin(2 * math.pi * slot * (sb + 1) / 97 + ch)
                    put(round((x + 1) / 2 * (2 ** nb - 2)), nb)
        bits.extend([0] * (length * 8 - len(bits)))
        out += bytes(int("".join(map(str, bits[i:i + 8])), 2) for i in range(0, len(bits), 8))
    return out


def render(item, ctx):
    path = ctx.path(item)
    source = f"aevalsrc=exprs='{item['expr']}':s={item['rate']}"
    ctx.ffmpeg("-f", "lavfi", "-i", source, "-af", f"atrim=end_sample={item['frames']}", "-c:a", item["codec"],
               *item.get("args", []), "-bitexact", "-f", item["format"], str(path))
    return path.read_bytes()


def reference(item, data, layer, bits, ctx):
    """ffmpeg's float decode of data, written where the manifest expects it."""
    path = ctx.path(item)
    path.write_bytes(data)
    ref = ctx.out / f"{item['name']}.ref"
    raw = f"s{bits}le"
    ctx.ffmpeg("-c:a", FLOAT_DECODERS[layer], "-i", str(path), "-f", raw, "-c:a", f"pcm_{raw}", str(ref))
    return ref.read_bytes()


def make(kind, item, ctx):
    """Return (input bytes, expected PCM bytes) for one vectors.json entry."""
    if kind == "invalid":
        if item["edit"] == "empty":
            return b"", b""
        if item["edit"] == "noise":
            return b"".join(hashlib.sha256(b"mp3 noise %d" % i).digest() for i in range(256)), b""
        if item["edit"] == "id3_only":
            return b"ID3\x03\x00\x00" + syncsafe(500) + b"\x00" * 500, b""
        if item["edit"] == "wav":
            return ctx.default(kind, {k: v for k, v in item.items() if k != "edit"})[0], b""
        raise SystemExit(f"mp3: unknown invalid entry {item['edit']}")
    if kind == "base":
        layer = LAYER_OF_CODEC[item["codec"]]
        data = layer1(item) if layer == 1 else render(item, ctx)
        return data, reference(item, data, layer, item["bits"], ctx)
    data, ref, fmt = ctx.base(item["base"])
    edited = edit(item["edit"], item, data)
    if item["edit"] == "freeformat":
        return edited, ref
    at, _ = frames(data)[0]
    return edited, reference(item, edited, 4 - (data[at + 1] >> 1 & 3), fmt["bits"], ctx)
