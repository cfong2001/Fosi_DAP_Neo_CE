#!/usr/bin/env python3
"""The album shelf of `./build.sh --shelf` on the emulated player, with core 1,
on test_albums.py's card of fourteen albums (device/src/shelf.rs,
crates/cover/src/sleeve.rs, crates/ui/src/shelf.rs).

1. Music, Albums, the first time: the selected album's cover comes up like the
   picture it was made from, and as the wheel goes along the shelf, so does
   each other one. Every album is looked at once and kept in /NEOCE.IDX, no
   other block of the card changes, and fsck.fat passes the card as a power cut
   after each write would leave it.
2. Booted again with one album deleted: the index is built anew with the
   covers in it, the shelf is up without a decode, and nothing goes to the
   card. An album opens with its cover over its tracks and plays, the player's
   own cover comes back, and going back finds the album and the shelf.

3. Beside them, in a process of its own: the shelf slides in, goes one album
   along, runs and comes back, and an album opens and closes. Every frame
   takes under 16.67 ms, as tests/test_motion.py counts it.

No case has an underrun.

Needs: ./build.sh --shelf (out/shelf.img, target/shelf/core1), the core-1
vectors, Pillow and fsck.fat.

Usage: python3 firmware/tests/test_shelf.py [SHOTS]   (a folder for pictures)
"""
import multiprocessing
import struct
import sys
import time
import zlib
from pathlib import Path

FIRMWARE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(FIRMWARE / 'tests'))
import test_albums as ta  # noqa: E402
import test_boot  # noqa: E402
import test_lists as tl  # noqa: E402
import test_motion as tm  # noqa: E402
import test_settings_write as tw  # noqa: E402

IMAGE = FIRMWARE / 'out' / 'shelf.img'
ELF = FIRMWARE / 'target' / 'shelf' / 'thumbv7m-none-eabi' / 'release' / 'neo-device'
COUNT = len(ta.NAMES)
BARE = (ta.BARE, ta.PNG)
SECTORS, COVER, SPINE = 22, 144 * 144 // 2, 448
OPEN = (48, 56, 144)                # the open cover's corner and side
CLOSE = 14                          # mean difference of its channels, of 255


def kept(blocks):
    """{identity: its cover's bytes, or None for no cover} of every slot."""
    lbas, found = ta.region(blocks), {}
    for k in range(0, len(lbas) - SECTORS + 1, SECTORS):
        head = blocks.get(lbas[k], bytes(512))
        if head[:4] != b'SLV1':
            continue
        cover, _, crc, total = struct.unpack_from('<HHII', head, 20)
        assert total == zlib.crc32(head[:28] + head[32:32 + SPINE]), 'a torn first sector'
        body = b''.join(blocks.get(lba, bytes(512)) for lba in lbas[k + 1:k + SECTORS])
        assert cover == 2 or cover == 1 and zlib.crc32(body) == crc, 'a slot is not what it says'
        who = head[4:20]
        assert who not in found, 'an album has two slots'
        found[who] = body[:COVER] if cover == 1 else None
        if cover == 1:              # the spine is the cover's middle
            row = body[(4 * 36 + 17) * 8:][:16]
            assert head[32:48] == row, 'the spine is not its cover\'s'
    return found


