#!/usr/bin/env python3
"""Covers on the emulated player: how long they take, and what the rest
of the player does meanwhile (unit 4o).

The image boots under tests/machine.py with core 1, on a card of FLAC
tracks that repeat, each but the first with a cover in a PICTURE block
made here with Pillow: baseline JPEGs of 500 x 500, test_latency's
977 KiB 1200 x 1200 and 1400 x 1400 (a gradient under noise, 4:2:0,
quality 90), then progressive JPEGs of 100 to 3000 pixels a side and a
progressive greyscale one. Holding Vol+ skips to each in turn, with
focus mode and animations off (the cover is then fitted to the normal box). For each it
reports:

- whether it shows, and the decode: the thread's time in it (its
  slices, or on an image before unit 4o the one call that decoded it)
  and the emulated time from the track change to the cover's frame;
- the longest pass of the main loop meanwhile, apart from those that
  draw a frame, and the frames drawn meanwhile: the longest from
  View::frame's entry to its last byte on the panel, and the longest
  time between two frames' entries;
- that the art box only ever shows the no-art tile or the whole cover
  (no frame shows part of it).

During the 1200 x 1200 decode it taps Vol+ and turns the wheel (to the
DAC's volume write); afterwards it leaves Now Playing and comes back,
which must not decode the cover again (unit 4o's cache, COVER). The run
must have no underrun.

With an image from before unit 4o (no `COVERS` symbol) it measures the
same decodes as the one long call of `View::follow_cover`, for the
before numbers, and checks nothing.

Needs: ./build.sh (out/neo.img, target/core1), the core-1 vectors, PIL.

Usage: python3 firmware/tests/test_cover.py [image [elf]]
"""
import io
import sys
import time
from pathlib import Path

FIRMWARE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(FIRMWARE / 'tests'))
sys.path.insert(0, str(FIRMWARE / 'core1' / 'harness'))
import panel  # noqa: E402
import test_latency as tl  # noqa: E402
import test_play as tp  # noqa: E402
from machine import OK_KEY  # noqa: E402

VECTOR = 'flac_44k1_s16_2ch'
# Focus mode off: the normal art box (crates/ui screens.rs ART).
ART = (48, 36, 144, 144)
PASS_MS = 8.5                       # the longest pass without a frame
FRAME_MS = 1000 / 60
KEY_MS = 10
SLICE_MIN = 20_000                  # thread instructions of a slice that decoded
GAP_MS = 25                         # the longest wait for a due frame
DECODE_LIMIT_MS = 20_000


def noisy(side, seed, mode='RGB'):
    """A gradient under noise, made in Pillow's own code (fast for 3000 px)."""
    from PIL import Image, ImageChops
    grad = Image.linear_gradient('L').resize((side, side))
    noise = Image.effect_noise((side, side), 40 + seed)
    if mode == 'L':
        return ImageChops.add(grad, noise, 2.0)
    return Image.merge('RGB', (grad, grad.rotate(90), ImageChops.add(grad, noise, 2.0)))


def progressive(side, seed, mode='RGB'):
    out = io.BytesIO()
    noisy(side, seed, mode).save(out, 'JPEG', quality=85, progressive=True,
                                 **({} if mode == 'L' else {'subsampling': 2}))
    return out.getvalue()


def covers():
    """(name, JPEG bytes, shows on this image) in the card's order."""
    out = [(f'baseline {s} x {s}', tl.jpeg(s, s), True) for s in (500, 1200, 1400)]
    out += [(f'progressive {s} x {s}', progressive(s, s), True)
            for s in (100, 300, 500, 1000, 1600, 3000)]
    out.append(('progressive greyscale 800 x 800', progressive(800, 7, 'L'), True))
    return out


def find(elf, suffix):
    from emu import symbols as read_symbols
    found = [(a & ~1, n) for a, n, name in read_symbols(elf)[1] if name.endswith(suffix)]
    return found[0] if found else None


def data_symbol(elf, part):
    from emu import symbols as read_symbols
    table, _ = read_symbols(elf)
    return next((a for name, a in table.items() if part in name), None)


