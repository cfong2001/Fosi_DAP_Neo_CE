#!/usr/bin/env python3
"""Write tests/fixture.txt from CE's theater references.

- Averages come from CE's own frame_average.c, compiled and run here.
- Grounds come from port_derived() in CE's test_theater_full.py, the
  reference its emulation tests hold the shipped gap tail to.
- Progress columns come from half() and bar_recolor() in CE's
  player_ui/artwork.c, compiled with the fixed addresses swapped for arrays.

Pixels are not stored: both sides draw them from splitmix64(seed), so a
record names its seed. --check exits nonzero if the committed fixture
differs from a fresh one. Needs a C compiler.
"""
import argparse
import ast
import re
import subprocess
import sys
import tempfile
from pathlib import Path

CRATE = Path(__file__).resolve().parents[1]
CE = CRATE.parents[2]
PATCHES = CE / 'patches'
FIXTURE = CRATE / 'tests' / 'fixture.txt'
MASK = (1 << 64) - 1
CASES = 300
GROUNDS = [0x10A2, 0x61A1, 0x09EA, 0xBE9A, 0xFFFF, 0x0000, 0x8410]  # test_artwork.py's
RANDOM_GROUNDS = 200


class SplitMix:
    def __init__(self, seed):
        self.state = seed & MASK

    def next(self):
        self.state = (self.state + 0x9E3779B97F4A7C15) & MASK
        z = self.state
        z = ((z ^ (z >> 30)) * 0xBF58476D1CE4E5B9) & MASK
        z = ((z ^ (z >> 27)) * 0x94D049BB133111EB) & MASK
        return z ^ (z >> 31)


