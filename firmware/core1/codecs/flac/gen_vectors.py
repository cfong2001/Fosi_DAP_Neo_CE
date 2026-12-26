"""FLAC vectors for harness/gen_vectors.py.

Every reference is ffmpeg's own decode of the file. Base vectors are
rendered by ffmpeg's FLAC encoder with the entry's extra "args". Entries
with "encode" are written by the small FLAC encoder below instead, to reach
what ffmpeg never writes: variable block sizes, 12 and 20-bit samples, rate
codes in the frame header, escaped and 5-bit Rice partitions, wasted bits
and every stereo mode within one stream. Edits rewrite a base file's
metadata (ID3 tags, a large PICTURE, a SEEKTABLE) and keep its reference.

SPDX-License-Identifier: GPL-3.0-or-later
"""
import hashlib
import random
import struct

# ---- ffmpeg ----


def render_ffmpeg(item, ctx):
    path = ctx.path(item)
    source = f"aevalsrc=exprs='{item['expr']}':s={item['rate']}"
    ctx.ffmpeg("-f", "lavfi", "-i", source, "-af", f"atrim=end_sample={item['frames']}", "-c:a", "flac",
               "-bitexact", *item.get("args", []), "-f", "flac", str(path))
    return path.read_bytes()


# ---- metadata ----


def split(data):
    """(bytes before fLaC, [(type, payload)], frame bytes) of a FLAC file."""
    start = data.index(b"fLaC")
    at, blocks = start + 4, []
    while True:
        head = data[at]
        size = int.from_bytes(data[at + 1:at + 4], "big")
        blocks.append((head & 0x7F, data[at + 4:at + 4 + size]))
        at += 4 + size
        if head & 0x80:
            return data[:start], blocks, data[at:]


def join(blocks, frames, prefix=b""):
    out = bytearray(prefix + b"fLaC")
    for i, (kind, payload) in enumerate(blocks):
        out += bytes([kind | (0x80 if i == len(blocks) - 1 else 0)]) + len(payload).to_bytes(3, "big") + payload
    return bytes(out + frames)


def crc8(data):
    crc = 0
    for byte in data:
        crc ^= byte
        for _ in range(8):
            crc = (crc << 1 ^ (0x07 if crc & 0x80 else 0)) & 0xFF
    return crc


def crc16(data):
    crc = 0
    for byte in data:
        crc ^= byte << 8
        for _ in range(8):
            crc = (crc << 1 ^ (0x8005 if crc & 0x8000 else 0)) & 0xFFFF
    return crc


def frame_starts(frames, block):
    """Offsets and first samples of the frames of a fixed-blocksize stream:
    sync, header CRC-8 and consecutive frame numbers."""
    out, at, number = [], 0, 0
    while True:
        at = frames.find(b"\xff\xf8", at)
        if at < 0:
            return out
        coded = frames[at + 4]
        extra = 0 if coded < 0x80 else next(n for n in range(1, 7) if not coded << (n + 1) & 0x80)
        value = coded if not extra else coded & (0x3F >> extra)
        for byte in frames[at + 5:at + 5 + extra]:
            value = value << 6 | (byte & 0x3F)
        end = at + 5 + extra + {6: 1, 7: 2}.get(frames[at + 2] >> 4, 0) + {12: 1, 13: 2, 14: 2}.get(
            frames[at + 2] & 15, 0)
        if value == number and crc8(frames[at:end]) == frames[end]:
            out.append((at, number * block))
            number += 1
        at += 1


def seektable(blocks, frames):
    info = blocks[0][1]
    block = struct.unpack(">H", info[2:4])[0]
    starts = frame_starts(frames, block)
    points = b"".join(struct.pack(">QQH", sample, offset, block) for offset, sample in starts[::3])
    return points + struct.pack(">QQH", 0xFFFFFFFFFFFFFFFF, 0, 0)


def id3v2(text):
    frame = b"TIT2" + struct.pack(">I", len(text) + 1)[:4] + b"\0\0" + b"\x03" + text
    body = frame + b"\0" * 300
    size = len(body)
    syncsafe = bytes([size >> 21 & 0x7F, size >> 14 & 0x7F, size >> 7 & 0x7F, size & 0x7F])
    return b"ID3\x04\x00\x10" + syncsafe + body + b"3DI\x04\x00\x10" + syncsafe


