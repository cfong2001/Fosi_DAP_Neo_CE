#!/usr/bin/env python3
"""Write crates/ui-assets: antialiased fonts and icon masks for crates/ui.

Fonts are Barlow SemiBold (ref/docs/fonts, SIL Open Font License 1.1), the face
CE redrew its list and status fonts in (patches/antialias/README.md), here
kept at 16 coverage levels instead of thresholded to 1 bit. Icons are cut
from CE's resources in release/DP3_V137_CE.img: the v4 transport glyphs and
the redrawn status icons, plus stock resources CE kept (each icon records
which, by comparing the resource with DP3_V137.img). CE baked each icon's
antialiasing as a blend from its ink toward a fixed ground; this projects
every pixel back onto the ink-ground line to recover a coverage mask, so
the firmware can blend the edge into whatever ground it draws on.

Masks and glyphs are 4 bits per pixel, high nibble first, rows padded to a
byte. They go into one blob, data/ui.blob, that tools/pack.py stores in a
reclaimed stock module and the firmware reads at boot, so none of it takes
module 0's code space; src/generated.rs keeps only the face metrics and the
icon boxes. Every input is pinned by SHA-256 and the render depends on the
Pillow version, so a mismatch fails before anything is written. With
--check, fail if any output differs from a fresh render.
"""
import argparse
import hashlib
import struct
import sys
from pathlib import Path

import PIL
from PIL import Image, ImageDraw, ImageFont

FIRMWARE = Path(__file__).resolve().parents[1]
REPO = FIRMWARE / 'ref'
OUT = FIRMWARE / 'crates' / 'ui-assets'
PILLOW = '13.0.0'
SOURCES = {
    'ce': (REPO / 'release' / 'DP3_V137_CE.img',
           '175d4aff14407d7ddab3733fe7a57e25801d2082ca34ce0335af5d813d5f2c87'),
    'stock': (REPO / 'DP3_V137.img',
              'fcc1cd3e35b46f1f8dbcb8da39fcc5eb3f1d469cdfade5e9c6ea3bd71ac6deef'),
    'barlow': (REPO / 'docs' / 'fonts' / 'Barlow-SemiBold.ttf',
               '86577cb32f8abe3673db53ca0f4221e6856751a4f6730c867e00f720f8bb1fc5'),
}
LATIN = [c for c in range(0x20, 0x7F)] + [c for c in range(0xA0, 0x180) if c != 0xAD] + [0x2026, 0x2013, 0x2014, 0x2019, 0x201C, 0x201D, 0x2022, 0x00B7]
LARGE = [ord(c) for c in ' 0123456789:/-.']
# The large titles: only the letters of the fixed screen titles, as the
# blob is read into RAM. A title with any other letter is drawn in BODY.
TITLES = ['Library', 'Music', 'Playlists', 'Favourites', 'Recently added', 'Most played',
          'Artists', 'Albums', 'Genres', 'Folders', 'Settings', 'Equalizer', 'Edit EQ', 'DAC filter',
          'Power Profile', 'Balance', 'Now playing', 'Track info', 'Up next', 'USB', 'USB DAC', 'Songs',
          'Red', 'Orange', 'Yellow', 'Green', 'Teal', 'Blue', 'Violet', 'Pink']
TITLE = sorted({ord(c) for t in TITLES for c in t})
# (name, size, code points): the line height is the face's ascent + descent.
FONTS = [('SMALL', 12, LATIN), ('BODY', 16, LATIN), ('LARGE', 34, LARGE), ('TITLE', 22, TITLE)]

# The city writes the names of songs and artists in it, so its own blob has
# the letters most names are made of, smaller to fit the room, on the same
# line. neo_city::town::Town::sky knows them.
CITY = (20, [ord(c) for c in " !&'(),-./0123456789:?ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz"])

