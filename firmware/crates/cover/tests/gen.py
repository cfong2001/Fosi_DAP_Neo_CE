#!/usr/bin/env python3
"""Writes the JPEG fixtures and Pillow's decode of each, box-filtered to a
96-pixel box (8-bit RGB), for tests/decode.rs; and progressive ones, each
with Pillow's decode box-filtered to the size the decoder gives it in
focus mode's 190-pixel box with a 190 x 190 output. Needs Pillow."""
import io
import math
import random
from pathlib import Path

from PIL import Image

OUT = Path(__file__).resolve().parent / 'data'
MAX = 96


def picture(w, h):
    img = Image.new('RGB', (w, h))
    px = img.load()
    for y in range(h):
        for x in range(w):
            r = int(255 * x / max(1, w - 1))
            g = int(255 * y / max(1, h - 1))
            d = math.hypot(x - w * 0.6, y - h * 0.4)
            b = 230 if d < min(w, h) * 0.25 else int(80 + 60 * math.sin(x / 7.0))
            px[x, y] = (r, g, b)
    return img


def fit(w, h, m):
    if w <= m and h <= m:
        return w, h
    if w >= h:
        return m, max(1, h * m // w)
    return max(1, w * m // h), m


def box(img, size=None):
    w, h = img.size
    dw, dh = size or fit(w, h, MAX)
    px = img.convert('RGB').load()
    sums = [[[0, 0, 0, 0] for _ in range(dw)] for _ in range(dh)]
    for y in range(h):
        for x in range(w):
            s = sums[y * dh // h][x * dw // w]
            for i, v in enumerate(px[x, y]):
                s[i] += v
            s[3] += 1
    out = bytearray()
    for row in sums:
        for r, g, b, n in row:
            out += bytes(((r + n // 2) // n, (g + n // 2) // n, (b + n // 2) // n))
    return dw, dh, bytes(out)


CASES = [
    # name, size, mode, Pillow save options
    ('q420_restart', (300, 300), 'RGB', dict(quality=85, subsampling=2, restart_marker_blocks=4)),
    ('q444_small', (64, 40), 'RGB', dict(quality=90, subsampling=0)),
    ('q422_wide', (400, 250), 'RGB', dict(quality=80, subsampling=1)),
    ('gray', (50, 70), 'L', dict(quality=90)),
    ('large', (800, 800), 'RGB', dict(quality=60, subsampling=2)),
]

for name, (w, h), mode, opts in CASES:
    img = picture(w, h).convert(mode)
    buf = io.BytesIO()
    try:
        img.save(buf, 'JPEG', **opts)
    except TypeError:
        opts.pop('restart_marker_blocks', None)
        img.save(buf, 'JPEG', **opts)
    data = buf.getvalue()
    (OUT / f'{name}.jpg').write_bytes(data)
    dw, dh, ref = box(Image.open(io.BytesIO(data)))
    (OUT / f'{name}.ref').write_bytes(dw.to_bytes(2, 'little') + dh.to_bytes(2, 'little') + ref)
    print(name, len(data), dw, dh)
buf = io.BytesIO()
picture(64, 64).save(buf, 'JPEG', progressive=True)
(OUT / 'progressive.jpg').write_bytes(buf.getvalue())

# name, size, mode, Pillow save options, the decoder's output in a
# 190-pixel box: every coefficient kept (8 x 8), the lowest 4 x 4 kept,
# or the first scan's DC at an eighth.
PROGRESSIVE = [
    ('p420_100', (100, 100), 'RGB', dict(quality=85, subsampling=2), (100, 100)),
    ('p420_300', (300, 300), 'RGB', dict(quality=85, subsampling=2), (150, 150)),
    ('p444_200', (200, 150), 'RGB', dict(quality=90, subsampling=0), (100, 75)),
    ('pgray_120', (120, 90), 'L', dict(quality=90), (120, 90)),
    ('p420_1000', (1000, 1000), 'RGB', dict(quality=75, subsampling=2), (125, 125)),
]
for name, (w, h), mode, opts, size in PROGRESSIVE:
    buf = io.BytesIO()
    picture(w, h).convert(mode).save(buf, 'JPEG', progressive=True, **opts)
    data = buf.getvalue()
    (OUT / f'{name}.jpg').write_bytes(data)
    dw, dh, ref = box(Image.open(io.BytesIO(data)), size)
    (OUT / f'{name}.ref').write_bytes(dw.to_bytes(2, 'little') + dh.to_bytes(2, 'little') + ref)
    print(name, len(data), dw, dh)

# Files Pillow does not write, built a bit at a time. Their reference pixels
# (.old) are the decoder's own as of commit 823c0ed, before its hot loops
# were rewritten: width and height, then RGB565, all little endian, at most
# 96 and at most 5 on a side (the second takes each block's DC alone).


def huffman(tc_th, length, values):
    """A DHT segment with every code `length` bits long, and the codes."""
    counts = bytes(len(values) if n == length else 0 for n in range(1, 17))
    body = bytes([tc_th]) + counts + bytes(values)
    seg = b'\xff\xc4' + (len(body) + 2).to_bytes(2, 'big') + body
    return seg, {v: format(i, f'0{length}b') for i, v in enumerate(values)}


def jpeg(w, h, sampling, tables, bits):
    dqt = b'\xff\xdb\x00\x43\x00' + bytes([8] * 64)
    n = len(sampling)
    sof = b'\xff\xc0' + (8 + 3 * n).to_bytes(2, 'big') + b'\x08'
    sof += h.to_bytes(2, 'big') + w.to_bytes(2, 'big') + bytes([n])
    sof += b''.join(bytes([i + 1, x << 4 | y, 0]) for i, (x, y) in enumerate(sampling))
    sos = b'\xff\xda' + (6 + 2 * n).to_bytes(2, 'big') + bytes([n])
    sos += b''.join(bytes([i + 1, 0]) for i in range(n)) + b'\x00\x3f\x00'
    bits += '1' * (-len(bits) % 8)
    scan = bytes(int(bits[i:i + 8], 2) for i in range(0, len(bits), 8))
    scan = scan.replace(b'\xff', b'\xff\x00')
    return b'\xff\xd8' + dqt + sof + tables + sos + scan + b'\xff\xd9'


def thin_luma(w, h, sampling):
    """Luma sampled less often than chroma, with random coefficients."""
    rng = random.Random(1)
    dc_seg, dc = huffman(0x00, 4, range(9))
    ac_seg, ac = huffman(0x10, 3, [0x00, 0x01, 0x02, 0x03, 0x11, 0x21, 0xF0])

    def value(v):
        size = abs(v).bit_length()
        return size, format(v if v >= 0 else v + (1 << size) - 1, f'0{size}b') if size else ''

    hmax, vmax = (max(s[i] for s in sampling) for i in (0, 1))
    bits, last = '', [0] * len(sampling)
    for _ in range(math.ceil(w / (8 * hmax)) * math.ceil(h / (8 * vmax))):
        for c, (x, y) in enumerate(sampling):
            for _ in range(x * y):
                level = rng.randrange(-60, 61)
                size, extra = value(level - last[c])
                last[c] = level
                bits += dc[size] + extra
                for _ in range(6):
                    size, extra = value(rng.choice([-7, -3, -2, -1, 1, 2, 3, 7]))
                    run = rng.choice([0, 0, 0, 1, 2]) if size == 1 else 0
                    bits += ac[run << 4 | size] + extra
                bits += ac[0x00]
    return jpeg(w, h, sampling, dc_seg + ac_seg, bits)


def all_ones():
    """Tables that give the code of all ones a meaning, and a gray block
    whose scan is nothing but ones."""
    dc_seg, dc = huffman(0x00, 1, [0, 4])
    ac_seg, ac = huffman(0x10, 1, [0x00, 0x01])
    bits = dc[4] + '1111' + (ac[0x01] + '1') * 63
    return jpeg(8, 8, [(1, 1)], dc_seg + ac_seg, bits)


for name, data in [
    ('luma_h1v1', thin_luma(40, 24, [(1, 1), (2, 2), (2, 2)])),
    ('luma_h1v2', thin_luma(40, 24, [(1, 2), (2, 1), (2, 2)])),
    ('all_ones', all_ones()),
]:
    (OUT / f'{name}.jpg').write_bytes(data)
