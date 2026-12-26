#!/usr/bin/env python3
"""What moves on the screen, on the emulated player.

The image boots under tests/machine.py with core 1 on tests/test_ui.py's
card, animations, focus mode and the visualizer on (their defaults), and
is timed as tests/test_frame.py times it: each frame from View::frame's
entry to its last byte on the panel. Six walks run side by side, a
process each:

- lists: Home's selection glides, Music slides in and two folders over it, a
  list of 14 rows scrolls down and back, and pages slide back out.
- player: the cover grows from Home's card into Now Playing, and the lock
  screen drops over it and leaves.
- moments: a favourite's spine dropping into Add's panel, the cover shrinking back to Home, and a skip,
  whose cover comes in from the side. A skip fills the audio's buffer for
  the new track first, so one frame of it may be late, by less than a third.
- focus: Now Playing's wave travels. After five idle seconds focus mode
  shows the spectrum, whose bars must move with the sound, and a tap of
  Vol+ must reach the DAC, show in the bars' place for a second, and leave the
  controls hidden.
- grid: the album grid scrolls while its covers are made, and back over
  covers that are there.
- dark: a detent in Find seeks, here past the end of the one-second
  track, which must go on playing. The lock screen's bars must fall to
  rest within a second of a pause. With the screen dark, Vol+ must reach
  the DAC.

Every frame must take under 16.67 ms (60 fps), less what core 0 waits for
the card in it. Those waits are the audio's: when the next track opens in
the middle of a full frame, its reads come first and that frame is late.
The first track here lasts a second, so it happens in about one slide of
sixteen. With them a frame must take under 20 ms. A page must take at least
SLIDE_FRAMES frames to slide in, every one there is time for, and nothing
may underrun once the player is up.

Needs: ./build.sh (out/neo.img, target/thumbv7m-none-eabi), the core-1
vectors.

Usage: python3 firmware/tests/test_motion.py [image [elf]]
"""
import multiprocessing
import sys
import time
from pathlib import Path

FIRMWARE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(FIRMWARE / 'tests'))
import test_albums  # noqa: E402
import test_frame  # noqa: E402
import test_play  # noqa: E402
import test_ui  # noqa: E402
from machine import NO_KEY, symbols  # noqa: E402

CFG = b'neo-settings 1\ntaught on\npower-off 0\nrepeat one\nplayer theater\nlast /Horizons/01 Ember.flac\n'
NOISE = 'flac_96k_s24_2ch_noise'
# crates/ui screens.rs SPECTRUM.
BARS = (12, 268, 216, 44)
# crates/ui ui.rs SLIDE_MS, and the frames a page must take to slide in: every
# one the panel can show. A frame begins every 16 ms (view.rs FRAME_MS), the
# first of them a frame in. What is left of the way falls off as a cube, so
# the frames that find a pixel or more of the 240 left are drawn, and one
# more puts the page to rest. At 120 ms that is 6 and 1; at the 220 ms of
# before it was 11 and 1.
FRAME_MS, SLIDE_MS = 16, 120
SLIDE_FRAMES = sum(240 * (1 - t / SLIDE_MS) ** 3 >= 1 for t in range(FRAME_MS, SLIDE_MS, FRAME_MS)) + 1
HOLD_MS = test_play.OK_PRESS_MS + 20
WITH_CARD = 20.0                    # ms, a frame with the card's waits in it


