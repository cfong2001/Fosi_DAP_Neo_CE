#!/usr/bin/env python3
"""Frame times on the emulated player, through the VOP and its DMA.

PLAN.md unit 3e's check: the full-screen frame time and the time of each
dirty rectangle, in emulated bus cycles, and 60 frames a second for scroll
and focus animations. The image boots under tests/machine.py with core 1,
on tests/test_ui.py's card with a first title too long for Now Playing (so
it scrolls) and the track repeating, with the CRU describing a 200 MHz core (CORE0_HZ) so the image
programs the panel bus for the clock core 0 is modelled at. The script
walks test_ui's screens and records, for every frame the thread draws:

- each rectangle's transfer: its window and pixels, the VOP clocks it held
  the bus (bytes x the write cycle the image programmed), and the core-0
  time from its first strip's start to its last byte on the panel;
- the frame: from the entry of View::frame (the image's ELF symbol) to
  its last byte on the panel, with the engine and SysTick handlers that
  ran inside it.

While the track plays, OK held with Power turns its lyrics on for 3 s:
a sidecar .lrc with a line every 250 ms, some too wide for the screen,
so the lines scroll into place (300 ms each) and the wide ones scroll
across (unit 4d).

Every frame, full screen (a screen change that redraws the whole panel,
the cover included) or partial, the lyric scrolls among them, must take
under 16.67 ms: 60 fps (units 3e, 3g and 4d).

machine.py's VOP model puts bytes on the bus back to back at VOP.TIMING's
cycle while the DMA keeps its FIFO fed, so a transfer is bus-bound when its
time equals its bytes x the cycle; the report says how close each is. The
other timing's figures (stock's, and the datasheet limit of the fast-panel
build) are the same bytes x that timing's cycle.

Needs: ./build.sh (out/neo.img, target/core1), the core-1 vectors.

Usage: python3 firmware/tests/test_frame.py [image [elf]]
"""
import statistics
import sys
import time
from pathlib import Path

FIRMWARE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(FIRMWARE / 'tests'))
sys.path.insert(0, str(FIRMWARE / 'core1' / 'harness'))
import test_boot  # noqa: E402
import test_ui  # noqa: E402
from machine import CORE0_HZ, POWER_KEY, symbols  # noqa: E402
from unicorn import UC_HOOK_CODE  # noqa: E402

LONG_TITLE = 'Ember, an overture for the long drive home before dawn'
PER_MS = CORE0_HZ // 1000
LAP_LIMIT = 2_000_000_000
FRAME_60 = 1000 / 60
# The ST7789V write strobe at CORE0_HZ, in VOP clocks (crates/hal panel.rs
# Timing): stock's formula, the safe default and the datasheet limit.
TIMINGS = {'stock': 10, 'default': 15, 'fast-panel': 14}
WINDOW_BYTES = 11               # 2A and 2B with four bytes each, then 2C
# Typical dirty rectangles (crates/ui screens.rs), widened to even columns as
# the device sends them: Now Playing's title and progress bar, a list row.
TITLE, BAR, ROW = (12, 190, 216, 20), (12, 252, 216, 18), (4, 43, 232, 34)
LYRICS = (8, 34, 224, 150)          # crates/ui screens.rs LYRICS
# Ember's lyrics here: a line every 250 ms of its one second, every other
# one too wide, then the second time round (the track repeats).
LINES = ['Ember glows before the dawn',
         'Over the hills the road runs long and the lights go by',
         'Привет, утро',
         'A line long enough that it cannot fit the screen and has to scroll']
LRC = ''.join(f'[00:00.{25 * i:02d}]{text}\n' for i, text in enumerate(LINES)).encode()
NAMED = {'full screen': (0, 0, 240, 320), 'title strip': TITLE, 'progress bar': BAR, 'list row': ROW}


def phases(word):
    return max(word >> 12 & 0xF, 1) + max(word >> 5 & 0x3F, 1) + max(word & 0x1F, 1)