def picture(size):
    rng = random.Random(6)
    image = b"\xff\xd8\xff\xe0" + bytes(rng.getrandbits(8) for _ in range(size)) + b"\xff\xd9"
    mime, description = b"image/jpeg", b"cover"
    return (struct.pack(">II", 3, len(mime)) + mime + struct.pack(">I", len(description)) + description +
            struct.pack(">IIIII", 1000, 1000, 24, 0, len(image)) + image)


def edit(name, data, ref):
    prefix, blocks, frames = split(data) if data else (b"", [], b"")
    if name == "id3":
        tail = b"TAG" + b"title".ljust(30, b"\0") + b"\0" * 95
        return id3v2(b"FLAC behind ID3") + join(blocks, frames) + tail, ref
    if name == "picture":
        return join([blocks[0], (6, picture(300000)), (1, b"\0" * 20000), *blocks[1:]], frames), ref
    if name == "seektable":
        return join([blocks[0], (3, seektable(blocks, frames)), *blocks[1:]], frames), ref
    if name == "big_block":
        info = bytearray(blocks[0][1])
        info[2:4] = struct.pack(">H", 32768)
        return join([(0, bytes(info)), *blocks[1:]], frames), b""
    if name == "no_streaminfo":
        return join([(1, b"\0" * 16), *blocks], frames), b""
    if name == "truncated_meta":
        whole = join([blocks[0], (6, picture(5000)), *blocks[1:]], frames)
        return whole[:3000], b""
    if name == "not_flac":
        return hashlib.sha256(b"not flac").digest() * 32, b""
    if name == "empty":
        return b"", b""
    raise SystemExit(f"flac: unknown edit {name}")


# ---- a small encoder for what ffmpeg never writes ----