class Walk:
    def __init__(self, image, elf, screen_off=0, volume=None):
        [entry] = [a & ~1 for name, a in symbols(elf).items() if name.endswith('4View5frame')]
        test_ui.CFG = (CFG + f'screen-off {screen_off}\n'.encode()).ljust(1024, b'\n')
        # The track that plays has a sound that changes from moment to moment.
        [plays] = [i for i, t in enumerate(test_ui.TRACKS) if t[0].encode() in CFG]
        track = test_ui.TRACKS[plays]
        test_ui.TRACKS[plays] = (track[0], NOISE, *track[2:])
        volume = volume or test_ui.card()[0]
        self.dev = test_frame.Device(Path(image).read_bytes(), volume, entry)
        self.board = board = self.dev.board
        self.waits = []             # (core-0 time, cycles) per wait for the card
        timing = board.sd.timing

        def hold(until, held=timing.hold):
            at = board.now()
            held(until)
            self.waits.append((at, board.now() - at))
        timing.hold = hold
        while not any(w for w, _ in self.board.played):
            self.dev.lap()
        self.dev.laps(300)

    def report(self):
        return test_play.report(self.board)

    def during(self, name, act, laps=300, late=0):
        """Runs `act` and what it sets off; checks and returns its frames,
        in ms. `late` of them may take up to a third longer."""
        first = len(self.dev.frames)
        act()
        self.dev.laps(laps)
        per_ms, ms, drawn = self.board.per_ms, [], []
        self.begun = []             # when each frame began, in ms
        for cycles, runs in self.dev.frames[first:]:
            end = runs[-1][2]
            card = sum(n for at, n in self.waits if end - cycles <= at < end)
            self.begun.append((end - cycles) / per_ms)
            ms.append(cycles / per_ms)
            drawn.append((cycles - card) / per_ms)
        self.waits.clear()
        assert ms, f'{name}: no frame'
        note = f' ({max(drawn):.2f} without the card)' if max(ms) >= test_frame.FRAME_60 else ''
        print(f'  {name:<22} {len(ms):>3} frames, longest {max(ms):5.2f} ms{note}', flush=True)
        over = sorted(drawn)[len(drawn) - late:]
        rest = sorted(drawn)[:len(drawn) - late]
        assert max(rest) < test_frame.FRAME_60, f'{name}: a frame took {max(rest):.2f} ms'
        assert all(v < test_frame.FRAME_60 * 4 / 3 for v in over), f'{name}: a frame took {over} ms'
        assert late or max(ms) < WITH_CARD, f'{name}: a frame took {max(ms):.2f} ms with the card'
        return ms

    def page(self, name, act, late=0):
        self.during(name, act, late=late)
        # The most frames begun within the time a slide takes.
        at = self.begun
        most = max(sum(t <= u < t + SLIDE_MS for u in at) for t in at)
        print(f'    {most} of them within {SLIDE_MS} ms', flush=True)
        assert most >= SLIDE_FRAMES, f'{name}: {most} frames in {SLIDE_MS} ms are no slide'

    def bars(self):
        x, y, w, h = BARS
        pixels = self.dev.frame()
        return [tuple(pixels[r * 240 + x:r * 240 + x + w]) for r in range(y, y + h)]

    def volume_after(self, ms):
        return any(at >= ms and line.startswith('i2c w 0x66 09000')
                   for line, at in zip(self.board.i2c, self.board.i2c_ms))

    def tap_volume(self):
        self.board.ladder = test_ui.LADDER['volup']
        self.dev.laps(60)
        self.board.ladder = NO_KEY
        self.dev.laps(40)

    def end(self):
        # From the boot on, through the making of the card's first index.
        under = self.report()[2]
        assert under == 0, f'{under} underruns'


def lists(image, elf):
    w = Walk(image, elf)
    dev = w.dev
    w.during('selection glides', lambda: dev.wheel(1))
    w.page('Music slides in', lambda: dev.ok(60))
    w.during('to the folders', lambda: dev.wheel(4))
    w.page('the folders slide in', lambda: dev.ok(60))
    w.during('to the folder', lambda: dev.wheel(1))
    w.page('a folder slides in', lambda: dev.ok(60))
    for turn in (1, -1):
        w.during(f'rows scroll, {turn:+}', lambda: [dev.wheel(turn) for _ in range(9)])
    w.page('back', lambda: dev.ok(HOLD_MS))
    w.page('back to Music', lambda: dev.ok(HOLD_MS))
    w.page('back to Home', lambda: dev.ok(HOLD_MS))
    w.end()


def player(image, elf):
    w = Walk(image, elf)
    dev = w.dev
    w.page('the cover grows', lambda: dev.ok(60))
    w.page('the lock drops', lambda: dev.power(800))
    w.page('and leaves', dev.power)
    w.end()


def moments(image, elf):
    w = Walk(image, elf)
    dev = w.dev
    dev.ok(60)
    dev.laps(300)
    # Find, Add, turned from Play next to Favourites.
    dev.power()
    dev.power()
    w.tap_volume()
    w.tap_volume()
    dev.laps(300)
    w.page('a favourite', lambda: dev.ok(60))
    dev.ok(500)                         # leaves Add
    dev.laps(300)
    w.page('the cover shrinks', lambda: dev.ok(760))
    dev.ok(60)
    dev.laps(300)

    def skip():
        w.board.ladder = test_ui.LADDER['volup']
        dev.laps(760)
        w.board.ladder = NO_KEY
    w.page('a skip', skip, late=1)
    w.end()