def case(seed):
    """Width, height, big-endian flag and the top-third rows as words.
    Mirrors pixels() in tests/fixture.rs."""
    rng = SplitMix(seed)
    width = 1 + rng.next() % 48
    height = 1 + rng.next() % 64
    big = rng.next() & 1
    palette = rng.next() % 4   # 0: any word, 1: dark, 2: light, 3: two colours
    pick = [rng.next() & 0xFFFF, rng.next() & 0xFFFF]
    rows = []
    for _ in range((height + 2) // 3):
        row = []
        for _ in range(width):
            word = rng.next() & 0xFFFF
            if palette == 1:
                word &= 0x39E7
            elif palette == 2:
                word |= 0xC618
            elif palette == 3:
                word = pick[word & 1]
            row.append(word)
        rows.append(row)
    return width, height, big, rows


def half(a, b):
    return ((a & 0xF7DE) >> 1) + ((b & 0xF7DE) >> 1)


def ce_functions(path, names):
    tree = ast.parse(path.read_text())
    scope = {}
    for node in tree.body:
        if isinstance(node, ast.FunctionDef) and node.name in names:
            exec(compile(ast.Module([node], []), str(path), 'exec'), scope)
    return scope


HARNESS = r'''
#include <stdio.h>
#include <stdint.h>
#include "frame_average.h"
typedef uint16_t u16;
typedef uint32_t u32;
#define SEC(s)
static u16 played_col[6], unplayed_col[6];
%s
int main(void) {
    char kind[8];
    while (scanf("%%7s", kind) == 1) {
        if (kind[0] == 'a') {
            unsigned w, h, be, rows;
            scanf("%%u %%u %%u %%u", &w, &h, &be, &rows);
            TheaterTopAverage st;
            if (!theater_top_init(&st, w, h, (int)be)) return 2;
            static uint8_t row[4096];
            for (unsigned y = 0; y < rows; y++) {
                for (unsigned x = 0; x < 2 * w; x++) { unsigned b; scanf("%%x", &b); row[x] = (uint8_t)b; }
                if (!theater_top_row(&st, row, 2 * w)) return 3;
            }
            uint8_t out[3];
            if (!theater_top_finish(&st, out)) return 4;
            printf("%%u %%u %%u\n", out[0], out[1], out[2]);
        } else {
            unsigned g;
            scanf("%%x", &g);
            bar_recolor(g);
            for (int i = 0; i < 6; i++) printf("%%04x ", played_col[i]);
            for (int i = 0; i < 6; i++) printf("%%04x ", unplayed_col[i]);
            printf("\n");
        }
    }
    return 0;
}
'''


def bar_source():
    text = (PATCHES / 'player_ui' / 'artwork.c').read_text()
    body = re.search(r'static SEC\("\.text\.bar"\) u32 half.*?\n}\nSEC\("\.text\.bar"\) void bar_recolor.*?\n}\n',
                     text, re.S).group(0)
    body = body.replace('(u16*)0x03024904', 'played_col').replace('(u16*)0x0302491C', 'unplayed_col')
    if '0x0302' in body:
        raise SystemExit('artwork.c bar_recolor changed shape')
    return body


def run_ce(stdin):
    theater = PATCHES / 'theater'
    with tempfile.TemporaryDirectory() as tmp:
        src = Path(tmp) / 'harness.c'
        src.write_text(HARNESS % bar_source())
        exe = Path(tmp) / 'harness'
        subprocess.run(['cc', '-std=c99', '-O1', '-Wno-unused-result', '-I', str(theater), '-o', str(exe), str(src),
                        str(theater / 'frame_average.c')], check=True)
        out = subprocess.run([str(exe)], input=stdin, capture_output=True, text=True, check=True)
    return out.stdout.splitlines()


def generate():
    ref = ce_functions(PATCHES / 'full' / 'build' / 'tests' / 'test_theater_full.py',
                       {'port_average', 'port_rgb565', 'port_derived'})
    cases = [case(seed) for seed in range(CASES)]
    feed = []
    for width, height, big, rows in cases:
        feed.append(f'a {width} {height} {big} {len(rows)}')
        for row in rows:
            feed.append(' '.join(f'{b:02x}' for w in row for b in w.to_bytes(2, 'big' if big else 'little')))
    rng = SplitMix(0xC0FFEE)
    grounds = GROUNDS + [rng.next() & 0xFFFF for _ in range(RANDOM_GROUNDS)]
    feed += [f'b {g:04x}' for g in grounds]
    out = run_ce('\n'.join(feed) + '\n')
    lines = ['# Generated by tools/gen_fixture.py from CE references; do not edit.',
             '# avg seed width height order r g b dark_ground light_ground',
             '# bar ground played[6] unplayed[6]']
    for seed, ((width, height, big, rows), avg) in enumerate(zip(cases, out)):
        avg = tuple(int(x) for x in avg.split())
        if avg != ref['port_average'](rows):
            raise SystemExit(f'seed {seed}: frame_average.c and port_average disagree')
        dark = ref['port_derived'](rows, False)[0]
        light = ref['port_derived'](rows, True)[0]
        lines.append(f'avg {seed} {width} {height} {"be" if big else "le"} {avg[0]} {avg[1]} {avg[2]} '
                     f'{dark:04x} {light:04x}')
    for g, cols in zip(grounds, out[len(cases):]):
        inv = ~g & 0xFFFF   # test_artwork.py's own statement of the columns
        mid = half(inv, g)
        track = half(mid, half(mid, g))
        want = [mid] + [inv] * 4 + [mid] + [half(track, g)] + [track] * 4 + [half(track, g)]
        if [int(x, 16) for x in cols.split()] != want:
            raise SystemExit(f'ground {g:04x}: artwork.c and test_artwork.py disagree')
        lines.append(f'bar {g:04x} {cols.strip()}')
    return '\n'.join(lines) + '\n'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--check', action='store_true')
    args = parser.parse_args()
    text = generate()
    if args.check:
        if FIXTURE.read_text() != text:
            print(f'{FIXTURE} is stale; rerun {Path(__file__).name}')
            return 1
        print(f'{FIXTURE.name} is current')
        return 0
    FIXTURE.write_text(text)
    print(f'wrote {FIXTURE}')
    return 0


if __name__ == '__main__':
    sys.exit(main())