class Device(test_ui.Device):
    """test_ui's device, with the CRU at CORE0_HZ and every frame timed
    from the entry of View::frame (`frame_entry`)."""

    def __init__(self, raw, volume, frame_entry):
        test_boot.BOOT_LIMIT = test_ui.BOOT_LIMIT
        self.board, self.steps, _ = test_boot.boot(raw, card=volume, core1=True, core_hz=CORE0_HZ)
        self.busy = 0
        self.mirror = test_ui.Wheel()
        self.mirror.poll(0, 0)
        self.board.pins[POWER_KEY] = 0
        self.frames = []        # (core-0 cycles from View::frame to its last byte, [run, ...])
        self.entries = []       # (core-0 time, runs before it) per View::frame this lap
        self.board.uc.hook_add(UC_HOOK_CODE, self._entered, begin=frame_entry, end=frame_entry)
        self.board.uc.ctl_remove_cache(frame_entry, frame_entry + 2)   # translated during boot
        self.lap()

    def _entered(self, uc, address, size, _):
        self.entries.append((self.board.now(), len(self.board.vop_runs)))

    def lap(self):
        board, self.entries = self.board, []
        board.tick()
        # A track change decodes its cover in the thread, in the same pass.
        self.busy = max(self.busy, board.lap(LAP_LIMIT))
        ends = [first for _, first in self.entries[1:]] + [len(board.vop_runs)]
        for (at, first), end in zip(self.entries, ends):
            runs = board.vop_runs[first:end]
            if runs:
                self.frames.append((runs[-1][2] - at, runs))


def windows(stream, runs):
    """The panel window each run filled: (x, y, w, h)."""
    out, window, code, params = [], [0, 0, 239, 319], None, []
    marks = {run[0] for run in runs}
    for i, (kind, byte) in enumerate(stream):
        if i in marks:
            x0, y0, x1, y1 = window
            out.append((x0, y0, x1 - x0 + 1, y1 - y0 + 1))
        if kind == 'c':
            code, params = byte, []
        elif code in (0x2A, 0x2B):
            params.append(byte)
            if len(params) == 4:
                k = 0 if code == 0x2A else 1
                window[k], window[k + 2] = params[0] << 8 | params[1], params[2] << 8 | params[3]
    return dict(zip(sorted(marks), out))


def rectangles(runs, where):
    """Strips that tile one rectangle downwards, merged: (x, y, w, h, strips, start, done)."""
    out = []
    for at, start, done, _ in runs:
        x, y, w, h = where[at]
        last = out[-1] if out else None
        if last and (last[0], last[2]) == (x, w) and last[1] + last[3] == y:
            out[-1] = (x, last[1], w, last[3] + h, last[4] + 1, last[5], done)
        else:
            out.append((x, y, w, h, 1, start, done))
    return out


def overlaps(r, box):
    x, y, w, h = r[:4]
    return x < box[0] + box[2] and box[0] < x + w and y < box[1] + box[3] and box[1] < y + h


def kind(rects):
    if sum(r[2] * r[3] for r in rects) >= 240 * 320:
        return 'full screen'
    if [r[:4] for r in rects] == [TITLE]:
        return 'title scroll'
    if any(overlaps(r, LYRICS) for r in rects):
        return 'lyric scroll'
    if len(rects) <= 3 and all(r[3] <= ROW[3] for r in rects):
        return 'list focus move'
    return 'other partial'