class Bits:
    def __init__(self):
        self.value, self.count = 0, 0

    def put(self, n, v):
        self.value = self.value << n | (v & ((1 << n) - 1))
        self.count += n

    def unary(self, q):
        self.put(q + 1, 1)

    def align(self):
        self.put(-self.count % 8, 0)

    def bytes(self):
        assert self.count % 8 == 0
        return self.value.to_bytes(self.count // 8, "big")


def coded_number(n):
    if n < 0x80:
        return bytes([n])
    for extra in range(1, 7):
        if n < 1 << (6 + 5 * extra):
            break
    tail = [0x80 | (n >> 6 * i & 0x3F) for i in range(extra)][::-1]
    lead = (0xFF << (7 - extra)) & 0xFF | n >> 6 * extra
    return bytes([lead, *tail])


def rice_bits(values, k):
    return sum(((v << 1 ^ v >> 63) >> k) + 1 + k for v in values)


def residual(bits, res, order, block, method, escape_every):
    """Partitioned Rice: method 0 or 1, some partitions escaped to raw."""
    part_order = 2 if block % 4 == 0 and block // 4 >= order else 0
    bits.put(2, method)
    bits.put(4, part_order)
    per, at = block >> part_order, 0
    escape_code = 15 if method == 0 else 31
    for p in range(1 << part_order):
        n = per - (order if p == 0 else 0)
        values = res[at:at + n]
        at += n
        if escape_every and p % escape_every == 0:
            raw = max((abs(v) * 2 for v in values), default=0).bit_length() if values else 0
            raw = min(max(raw, 1 if any(values) else 0), 31)
            bits.put(4 + method, escape_code)
            bits.put(5, raw)
            for v in values:
                bits.put(raw, v)
            continue
        k = min(range(escape_code), key=lambda k: rice_bits(values, k))
        bits.put(4 + method, k)
        for v in values:
            u = v << 1 if v >= 0 else (-v << 1) - 1
            bits.unary(u >> k)
            bits.put(k, u)


FIXED = [[], [1], [2, -1], [3, -3, 1], [4, -6, 4, -1]]


def subframe(bits, samples, bps, choice):
    kind, order, wasted, method, escape = choice
    if wasted and all(s % (1 << wasted) == 0 for s in samples):
        samples = [s >> wasted for s in samples]
    else:
        wasted = 0
    width = bps - wasted
    if len(samples) <= order:
        kind, order = "verbatim", 0
    if kind == "constant" and len(set(samples)) == 1:
        head = 0
    elif kind == "verbatim":
        head = 1
    else:
        head = 8 + order
    bits.put(1, 0)
    bits.put(6, head)
    bits.put(1, 1 if wasted else 0)
    if wasted:
        bits.unary(wasted - 1)
    if head == 0:
        bits.put(width, samples[0])
    elif head == 1:
        for s in samples:
            bits.put(width, s)
    else:
        for s in samples[:order]:
            bits.put(width, s)
        res = [samples[i] - sum(c * samples[i - 1 - j] for j, c in enumerate(FIXED[order]))
               for i in range(order, len(samples))]
        residual(bits, res, order, len(samples), method, escape)


SIZE_CODES = {8: 1, 12: 2, 16: 4, 20: 5, 24: 6}
BLOCK_CODES = {192: 1, 576: 2, 1152: 3, 2304: 4, 4608: 5, 256: 8, 512: 9, 1024: 10, 2048: 11, 4096: 12}


def encode(channels, rate, bps, spec):
    """A FLAC file with the block sizes in spec["blocks"] (cycled), variable
    blocking, the frame-header rate code spec["rate_code"] and subframe kinds
    and stereo modes cycling frame by frame."""
    total = len(channels[0])
    sizes, at = [], 0
    while at < total:
        size = min(spec["blocks"][len(sizes) % len(spec["blocks"])], total - at)
        sizes.append(size)
        at += size
    kinds = [("fixed", 2, 0, 0, 0), ("fixed", 1, 4, 1, 2), ("verbatim", 0, 0, 0, 0), ("fixed", 3, 0, 1, 1),
             ("fixed", 4, 2, 0, 3), ("constant", 0, 0, 0, 0), ("fixed", 0, 0, 0, 0)]
    frames, at = bytearray(), 0
    for index, size in enumerate(sizes):
        block = [c[at:at + size] for c in channels]
        assign = index % 4 + 7 if len(channels) == 2 else 0
        assign = 1 if assign == 7 else assign
        if assign == 8:
            block = [block[0], [a - b for a, b in zip(*block)]]
        elif assign == 9:
            block = [[a - b for a, b in zip(*block)], block[1]]
        elif assign == 10:
            block = [[(a + b) >> 1 for a, b in zip(*block)], [a - b for a, b in zip(*block)]]
        head = Bits()
        head.put(16, 0xFFF9)
        block_code = BLOCK_CODES.get(size, 6 if size <= 256 else 7)
        head.put(4, block_code)
        head.put(4, spec["rate_code"])
        head.put(4, assign)
        head.put(3, SIZE_CODES[bps])
        head.put(1, 0)
        data = head.bytes() + coded_number(at)
        if block_code == 6:
            data += bytes([size - 1])
        elif block_code == 7:
            data += struct.pack(">H", size - 1)
        if spec["rate_code"] == 12:
            data += bytes([rate // 1000])
        elif spec["rate_code"] == 13:
            data += struct.pack(">H", rate)
        elif spec["rate_code"] == 14:
            data += struct.pack(">H", rate // 10)
        data += bytes([crc8(data)])
        body = Bits()
        for ch, samples in enumerate(block):
            side = (assign == 8 and ch == 1) or (assign == 9 and ch == 0) or (assign == 10 and ch == 1)
            subframe(body, samples, bps + side, kinds[(index + ch) % len(kinds)])
        body.align()
        data += body.bytes()
        frames += data + struct.pack(">H", crc16(data))
        at += size
    info = struct.pack(">HH", min(sizes), max(sizes)) + b"\0" * 6
    info += ((rate << 44) | ((len(channels) - 1) << 41) | ((bps - 1) << 36) | total).to_bytes(8, "big")
    return join([(0, info + b"\0" * 16)], bytes(frames))


def render_own(item, ctx):
    spec = item["encode"]
    source = 16 if spec["bps"] <= 16 else 24
    wav = ctx.render({**item, "codec": f"pcm_s{source}le", "format": "wav"}, ctx.out / f"{item['name']}.src.wav")
    (ctx.out / f"{item['name']}.src.wav").unlink()
    data = wav[wav.index(b"data") + 8:]
    width, count = source // 8, item["expr"].count("|") + 1
    samples = [int.from_bytes(data[i:i + width], "little", signed=True) >> (source - spec["bps"])
               for i in range(0, len(data) - len(data) % width, width)]
    channels = [samples[c::count] for c in range(count)]
    return encode(channels, item["rate"], spec["bps"], spec)


def make(kind, item, ctx):
    if "edit" in item:
        data, ref, _ = ctx.base(item["base"]) if "base" in item else (b"", b"", None)
        return edit(item["edit"], data, ref if kind == "edit" else b"")
    data = render_own(item, ctx) if "encode" in item else render_ffmpeg(item, ctx)
    path = ctx.path(item)
    path.write_bytes(data)
    return data, ctx.reference(item, path) if kind == "base" else b""
