#!/usr/bin/env python3
"""The library as a city, `./build.sh --city`, on the emulated player with
core 1 (device/src/city.rs, crates/city, crates/plate).

The card has SONGS songs of ten kinds by sixty artists; a few have sound.

1. Music, the first time: the map is built and written to its room in
   /NEOCE.IDX, and no other block of the card changes. OK goes down from the
   map to a neighborhood, an artist and a song, and plays it, the wheel skips
   to the next one, a tap of Power opens the player and one in the city
   shuffles. Holding OK goes back up, and from the map Home.
2. Booted again on that card: the city is up at once, and the map's only
   blocks written are those of a song that was played. In the capital, OK in
   a room changes its setting and what stands there, and Back from a room's screen is to the room.
   A frame reads no code from the eMMC, unless its copies in RAM were spoiled.

Every frame takes under FRAME_MS, but for the one in which a setting goes to
the card: the code's two halves are loaded for each and
the lots read from the card in it. No case has an underrun, and the stack
keeps SPARE bytes.

Needs: ./build.sh --city (out/city.img, target/city), the core-1 vectors and
fsck.fat.

Usage: python3 firmware/tests/test_city.py [SHOTS [flight] [city] [crowded]]   (a folder for pictures, and
the parts to run, if not all)
"""
import struct
import sys
import time
from pathlib import Path

from unicorn import UC_HOOK_CODE

FIRMWARE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(FIRMWARE / 'tests'))
import machine  # noqa: E402
import panel  # noqa: E402
import test_library  # noqa: E402
import test_lists as tl  # noqa: E402
import test_play as tp  # noqa: E402
import test_settings_write as tw  # noqa: E402
import test_ui as tu  # noqa: E402
from machine import symbols  # noqa: E402

IMAGE = FIRMWARE / 'out' / 'city.img'
ELF = FIRMWARE / 'target' / 'city' / 'thumbv7m-none-eabi' / 'release' / 'neo-device'
# This build's programs draw where they would sleep.
machine.CORE1_BUILD = FIRMWARE / 'target' / 'city' / 'core1-hand'
SONGS = 600
KINDS = ['Ambient', 'Techno', 'Jazz', 'Hip Hop', 'Metal', 'Classical', 'Folk', 'Soul', 'Indie Rock', 'Pop']
FRAME_MS = 36                       # paused, at 96 MHz: the panel's bus alone takes 22.4
SPARE = 1_024
IDX, CFG = 'NEOCE   IDX', 'NEOCE   CFG'
MAP_BYTES = 512 * 26_300             # crates/playback library.rs
# The parts of the flight at the start, and when a picture is taken of each.
FLIGHT = [('stars', 1_500), ('name', 2_450), ('bubbles', 4_000), ('through', 5_500), ('sun', 7_000),
          ('planet', 8_700), ('fall', 9_700), ('clouds', 10_400)]
FLIGHT_MS = 50
LANDS_MS = 2_600                    # from the planet to the map
STRIPS = 20                         # tiles of a frame, each a DMA run
LINES, ROWS = 120, 320              # or every other column, each a run
CONFIG = (b'neo-settings 1\ntaught on\npower-off 0\nscreen-off 0\nrepeat all\nlast /M00/S000.FLA\n')


