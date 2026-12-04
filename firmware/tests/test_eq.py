#!/usr/bin/env python3
"""The equalizer's screens on the emulated player: how fast they answer.

PLAN.md unit 4g's targets, on both emulated cores (tests/machine.py), with
a 1 kHz sine at -6 dBFS playing (44.1 kHz, 16-bit stereo WAV, repeated):

- a wheel detent on the preset list redraws the graph in the next frame,
  and no frame on the EQ screens takes longer than 15.3 ms (View::frame's
  entry to its last byte on the panel, as tests/test_frame.py times it);
- the row under the cursor plays within 300 ms of the wheel coming to
  rest (Off to "Bass boost", whose automatic preamp takes 1 kHz down
  about 6 dB);
- an edit is heard within 55 ms: a grabbed 1 kHz band raised 0.5 dB, five
  times;
- a change crossfades without a click: the output around it against the
  ideal crossfade, over 1,024 frames, between sines fitted to the output
  before and after it (least squares at 1 kHz); the worst distance must
  stay under -50 dBFS, for the audition and for each edit;
- nothing runs dry (the report's underrun count).

A change is heard when its crossfade starts: the start of the ramp that
fits the output best (below), as the emulated millisecond the DMA moved
that word, counted from the start of the main-loop pass that took the
detent. As a check, the test also reports when the level, the RMS of the
left channel over 441 frames (ten periods) stepped 1 ms at a time, first
differs from before by more than 1 %; that window's last millisecond is
later than the start by about the time the ramp needs to move it 1 %.

It also reports the calls of the "eq" overlay and how many loaded it
from the eMMC (the thread's instructions), and the thread's longest pass.

Needs: ./build.sh (out/neo.img, target/core1).

Usage: python3 firmware/tests/test_eq.py [image [elf]]
"""
import math
import statistics
import struct
import sys
import time
from pathlib import Path

FIRMWARE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(FIRMWARE / 'tests'))
sys.path.insert(0, str(FIRMWARE / 'core1' / 'harness'))
import test_frame  # noqa: E402
import test_latency  # noqa: E402
import test_play  # noqa: E402
import test_ui  # noqa: E402
from machine import WHEEL_A, WHEEL_B, symbols  # noqa: E402

RATE = 44100
SECONDS = 12
AMPLITUDE = round(32767 * 10 ** (-6 / 20))
WINDOW = RATE // 100            # ten periods of 1 kHz
FRAME_MS = 15.3
AUDITION_MS = 300
EDIT_MS = 55                    # 50, plus the limiter's 2 ms look-ahead and its block
GRAPH = (0, 40, 240, 116)       # crates/ui screens.rs: under the header, GRAPH_H high
CFG = b'neo-settings 1\nfocus off\nrepeat one\nlast /Tone.wav\n'.ljust(1024, b'\n')


def tone_wav():
    frames = bytearray()
    for n in range(RATE * SECONDS):
        s = round(AMPLITUDE * math.sin(2 * math.pi * 1000 * n / RATE))
        frames += struct.pack('<hh', s, s)
    fmt = struct.pack('<HHIIHH', 1, 2, RATE, RATE * 4, 4, 16)
    body = b'WAVE' + b'fmt ' + struct.pack('<I', len(fmt)) + fmt
    body += b'data' + struct.pack('<I', len(frames)) + bytes(frames)
    return b'RIFF' + struct.pack('<I', len(body)) + body


# The output plays two 24-bit words a frame, left first, a 16-bit sample in
# each word's top half: indices below count frames.
WPF = 2


def frame_count(played):
    return len(played) // WPF


def levels(played, start):
    """(ms of the window's last frame, RMS of the left channel) per
    millisecond from frame `start`."""
    out = []
    step = RATE // 1000
    for at in range(start, frame_count(played) - WINDOW, step):
        left_ = [left(played, i) for i in range(at, at + WINDOW)]
        out.append((played[WPF * (at + WINDOW - 1)][1], math.sqrt(sum(s * s for s in left_) / WINDOW)))
    return out


OMEGA = 2 * math.pi * 1000 / RATE
FADE = 1024                     # core1/runtime/eq.c: the crossfade's frames


def left(played, i):
    """Frame i's left sample."""
    return struct.unpack('<h', struct.pack('<H', played[WPF * i][0] >> 16))[0]