KEY = 0xF800
GREY = 0x4A69  # the ground CE pre-blended its keyed transport edges toward
STATUS = 0x2945  # the status icons' own ground
# (name, resource id, ink, ground, component): component picks one glyph out
# of a strip by left-to-right order of its ink columns; None takes the whole
# resource trimmed to its ink.
ICONS = [
    ('CHEV_LEFT', 155, 0xFFFF, GREY, 0),
    ('PREV', 155, 0xFFFF, GREY, 1),
    ('NEXT', 155, 0xFFFF, GREY, 2),
    ('CHEV_RIGHT', 155, 0xFFFF, GREY, 3),
    ('PLAY', 169, 0xFFFF, GREY, None),
    ('PAUSE', 168, 0xFFFF, GREY, None),
    ('REPEAT', 286, 0xFFFF, GREY, None),
    ('REPEAT_ARROWS', 287, 0xFFFF, GREY, None),
    ('REPEAT_ONE', 288, 0xFFFF, GREY, None),
    ('SHUFFLE', 289, 0xFFFF, GREY, None),
    ('HOLD', 39, 0xF220, STATUS, None),
    ('HEADPHONES', 262, 0xFFFF, STATUS, None),
    ('SLEEP', 266, 0xFFFF, STATUS, None),
    ('BLUETOOTH', 283, 0xDEDB, 0x0000, None),
    ('CARD', 264, 0xFFFF, STATUS, None),
    ('CHEVRON', 130, 0x738E, 0x0000, None),
]


