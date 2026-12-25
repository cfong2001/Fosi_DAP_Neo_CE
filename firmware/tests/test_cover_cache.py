#!/usr/bin/env python3
"""The cover cache on the emulated player: a cover decoded once is kept at
the size Now Playing draws it, in /NEOCE.IDX, and later selects read it
back (DESIGN.md, "Covers"; crates/cover/src/cache.rs).

Cases, each on a card of FLAC tracks with a baseline JPEG cover made here:

1. First view and repeat view. A 1400 x 1400 and a 1000 x 1000 cover are
   decoded on the first select (and stored); the player goes back to the
   first track with Vol- and selects each again. The repeat reads the cache: no
   decode starts, the art box is pixel for pixel what the decode drew, and
   so is the screen's theater ground (the cover's frame colour). For each
   view it reports the thread's instructions from the track change to the
   cover on the panel, and requires the 1400 x 1400 repeat to take under
   30 million. Nothing but /NEOCE.IDX and /NEOCE.CFG changes on the card,
   fsck.fat passes it, and there are no underruns.
2. Booted again on the card as case 1 left it, with the settings naming the
   last cover's track (at frame 0), the resumed track's cover comes from the
   cache with no decode.
3. A bit flipped in a cached cover's last sector, its first sector or its
   slot's head is a miss: the cover decodes again, shows the same pixels,
   and is stored again.
4. The same card with that track's cover replaced misses, and shows the new
   cover.
5. More covers than slots: each store takes an empty slot of its set of
   four, or the set's oldest; going back, the covers still there are hits
   and the others decode.
6. An index file of an older version is rebuilt, as this one with a cache.
7. A card with room for the index but not the cache, or not the album
   grid's covers either, gets an index without them; fsck.fat passes it and it loads
   again.

With `--baseline IMAGE ELF` it runs case 1's measurement on an image from
before the cache, where every view decodes, for the before numbers.
`--quick` leaves out the 1400 x 1400 cover and cases 4 and 5. `--only N`
runs one case (case 1 always runs first, for the others need its card).

Needs: ./build.sh (out/neo.img, target/core1), the core-1 vectors, PIL and
fsck.fat.

Usage: python3 firmware/tests/test_cover_cache.py [--quick] [--only N]
       [--baseline IMAGE ELF]
"""
import io
import random
import struct
import sys
import time
import zlib
from pathlib import Path

FIRMWARE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(FIRMWARE / 'tests'))
sys.path.insert(0, str(FIRMWARE / 'core1' / 'harness'))
import test_boot  # noqa: E402
import test_cover as tc  # noqa: E402
import test_latency as tl  # noqa: E402
import test_play as tp  # noqa: E402
import test_settings_write as tw  # noqa: E402
from machine import OK_KEY  # noqa: E402

HZ = 205.7e6
VERSION = 10                        # crates/playback/src/library.rs
HIT_LIMIT = 30_000_000              # instructions to the screen on a hit
ART = tc.ART
GROUND = (0, 70, 8, 240)            # x, y, w, h of the left margin: the theater ground
# The smaller cover, and the eviction case's. Their decodes take over the
# player's STORE_MIN_MS (50 ms), so they are stored.
SMALL = 1000
MANY = 500
STORE_MS = 4000                     # the longest wait for a store
SLOTS = 12                          # the least, which a small card's index has
WAYS = 4
SLOT_SECTORS = 122                  # crates/cover/src/cache.rs: a head, the pixels


