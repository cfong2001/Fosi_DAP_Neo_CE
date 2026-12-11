#!/usr/bin/env python3
"""Write crates/ui-sim/review/readme.png, the screen grid in the top README.

Each panel is a simulator golden, the same pixels test_ui.py matches on the
emulated panel, scaled 2x with nearest-neighbour. Run after
`cargo run -p neo-ui-sim`.
"""
from pathlib import Path

from PIL import Image

FIRMWARE = Path(__file__).resolve().parents[1]
GOLDENS = FIRMWARE / 'crates' / 'ui-sim' / 'goldens'
OUT = FIRMWARE / 'crates' / 'ui-sim' / 'review' / 'readme.png'
ROWS = [
    ['np_ember', 'np_tide', 'lyrics_first', 'lock_playing'],
    ['dev_home', 'browse_root', 'eq_bands', 'self_check'],
]
SCALE, GAP, BG = 2, 24, (14, 17, 23)
W, H = 240 * SCALE, 320 * SCALE


def main():
    cols = max(len(r) for r in ROWS)
    sheet = Image.new('RGB', (GAP + cols * (W + GAP), GAP + len(ROWS) * (H + GAP)), BG)
    for y, row in enumerate(ROWS):
        for x, name in enumerate(row):
            panel = Image.open(GOLDENS / f'{name}.png').convert('RGB')
            panel = panel.resize((W, H), Image.NEAREST)
            sheet.paste(panel, (GAP + x * (W + GAP), GAP + y * (H + GAP)))
    sheet.save(OUT, optimize=True)
    print(OUT.relative_to(FIRMWARE))


if __name__ == '__main__':
    main()