def fit(played, lo, hi):
    """The 1 kHz sine closest to the left channel over frames lo..hi, as a
    function of the frame."""
    ss = sc = cc = ys = yc = 0.0
    for i in range(lo, hi):
        sn, cs, y = math.sin(OMEGA * i), math.cos(OMEGA * i), left(played, i)
        ss, sc, cc, ys, yc = ss + sn * sn, sc + sn * cs, cc + cs * cs, ys + y * sn, yc + y * cs
    det = ss * cc - sc * sc
    a, b = (ys * cc - yc * sc) / det, (yc * ss - ys * sc) / det
    return lambda i: a * math.sin(OMEGA * i) + b * math.cos(OMEGA * i)


def click(played, word):
    """The worst distance, in dBFS, of the output around the first change
    after frame `word` from an ideal crossfade between the sines before
    and after it, and the millisecond the ramp that fits best starts: when
    the change is first heard."""
    ya = fit(played, word - 4400, word)
    c = next(i for i in range(word, frame_count(played)) if abs(left(played, i) - ya(i)) > 4)
    yb = fit(played, c + FADE + 400, c + FADE + 4800)
    span = range(c - 400, c + FADE + 400)
    worst, t0 = min(
        (max(abs(left(played, i) - (ya(i) + (yb(i) - ya(i)) * min(max((i - t0) / FADE, 0), 1)))
             for i in span), t0)
        for t0 in range(c - 64, c + 2))
    return 20 * math.log10(max(worst, 0.5) / 32768), played[WPF * t0][1]