def main():
    path = Path(sys.argv[1]) if len(sys.argv) > 1 else FIRMWARE / 'out' / 'neo.img'
    elf = Path(sys.argv[2]) if len(sys.argv) > 2 else FIRMWARE / 'target' / 'thumbv7m-none-eabi' / 'release' / 'neo-device'
    [entry] = [a & ~1 for name, a in symbols(elf).items() if name.endswith('4View5frame')]
    started = time.monotonic()
    tracks = list(test_ui.TRACKS)
    tracks[0] = tracks[0][:2] + (LONG_TITLE,) + tracks[0][3:]
    test_ui.TRACKS[:] = tracks
    test_ui.CFG = b'neo-settings 1\nfocus off\nrepeat one\nlast /Horizons/01 Ember.flac\n'.ljust(1024, b'\n')
    test_ui.LYRICS['Horizons/01 Ember.flac'] = LRC
    volume, _ = test_ui.card()
    dev = Device(path.read_bytes(), volume, entry)
    board = dev.board
    timing = board.word(0x60070008)
    cycle = phases(timing)
    assert cycle == TIMINGS['default' if cycle == 15 else 'fast-panel'], f'VOP.TIMING {timing:#x}'
    while not any(w for w, _ in board.played):
        dev.lap()
    for i, line in enumerate(test_ui.STEPS.splitlines()):
        dev.step(line)
        if i == 2:
            # On Now Playing, paused (test_ui's first OK): play for 3 s, the
            # title scrolling and the bar and time moving, then 3 s more
            # with the lyrics, then pause again.
            dev.ok(60)
            dev.laps(3000)
            for on in (True, False):
                dev.key('ok', True)
                dev.power()
                dev.key('ok', False)
                if on:
                    dev.laps(3000)
            dev.ok(60)
    where = windows(board.panel, [r for _, runs in dev.frames for r in runs])
    frames, seen = {}, {}
    for cycles, runs in dev.frames:
        rects = rectangles(runs, where)
        frames.setdefault(kind(rects), []).append(cycles / PER_MS)
        for x, y, w, h, strips, start, done in rects:
            seen.setdefault((x, y, w, h), []).append((strips, (done - start) * board.vop_hz / CORE0_HZ))

    print(f'core 0 and the VOP at {CORE0_HZ // 1_000_000} MHz (assumed); VOP.TIMING {timing:#06x}: '
          f'{cycle} clocks a bus byte, {cycle * 1e9 / board.vop_hz:.0f} ns (stock 10, fast-panel 14)')
    print('transfers: bus bytes (window commands and pixels) x VOP clocks a byte, then ms at '
          f'{CORE0_HZ // 1_000_000} MHz, for stock / default / fast-panel timing:')
    for name, rect in NAMED.items():
        runs = seen.get(rect)
        strips = max(s for s, _ in runs) if runs else 1
        data = 2 * rect[2] * rect[3] + WINDOW_BYTES * strips
        clocks = {k: data * c for k, c in TIMINGS.items()}
        cols = '  '.join(f'{n:>9,} {n / (board.vop_hz / 1000):6.2f} ms' for n in clocks.values())
        if runs:
            measured = statistics.median(c for _, c in runs)
            ratio = measured / (data * cycle)
            limit = 'bus-bound' if ratio < 1.01 else 'render-bound'
            note = f'measured {measured:,.0f} over {len(runs)}, {ratio:.2f}x the bus: {limit}'
        else:
            note = 'not redrawn in this walk: bytes x cycle'
        print(f'  {name:<12} {rect[2]}x{rect[3]:<3} {data:>7,} bytes  {cols}  {note}')
    print(f'frames: View::frame to the last byte on the panel, ms (60 fps needs {FRAME_60:.2f}):')
    for name in ('full screen', 'title scroll', 'lyric scroll', 'list focus move', 'other partial'):
        ms = frames.get(name, [])
        if ms:
            med, top = statistics.median(ms), max(ms)
            print(f'  {name:<16} {len(ms):>3} frames  median {med:6.2f} ({1000 / med:5.1f} fps)  '
                  f'longest {top:6.2f} ({1000 / top:5.1f} fps)')
    assert all(frames.get(k) for k in ('full screen', 'title scroll', 'lyric scroll', 'list focus move'))
    for name, ms in frames.items():
        assert max(ms) < FRAME_60, f'{name} frames miss 60 fps: {max(ms):.2f} ms'
    full = frames['full screen']
    print(f'test_frame: every frame within {FRAME_60:.2f} ms, 60 fps; full screen '
          f'{statistics.median(full):.2f} ms median, {max(full):.2f} longest (its bus time is '
          f'{(2 * 240 * 320) * cycle / (board.vop_hz / 1000):.2f} ms); longest of all '
          f'{max(max(ms) for ms in frames.values()):.2f} ms; {time.monotonic() - started:.0f} s')


if __name__ == '__main__':
    main()
