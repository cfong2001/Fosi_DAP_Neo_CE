#!/usr/bin/env python3
"""Write crates/ui-sim/review/readme.png, the screen grid in the top README,
and shelf.png, the row in release/shelf/README.md.

Each panel is a simulator golden, the same pixels test_ui.py matches on the
emulated panel, scaled 2x with nearest-neighbour. Run after
`cargo run -p neo-ui-sim`.
"""
from pathlib import Path

from PIL import Image

FIRMWARE = Path(__file__).resolve().parents[1]
GOLDENS = FIRMWARE / 'crates' / 'ui-sim' / 'goldens'
OUT = FIRMWARE / 'crates' / 'ui-sim' / 'review'
SHEETS = {
    'readme': [
        ['np_ember', 'np_tide', 'lyrics_first', 'lock_playing'],
        ['dev_home', 'browse_root', 'eq_bands', 'self_check'],
    ],
    'shelf': [['shelf', 'shelf_low_tide', 'shelf_running', 'shelf_album']],
}
SCALE, GAP, BG = 2, 24, (14, 17, 23)
W, H = 240 * SCALE, 320 * SCALE


def write(name, rows):
    cols = max(len(r) for r in rows)
    sheet = Image.new('RGB', (GAP + cols * (W + GAP), GAP + len(rows) * (H + GAP)), BG)
    for y, row in enumerate(rows):
        for x, golden in enumerate(row):
            panel = Image.open(GOLDENS / f'{golden}.png').convert('RGB')
            panel = panel.resize((W, H), Image.NEAREST)
            sheet.paste(panel, (GAP + x * (W + GAP), GAP + y * (H + GAP)))
    sheet.save(OUT / f'{name}.png', optimize=True)
    print((OUT / f'{name}.png').relative_to(FIRMWARE))


def main():
    for name, rows in SHEETS.items():
        write(name, rows)


if __name__ == '__main__':
    main()
