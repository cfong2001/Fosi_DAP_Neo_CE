#!/usr/bin/env python3
"""Favourites, Recently added, Most played and a list made on the player, on the emulated player, with
core 1, on a card of four one-second tracks (DESIGN.md, "Lists that fill
themselves"; crates/playback/src/marks.rs).

1. The resumed track repeats, and each time round counts as a play. Add,
   turned to Favourites, marks it on Now Playing and two others in the
   browser, one of which is unmarked again. Add, turned to the new list,
   puts C, A and B in and takes B out. The marks and the list in /NEOCE.IDX say just that. No other
   block of the card changes but /NEOCE.CFG's, fsck.fat passes the card,
   and passes it as a power cut after each write would leave it.
2. Booted again with one track deleted from the card, so the index is built
   anew: the marks and the list are the same in the new file. Recently added plays the
   track with the newest date first; Favourites plays its second track.
3. Booted again: that track resumes, and Previous goes to the favourite
   before it, not to the track before it in the folder. Most played starts
   with the track of the most plays, and the made list plays its own two.

4. On a card of two albums of two tracks: an album becomes favourites with
   one OK and gives them up with the next. Add open on Now Playing says
   "adds" or "takes out" for the track that plays, as they go by.

No case has an underrun.

Needs: ./build.sh (out/neo.img, target/core1), the core-1 vectors and
fsck.fat.

Usage: python3 firmware/tests/test_lists.py
"""
import struct
import sys
import time
from pathlib import Path

FIRMWARE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(FIRMWARE / 'tests'))
import panel  # noqa: E402
import test_boot  # noqa: E402
import test_play as tp  # noqa: E402
import test_settings_write as tw  # noqa: E402
import test_ui as tu  # noqa: E402

IDX, CFG = 'NEOCE   IDX', 'NEOCE   CFG'
CONFIG = b'neo-settings 1\ntaught on\nfocus off\nmotion off\nrepeat one\nlast /MUSIC/A.FLA\n'.ljust(4096, b'\n')
# The FAT date each track carries: B came to the card last.
DATES = {'A': 0x5781, 'B': 0x5B21, 'C': 0x5782, 'D': 0x5783}
# Power tapped twice is Add (Find is the first step); Vol- held to its end
# is Play next, from where Vol+ counts. OK held leaves the mode.
ADD = 'press power\nwait 300\npress power\nwait 300\n' + 'press voldown\n' * 11
MARK = f'{ADD}press volup\npress volup\npress ok\nwait 300\nhold ok 800\nwait 300'
NEW_LIST = ADD + 'press volup\n' * 11 + 'wait 300'
DONE = 'hold ok 800\nwait 300'
SAVED_MS = 3600                     # the settings are written 3 s after the last change
# Some plays of the track just started, a second long and repeated; then a
# pause, since each play counts as a change and puts the settings' write off.
PLAYS = 'wait 2500\npress ok'
SECTORS, SLOTS = 64, 42
REGION = SECTORS + 8 * 4             # the marks, then eight made lists of four sectors


def ident(path):
    h = 0x811C9DC5
    for b in path.encode():
        h = (h ^ b) * 0x01000193 & 0xFFFFFFFF
    return h


def record_of(blocks, name):
    """(LBA, byte) of /MUSIC's directory record of `name`."""
    folder = tw.root_files(blocks)['MUSIC      '][0]
    for c in tw.chain(blocks, folder):
        lba = tp.DATA + c - 2
        for at in range(0, 512, 32):
            if blocks[lba][at:at + 11] == name.encode():
                return lba, at
    raise AssertionError(f'{name} is not on the card')


def poke(blocks, lba, at, data):
    b = bytearray(blocks[lba])
    b[at:at + len(data)] = data
    blocks[lba] = bytes(b)


