#!/usr/bin/env python3
"""Write crates/ui-sim/review/motion.webp, the moving screens in the top README.

Each panel runs a script through `neo-ui-sim`, the firmware's own interface
code, and takes a frame every FRAME_MS. The player draws at up to 60 frames
a second, this shows 50. The simulator plays no sound, so the
spectrum's levels are made up here (`spectrum`).

Usage: python3 firmware/tools/readme_motion.py (needs Pillow; about a minute)
"""
import math
import subprocess
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

FIRMWARE = Path(__file__).resolve().parents[1]
OUT = FIRMWARE / 'crates' / 'ui-sim' / 'review' / 'motion.webp'
FONT = FIRMWARE / 'ref' / 'docs' / 'fonts' / 'Barlow-SemiBold.ttf'
FRAME_MS, FRAMES, WORKERS = 20, 255, 4
W, H, GAP, CAPTION, COLS = 240, 320, 16, 34, 3
BG, INK = (14, 17, 23), (226, 230, 238)
START_MS = 72_000


def spectrum(t):
    beat = max(0, 1 - (t % 480) / 300)
    levels = []
    for i in range(24):
        sway = 0.55 + 0.3 * math.sin(t / 170 + i * 0.9) + 0.25 * math.sin(t / 97 - i * 1.7)
        level = 205 * math.exp(-i / 11) * sway + 90 * beat * math.exp(-i / 4)
        levels.append(max(4, min(255, int(level))))
    return ' '.join(map(str, levels))


def press(button, t):
    return [(t, f'down {button}'), (t + 60, f'up {button}')]


def turn(t, detents, gap, way=1):
    return [(t + i * gap, f'wheel {way}') for i in range(detents)]


BASE = ['motion on', 'battery 72', 'clock 9:41']
SEEKS = [1000, 1600, 2200, 2800, 3400]
# caption, setup, timed commands
CLIPS = [
    ('The cover opens the player', BASE + ['focus off', 'play 0'],
     press('ok', 500) + [(1800, 'down ok'), (1900, 'down power'), (2700, 'up power'),
                         (2720, 'up ok'), (3900, 'down ok'), (4700, 'up ok')]),
    ('Pages slide, lists glide', BASE,
     turn(400, 1, 1) + press('ok', 800) + turn(1500, 8, 110) + turn(2600, 3, 110, -1)
     + press('ok', 3200) + press('back', 4300)),
    ('A skip, its cover and colours', BASE + ['focus off', 'play 1', 'press ok', 'wait 900'],
     press('volup', 600) + [(1700, 'play 0'), (3400, 'play 2')]),
    ('Focus mode and its spectrum', BASE + ['focus on', 'play 0', 'press ok', 'wait 5600'],
     [(3300, 'wheel 1')]),
    ('The lock screen drops in', BASE + ['play 1', 'press ok', 'wait 900'],
     press('power', 400) + press('power', 4300)),
    ('Hold OK, tap Vol+ to seek', BASE + ['focus off', 'play 0', 'press ok', 'wait 900'],
     [(750, 'down ok')] + [e for t in SEEKS for e in press('volup', t)] + [(4000, 'up ok')]),
]


def script(name, setup, events):
    lines, events = list(setup), sorted(events)
    # The seeks step 10 s, and 30 s from the fourth in a row.
    skips = [(t, 30_000 if n >= 3 else 10_000) for n, t in enumerate(SEEKS)]
    for f in range(FRAMES):
        t, spent = f * FRAME_MS, 0
        while events and events[0][0] <= t:
            command = events.pop(0)[1]
            lines.append(command)
            # These rest 20 ms, which come out of the frame.
            spent += 20 if command.split()[0] in ('down', 'up', 'wheel') else 0
        skipped = sum(ms for at, ms in skips if at <= t) if 'seek' in name else 0
        lines += [f'elapsed-ms {START_MS + t + skipped}', f'spectrum {spectrum(t)}',
                  f'wait {max(0, FRAME_MS - spent)}', f'shot {f:03}']
    return '\n'.join(lines) + '\n'


def render(sim, folder, clip):
    n, (name, setup, events) = clip
    source, out = folder / f'{n}.txt', folder / str(n)
    source.write_text(script(name, setup, events))
    subprocess.run([sim, '--out', out, source], check=True, stdout=subprocess.DEVNULL)
    return [Image.open(out / f'{f:03}.png').convert('RGB') for f in range(FRAMES)]


def main():
    subprocess.run(['cargo', 'build', '-q', '--release', '-p', 'neo-ui-sim'],
                   cwd=FIRMWARE, check=True)
    sim = FIRMWARE / 'target' / 'release' / 'neo-ui-sim'
    rows = math.ceil(len(CLIPS) / COLS)
    size = (GAP + COLS * (W + GAP), GAP + rows * (H + CAPTION + GAP))
    blank = Image.new('RGB', size, BG)
    draw, font = ImageDraw.Draw(blank), ImageFont.truetype(str(FONT), 17)
    places = [(GAP + i % COLS * (W + GAP), GAP + i // COLS * (H + CAPTION + GAP))
              for i in range(len(CLIPS))]
    for (x, y), (name, *_) in zip(places, CLIPS):
        draw.text((x + W // 2, y + H + CAPTION // 2 + 2), name, INK, font, anchor='mm')
    with tempfile.TemporaryDirectory() as tmp, ThreadPoolExecutor(WORKERS) as pool:
        clips = list(pool.map(lambda c: render(sim, Path(tmp), c), enumerate(CLIPS)))
    frames = []
    for f in range(FRAMES):
        sheet = blank.copy()
        for place, clip in zip(places, clips):
            sheet.paste(clip[f], place)
        frames.append(sheet)
    frames[0].save(OUT, save_all=True, append_images=frames[1:], duration=FRAME_MS, loop=0,
                   lossless=True, quality=50, method=3)
    print(f'{OUT.relative_to(FIRMWARE)}: {OUT.stat().st_size:,} bytes')


if __name__ == '__main__':
    main()
