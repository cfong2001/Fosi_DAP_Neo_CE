#!/usr/bin/env python3
"""Write crates/ui-sim/review/sheet.png: the simulator's goldens beside CE's
renders in ref/media/, with the differences this firmware chose.

CE's panels are cropped from the README figures and scaled to the panel's
240 x 320 pixels (player.png and lockscreen.png are drawn at 2x and 3x;
menus.png sets rows only). Run after `cargo run -p neo-ui-sim`.
"""
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

FIRMWARE = Path(__file__).resolve().parents[1]
REPO = FIRMWARE / 'ref'
GOLDENS = FIRMWARE / 'crates' / 'ui-sim' / 'goldens'
OUT = FIRMWARE / 'crates' / 'ui-sim' / 'review' / 'sheet.png'
FONTS = REPO / 'docs' / 'fonts'
BG, FG, DIM = (14, 17, 23), (235, 235, 235), (150, 155, 165)

# (title, [(label, CE crop or None, golden or None)], notes)
ROWS = [
    ('Now Playing', [
        ('CE', ('player.png', (528, 12, 1008, 652)), None),
        ('new', None, 'np_ember'),
        ('new, paused', None, 'np_paused'),
        ('new, title scrolling', None, 'np_title_scrolling'),
    ], [
        'Text is Barlow SemiBold with 16 grey levels (CE: 1-bit Font B). Times keep CE\'s MM:SS above the bar.',
        'Bar spans 200 px (CE 148 px); colours are neo-theater\'s inverse columns, the knob an antialiased disc.',
        'Badge fits its label and sits on the image corner, also for non-square covers (CE: fixed 56x20 tile).',
        'Cover: area-averaged scaling, CE\'s 20% contrast, antialiased radius-10 corners (CE: stepped mask).',
        'Transport shows the action (pause while playing; CE shows the state). Clock added to the status row.',
        'Title scroll: 1.5 s dwell, 30 px/s, 1.5 s dwell at the end (CE: one character per 0.5 s).',
    ]),
    ('Theater mode', [
        ('CE', ('theater.png', (16, 12, 256, 332)), None),
        ('new', None, 'np_ember'),
        ('CE', ('theater.png', (272, 12, 512, 332)), None),
        ('new', None, 'np_tide'),
        ('CE', ('theater.png', (528, 12, 768, 332)), None),
        ('new', None, 'np_prism'),
    ], [
        'Grounds and bar colours come from neo-theater, the port CE\'s builds were tested against: the same',
        'algorithm, so grounds match CE\'s within the covers\' differences (these covers are redrawn, not CE\'s).',
        'Transport glyphs are CE\'s v4 sprites with their baked grey fringe turned back into coverage, so',
        'they blend into each cover\'s ground instead of carrying a grey outline.',
    ]),
    ('Theater, light theme and no art', [
        ('CE', ('theater.png', (784, 12, 1024, 332)), None),
        ('new', None, 'np_tide_light'),
        ('CE', ('theater.png', (1040, 12, 1280, 332)), None),
        ('new', None, 'np_noart'),
        ('new, light', None, 'np_noart_light'),
        ('new, CJK title', None, 'np_cjk'),
    ], [
        'No-art tile: antialiased 2 px outline and a filled note (CE: stepped outline, outline note).',
        'Scripts Barlow lacks fall back to stock\'s 1-bit Font B through the GlyphSource trait, then to a box.',
    ]),
    ('Menus and lists', [
        ('CE menu', ('menus.png', (520, 44, 1000, 612)), None),
        ('new', None, 'settings'),
        ('CE file list', ('menus.png', (1520, 44, 2000, 612)), None),
        ('new', None, 'browse_kind_of_blue'),
        ('new', None, 'browse_root'),
        ('new', None, 'browse_scripts'),
    ], [
        'Stock\'s geometry stays: a 40 px title band and seven 40 px rows. Selection is a rounded pill (CE: full-width',
        'band); settings show their value; folders carry stock\'s chevron; a scrollbar appears past seven rows.',
        'Rows use the title tag, else the file name with extension, sorted by neo-core\'s natural order, folders first.',
        'The selected row scrolls when too long; the rest end in an ellipsis. Status icons sit in the title band.',
    ]),
    ('Lock screen and focus mode', [
        ('CE lock (top 64 rows)', ('lockscreen.png', (768, 12, 1488, 204)), None),
        ('new', None, 'lock_playing'),
        ('new, light', None, 'lock_light'),
        ('new, idle', None, 'lock_idle'),
        ('new focus', None, 'focus_hidden'),
        ('new focus, no art', None, 'focus_noart'),
    ], [
        'Lock: the whole screen on the player\'s ground: padlock, elapsed time in 34 px, total, title, artist',
        '(CE: title and time over the stock hold band). Power toggles the lock; other keys do nothing.',
        'Focus: CE\'s geometry (190 px cover at (25, 8)), hides after 5 s; the first press or wheel turn only',
        'wakes (CE: the wheel counted as activity but could not wake).',
    ]),
    ('New screens (no CE counterpart on the device)', [
        ('EQ, AutoEQ', None, 'eq_autoeq_preview'),
        ('DAC filter', None, 'dac_filter_set'),
        ('Power Profile', None, 'power_profile'),
        ('Bluetooth hold', None, 'bt_hold'),
        ('Bluetooth toast', None, 'bt_toast_on'),
        ('Track info', None, 'track_info'),
        ('Playlists', None, 'playlists'),
    ], [
        'EQ: 31-band preview of the preset under the cursor; AutoEQ presets carry their fit error (CE: build time).',
        'DAC filter: all five CS43198 filters (CE: one, chosen at build time). Power Profile marks the matching',
        'preset or reports Custom. Holding Power shows a meter to the long press, then a toast (CE: no feedback).',
        'Track info keeps CE\'s seven rows; playlists show neo-playlist\'s resolved and missing counts.',
    ]),
]

