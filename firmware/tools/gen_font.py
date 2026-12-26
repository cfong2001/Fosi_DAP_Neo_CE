#!/usr/bin/env python3
"""Write crates/hal/src/font.rs: printable ASCII as 1-bit 8x16 cells.

The glyphs are Barlow Condensed SemiBold (ref/docs/fonts, SIL Open Font License
1.1, ref/docs/fonts/OFL.txt), the typeface CE's site and redrawn Font B use,
rendered at 15 px and thresholded at half coverage. Each glyph is 16 rows
of one byte, bit 7 the leftmost pixel. With --check, fail if the file
differs from a fresh render (the render depends on the Pillow version;
this file was written with Pillow 13.0.0).
"""
import argparse
import sys
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

FIRMWARE = Path(__file__).resolve().parents[1]
FACE = FIRMWARE / 'ref' / 'docs' / 'fonts' / 'BarlowCondensed-SemiBold.ttf'
OUT = FIRMWARE / 'crates' / 'hal' / 'src' / 'font.rs'
WIDTH, HEIGHT, SIZE, BASELINE = 8, 16, 15, 12


def glyph(font, ch):
    image = Image.new('L', (WIDTH * 2, HEIGHT), 0)
    draw = ImageDraw.Draw(image)
    width = draw.textlength(ch, font=font)
    x = max(0, round((WIDTH - width) / 2))
    draw.text((x, BASELINE), ch, fill=255, font=font, anchor='ls')
    rows = []
    for y in range(HEIGHT):
        bits = 0
        for col in range(WIDTH):
            bits = bits << 1 | (image.getpixel((col, y)) >= 128)
        rows.append(bits)
    return rows


def render():
    font = ImageFont.truetype(str(FACE), SIZE)
    lines = ['//! Printable ASCII as 1-bit 8x16 cells, written by tools/gen_font.py from',
             '//! Barlow Condensed SemiBold (SIL Open Font License 1.1, ref/docs/fonts/OFL.txt).',
             '//! Do not edit.', '',
             f'pub const WIDTH: u16 = {WIDTH};', f'pub const HEIGHT: u16 = {HEIGHT};',
             '/// The first code point in [`GLYPHS`].', 'pub const FIRST: u8 = 0x20;', '',
             '/// One glyph per code point from [`FIRST`] to 0x7E: rows top to bottom,',
             '/// bit 7 the leftmost pixel.', '#[rustfmt::skip]',
             f'pub const GLYPHS: [[u8; {HEIGHT}]; 95] = [']
    for code in range(0x20, 0x7F):
        rows = ', '.join(f'0x{r:02X}' for r in glyph(font, chr(code)))
        lines.append(f'    [{rows}], // {chr(code)!r}')
    lines.append('];')
    return '\n'.join(lines) + '\n'


def main():
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument('--check', action='store_true')
    text = render()
    if ap.parse_args().check:
        if OUT.read_text() != text:
            sys.exit(f'{OUT} is stale; rerun tools/gen_font.py')
        print('font: current')
        return
    OUT.write_text(text)
    print(f'{OUT}: 95 glyphs')


if __name__ == '__main__':
    main()