def focus(image, elf):
    w = Walk(image, elf)
    dev = w.dev
    ms = w.during('Now Playing, the wave', lambda: dev.ok(60), 1200)
    assert len(ms) > 25, f'the wave moved in {len(ms)} frames of 1.2 s'
    # Five idle seconds hide the controls.
    dev.laps(3700)
    w.during('focus mode', lambda: None, 500)
    views = set()
    for _ in range(6):
        dev.laps(60)
        views.add(tuple(w.bars()))
    assert len(views) >= 5, f'the spectrum shows {len(views)} pictures in 6 looks'
    at = w.board.ms
    w.during('volume while hidden', w.tap_volume, 900)
    assert w.volume_after(at), 'Vol+ did not reach the DAC in focus mode'
    # The spectrum is back: the controls stayed hidden.
    before = len(dev.frames)
    w.during('the bars again', lambda: None, 300)
    assert len(dev.frames) - before > 15, 'the bars stopped'
    w.end()


def dark(image, elf):
    """The lock screen, a pause under it, and the volume in the dark."""
    w = Walk(image, elf, screen_off=2)
    dev = w.dev
    w.during('the lock screen', lambda: dev.power(800))
    dev.power()
    # Home's first tile is Now Playing: OK there, then OK to pause.
    dev.ok(60)
    dev.laps(300)
    # A detent in Find: past the end of the one-second track, which the
    # queue starts again. OK ends Find.
    dev.power()
    dev.wheel(1)
    dev.laps(400)
    assert w.report()[0] == 1 and any(v for v, _ in w.board.played[-400:]), \
        'a seek past the end stopped the player'
    dev.ok(60)                          # done with Find
    dev.ok(60)
    dev.power(800)
    dev.laps(1000)
    rest = w.bars()
    dev.laps(100)
    assert w.bars() == rest, 'the bars move in a pause'
    assert not any(len(set(row)) > 4 for row in rest[:-8]), 'the bars stand in a pause'
    dev.power()
    # The screen goes dark after its two seconds; the key still works.
    dev.laps(2600)
    first, at = len(dev.frames), w.board.ms
    dev.laps(100)
    assert len(dev.frames) == first, 'the screen is not dark'
    w.tap_volume()
    assert w.volume_after(at), 'Vol+ did not reach the DAC with the screen dark'
    w.end()


def grid(image, elf):
    blocks, total = test_albums.card(CFG.replace(b'/Horizons/01 Ember.flac', b'/MUSIC/A.FLA'))
    w = Walk(image, elf, volume=(lambda lba: blocks.get(lba, bytes(512)), total))
    dev = w.dev
    dev.wheel(1)
    dev.ok(60)
    dev.laps(300)
    dev.wheel(1)
    w.page('the grid slides in', lambda: dev.ok(60))
    w.during('covers are made', lambda: dev.wheel(13), 1500)
    w.during('the grid scrolls back', lambda: dev.wheel(-13))
    w.page('an album slides in', lambda: dev.ok(60))
    w.end()


PARTS = {'lists': lists, 'grid': grid, 'player': player, 'moments': moments, 'focus': focus, 'dark': dark}


def run(part, image, elf):
    started = time.monotonic()
    PARTS[part](image, elf)
    print(f'{part}: passed in {time.monotonic() - started:.0f} s', flush=True)


def main():
    image = sys.argv[1] if len(sys.argv) > 1 else FIRMWARE / 'out' / 'neo.img'
    elf = sys.argv[2] if len(sys.argv) > 2 else (
        FIRMWARE / 'target' / 'thumbv7m-none-eabi' / 'release' / 'neo-device')
    jobs = [multiprocessing.Process(target=run, args=(part, image, elf)) for part in PARTS]
    for job in jobs:
        job.start()
    for job in jobs:
        job.join()
    assert all(job.exitcode == 0 for job in jobs), 'a walk failed'
    print('test_motion: every frame within 16.67 ms but for the audio\'s card reads, pages slide, the bars follow the sound, '
          'the volume works hidden and dark, no underrun')


if __name__ == '__main__':
    main()