W, H, GAP = 240, 320, 16


def panel(crop, golden):
    if golden:
        return Image.open(GOLDENS / f'{golden}.png').convert('RGB')
    name, box = crop
    image = Image.open(REPO / 'media' / name).convert('RGB').crop(box)
    scale = W / image.width
    return image.resize((W, round(image.height * scale)), Image.LANCZOS)


def main():
    title = ImageFont.truetype(str(FONTS / 'Barlow-SemiBold.ttf'), 22)
    label = ImageFont.truetype(str(FONTS / 'Barlow-SemiBold.ttf'), 15)
    note = ImageFont.truetype(str(FONTS / 'Barlow-Regular.ttf'), 15)
    width = 24 * 2 + 7 * W + 6 * GAP
    rows = []
    for name, cells, notes in ROWS:
        h = 40 + 22 + H + 12 + 20 * len(notes) + 24
        rows.append((name, cells, notes, h))
    sheet = Image.new('RGB', (width, 60 + sum(r[3] for r in rows)), BG)
    d = ImageDraw.Draw(sheet)
    d.text((24, 18), 'neo-ui simulator goldens beside CE\'s renders (ref/media/), 1:1 panel pixels', font=title, fill=FG)
    y = 60
    for name, cells, notes, h in rows:
        d.text((24, y + 8), name, font=title, fill=FG)
        for i, (text, crop, golden) in enumerate(cells):
            x = 24 + i * (W + GAP)
            d.text((x, y + 40), text, font=label, fill=DIM if golden else (255, 170, 90))
            sheet.paste(panel(crop, golden), (x, y + 62))
        ny = y + 62 + H + 12
        for line in notes:
            d.text((24, ny), line, font=note, fill=DIM)
            ny += 20
        y += h
    OUT.parent.mkdir(exist_ok=True)
    sheet.save(OUT, optimize=True)
    print(f'wrote {OUT.relative_to(FIRMWARE)} ({sheet.width}x{sheet.height})')


if __name__ == '__main__':
    main()