def card(config=CONFIG, albums=None):
    tags = {n: [f'TITLE={n}'] + ([f'ALBUM={albums[n]}'] if albums else []) for n in DATES}
    tracks = [(f'{n}       FLA', tu.flac(tu.LONG, tags[n])) for n in DATES]
    blocks, total = tw.card([(CFG, config), ('MUSIC      ', tracks)])
    for n, date in DATES.items():
        lba, at = record_of(blocks, f'{n}       FLA')
        poke(blocks, lba, at + 16, struct.pack('<H', date))
        poke(blocks, lba, at + 24, struct.pack('<H', date))
    tw.check_clean(blocks, total, 'the fresh card')
    return blocks, total


def without(blocks, name):
    """The card with /MUSIC/`name` deleted, as a computer would."""
    blocks = dict(blocks)
    lba, at = record_of(blocks, name)
    first = struct.unpack_from('<H', blocks[lba], at + 26)[0]
    for c in tw.chain(blocks, first):
        for copy in range(tp.FATS):
            poke(blocks, tp.RESERVED + copy * tp.FAT_SECTORS + c // 128, c % 128 * 4, bytes(4))
    poke(blocks, lba, at, b'\xE5')
    return tw.with_fsinfo(blocks)


def region(blocks):
    """The LBAs of the marks in /NEOCE.IDX."""
    first, size = tw.root_files(blocks)[IDX]
    lbas = [tp.DATA + c - 2 for c in tw.chain(blocks, first)]
    at, length = struct.unpack_from('<II', blocks[lbas[0]], 64)
    assert at % 512 == 0 and length == REGION * 512 and at + length <= size, (at, length, size)
    return lbas[at // 512:(at + length) // 512]


def marks(blocks):
    """{track: (favourite, plays)} of every record in the region."""
    names = {ident(f'/MUSIC/{n}.FLA'): n for n in DATES}
    found = {}
    for k, lba in enumerate(region(blocks)):
        b = blocks.get(lba, bytes(512))
        if b[:4] != b'NMK1':
            continue
        for i in range(SLOTS):
            who, flags, plays, _ = struct.unpack_from('<IHHI', b, 8 + 12 * i)
            if flags or plays:
                assert (who ^ who >> 16) % SECTORS == k, 'a record in another sector than its own'
                found[names[who]] = (bool(flags & 1), plays)
    return found


def made(blocks):
    """The tracks of the first made list, in its order."""
    names = {ident(f'/MUSIC/{n}.FLA'): n for n in DATES}
    b = blocks.get(region(blocks)[SECTORS], bytes(512))
    assert b[:4] == b'NML1', b[:8]
    return [names[who] for who in struct.unpack_from('<126I', b, 8) if who]


class Player(tu.Device):
    def __init__(self, raw, blocks, total):
        self.before = dict(blocks)
        super().__init__(raw, ((lambda lba: self.before.get(lba, bytes(512))), total))

    def do(self, steps):
        for line in steps.splitlines():
            self.step(line.split('#')[0])

    def card(self):
        return {**self.before, **dict(tw.writes(self.board))}

    def settings(self):
        self.laps(SAVED_MS)
        return tw.settings_keys(tw.read_file(self.card(), CFG))

    def underruns(self):
        bss = bytes(self.board.uc.mem_read(self.board.bss[0], self.board.bss[1] - self.board.bss[0]))
        return struct.unpack_from('<I', bss, bss.find(b'NEOPLAY1') + 8 + 4 * UNDERRUNS)[0]


UNDERRUNS = 2


def marking(raw):
    before, total = card()
    p = Player(raw, before, total)
    p.laps(2600)
    assert test_boot.library_how(p.board) == (1, 2), test_boot.library_how(p.board)
    first = len(tw.writes(p.board))
    built = p.card()
    p.do(f'press ok\npress ok\n{MARK}')            # Now Playing, paused, A marked
    p.do('hold ok 800\nwheel 1\npress ok\nwheel 4\npress ok\npress ok')   # Music, Folders, its folder
    p.do(f'wheel 2\n{MARK}\nwheel 1\n{MARK}\nwait 2000\n{MARK}')
    keys = p.settings()
    after = p.card()
    got = marks(after)
    plays = got['A'][1]
    assert got == {'A': (True, plays), 'C': (True, 0)} and plays >= 2, got
    assert keys['last'] == '/MUSIC/A.FLA', keys
    p.laps(1500)
    assert marks(p.card()) == got, 'a paused track was counted'
    # The cursor is on D: C, A and B into the first list, B out again.
    p.do(f'{NEW_LIST}\nwheel -1\npress ok\nwheel -2\npress ok\nwheel 1\npress ok\nwait 300')
    assert made(p.card()) == ['C', 'A', 'B'], made(p.card())
    # For 1.5 s after it added, OK takes nothing back out.
    p.do('press ok\nwait 300')
    assert made(p.card()) == ['C', 'A', 'B'], made(p.card())
    p.do(f'wait 1500\npress ok\nwait 300\n{DONE}')
    after = p.card()
    assert (made(after), marks(after)) == (['C', 'A'], got), (made(after), marks(after))
    tw.check_clean(after, total, 'the marked card')
    tw.check_reach(before, after, 'marking')
    own = set(region(after)) | {tp.DATA + c - 2 for c in tw.chain(after, tw.root_files(after)[CFG][0])}
    log = tw.writes(p.board, first)
    stray = {lba for lba, _ in log if lba not in own}
    assert not stray, f'marking wrote blocks {sorted(stray)[:8]}'
    cuts, _ = tw.check_cuts(built, log, total, 'marking')
    assert p.underruns() == 0
    print(f'marking: A played {plays} times and a favourite, C a favourite, D marked and unmarked, '
          f'C and A in a made list; '
          f'{cuts} block writes, all in the marks or /NEOCE.CFG, fsck.fat passes the card after each; '
          f'0 underruns')
    return after, total, got


def rebuilt(raw, blocks, total, was):
    blocks = without(blocks, 'D       FLA')
    tw.check_clean(blocks, total, 'the card without D')
    p = Player(raw, blocks, total)
    p.do('wait 1200\npress ok\npress ok\nwait 3000')    # paused; the census finds D gone
    assert test_boot.library_how(p.board) == (1, 2), 'the index was not built anew'
    after = p.card()
    assert region(after) != region(blocks), 'the index file is the old one'
    got = marks(after)
    assert {n: m[0] for n, m in got.items()} == {n: m[0] for n, m in was.items()}, (got, was)
    assert made(after) == ['C', 'A'], made(after)
    assert 0 <= got['A'][1] - was['A'][1] <= 3, (got, was)
    tw.check_clean(after, total, 'the index built anew')
    # Playlists, Recently added, its first row.
    p.do(f'hold ok 800\nwheel 2\npress ok\nwheel 1\npress ok\npress ok\n{PLAYS}')
    keys = p.settings()
    assert (keys['scope'], keys['last']) == ('recent', '/MUSIC/B.FLA'), keys
    # Back to the list, Playlists, Favourites, its second row.
    p.do(f'hold ok 800\nhold ok 800\nwheel -1\npress ok\nwheel 1\npress ok\n{PLAYS}')
    keys = p.settings()
    assert (keys['scope'], keys['last']) == ('favourites', '/MUSIC/C.FLA'), keys
    after = p.card()
    got = marks(after)
    assert set(got) == {'A', 'B', 'C'} and min(got['B'][1], got['C'][1]) >= 2, got
    tw.check_clean(after, total, 'after the lists')
    assert p.underruns() == 0
    print(f'rebuilt: with D deleted the index was built anew and kept the marks; Recently added '
          f'started B, Favourites C; plays now {({n: m[1] for n, m in sorted(got.items())})}; '
          f'0 underruns')
    return after


def resumed(raw, blocks, total):
    p = Player(raw, blocks, total)
    p.laps(1500)
    assert test_boot.library_how(p.board) == (1, 1), test_boot.library_how(p.board)
    p.do(f'press ok\nhold voldown 800\n{PLAYS}')     # on Now Playing
    keys = p.settings()
    assert (keys['scope'], keys['last']) == ('favourites', '/MUSIC/A.FLA'), keys
    # About, its Up next row, and there the first row, C, plays.
    p.do('press power\npress power\npress power\nwait 500\npress ok\nwait 500\n'
         'press ok\nwait 500\npress ok')
    assert p.settings()['last'] == '/MUSIC/C.FLA', 'Up next did not play its row'
    p.do(f'press ok\nhold voldown 800\n{PLAYS}')
    assert p.settings()['last'] == '/MUSIC/A.FLA', 'Previous did not go back from it'
    # Paused, so the counts stand still: Playlists, Most played.
    p.do('hold ok 800')
    got = marks(p.card())
    most = max(got, key=lambda n: got[n][1])
    p.do(f'wheel 2\npress ok\nwheel 2\npress ok\npress ok\n{PLAYS}')
    keys = p.settings()
    assert (keys['scope'], keys['last']) == ('most-played', f'/MUSIC/{most}.FLA'), (keys, got)
    # Music's last row, Shuffle all.
    p.do('hold ok 800\nhold ok 800\nhold ok 800\nwheel -1\npress ok\nwheel 5\npress ok')
    p.do(PLAYS)
    keys = p.settings()
    assert (keys['scope'], keys['shuffle'], keys['repeat']) == ('songs', 'on', 'all'), keys
    # Playlists, the made list, its first row.
    p.do(f'hold ok 800\nhold ok 800\nwheel 1\npress ok\nwheel 3\npress ok\npress ok\n{PLAYS}')
    keys = p.settings()
    assert keys['scope'] == 'list-1' and keys['last'] in ('/MUSIC/C.FLA', '/MUSIC/A.FLA'), keys
    # Deleted from its last row while it plays: once asks, twice does it.
    p.do('hold ok 800\nwheel 20\npress ok\nwait 300')
    assert made(p.card()) == ['C', 'A'], 'one press deleted the list'
    p.do('press ok\nwait 300')
    after = p.card()
    assert made(after) == [], made(after)
    tw.check_clean(after, total, 'the made list deleted')
    assert p.underruns() == 0
    print(f'resumed: C came back in Favourites and Previous went to A; Most played started {most} '
          f'({got[most][1]} plays); Shuffle all plays the songs shuffled; the made list '
          f'plays and is deleted; 0 underruns')


def albums(raw):
    before, total = card(CONFIG.replace(b'repeat one', b'repeat all'),
                         {'A': 'One', 'B': 'One', 'C': 'Two', 'D': 'Two'})
    p = Player(raw, before, total)
    p.laps(2600)
    p.do(f'wheel 1\npress ok\nwheel 1\npress ok\nwait 500\n{MARK}')     # Music, Albums, One
    got = {n for n, m in marks(p.card()).items() if m[0]}
    assert got == {'A', 'B'}, f'the album gave the favourites {got}'
    p.do(f'wheel 1\nwait 300\n{MARK}\n{MARK}')
    got = {n for n, m in marks(p.card()).items() if m[0]}
    assert got == {'A', 'B'}, f'the other album came and went: {got}'
    # Now Playing, with Add open on Favourites while all four go by.
    p.do(f'hold ok 2000\nwait 300\n{ADD}press volup\npress volup\nwait 500')
    said = set()
    for _ in range(50):
        p.laps(100)
        shown = p.frame()
        # In the panel's sentence, after "OK ": "adds" or "takes out".
        said.add(tuple(tuple(shown[y * panel.WIDTH + 44:y * panel.WIDTH + 72]) for y in range(220, 240)))
    assert len(said) == 2, f'{len(said)} states of the panel over tracks that differ'
    tw.check_clean(p.card(), total, 'the albums marked')
    assert p.underruns() == 0
    print('albums: one OK makes an album favourites, the next takes it out; Add follows the track playing; 0 underruns')


def main():
    started = time.monotonic()
    raw = (FIRMWARE / 'out' / 'neo.img').read_bytes()
    blocks, total, got = marking(raw)
    blocks = rebuilt(raw, blocks, total, got)
    resumed(raw, blocks, total)
    albums(raw)
    print(f'test_lists: passed; {time.monotonic() - started:.0f} s')


if __name__ == '__main__':
    main()