def cover(side, seed, tint):
    """A baseline JPEG, 4:2:0, a gradient under noise, its colour set by
    `tint` (so two covers have two frame colours)."""
    from PIL import Image
    rng = random.Random(seed)
    img = Image.new('RGB', (side, side))
    img.putdata([((x * 255 // side + rng.randrange(64)) // 2 + tint[0],
                  (y * 255 // side + rng.randrange(64)) // 2 + tint[1],
                  rng.randrange(128) + tint[2]) for y in range(side) for x in range(side)])
    out = io.BytesIO()
    img.save(out, 'JPEG', quality=90, progressive=False, subsampling=2)
    return out.getvalue()


class Player(tc.Player):
    """test_cover's player, also keeping the thread's instructions at each
    change of the art box."""

    def __init__(self, raw, volume, elf):
        self.art_totals = []
        super().__init__(raw, volume, elf)
        self.cached = self.after and bool(tc.find(elf, '4View10store_step'))

    def lap(self):
        shown = len(getattr(self, 'arts', ()))
        super().lap()
        if hasattr(self, 'art_totals') and len(self.arts) > shown:
            self.art_totals.append(self.board.thread_total)

    def count(self, which):
        """COVERS: decodes started and finished, cache hits and stores."""
        return self.board.word(self.covers + 4 * which)

    def ground(self):
        x, y, w, h = GROUND
        return tuple(tuple(self.screen.pixels[(y + r) * tc.panel.WIDTH + x:(y + r) * tc.panel.WIDTH + x + w])
                     for r in range(h))

    def skip(self, back=False):
        """Skips to the next track (Vol+ held), or the one before (Vol-);
        returns the thread's instructions at the long press."""
        b = self.board
        b.ladder = 150 if back else tl.VOL_UP
        end = b.ms + tl.LONG_PRESS_MS
        self.run(tl.LONG_PRESS_MS)
        at = b.thread_total
        self.run(20)
        b.ladder = tl.NO_KEY
        self.lap()
        return at, end

    def view(self, name, wait_store=True, expect='decode', back=False):
        """Skips to the next track and waits for its cover. Returns what
        it cost: thread instructions to the art box changing to the
        cover, the art and the ground then, and the counters' change."""
        before = [self.count(i) for i in range(4 if self.cached else 2)]
        arts = len(self.arts)
        at, _ = self.skip(back)
        if expect == 'none':
            self.run(300)
            return dict(name=name)
        # The art box goes tile, then cover: two states past the skip's own.
        end = self.board.ms + tc.DECODE_LIMIT_MS
        while self.board.ms < end and not (self.count(1) > before[1] or (
                self.cached and self.count(2) > before[2])):
            self.lap()
        assert self.board.ms < end, f'{name}: the cover never showed'
        self.run(100)
        used = self.art_totals[-1] - at
        art, ground = self.arts[-1][1], self.ground()
        if wait_store and self.cached and expect == 'decode':
            self.until(lambda: self.count(3) > before[3], STORE_MS, f'{name}: its store')
        after = [self.count(i) for i in range(4 if self.cached else 2)]
        return dict(name=name, thread=used, art=art, ground=ground, arts=len(self.arts) - arts,
                    delta=[a - b for a, b in zip(after, before)])


def say(view, what):
    print(f'  {view["name"]} {what}: {view["thread"] / 1e6:.1f} M instructions '
          f'({view["thread"] / HZ * 1000:,.0f} ms of the thread); decodes {view["delta"][0]}'
          + (f', cache hits {view["delta"][2]}, stores {view["delta"][3]}' if len(view['delta']) > 2 else ''))


def boot(raw, elf, blocks, total):
    return Player(raw, (lambda lba: blocks[lba] if lba in blocks else bytes(512), total), elf)


def plain_card(tracks, cfg):
    """(blocks, total): a FAT32 card of `tracks` (cover bytes, or None) with
    /NEOCE.CFG, as test_settings_write's FSInfo-valid volume."""
    # As test_latency's card, but the names keep two digits past ten tracks.
    entries = [('NEOCE   CFG', cfg)] + [(f'{n:02d}TRACK FLA', tl.flac(tc.VECTOR, f'Track {n}', c))
                                        for n, c in enumerate(tracks)]
    source, total = tp.fat32(entries)
    blocks = {lba: source(lba) for lba in range(total) if any(source(lba))}
    return tw.with_fsinfo(blocks), total


def settings():
    # Repeat one, as test_cover: a long decode is not cut off by the track ending.
    return tp.settings(jack_pause='off', focus='off', motion='off', repeat='one')


def written(player, blocks):
    return {**blocks, **dict(player.board.sd.card.log)}


def start(raw, elf, blocks, total):
    p = boot(raw, elf, blocks, total)
    p.until(lambda: any(w for w, _ in p.board.played), 4000, 'the first sound')
    p.tap(OK_KEY)                       # Home: Now Playing
    p.settle()
    return p


def idx_cache(blocks):
    """(the cache region's first byte, its sectors' LBAs) of /NEOCE.IDX."""
    first, size = tw.root_files(blocks)['NEOCE   IDX']
    lbas = [tp.DATA + c - 2 for c in tw.chain(blocks, first)]
    head = blocks[lbas[0]]
    at, length = struct.unpack_from('<II', head, 56)
    assert head[:4] == b'NIX2' and struct.unpack_from('<I', head, 4)[0] == VERSION, f'not index version {VERSION}'
    assert at % 512 == 0 and length == SLOTS * SLOT_SECTORS * 512, (at, length)
    # The album grid's covers are before it, and it ends the file.
    tiles, bytes_ = struct.unpack_from('<II', head, 84)
    assert tiles + bytes_ == at and at + length == size, (at, length, tiles, bytes_, size)
    return at, lbas


def slot_lba(blocks, slot, k):
    """The LBA of sector `k` of slot `slot`: its head, then its pixels."""
    at, lbas = idx_cache(blocks)
    return lbas[at // 512 + SLOT_SECTORS * slot + k]


def heads(blocks):
    """{slot: (identity, seq, w, h, crc of the pixels)} of the slots whose
    head is sound."""
    out = {}
    for slot in range(SLOTS):
        d = blocks.get(slot_lba(blocks, slot, 0), bytes(512))
        if d[:4] == b'NCS1' and struct.unpack_from('<I', d, 40)[0] == zlib.crc32(d[:40]):
            crc, seq, w, h = struct.unpack_from('<IIHH', d, 20)
            out[slot] = (struct.unpack_from('<4I', d, 4), seq, w, h, crc)
    return out


def ways(identity):
    """The slots `identity`'s cover may be in (crates/cover/src/thumb.rs)."""
    h = 0
    for w in identity:
        h = ((h ^ w) * 0x9E3779B1) & 0xFFFFFFFF
    return [((h >> 16) + way) % SLOTS for way in range(WAYS)]


def check_card(before, after, what):
    tw.check_clean(after, TOTAL[0], what)
    tw.check_reach(before, after, what)


TOTAL = [0]


def case1(raw, elf, sides, baseline=False):
    """First view and repeat view."""
    print(f'case 1: first and repeat views of {", ".join(f"{s} x {s}" for s in sides)}')
    # The 1400 x 1400 cover is test_cover's, so its numbers compare with that test's.
    covers = [tl.jpeg(s, s) if s >= 1400 else cover(s, 11 + n, (n * 40 + 60, 20, 90 - n * 30))
              for n, s in enumerate(sides)]
    blocks, total = plain_card([None] + covers, settings())
    TOTAL[0] = total
    p = start(raw, elf, blocks, total)
    first = {}
    for n, side in enumerate(sides):
        v = p.view(f'{side} x {side}')
        say(v, 'first view')
        first[side] = v
        if p.cached:
            assert v['delta'][0] == 1 and v['delta'][2] == 0 and v['delta'][3] == 1, \
                f'a first view decodes and stores: {v["delta"]}'
    # Back to the track without a cover, and forward to each cover again.
    # The card repeats one track, so a cover that takes longer than a track
    # (a short FLAC) is not cut off by the next.
    for _ in sides:
        p.view('back', expect='none', back=True)
    for side in sides:
        again = p.view(f'{side} x {side}', expect='hit')
        say(again, 'repeat view')
        first[side]['repeat'] = again
        if not baseline:
            assert p.cached, 'this image has no cover cache (use --baseline)'
            assert again['delta'][0] == 0 and again['delta'][2] == 1, \
                f'a repeat view reads the cache: {again["delta"]}'
            assert again['art'] == first[side]['art'], 'the cached art differs from the decode'
            assert again['ground'] == first[side]['ground'], 'the cached frame colour differs'
            assert again['arts'] <= 3, 'the art box showed a state between the tile and the cover'
    if not baseline:
        assert len({first[s]['ground'] for s in sides}) == len(sides) or len(sides) == 1, \
            'the covers share a frame colour: the ground check proves nothing'
        big = first[max(sides)]['repeat']
        assert big['thread'] < HIT_LIMIT, f'a cache hit took {big["thread"]:,} instructions'
        assert p.underruns() == 0, f'{p.underruns()} underruns'
        final = written(p, blocks)
        check_card(blocks, final, 'after the stores')
        p.run(3300)                       # the settings' save, 3 s after a change
        final = written(p, blocks)
        check_card(blocks, final, 'after the settings')
        print(f'  fsck.fat passes the card; only /NEOCE.IDX and /NEOCE.CFG changed; '
              f'underruns {p.underruns()}')
        return final, total, covers, first
    return None, total, covers, first


def resuming(blocks, track):
    """`blocks` with its settings naming track `track` as the last played, at
    frame 0: what a save leaves, but fixed (the cards' short tracks loop, so
    the frame a real save caught could be too near the end of a track for
    the resume to outlast the library coming up)."""
    first, _ = tw.root_files(blocks)['NEOCE   CFG']
    cfg = tp.settings(jack_pause='off', focus='off', motion='off', repeat='one', last=f'/0{track}TRACK.FLA', last_frame=0)
    out = dict(blocks)
    for k, c in enumerate(tw.chain(blocks, first)):
        out[tp.DATA + c - 2] = cfg[512 * k:512 * k + 512]
    return out


def resumed(raw, elf, blocks, total, what, track):
    """Boots on `blocks` with track `track` to resume, and opens Now Playing;
    waits for its cover. Returns the player and the cover's art box."""
    p = start(raw, elf, resuming(blocks, track), total)
    p.until(lambda: p.count(1) + (p.count(2) if p.cached else 0) > 0, tc.DECODE_LIMIT_MS, f'{what}: the cover')
    p.run(200)
    return p, p.arts[-1][1]


def flip(blocks, lba, at):
    block = bytearray(blocks[lba])
    block[at] ^= 0x10
    return {**blocks, lba: bytes(block)}


def case2(raw, elf, final, total, first, sides):
    print('case 2: booted again on the card, the resumed cover comes from the cache')
    p, art = resumed(raw, elf, final, total, 'case 2', len(sides))
    assert (p.count(0), p.count(2)) == (0, 1), f'decodes {p.count(0)}, hits {p.count(2)}'
    assert art == first[sides[-1]]['art'], 'the cached art differs from the first decode'
    assert p.underruns() == 0
    print(f'  no decode, one hit, the art as the first decode drew it; underruns {p.underruns()}')


def case3(raw, elf, final, total, first, sides):
    print('case 3: a corrupt entry is a miss, and is stored again')
    was = heads(final)
    slot = max(was, key=lambda k: was[k][1])
    identity, seq, w, h, _ = was[slot]
    n = w * h * 2
    last = 1 + (n - 1) // 512
    at = (n - 1) % 512
    for what, bad in (('a bit flipped in the last sector of its pixels', flip(final, slot_lba(final, slot, last), at)),
                      ('a bit flipped in its first pixel sector', flip(final, slot_lba(final, slot, 1), 3)),
                      ('a bit flipped in its head', flip(final, slot_lba(final, slot, 0), 8))):
        p, art = resumed(raw, elf, bad, total, what, len(sides))
        assert (p.count(0), p.count(2)) == (1, 0), f'{what}: decodes {p.count(0)}, hits {p.count(2)}'
        assert art == first[sides[-1]]['art'], f'{what}: the cover drawn differs from the decode'
        p.until(lambda: p.count(3) > 0, STORE_MS, f'{what}: the store')
        now = heads(written(p, bad))
        # One slot of its set holds the same pixels again, under the same
        # identity; a damaged head's slot is empty, so the store may take it
        # or another empty one. The other covers are as they were.
        found = [k for k, e in now.items() if e[0] == identity]
        assert len(found) == 1 and found[0] in ways(identity), f'{what}: {now}'
        assert now[found[0]][2:] == was[slot][2:], f'{what}: {now[found[0]]}'
        if 'head' not in what:
            assert found == [slot] and now[slot][1] > seq, f'{what}: {now[slot]}'
        assert all(now[k] == was[k] for k in was if k != slot), f'{what}: another entry changed'
        print(f'  {what}: decoded again, the same art, stored again; underruns {p.underruns()}')
        assert p.underruns() == 0


def case4(raw, elf, final, total, covers, sides, first):
    print('case 4: a replaced cover misses')
    other = cover(sides[-1], 99, (200, 120, 30))
    assert other != covers[-1]
    cfg, idx = tw.read_file(final, 'NEOCE   CFG'), tw.read_file(final, 'NEOCE   IDX')
    names = ['NEOCE   CFG', 'NEOCE   IDX']
    tracks = [None] + covers[:-1] + [other]
    entries_ = [(names[0], cfg), (names[1], idx)]
    for n, data in enumerate(tracks):
        entries_.append((f'0{n}TRACK FLA', tl.flac(tc.VECTOR, f'Track {n}', data)))
    source, total2 = tp.fat32(entries_)
    blocks = tw.with_fsinfo({lba: source(lba) for lba in range(total2) if any(source(lba))})
    p, art = resumed(raw, elf, blocks, total2, 'case 4', len(sides))
    assert p.count(2) == 0, 'the replaced cover came from the cache'
    assert art != first[sides[-1]]['art'], 'the old cover is still shown'
    print(f'  decoded the new cover ({p.count(0)} decode), no hit, a different art box; '
          f'underruns {p.underruns()}')
    assert p.underruns() == 0


def case5(raw, elf):
    n = SLOTS + 1
    print(f'case 5: {n} covers in {SLOTS} slots of sets of {WAYS}')
    covers_ = [cover(MANY, 40 + i, ((i * 37) % 120, (i * 53) % 100, (i * 29) % 90)) for i in range(n)]
    blocks, total = plain_card([None] + covers_, settings())
    p = start(raw, elf, blocks, total)
    arts, made, now = [], [], {}
    for i in range(n):
        v = p.view(f'cover {i + 1}')
        assert v['delta'][0] == 1 and v['delta'][3] == 1, f'cover {i + 1}: {v["delta"]}'
        arts.append(v['art'])
        was, now = now, heads(written(p, blocks))
        new = [k for k in now if now[k] != was.get(k)]
        assert len(new) == 1, f'cover {i + 1}: slots {new} changed'
        slot, identity = new[0], now[new[0]][0]
        own = ways(identity)
        assert slot in own, (slot, own)
        empty = [k for k in own if k not in was]
        want = empty[0] if empty else min(own, key=lambda k: was[k][1])
        assert slot == want, f'cover {i + 1}: slot {slot}, not {want}'
        made.append(now[slot][4])
    assert len(set(made)) == n
    # Back from the last: what the slots hold is a hit, the rest decodes.
    hits = evicted = 0
    for i in range(n - 2, -1, -1):
        there = made[i] in {e[4] for e in heads(written(p, blocks)).values()}
        v = p.view(f'cover {i + 1} again', expect='hit' if there else 'decode', back=True)
        want = (0, 1, 0) if there else (1, 0, 1)
        assert (v['delta'][0], v['delta'][2], v['delta'][3]) == want, \
            f'cover {i + 1}: counters {v["delta"]} (started, finished, hits, stores), wanted decodes, hits, stores {want}'
        assert v['art'] == arts[i], f'cover {i + 1}: the art differs'
        hits += there
        evicted += not there
    assert evicted and hits, (hits, evicted)
    assert p.underruns() == 0
    print(f'  each store took an empty slot of its set or the oldest; going back, {hits} hit and '
          f'{evicted} had been evicted and decoded; underruns {p.underruns()}')


def tiny_card(extra=()):
    entries = [('MUSIC      ', [('A       FLA', tw.flac())]), *extra]
    blocks, total = tw.card(entries)
    TOTAL[0] = total
    return blocks, total


def case6(raw):
    print('case 6: an index file of the old version is rebuilt')
    blocks, total = tiny_card()
    board = tw.boot_on(raw, blocks, total)
    assert test_boot.library_how(board) == (1, 2)
    made = {**blocks, **dict(tw.writes(board))}
    first, size = tw.root_files(made)['NEOCE   IDX']
    at, _ = idx_cache(made)
    lba = tp.DATA + first - 2
    assert made[lba][4:8] == struct.pack('<I', VERSION)
    old = {**made, lba: made[lba][:4] + struct.pack('<I', VERSION - 1) + made[lba][8:]}
    board = tw.boot_on(raw, old, total)
    how = test_boot.library_how(board)
    assert how == (1, 2), f'an older index was {how}, not rebuilt'
    after = {**old, **dict(tw.writes(board))}
    tw.check_clean(after, total, 'the old index rebuilt')
    again = idx_cache(after)
    assert tw.read_file(after, 'NEOCE   IDX')[4:8] == struct.pack('<I', VERSION)
    # And this version's file is loaded, not rebuilt.
    board = tw.boot_on(raw, made, total)
    assert test_boot.library_how(board) == (1, 1), 'an index of this version loads'
    print(f'  a version {VERSION - 1} file was rebuilt as version {VERSION} ({size:,} bytes, its cache region at '
          f'{again[0]:,}); fsck.fat passes it; it loads without a build')


def case7(raw):
    print("case 7: no room for the cache, or for the grid's covers")
    blocks, total = tiny_card()
    board = tw.boot_on(raw, blocks, total)
    made = {**blocks, **dict(tw.writes(board))}
    at, _ = idx_cache(made)
    fat = tw.fat_entries(blocks)
    used = sum(1 for c in range(2, tp.CLUSTERS + 2) if fat[c] & 0x0FFFFFFF)
    # Room for the index and a little more, not for its cache region; then
    # for less, not for the album grid's covers either.
    tiles = struct.unpack_from('<I', made[tp.DATA + tw.root_files(made)['NEOCE   IDX'][0] - 2], 84)[0]
    for what, room, end in (('its cache', at // 512 + 40, at),
                            ("the grid's covers", tiles // 512 + 40, tiles)):
        filler = bytes((tp.CLUSTERS - used - room) * 512)
        blocks, total = tiny_card([('FILLER  BIN', filler)])
        free = sum(1 for c in range(2, tp.CLUSTERS + 2) if tw.fat_entries(blocks)[c] & 0x0FFFFFFF == 0)
        assert room - 8 <= free <= room + 8, (free, room)
        board = tw.boot_on(raw, blocks, total)
        assert test_boot.library_how(board) == (1, 2), 'the index was not written'
        after = {**blocks, **dict(tw.writes(board))}
        tw.check_clean(after, total, f'the index without {what}')
        tw.check_reach(blocks, after, f'the index without {what}')
        first, size = tw.root_files(after)['NEOCE   IDX']
        assert size == end and len(tw.chain(after, first)) == -(-size // 512), (size, end)
        again = tw.boot_on(raw, after, total)
        assert test_boot.library_how(again) == (1, 1), 'the index file loads'
        print(f'  with {free} free clusters the index is {size:,} bytes, without {what}; '
              f'fsck.fat passes it and it loads again')


def main():
    args = sys.argv[1:]
    quick = '--quick' in args
    only = int(args[args.index('--only') + 1]) if '--only' in args else None
    started = time.monotonic()
    if '--baseline' in args:
        at = args.index('--baseline')
        image, elf = Path(args[at + 1]), Path(args[at + 2])
        sides = [SMALL] if quick else [1400]
        case1(image.read_bytes(), elf, sides, baseline=True)
        print(f'test_cover_cache: baseline numbers only; {time.monotonic() - started:.0f} s')
        return
    image = FIRMWARE / 'out' / 'neo.img'
    elf = FIRMWARE / 'target' / 'thumbv7m-none-eabi' / 'release' / 'neo-device'
    raw = image.read_bytes()
    sides = [SMALL] if quick else [1400, SMALL]
    final, total, covers, first = case1(raw, elf, sides)
    if only in (None, 2):
        case2(raw, elf, final, total, first, sides)
    if only in (None, 3):
        case3(raw, elf, final, total, first, sides)
    if not quick and only in (None, 4):
        case4(raw, elf, final, total, covers, sides, first)
    if not quick and only in (None, 5):
        case5(raw, elf)
    if only in (None, 6):
        case6(raw)
    if only in (None, 7):
        case7(raw)
    print(f'test_cover_cache: every check holds; {time.monotonic() - started:.0f} s')


if __name__ == '__main__':
    main()