def watch_calls(board, elf, suffix, calls):
    """Records each call of the function whose name ends in `suffix`:
    (thread instructions inside it, the ms it started, the ms it ended)."""
    from unicorn import UC_HOOK_CODE
    from unicorn.arm_const import UC_ARM_REG_LR
    start, _ = find(elf, suffix)
    entered, back = [], {}

    def returned(uc, address, _size, _):
        if entered and address in back:
            at, ms = entered
            entered.clear()
            calls.append((board.thread_total - at, ms, board.ms))

    def hook(uc, address, _size, _):
        # Its return, wherever its code ends (tail calls, the outliner):
        # the instruction its caller resumes at.
        lr = uc.reg_read(UC_ARM_REG_LR) & ~1
        if lr not in back:
            back[lr] = board.uc.hook_add(UC_HOOK_CODE, returned, begin=lr, end=lr)
            board.uc.ctl_remove_cache(lr, lr + 2)
        entered[:] = [board.thread_total, board.ms]
    board.uc.hook_add(UC_HOOK_CODE, hook, begin=start, end=start)
    board.uc.ctl_remove_cache(start, start + 2)


class Player(tl.Player):
    """test_latency's player, keeping every pass: its thread instructions,
    the ms it ended, whether it drew a frame; the frames (entry time,
    first VOP run) and the panel as the image drew it."""

    def __init__(self, raw, volume, elf):
        self.passes, self.entries, self.calls = [], [], []
        self.frame_entry = find(elf, '4View5frame')[0]
        self.elf = elf
        self.screen = panel.Frame()
        self.fed = 0
        self.arts = []          # (ms, art box pixels) after each pass that changed them
        super().__init__(raw, volume, 'covers')
        b = self.board
        from unicorn import UC_HOOK_CODE
        b.uc.hook_add(UC_HOOK_CODE, self._entered, begin=self.frame_entry, end=self.frame_entry)
        b.uc.ctl_remove_cache(self.frame_entry, self.frame_entry + 2)
        self.covers = data_symbol(elf, '4view6COVERS')
        self.after = bool(self.covers)
        watch_calls(b, elf, '4View5slice' if self.after else '4View12follow_cover', self.calls)

    def _entered(self, uc, address, size, _):
        self.entries.append((self.board.now(), len(self.board.vop_runs)))

    def lap(self):
        if not hasattr(self, 'passes'):
            return super().lap()
        frames = len(self.entries)
        before = self.board.thread_total
        super().lap()
        self.passes.append((self.board.thread_total - before, self.board.ms,
                            len(self.entries) > frames))
        stream = self.board.panel
        if len(stream) > self.fed:
            self.screen.feed(stream[self.fed:])
            self.fed = len(stream)
            x, y, w, h = ART
            art = tuple(self.screen.pixels[(y + r) * panel.WIDTH + x:(y + r) * panel.WIDTH + x + w]
                        for r in range(h))
            if not self.arts or self.arts[-1][1] != art:
                self.arts.append((self.board.ms, art))

    def counts(self):
        """Covers whose decode started, and finished (view.rs COVERS)."""
        if not self.after:
            return (0, 0)
        return self.board.word(self.covers), self.board.word(self.covers + 4)

    def frames(self, since_ms):
        """(duration ms, entry ms) of the frames entered since `since_ms`."""
        b, out = self.board, []
        for i, (at, first) in enumerate(self.entries):
            end = self.entries[i + 1][1] if i + 1 < len(self.entries) else len(b.vop_runs)
            runs = b.vop_runs[first:end]
            ms = at / b.per_ms
            if runs and ms >= since_ms:
                out.append(((runs[-1][2] - at) / b.per_ms, ms))
        return out