class Eq:
    def __init__(self, raw, elf):
        [entry] = [a & ~1 for name, a in symbols(elf).items() if name.endswith('4View5frame')]
        test_ui.CFG = CFG
        volume = test_ui.fat32([('NEOCE.CFG', CFG), ('Tone.wav', tone_wav())])
        self.dev = test_frame.Device(raw, volume, entry)
        self.board = self.dev.board
        self.loads = []
        test_latency.watch_loader(self.board, elf, self.loads)
        # The loader was translated during boot: hook it from here on.
        from emu import symbols as read_symbols
        start, size = next((a & ~1, n) for a, n, name in read_symbols(elf)[1]
                           if name.endswith('7overlay4load'))
        self.board.uc.ctl_remove_cache(start, start + size)
        while not any(w for w, _ in self.board.played):
            self.dev.lap()
        self.dev.laps(500)

    def ms(self, n):
        self.dev.laps(n)

    def detent(self, sign):
        """One detent, phase by phase: the core-0 time and millisecond of
        the pass it registered in, the DMA word the output had reached and
        the frames drawn before."""
        dev, done = self.dev, 0
        while not done:
            a, b = dev.board.pins[WHEEL_A], dev.board.pins[WHEEL_B]
            phase = {(1, 0): 0, (1, 1): 1, (0, 1): 2, (0, 0): 3}[(b, a)]
            a, b = test_ui.LEVELS[(phase + sign) % 4]
            dev.board.pins.update({WHEEL_A: a, WHEEL_B: b})
            # The pass that takes the last phase may draw the frame too:
            # the detent counts from its start.
            at = (self.board.now(), self.board.ms, frame_count(self.board.played), len(dev.frames))
            dev.lap()
            done = dev.mirror.poll(a, b)
        return at

    def level_before(self, ms=100):
        """The output's level over the last `ms`."""
        played = self.board.played
        start = max(0, frame_count(played) - RATE * ms // 1000)
        return statistics.median(v for _, v in levels(played, start))

    def heard(self, at_ms, word, base, ratio, within):
        """Runs up to `within` ms past `at_ms`; the delay from `at_ms` to
        the first window from frame `word` whose level is off `base` by
        more than `ratio`, or None."""
        self.ms(max(0, at_ms + within + 40 - self.board.ms))
        for ms, v in levels(self.board.played, max(0, word - WINDOW)):
            if ms >= at_ms and abs(v / base - 1) > ratio:
                return ms - at_ms
        return None

    def first_frame_after(self, now, count):
        """The first frame drawn after the detent: (ms from the detent to
        its last byte, its own time, whether it redrew the graph)."""
        for cycles, runs in self.dev.frames[count:]:
            end = runs[-1][2]
            if end > now:
                where = test_frame.windows(self.board.panel, runs)
                rects = test_frame.rectangles(runs, where)
                graph = any(test_frame.overlaps(r, GRAPH) for r in rects)
                return (end - now) / self.board.per_ms, cycles / self.board.per_ms, graph
        return None


def main():
    path = Path(sys.argv[1]) if len(sys.argv) > 1 else FIRMWARE / 'out' / 'neo.img'
    elf = Path(sys.argv[2]) if len(sys.argv) > 2 else (
        FIRMWARE / 'target' / 'thumbv7m-none-eabi' / 'release' / 'neo-device')
    started = time.monotonic()
    t = Eq(path.read_bytes(), elf)
    dev = t.dev
    for line in ('wheel 5', 'press ok', 'press ok'):    # Settings, then Equalizer on Off
        dev.step(line)
    t.ms(300)
    eq_frames = len(dev.frames)

    # Off to Bass boost: the graph at once, the sound once the wheel rests.
    base = t.level_before()
    now, at, word, count = t.detent(1)
    # The frame may come a pass after the detent's: look once time has run.
    heard = t.heard(at, word, base, 0.01, AUDITION_MS + 100)
    redraw = [t.first_frame_after(now, count)]
    assert heard is not None, 'Bass boost was never heard'
    t.ms(200)
    db, onset = click(t.board.played, word)
    clicks, audition = [db], onset - at
    after = t.level_before()
    print(f'audition: Off to Bass boost starts {audition} ms after the detent, its level '
          f'detected after {heard} ms ({20 * math.log10(after / base):+.2f} dB at 1 kHz)')

    # A quick turn down the list and back: every detent's frame.
    for sign in [1] * 8 + [-1] * 8:
        now, _, _, count = t.detent(sign)
        t.ms(35)
        redraw.append(t.first_frame_after(now, count))
    t.ms(400)

    # Bass boost playing, the editor on 1 kHz, grabbed: +0.5 dB a detent.
    for line in ('press ok', 'press ok', 'wheel 20', 'press ok', 'wheel 1', 'press ok',
                 'press ok'):
        dev.step(line)
    t.ms(300)
    edits, detected = [], []
    for _ in range(5):
        base = t.level_before()
        now, at, word, count = t.detent(1)
        detected.append(t.heard(at, word, base, 0.01, EDIT_MS + 50))
        redraw.append(t.first_frame_after(now, count))
        t.ms(300)
        db, onset = click(t.board.played, word)
        clicks.append(db)
        edits.append(onset - at)
    gain = 20 * math.log10(t.level_before() / base)
    frames = [c / t.board.per_ms for c, _ in dev.frames[eq_frames:]]
    under = test_play.report(t.board)[2]

    print('detents: the next frame ends ' + ', '.join(
        f'{r[0]:.1f}{"" if r[2] else " (no graph)"}' if r else 'none' for r in redraw)
        + ' ms after the detent')
    print('edits: +0.5 dB at 1 kHz starts ' + ', '.join(f'{e} ms' for e in edits)
          + ' after the detent, its level detected after ' + ', '.join(f'{e} ms' for e in detected)
          + f' (the last: {gain:+.2f} dB)')
    print('clicks: the worst distance from an ideal crossfade ' + ', '.join(
        f'{c:.1f}' for c in clicks) + ' dBFS (the audition, then the edits)')
    eq_loads = [(n, i, ms, ok) for n, i, ms, ok in t.loads if n == 'eq']
    # A call finds the overlay in the window in a few hundred instructions;
    # a load reads it from the eMMC.
    loaded = [i for _, i, _, ok in eq_loads if ok and i > 10_000]
    print(f'"eq" overlay: {len(eq_loads)} calls, {len(loaded)} of them loads'
          + (f', the longest {max(loaded):,} instructions' if loaded else ''))
    print(f'frames on the EQ screens: {len(frames)}, median {statistics.median(frames):.2f} ms, '
          f'longest {max(frames):.2f} ms; thread\'s longest pass {dev.busy:,} instructions; '
          f'{under} underruns')

    assert all(r is not None and r[2] for r in redraw), 'a detent did not redraw the graph'
    assert max(d for d, _, _ in redraw) <= max(frames) + 1000 / 60, 'a detent waited a frame'
    assert max(frames) <= FRAME_MS, f'a frame took {max(frames):.2f} ms'
    assert audition <= AUDITION_MS, f'the audition took {audition} ms'
    assert all(e is not None and e <= EDIT_MS for e in edits), f'edits heard after {edits} ms'
    assert under == 0, f'{under} underruns'
    assert max(clicks) < -50, f'a change clicks: {max(clicks):.1f} dBFS'
    print(f'test_eq: detent to graph within one frame (longest {max(d for d, _, _ in redraw):.1f} '
          f'ms), longest EQ frame {max(frames):.2f} ms, audition {audition} ms, edits within '
          f'{max(edits)} ms, clicks under {max(clicks):.1f} dBFS, no underrun; {time.monotonic() - started:.0f} s')


if __name__ == '__main__':
    main()