def sha256(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def verify():
    if PIL.__version__ != PILLOW:
        sys.exit(f'need Pillow {PILLOW}, have {PIL.__version__}')
    for name, (path, pinned) in SOURCES.items():
        got = sha256(path)
        if got != pinned:
            sys.exit(f'{path}: sha256 {got}, pinned {pinned}')


def resources(raw):
    """Resource id -> (width, height, stored bytes), located through the
    image header's resource section (offset 0x14C, length 0x150)."""
    start, length = struct.unpack_from('<2I', raw, 0x14C)
    section = raw[start:start + length]
    assert section[:16] == b'ROCK26IMAGERES  '
    count = struct.unpack_from('<I', section, 16)[0]
    out = {}
    for i in range(count):
        w, h, _x, _y, size, offset = struct.unpack_from('<4H2I', section, 0x20 + i * 16)
        out[i] = (w, h, section[offset:offset + size])
    return out


def rgb(word):
    return ((word >> 11) * 255 // 31, ((word >> 5) & 63) * 255 // 63, (word & 31) * 255 // 31)


def coverage(word, ink, ground):
    """Where `word` sits on the line from `ground` to `ink`, 0..1."""
    if word == KEY:
        return 0.0
    p, i, g = rgb(word), rgb(ink), rgb(ground)
    d = [a - b for a, b in zip(i, g)]
    t = sum((a - b) * c for a, b, c in zip(p, g, d)) / sum(c * c for c in d)
    return min(1.0, max(0.0, t))


def pack(levels, w, h):
    """Rows of 4-bit levels, high nibble first, each row padded to a byte."""
    out = bytearray()
    for y in range(h):
        row = levels[y * w:(y + 1) * w] + [0] * (w % 2)
        out += bytes(row[k] << 4 | row[k + 1] for k in range(0, len(row), 2))
    return bytes(out)


def trim(levels, w, h, columns=None):
    xs = [x for y in range(h) for x in range(w) if levels[y * w + x] and (columns is None or x in columns)]
    ys = [y for y in range(h) for x in range(w) if levels[y * w + x] and (columns is None or x in columns)]
    x0, x1, y0, y1 = min(xs), max(xs) + 1, min(ys), max(ys) + 1
    return [levels[y * w + x] for y in range(y0, y1) for x in range(x0, x1)], x1 - x0, y1 - y0


def components(levels, w, h, gap=4):
    """Runs of inked columns, left to right; runs closer than `gap` blank
    columns are one glyph (the bar and triangle of prev)."""
    inked = [x for x in range(w) if any(levels[y * w + x] for y in range(h))]
    runs = [[inked[0]]]
    for x in inked[1:]:
        if x - runs[-1][-1] > gap:
            runs.append([])
        runs[-1].append(x)
    return [set(range(r[0], r[-1] + 1)) for r in runs]


def icons(ce, stock):
    out = []
    for name, rid, ink, ground, part in ICONS:
        w, h, data = ce[rid]
        words = struct.unpack(f'>{w * h}H', data)
        levels = [round(coverage(word, ink, ground) * 15) for word in words]
        columns = components(levels, w, h)[part] if part is not None else None
        levels, w2, h2 = trim(levels, w, h, columns)
        origin = 'stock' if stock[rid][2] == data else 'CE'
        out.append((name, rid, origin, w2, h2, pack(levels, w2, h2)))
    return out


SS = 8  # drawn masks are drawn this many times larger, then averaged down


def drawn(w, h, paint):
    """A w x h coverage mask from `paint(draw)` on a canvas SS times larger."""
    image = Image.new('L', (w * SS, h * SS), 0)
    paint(ImageDraw.Draw(image), SS)
    small = image.resize((w, h), Image.BOX)
    return [(small.getpixel((x, y)) * 15 + 127) // 255 for y in range(h) for x in range(w)]


def tile_now(d, k):
    d.polygon([(3.5 * k, 1.5 * k), (3.5 * k, 10.5 * k), (10.5 * k, 6 * k)], fill=255)


def tile_music(d, k):
    d.ellipse([1 * k, 7.5 * k, 5.5 * k, 11 * k], fill=255)
    d.rectangle([4.5 * k, 1 * k, 5.6 * k, 9 * k], fill=255)
    d.polygon([(4.5 * k, 1 * k), (10.5 * k, 2.5 * k), (10.5 * k, 4.5 * k), (5.6 * k, 3.2 * k)], fill=255)


def block(d, k, x0, y0, x1, y1):
    """Whole pixels x0..x1, y0..y1 (end exclusive), so lines stay crisp."""
    d.rectangle([x0 * k, y0 * k, x1 * k - 1, y1 * k - 1], fill=255)


def tile_lists(d, k):
    for y in (2, 5, 8):
        block(d, k, 1, y, 3, y + 2)
        block(d, k, 4, y, 11, y + 2)


def tile_queue(d, k):
    d.polygon([(1 * k, 1 * k), (1 * k, 5 * k), (4.2 * k, 3 * k)], fill=255)
    block(d, k, 6, 2, 11, 4)
    for y in (6, 9):
        block(d, k, 1, y, 11, y + 2)


def tile_eq(d, k):
    for x, knob in ((2.5, 7), (6, 3), (9.5, 6)):
        d.rectangle([(x - 0.5) * k, 1 * k, (x + 0.5) * k, 11 * k], fill=255)
        d.rounded_rectangle([(x - 1.6) * k, (knob - 1) * k, (x + 1.6) * k, (knob + 1) * k], radius=0.7 * k, fill=255)


def tile_settings(d, k):
    import math
    c = 6 * k
    teeth = []
    for i in range(16):
        a = math.pi * 2 * i / 16
        rad = (5.6 if i % 2 == 0 else 4.3) * k
        for da in (-0.17, 0.17):
            teeth.append((c + rad * math.cos(a + da), c + rad * math.sin(a + da)))
    d.polygon(teeth, fill=255)
    d.ellipse([c - 1.9 * k, c - 1.9 * k, c + 1.9 * k, c + 1.9 * k], fill=0)


def tile_heart(d, k):
    d.ellipse([0.8 * k, 1.6 * k, 6.4 * k, 7.2 * k], fill=255)
    d.ellipse([5.6 * k, 1.6 * k, 11.2 * k, 7.2 * k], fill=255)
    d.polygon([(1.35 * k, 6 * k), (6 * k, 11 * k), (10.65 * k, 6 * k), (6 * k, 4 * k)], fill=255)


def tile_recent(d, k):
    d.ellipse([0.8 * k, 0.8 * k, 11.2 * k, 11.2 * k], fill=255)
    d.line([(6 * k, 3 * k), (6 * k, 6.3 * k), (8.4 * k, 7.8 * k)], fill=0, width=int(1.4 * k), joint='curve')


def tile_most(d, k):
    for x, top in ((1, 7), (5, 4), (9, 1)):
        block(d, k, x, top, x + 2, 11)


def tile_artist(d, k):
    d.ellipse([3.4 * k, 0.8 * k, 8.6 * k, 6 * k], fill=255)
    d.pieslice([1.2 * k, 6.8 * k, 10.8 * k, 16.4 * k], 180, 360, fill=255)


def tile_album(d, k):
    d.ellipse([0.6 * k, 0.6 * k, 11.4 * k, 11.4 * k], fill=255)
    d.ellipse([4.2 * k, 4.2 * k, 7.8 * k, 7.8 * k], fill=0)
    d.ellipse([5.3 * k, 5.3 * k, 6.7 * k, 6.7 * k], fill=255)


def tile_genre(d, k):
    # A label with its hole.
    d.polygon([(0.9 * k, 0.9 * k), (6.2 * k, 0.9 * k), (11.4 * k, 6.1 * k), (6.1 * k, 11.4 * k), (0.9 * k, 6.2 * k)],
              fill=255)
    d.ellipse([2.4 * k, 2.4 * k, 4.6 * k, 4.6 * k], fill=0)


def tile_folder(d, k):
    d.rounded_rectangle([0.7 * k, 1.6 * k, 5.6 * k, 5 * k], radius=k, fill=255)
    d.rounded_rectangle([0.7 * k, 3 * k, 11.3 * k, 10.4 * k], radius=k, fill=255)


def tile_shuffle(d, k):
    # Two paths that cross, each with its arrow.
    for flip in (False, True):
        def at(*points):
            return [(x * k, (12 - y if flip else y) * k) for x, y in points]
        d.line(at((0.6, 2.8), (3, 2.8), (7, 9.2), (9, 9.2)), fill=255, width=int(1.6 * k), joint='curve')
        d.polygon(at((8.6, 6.8), (11.7, 9.2), (8.6, 11.6)), fill=255)


def tile_add(d, k):
    d.rectangle([5.1 * k, 1 * k, 6.9 * k, 11 * k], fill=255)
    d.rectangle([1 * k, 5.1 * k, 11 * k, 6.9 * k], fill=255)


def back(d, k):
    d.line([(5.6 * k, 1 * k), (1.4 * k, 6 * k), (5.6 * k, 11 * k)], fill=255, width=int(1.7 * k), joint='curve')


# The cover's shadow: a box blurred out SHADOW px past the cover, which is
# 144 px with 10 px corners, dropped SHADOW_DROP px. The corner mask covers
# the shadow's corner square out to the cover's straight edge; the edge
# profile is one row of the side, outside to inside.
SHADOW, SHADOW_DROP, SHADOW_R = 12, 4, 10


def shadow_image():
    from PIL import ImageFilter
    big = 144 + 4 * SHADOW
    image = Image.new('L', (big, big), 0)
    o = 2 * SHADOW
    ImageDraw.Draw(image).rounded_rectangle([o, o, o + 143, o + 143], radius=SHADOW_R, fill=255)
    return image.filter(ImageFilter.GaussianBlur(SHADOW / 3)), o


def shadow_corner():
    image, o = shadow_image()
    n = SHADOW + SHADOW_R
    return [(image.getpixel((o - SHADOW + x, o - SHADOW + y)) * 15 + 127) // 255 for y in range(n) for x in range(n)]


def shadow_edge():
    image, o = shadow_image()
    return [(image.getpixel((o - SHADOW + x, o + 72)) * 15 + 127) // 255 for x in range(SHADOW)]


# (name, width, height, what draws it): masks drawn here, not cut from CE.
DRAWN = [
    ('TILE_NOW', 12, 12, tile_now), ('TILE_MUSIC', 12, 12, tile_music),
    ('TILE_LISTS', 12, 12, tile_lists), ('TILE_QUEUE', 12, 12, tile_queue),
    ('TILE_EQ', 12, 12, tile_eq), ('TILE_SETTINGS', 12, 12, tile_settings),
    ('TILE_HEART', 12, 12, tile_heart), ('TILE_RECENT', 12, 12, tile_recent),
    ('TILE_MOST', 12, 12, tile_most), ('TILE_ARTIST', 12, 12, tile_artist),
    ('TILE_ALBUM', 12, 12, tile_album), ('TILE_GENRE', 12, 12, tile_genre),
    ('TILE_FOLDER', 12, 12, tile_folder), ('TILE_SHUFFLE', 12, 12, tile_shuffle),
    ('TILE_ADD', 12, 12, tile_add), ('BACK', 7, 12, back),
]


def font(face, size, codes):
    ttf = ImageFont.truetype(str(face), size)
    ascent, descent = ttf.getmetrics()
    digits = max(round(ttf.getlength(str(d))) for d in range(10))
    glyphs, masks = [], []
    for code in sorted(set(codes)):
        ch = chr(code)
        advance = digits if ch.isdigit() else round(ttf.getlength(ch))
        pad = size
        image = Image.new('L', (advance + 3 * pad, ascent + descent + 2 * pad), 0)
        ImageDraw.Draw(image).text((pad, pad + ascent), ch, fill=255, font=ttf, anchor='ls')
        box = image.getbbox()
        if box is None:
            glyphs.append((code, advance, 0, 0, 0, 0))
            masks.append(b'')
            continue
        x0, y0, x1, y1 = box
        w, h = x1 - x0, y1 - y0
        levels = [(image.getpixel((x, y)) * 15 + 127) // 255 for y in range(y0, y1) for x in range(x0, x1)]
        left = x0 - pad
        if ch.isdigit():
            left = (advance - w) // 2
        glyphs.append((code, advance, left, y0 - pad, w, h))
        masks.append(pack(levels, w, h))
    # A mask found inside another is not stored again: the rows of most
    # letters are the last ones of the same letter with an accent.
    data = b''
    for mask in sorted(masks, key=len, reverse=True):
        if mask not in data:
            data += mask
    return ascent, descent, [(*g, data.index(m)) for g, m in zip(glyphs, masks)], data


# The blob tools/pack.py stores in module 61 and the device reads at boot
# (crates/ui-assets/src/lib.rs has the layout and its parser).
MAGIC = b'NEOUIA01'
VERSION = 2
HEADER = 24
FACE = 16
GLYPH = 10


def blob(faces, icon_data):
    """faces: [(ascent, line_height, glyphs, data)] in SMALL, BODY, LARGE, TITLE order."""
    import zlib
    body = bytearray()
    at = HEADER + FACE * len(faces) + 8
    heads = bytearray()
    for ascent, line_height, glyphs, data in faces:
        table = b''.join(struct.pack('<HBbbBBxH', code, advance, left, top, w, h, offset)
                         for code, advance, left, top, w, h, offset in glyphs)
        glyphs_at = at + len(body)
        body += table
        body += bytes(-len(body) % 4)
        data_at = at + len(body)
        body += data
        body += bytes(-len(body) % 4)
        heads += struct.pack('<BBHIII', ascent, line_height, len(glyphs), glyphs_at, data_at, len(data))
    icons_at = at + len(body)
    body += icon_data
    body += bytes(-len(body) % 4)
    heads += struct.pack('<II', icons_at, len(icon_data))
    out = bytearray(MAGIC + struct.pack('<IIII', VERSION, HEADER + len(heads) + len(body), 0, 0))
    out += heads + body
    struct.pack_into('<I', out, 16, zlib.crc32(out))
    return bytes(out)


def render():
    verify()
    raw = {k: SOURCES[k][0].read_bytes() for k in ('ce', 'stock')}
    ce, stock = resources(raw['ce']), resources(raw['stock'])
    files = {}
    lines = [
        '//! Written by tools/gen_ui_assets.py; do not edit. Sources, by SHA-256:',
        *[f'//! {SOURCES[k][0].relative_to(REPO)} {SOURCES[k][1]}' for k in SOURCES],
        f'//! Rendered with Pillow {PILLOW}.', '',
        'use crate::{Icon, Metrics};', '',
    ]
    faces = []
    for name, size, codes in FONTS:
        ascent, descent, glyphs, data = font(SOURCES['barlow'][0], size, codes)
        assert len(data) < 1 << 16
        faces.append((ascent, ascent + descent, glyphs, data))
        lines += [f'/// Barlow SemiBold {size} px: {len(glyphs)} glyphs, {len(data)} bytes of coverage.',
                  f'pub const {name}: Metrics = Metrics {{ ascent: {ascent}, line_height: {ascent + descent} }};', '']
    icon_data = bytearray()
    for name, rid, origin, w, h, data in icons(ce, stock):
        lines.append(f'/// Resource {rid} ({origin}), {w}x{h}.')
        lines.append(f'pub const {name}: Icon = Icon {{ width: {w}, height: {h}, offset: {len(icon_data)} }};')
        icon_data += data
    n = SHADOW + SHADOW_R
    shapes = [(name, w, h, drawn(w, h, paint)) for name, w, h, paint in DRAWN]
    shapes += [('SHADOW_CORNER', n, n, shadow_corner()), ('SHADOW_EDGE', SHADOW, 1, shadow_edge())]
    for name, w, h, levels in shapes:
        lines.append(f'/// Drawn by tools/gen_ui_assets.py, {w}x{h}.')
        lines.append(f'pub const {name}: Icon = Icon {{ width: {w}, height: {h}, offset: {len(icon_data)} }};')
        icon_data += pack(levels, w, h)
    lines += ['', '/// The cover shadow\'s reach past the cover, its drop, and the cover\'s',
              '/// corner radius it was drawn for.',
              f'pub const SHADOW: u8 = {SHADOW};', f'pub const SHADOW_DROP: u8 = {SHADOW_DROP};',
              f'pub const SHADOW_RADIUS: u8 = {SHADOW_R};']
    files['data/ui.blob'] = blob(faces, bytes(icon_data))
    line, height, _, _ = faces[-1]
    ascent, _, glyphs, data = font(SOURCES['barlow'][0], *CITY)
    lower = [(code, advance, left, top + line - ascent, w, h, offset)
             for code, advance, left, top, w, h, offset in glyphs]
    files['data/city.blob'] = blob([*faces[:-1], (line, height, lower, data)], bytes(icon_data))
    lines += ['/// Bytes of the blob, for the room the device keeps for it.',
              f'pub const BLOB_LEN: usize = {len(files["data/ui.blob"])};',
              '/// And of the one the city has.',
              f'pub const CITY_BLOB_LEN: usize = {len(files["data/city.blob"])};']
    lines.append('')
    files['src/generated.rs'] = '\n'.join(lines).encode()
    return files


def main():
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument('--check', action='store_true')
    files = render()
    if ap.parse_args().check:
        stale = [p for p, data in files.items() if not (OUT / p).exists() or (OUT / p).read_bytes() != data]
        if stale:
            sys.exit(f'stale: {", ".join(stale)} (run tools/gen_ui_assets.py)')
        print('ui-assets up to date')
        return
    for path, data in files.items():
        (OUT / path).parent.mkdir(parents=True, exist_ok=True)
        (OUT / path).write_bytes(data)
    print(f'wrote {len(files)} files to {OUT.relative_to(FIRMWARE)}')


if __name__ == '__main__':
    main()