def main():
    path = Path(sys.argv[1]) if len(sys.argv) > 1 else FIRMWARE / 'out' / 'neo.img'
    elf = Path(sys.argv[2]) if len(sys.argv) > 2 else FIRMWARE / 'target' / 'thumbv7m-none-eabi' / 'release' / 'neo-device'
    started = time.monotonic()
    made = covers()
    cfg = tp.settings(jack_pause='off', focus='off', motion='off', repeat='one')
    volume = tl.card(cfg, [(VECTOR, None)] + [(VECTOR, jpeg) for _, jpeg, _ in made])
    p = Player(path.read_bytes(), volume, elf)
    b = p.board
    hz = b.core0_hz
    p.until(lambda: any(w for w, _ in b.played), 4000, 'the first sound')
    p.tap(OK_KEY)                       # Home: Now Playing
    p.settle()
    print(f'{"after" if p.after else "before"} unit 4o: core 0 at {hz / 1e6:.1f} MHz, one '
          f'instruction a cycle (assumed); focus mode off')
    failures, rows, keys = [], [], {}
    for n, (name, jpeg, shows) in enumerate(made):
        started_count, done_count = p.counts()
        calls_from, passes_from, arts_from = len(p.calls), len(p.passes), len(p.arts)
        long_at = p.hold_vol_up()
        if p.after:
            p.until(lambda: p.counts()[0] > started_count, 1000, f'{name}: the decode start')
            begun = b.ms
            if name.startswith('baseline 1200'):
                p.run(300)
                up = p.tap(tl.VOL_UP)
                keys['Vol+ tap'] = p.volume_write_after(up) - up
                keys['wheel detent'] = p.wheel_turn()
            end = b.ms + DECODE_LIMIT_MS
            # Until it shows, or no slice ran for 300 ms (a refused file).
            while (p.counts()[1] == done_count and b.ms < end
                   and b.ms - max((c[2] for c in p.calls[calls_from:] if c[0] > SLICE_MIN), default=b.ms) < 300):
                p.lap()
            p.run(100)
            ok = p.counts()[1] > done_count
            # Every pass calls slice(): those since the decode started.
            slices = [c for c in p.calls[calls_from:] if c[1] >= begun]
            thread = sum(c[0] for c in slices)
            first = begun
            wall = (p.arts[-1][0] - first) if ok else None
        else:
            p.run(300)
            p.settle(DECODE_LIMIT_MS)
            slices = [max(p.calls[calls_from:], default=(0, b.ms, b.ms))]
            thread = slices[0][0]
            ok = None
            wall = slices[0][2] - slices[0][1]
        window = p.passes[passes_from:]
        quiet = max((t for t, _, framed in window if not framed), default=0)
        # From the first slice on: the track change's own frame comes first.
        since = first if p.after else long_at
        frames = p.frames(since)
        longest_frame = max((d for d, _ in frames), default=0)
        # Every frame entered, drawn or not: how long the screen waited.
        entered = [at / b.per_ms for at, _ in p.entries if at / b.per_ms >= since]
        gaps = [y - x for x, y in zip(entered, entered[1:])]
        arts = [a for _, a in p.arts[arts_from:]]
        rows.append((name, len(jpeg), ok, thread * 1000 / hz, wall, quiet * 1000 / hz,
                     len(frames), longest_frame, max(gaps, default=0), len(arts)))
        print(f'  {name} ({len(jpeg) // 1024} KiB): '
              + (f'{"shows" if ok else "does not show"}; ' if p.after else '')
              + f'decode {thread * 1000 / hz:,.0f} ms of the thread'
              + (f', {wall} ms to the screen' if wall is not None else '')
              + f'; longest pass without a frame {quiet * 1000 / hz:.2f} ms; {len(frames)} frames, '
              f'longest {longest_frame:.2f} ms, entered at most {max(gaps, default=0):.1f} ms apart; '
              f'{len(arts)} art box states')
        if not p.after:
            continue
        if ok != shows:
            failures.append(f'{name}: shows {ok}, expected {shows}')
        if quiet * 1000 / hz > PASS_MS:
            failures.append(f'{name}: a pass took {quiet * 1000 / hz:.2f} ms')
        if max(gaps, default=0) > GAP_MS:
            failures.append(f'{name}: frames {max(gaps):.1f} ms apart')
        if longest_frame >= FRAME_MS:
            failures.append(f'{name}: a frame took {longest_frame:.2f} ms')
        # The tile, or the old cover then the tile, then the new cover:
        # never a state between.
        if ok and len(arts) > 3:
            failures.append(f'{name}: the art box went through {len(arts)} states')
    if p.after:
        started_count, _ = p.counts()
        p.redraws()
        p.settle()
        again = p.counts()[0] - started_count
        print(f'leaving Now Playing and coming back: {again} decodes started')
        if again:
            failures.append('returning to Now Playing decoded the cover again')
        print(f'during the 1200 x 1200 decode: {", ".join(f"{k} to the DAC {v} ms" for k, v in keys.items())}')
        if not keys or max(keys.values()) > KEY_MS:
            failures.append(f'keys during the decode: {keys}')
    under = p.underruns()
    print(f'underruns: {under}')
    if p.after and under:
        failures.append(f'{under} underruns')
    assert not failures, '; '.join(failures)
    print(f'test_cover: {"every check holds" if p.after else "before numbers only"}; '
          f'{time.monotonic() - started:.0f} s')



if __name__ == '__main__':
    main()
