#!/usr/bin/env python3
"""Writes the JPEG fixtures and Pillow's decode of each, box-filtered to a
96-pixel box (8-bit RGB), for tests/decode.rs. Needs Pillow."""
import io
import math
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


def box(img):
    w, h = img.size
    dw, dh = fit(w, h, MAX)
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