def card(songs=SONGS, more=(), config=CONFIG):
    tracks = []
    for n in range(songs):
        artist = n * 7 % 60
        tags = [f'TITLE=Song {n}', f'ALBUM=Album {n * 7 % 120}', f'ARTIST=Artist {artist}',
                f'GENRE={KINDS[artist % 10]}']
        data = tu.flac(tu.LONG, tags) if n % 10 == 0 else test_library.minimal_flac(tags)
        tracks.append((f'S{n:03}    FLA', data))
    folders = [(f'M{k:02}        ', tracks[k * 100:(k + 1) * 100]) for k in range(-(-songs // 100))]
    return tw.card([(CFG, config.ljust(4096, b'\n')), *more] + folders)


def region(blocks):
    """The LBAs of the map in /NEOCE.IDX: the end of the small covers'."""
    first, size = tw.root_files(blocks)[IDX]
    lbas = [tp.DATA + c - 2 for c in tw.chain(blocks, first)]
    head = blocks[lbas[0]]
    at, length = struct.unpack_from('<II', head, 84)
    assert head[92:96] == b'MAP1' and at + length <= size and length > MAP_BYTES, (at, length, size)
    end = (at + length) // 512
    return lbas[end - MAP_BYTES // 512:end]


HOT = 5                             # overlays of the city's frames, with copies in RAM
START = 4_000_000                   # instructions, less than up to the first frame


class Player(tl.Player):
    """Goes by the clock, not from one rest to the next: the city draws one
    frame after another."""
    shots = None
    pace = 1

    def __init__(self, raw, blocks, total):
        # Not `test_boot.boot`: the thread does not rest while it flies.
        self.before = dict(blocks)
        self.board = machine.Board(raw, card=(lambda lba: self.before.get(lba, bytes(512)), total), core1=True)
        self.board.pins = {tu.POWER_KEY: 0, tu.OK_KEY: 1, tu.WHEEL_A: 0, tu.WHEEL_B: 0}
        self.mirror = tu.Wheel()
        self.mirror.poll(0, 0)
        try:
            self.board.start(None, START)
        except machine.NoWfi:
            pass
        [entry] = [a & ~1 for name, a in symbols(ELF).items() if name.endswith('4View5frame')]
        self.entries = []           # (core-0 time, DMA runs before it) per View::frame
        uc, board = self.board.uc, self.board
        uc.hook_add(UC_HOOK_CODE, lambda *_: self.entries.append((board.now(), len(board.vop_runs))),
                    begin=entry, end=entry)
        uc.ctl_remove_cache(entry, entry + 2)

    def home(self, flies=True):
        """Any key ends the flight at the start, in the city; Back is Home."""
        self.until(self.frames, 3_000)
        if flies:
            self.do('wheel 1\nwait 60')
        self.do('hold ok 800\nwait 60')

    def lap(self):
        self.board.run_for(self.pace)

    def wheel(self, steps):
        # A millisecond here is not one of the firmware's samples, and both
        # of the wheel's pins changing between two samples has no direction.
        self.pace = 3
        super().wheel(steps)
        self.pace = 1

    def frames(self):
        """The milliseconds of each whole frame of the city since the last call."""
        done, runs = [], self.board.vop_runs
        for (at, first), (_, end) in zip(self.entries, self.entries[1:]):
            if end - first in (STRIPS, LINES):
                done.append((runs[end - 1][2] - at) / self.board.per_ms)
        self.entries = self.entries[-1:]
        return done

    def shot(self, name):
        """Waits for a frame's end, and returns how many colours it has."""
        runs = self.board.vop_runs
        for _ in range(100):
            first = self.entries[-1][1] if self.entries else len(runs)
            if len(runs) > first and len(runs) - first == (LINES if runs[first][3] == ROWS // 2 else STRIPS):
                break
            self.lap()
        pixels = self.frame()
        if self.shots:
            Path(self.shots, f'{name}.png').write_bytes(panel.to_png(pixels))
        return len(set(pixels))

    def words(self):
        """The places of the white of the words on a room."""
        return {i for i, v in enumerate(self.frame()[24 * 240:236 * 240]) if v == 0xFFFF}

    def report(self):
        bss = bytes(self.board.uc.mem_read(self.board.bss[0], self.board.bss[1] - self.board.bss[0]))
        return struct.unpack_from('<11I', bss, bss.find(b'NEOPLAY1') + 8)

    def until(self, what, limit, every=1):
        """Laps until `what()`, asked `every` ms; the milliseconds it took."""
        start = self.board.ms
        while not what():
            assert self.board.ms - start < limit, f'not within {limit} ms'
            self.laps(every)
        return self.board.ms - start

    def walk(self, name, steps, colours=60, most=FRAME_MS):
        self.do(steps)
        got = self.shot(name)
        ms = self.frames()
        assert ms and max(ms) < most, f'{name}: frames of {[round(v, 1) for v in ms]} ms'
        assert got > colours, f'{name}: {got} colours'
        self.timed = getattr(self, 'timed', []) + ms
        print(f'  {name:<14} {len(ms):>3} frames, {sum(ms) / len(ms):.1f} ms each, longest {max(ms):.1f}; '
              f'{got} colours', flush=True)


def flight(raw):
    """The flight at the start: over a new card, whose map is built on the
    way, and over that card again, as on every later start."""
    before, total = card(40)
    p = Player(raw, before, total)
    ms = p.until(lambda: IDX in tw.root_files(p.card()) and any(
        lba == region(p.card())[0] and any(b) for lba, b in tw.writes(p.board)), 16_000, 100)
    p.laps(LANDS_MS)
    landed(p)
    blocks = p.card()
    print(f'flight: the map of a new card was there {ms} ms after the start', flush=True)
    p = Player(raw, blocks, total)
    p.until(p.frames, 3_000)
    start = p.board.ms
    for name, end in FLIGHT:
        ms, since = [], p.board.ms
        while p.board.ms - start < end:
            p.laps(20)
            ms += p.frames()
        rate = 1_000 * len(ms) / (p.board.ms - since)
        got = p.shot(f'flight {name}')
        print(f'  {name:<14} {len(ms):>3} frames, {rate:.0f} a second, {sum(ms) / len(ms):.1f} ms each, '
              f'longest {max(ms):.1f}; {got} colours', flush=True)
        assert max(ms) < FLIGHT_MS, f'{name}: {[round(v, 1) for v in ms]}'
    p.laps(500)
    landed(p)
    # Without animations there is none, not even while the card is read: a
    # line of words over nothing.
    p = Player(raw, *card(40, config=CONFIG + b'motion off\n'))
    p.until(p.frames, 3_000)
    p.laps(600)
    got = p.shot('no flight')
    assert got < 200, f'it flies with {got} colours, without animations'


def landed(p):
    p.frames()
    p.walk('landed', 'wait 1200')
    p.home(flies=False)
    p.frames()
    p.laps(300)
    assert not p.frames(), 'Back from the map is not Home'
    # No look at the underruns: nine of ten songs of this card are empty, and
    # the song after them comes late.
    used = p.board.stack_used()
    assert used < 16_384 - SPARE, f'the stack took {used} of 16384 bytes'


def first_time(raw):
    before, total = card()
    p = Player(raw, before, total)
    p.home()
    p.until(lambda: IDX in tw.root_files(p.card()) and p.report()[0] == 1, 9_000, 100)
    p.laps(300)
    p.do('press ok\npress ok\nhold ok 800\nwheel 1')    # paused, and Home's Music
    p.shot('home')
    built, made = p.card(), len(tw.writes(p.board))
    p.frames()
    p.do('press ok')
    p.shot('building')
    head = region(built)[0]
    ms = p.until(lambda: any(lba == head and any(b) for lba, b in tw.writes(p.board, made)), 6_000, 10)
    print(f'  the map of {SONGS} songs is on the card {ms} ms after OK', flush=True)
    p.frames()
    p.walk('map', 'wait 900')
    log = {lba for lba, _ in tw.writes(p.board, made)}
    own = set(region(built))
    cfg = {tp.DATA + c - 2 for c in tw.chain(built, tw.root_files(built)[CFG][0])}
    assert log and log <= own | cfg, f'the city wrote blocks {sorted(log - own - cfg)[:8]}'
    p.walk('above', 'press ok\nwait 1500')
    p.walk('artist', 'press ok\nwait 700')
    p.walk('song', 'press ok\nwait 700')
    p.do('press ok')
    p.until(lambda: p.report()[0] == 1, 1_500)
    p.walk('playing', 'wait 1200')
    was = p.report()[1]
    p.walk('next', 'wheel 1\nwait 900')
    assert p.report()[1] != was, 'the wheel did not skip'
    p.do('press ok\nhold ok 800\nhold ok 800\nhold ok 800\nhold ok 800\nhold ok 800\nwait 300')
    p.shot('left')
    p.frames()
    p.laps(300)
    assert not p.frames(), 'the city still draws'
    after = p.card()
    tw.check_clean(after, total, 'the card with the map')
    tw.check_reach(before, after, 'the city')
    assert p.underruns() == 0
    used = p.board.stack_used()
    assert used < 16_384 - SPARE, f'the stack took {used} of 16384 bytes'
    print(f'city: built in {ms} ms, {len(p.timed)} frames of {sum(p.timed) / len(p.timed):.1f} ms, longest '
          f'{max(p.timed):.1f}; fsck.fat passes the card; stack {used} of 16384 bytes; 0 underruns', flush=True)
    return after, total


def kept(p):
    """A frame's code comes from its copies in RAM, or from the eMMC once
    something else has used that RAM (device/src/overlay.rs, `KEPT`)."""
    [at] = [a for name, a in symbols(ELF).items() if name.endswith('7overlay4KEPT')]

    def copies():
        return [a for a in struct.unpack('<48I', p.board.uc.mem_read(at, 192))[::2] if a]

    def reads():
        seen = len(p.board.emmc_events)
        p.frames()
        p.laps(150)
        ms = p.frames()
        assert ms and max(ms) < FRAME_MS, f'frames of {[round(v, 1) for v in ms]} ms'
        return sum('cmd' in e for e in p.board.emmc_events[seen:])

    whole = copies()
    assert len(whole) == HOT and reads() == 0, f'{len(whole)} copies, and the eMMC was read'
    for a in whole:
        p.board.uc.mem_write(a + 1024, bytes(b ^ 0x55 for b in p.board.uc.mem_read(a + 1024, 1)))
    again = reads()
    assert again and copies() == whole and reads() == 0, f'{again} reads after the copies were spoiled'
    print(f'  {HOT} overlays have copies in RAM; spoiled, they were read again with {again} commands to the eMMC')


def same(a, b):
    """Whether two sets of `words` are the same ones. The eye drifts, so they
    may be two pixels apart each way, and the light over the room beats."""
    shifts = ({i + x + 240 * y for i in b} for y in range(-2, 3) for x in range(-2, 3))
    both, s = max(((len(a & s), s) for s in shifts), key=lambda v: v[0])
    return both > 0.8 * len(a | s) > 100


def again(raw, blocks, total):
    p = Player(raw, blocks, total)
    p.home()
    p.until(lambda: p.report()[0] == 1, 9_000)
    p.do('press ok\npress ok\nhold ok 800\nwheel 1')
    made = len(tw.writes(p.board))
    p.frames()
    start = p.board.ms
    p.do('press ok')
    p.until(lambda: p.frames(), 700)
    ms = p.board.ms - start
    p.walk('again', 'wait 600')
    kept(p)
    own = set(region(blocks))
    log = {lba for lba, _ in tw.writes(p.board, made)} & own
    assert not log, f'the map was written again: {len(log)} blocks'
    # The capital comes before the first city, and Focus mode is its eleventh
    # room.
    p.walk('capital', 'wheel -1\nwait 900')
    p.walk('setting', 'press ok\nwait 900\nwheel 10\nwait 1500')
    woods = p.frame()
    p.do('press ok')
    p.until(lambda: b'\nfocus off' in tw.read_file(p.card(), CFG), 4_500, 100)
    # Paused, and one of them waits for the card to have the setting.
    p.walk('changed', 'wait 100', most=FRAME_MS + 9)
    # The woods round the memorial are a market now.
    p.laps(1_500)
    p.shot('market')
    built = sum(a != b for a, b in zip(woods[:256 * 240], p.frame()))
    assert built > 2_000, f'only {built} pixels show that focus mode is off'
    # Power opens a screen, and Back from there is to the room.
    p.do('wheel -4\nwait 1500')
    p.shot('door')
    words = p.words()
    p.do('press ok\nwait 500')
    p.shot('inside')
    p.frames()
    p.laps(300)
    assert not p.frames(), 'the city draws over the screen'
    p.do('hold ok 800\nwait 1500')
    p.shot('door_again')
    assert same(words, p.words()), 'Back from a room was not to the room'
    p.frames()
    p.do('hold ok 800\nwait 500')
    p.do('press power')
    p.until(lambda: p.report()[0] == 1, 1_500)
    p.walk('shuffled', 'wait 1200')
    assert p.underruns() == 0
    print(f'again: the city was up {ms} ms after OK, with no write; OK in a room of the capital turned focus '
          f'mode off on the card and changed {built} pixels of the city, and Back from another was to its room; a '
          f'tap of Power shuffled it and flew to the song; 0 underruns')


def crowded(raw):
    """A card with room for the index and not for the map."""
    blocks, _ = card(10)
    fat = tw.fat_entries(blocks)
    used = sum(1 for c in range(2, tp.CLUSTERS + 2) if fat[c] & 0x0FFFFFFF)
    room = MAP_BYTES // 512
    before, total = card(10, [('FILLER  BIN', bytes((tp.CLUSTERS - used - room) * 512))])
    p = Player(raw, before, total)
    p.home()
    p.until(lambda: IDX in tw.root_files(p.card()) and p.report()[0] == 1, 9_000, 100)
    size = tw.root_files(p.card())[IDX][1]
    assert size < MAP_BYTES, size
    p.do('press ok\npress ok\nhold ok 800\nwheel 1\nwait 300')
    p.shot('crowded home')
    home = p.frame()
    p.do('press ok\nwait 600')
    p.shot('crowded music')
    assert p.frame() != home, 'Music did not open'
    p.frames()
    p.laps(200)
    assert not p.frames(), 'the city draws without a map'
    p.do('wheel 1\npress ok\nwait 400')
    p.shot('crowded list')
    after = p.card()
    tw.check_clean(after, total, 'the crowded card')
    tw.check_reach(before, after, 'the crowded card')
    print(f'crowded: with {room} free clusters the index is {size:,} bytes and Music opens as text')


def main():
    started = time.monotonic()
    if len(sys.argv) > 1:
        Player.shots = sys.argv[1]
    raw = IMAGE.read_bytes()
    parts = sys.argv[2:] or ['flight', 'city', 'crowded']
    if 'flight' in parts:
        flight(raw)
    if 'city' in parts:
        blocks, total = first_time(raw)
        again(raw, blocks, total)
    if 'crowded' in parts:
        crowded(raw)
    print(f'test_city: passed; {time.monotonic() - started:.0f} s')


if __name__ == '__main__':
    main()