class Player(ta.Player):
    def off(self, n, box=OPEN):
        """How far the picture in `box` is from album `n`'s, of 255."""
        x0, y0, side = box
        want = ta.art(n)[0].resize((side, side)).tobytes()
        pixels, off = self.frame(), 0
        for y in range(0, side, 3):
            for x in range(0, side, 3):
                p = pixels[(y0 + y) * 240 + x0 + x]
                got = ((p >> 11) * 255 // 31, (p >> 5 & 63) * 255 // 63, (p & 31) * 255 // 31)
                at = 3 * (y * side + x)
                off += sum(abs(a - b) for a, b in zip(got, want[at:at + 3]))
        return off / (3 * (side // 3) ** 2)

    def opens(self, n, limit):
        """Laps until album `n` is open with its cover; the milliseconds."""
        for ms in range(0, limit, 20):
            if self.off(n) < CLOSE:
                return ms
            self.laps(20)
        self.shot('failed')
        raise AssertionError(f'{ta.NAMES[n]} is not open after {limit} ms: {self.off(n):.0f}')


def first_time(raw):
    before, total = ta.card()
    p = Player(raw, before, total)
    p.laps(3000)
    p.do('press ok\npress ok')                      # Now Playing, paused
    p.settings()
    built = p.card()
    made = len(tw.writes(p.board))
    p.do('hold ok 800\nwheel 1\npress ok\nwheel 1\npress ok')   # Music, Albums
    p.shot('coming')
    ms = p.opens(0, 3000)
    p.laps(300)
    p.shot('first')
    worst = 0
    for n in range(1, COUNT):
        p.do('wait 300\nwheel 1')            # slow enough to go one by one
        if n in BARE:
            p.laps(600)
        else:
            worst = max(worst, p.opens(n, 3000))
    p.laps(6000)
    p.shot('end')
    after = p.card()
    slots = kept(after)
    bare = sum(v is None for v in slots.values())
    assert (len(slots), bare) == (COUNT, 2), (len(slots), bare)
    log = tw.writes(p.board, made)
    stray = {lba for lba, _ in log} - set(ta.region(after))
    assert not stray, f'the shelf wrote blocks {sorted(stray)[:8]}'
    assert len(log) == 12 * SECTORS + 2, len(log)
    tw.check_clean(after, total, 'the card with covers kept')
    tw.check_reach(before, after, 'the shelf')
    cuts, _ = tw.check_cuts(built, log, total, 'the shelf')
    assert p.underruns() == 0
    print(f'shelf: the first cover made and open in {ms} ms, the slowest of the others in '
          f'{worst} ms, {COUNT} albums kept in {cuts} block writes, fsck.fat passes the card '
          f'after each; 0 underruns', flush=True)
    return after, total, slots


def rebuilt(raw, blocks, total, was):
    blocks = tl.without(blocks, 'B       FLA')
    p = Player(raw, blocks, total)
    p.do('wait 1500\npress ok\npress ok\nwait 4000')
    assert test_boot.library_how(p.board) == (1, 2), 'the index was not built anew'
    assert kept(p.card()) == was, 'the covers were not carried over'
    p.settings()
    made = len(tw.writes(p.board))
    p.do('hold ok 800\nwheel 1\npress ok\nwheel 1\npress ok')
    ms = p.opens(0, 600)
    p.laps(300)
    p.shot('kept')
    left = [n for n in range(COUNT) if n != 1]
    p.do('\nwait 300\n'.join(['wheel 1'] * 5))
    run = p.opens(left[5], 600)
    p.shot('along')
    p.do('press ok\nwait 400')
    p.shot('album')
    p.do('press ok\nwait 2500\npress ok')
    assert p.settings()['last'] == f'/MUSIC/{chr(65 + left[5])}.FLA'
    p.shot('player')
    p.do('hold ok 800\nwait 300')
    p.shot('album_again')
    p.do('hold ok 800')
    back = p.opens(left[5], 600)
    p.shot('back')
    # The song that played has its cover kept for the player, elsewhere.
    own = set(ta.region(p.card()))
    again = [lba for lba, _ in tw.writes(p.board, made) if lba in own]
    assert not again, f'the shelf wrote {len(again)} blocks that it had'
    tw.check_clean(p.card(), total, 'the index built anew')
    assert p.underruns() == 0
    print(f'rebuilt: with Blue deleted the index was built anew with the covers; the first was '
          f'open {ms} ms after the shelf was asked for, the fifth along {run} ms after the '
          f'last detent, and {back} ms after going back; 0 underruns', flush=True)


def moves():
    blocks, total = ta.card(tm.CFG.replace(b'/Horizons/01 Ember.flac', b'/MUSIC/A.FLA'))
    w = tm.Walk(IMAGE, ELF, volume=(lambda lba: blocks.get(lba, bytes(512)), total))
    dev = w.dev
    dev.wheel(1)
    dev.ok(60)
    dev.laps(300)
    dev.wheel(1)
    w.page('the shelf slides in', lambda: dev.ok(60))
    dev.laps(1500)                  # the covers are made
    w.during('one along', lambda: dev.wheel(1))
    w.during('it runs', lambda: [dev.wheel(1) for _ in range(9)])
    w.during('and back', lambda: [dev.wheel(-1) for _ in range(6)])
    w.during('an album opens', lambda: dev.ok(60))
    w.during('and closes', lambda: dev.ok(tm.HOLD_MS))
    w.end()


def main():
    started = time.monotonic()
    if len(sys.argv) > 1:
        Player.shots = sys.argv[1]
    moving = multiprocessing.Process(target=moves)
    moving.start()
    raw = IMAGE.read_bytes()
    blocks, total, slots = first_time(raw)
    rebuilt(raw, blocks, total, slots)
    moving.join()
    assert moving.exitcode == 0, 'the shelf does not move as it should'
    print(f'test_shelf: passed; {time.monotonic() - started:.0f} s')


if __name__ == '__main__':
    main()
