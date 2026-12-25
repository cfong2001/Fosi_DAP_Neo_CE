#!/usr/bin/env python3
"""Artists, albums and the album grid on the emulated player, with core 1,
on a card of fourteen albums of one track (DESIGN.md, "The album grid";
crates/playback/src/catalog.rs, crates/cover/src/thumb.rs).

1. Music, Albums: nine covers come up, each like the JPEG it was made from,
   two of them from the comments of an Opus and a Vorbis file, and an
   initial for an album without one and for one in PNG. Scrolled to the end,
   every album is looked at once and its cover kept in /NEOCE.IDX. No other
   block of the card changes, and fsck.fat passes the card, and passes it as
   a power cut after each write would leave it.
2. Booted again with one album deleted, so the index is built anew: the
   covers are carried over, the grid fills without a decode, and nothing
   goes to the card. An album opens and plays, and the player's own cover
   comes back.
3. An artist's albums are a grid too, by name.
4. A song played from Songs is followed by the next title, and is after a
   power cut too.

No case has an underrun.

Needs: ./build.sh (out/neo.img, target/core1), the core-1 vectors, Pillow
and fsck.fat.

Usage: python3 firmware/tests/test_albums.py [SHOTS]   (a folder for pictures)
"""
import functools
import io
import struct
import sys
import time
import zlib
from pathlib import Path

FIRMWARE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(FIRMWARE / 'tests'))
import ogg_tags  # noqa: E402
import panel  # noqa: E402
import test_boot  # noqa: E402
import test_lists as tl  # noqa: E402
import test_play as tp  # noqa: E402
import test_settings_write as tw  # noqa: E402
import test_ui as tu  # noqa: E402

IDX, CFG = 'NEOCE   IDX', 'NEOCE   CFG'
CONFIG = b'neo-settings 1\ntaught on\nfocus off\nmotion off\nrepeat one\nlast /MUSIC/A.FLA\n'.ljust(4096, b'\n')
NAMES = 'Amber Blue Cold Drift Ember Far Glass Half Inland Juniper Kestrel Low Morning Night'.split()
ARTISTS = ['Ensemble', 'Quiet', 'Zither']
BARE, PNG = 3, 8                    # an album without a cover, one with a PNG
# Albums whose track is an Ogg file: its vector and its pages.
OGG = {5: ('opus_tones_128k_2ch', ogg_tags.SMALL), 7: ('vorbis_tones_q5_44k1_2ch', ogg_tags.FULL)}
SLOT, PIXELS = 3072, 32
GRID_X, GRID_Y, PITCH, SIDE = 8, 44, 76, 72
CLOSE = 14                          # mean difference of a cover's channels, of 255


@functools.lru_cache(None)
def art(n):
    """Album `n`'s cover and its file."""
    from PIL import Image, ImageDraw
    side = [640, 300, 1000, 72, 500][n % 5]
    img = Image.new('RGB', (side, side))
    draw = ImageDraw.Draw(img)
    for y in range(side):
        t = y * 255 // side
        draw.line((0, y, side, y), ((n * 47 + t) % 256, (n * 91 + t // 2) % 256, 255 - t))
    r = side // 4
    at = side // 4 + n * side // 40
    draw.ellipse((at, r, at + 2 * r, 3 * r), fill=(250, 210 - 10 * n, 40 + 10 * n))
    out = io.BytesIO()
    if n == PNG:
        img.save(out, 'PNG')
    else:
        img.save(out, 'JPEG', quality=88, progressive=n % 4 == 1)
    return img, out.getvalue()


@functools.lru_cache(None)
def small(n):
    """The middle of album `n`'s cover at the grid's size, as `Player.cell`."""
    img = art(n)[0].resize((SIDE, SIDE)).crop((8, 8, SIDE - 8, SIDE - 8))
    data = img.tobytes()
    return [tuple(data[i:i + 3]) for i in range(0, len(data), 3)]


def track(n):
    # Their titles run against their names.
    tags = [f'TITLE=Song {99 - n}', f'ALBUM={NAMES[n]}', f'ARTIST={ARTISTS[n % 3]}', 'GENRE=Ambient']
    if n in OGG:
        name, segments = OGG[n]
        data = (tp.VECTORS / tu.vector_info(name)['file']).read_bytes()
        return ogg_tags.tagged(data, tags + [ogg_tags.picture(art(n)[1])], segments)
    data = bytearray(tu.flac(tu.LONG, tags))
    if n == BARE:
        return bytes(data)
    # A PICTURE block, after the first (STREAMINFO).
    image = art(n)[1]
    mime = b'image/png' if n == PNG else b'image/jpeg'
    pic = struct.pack('>II', 3, len(mime)) + mime + struct.pack('>I', 0)
    pic += struct.pack('>IIIII', 0, 0, 0, 0, len(image)) + image
    at = 8 + int.from_bytes(data[5:8], 'big')
    data[at:at] = bytes([6]) + len(pic).to_bytes(3, 'big') + pic
    return bytes(data)


def card(cfg=CONFIG):
    tracks = [(f'{chr(65 + n)}       FLA', track(n)) for n in range(len(NAMES))]
    blocks, total = tw.card([(CFG, cfg.ljust(4096, b'\n')), ('MUSIC      ', tracks)])
    tw.check_clean(blocks, total, 'the fresh card')
    return blocks, total


def region(blocks):
    """The LBAs of the small covers' region of /NEOCE.IDX."""
    first, size = tw.root_files(blocks)[IDX]
    lbas = [tp.DATA + c - 2 for c in tw.chain(blocks, first)]
    version = struct.unpack_from('<I', blocks[lbas[0]], 4)[0]
    at, length = struct.unpack_from('<II', blocks[lbas[0]], 84)
    assert version == 10 and at % 512 == 0 and length and at + length <= size, (version, at, length)
    return lbas[at // 512:(at + length) // 512]


def kept(blocks):
    """{identity: its pixels, or None for no cover} of every whole slot."""
    lbas, found = region(blocks), {}
    for k in range(0, len(lbas), SLOT // 512):
        head = blocks.get(lbas[k], bytes(512))
        if head[:4] != b'NTH1' or struct.unpack_from('<I', head, 28)[0] != zlib.crc32(head[:28]):
            continue
        cover, crc = struct.unpack_from('<II', head, 20)
        slot = b''.join(blocks.get(lba, bytes(512)) for lba in lbas[k:k + SLOT // 512])
        pixels = slot[PIXELS:PIXELS + 2592]
        assert cover == 2 or cover == 1 and zlib.crc32(pixels) == crc, 'a slot is not what it says'
        who = head[4:20]
        assert who not in found, 'an album has two slots'
        found[who] = pixels if cover == 1 else None
    return found


class Player(tl.Player):
    shots = None

    def shot(self, name):
        if self.shots:
            Path(self.shots, f'{name}.png').write_bytes(panel.to_png(self.frame()))

    def cell(self, k):
        """The middle of cell `k` as (r, g, b)s: its corners are round."""
        pixels = self.frame()
        x0, y0 = GRID_X + k % 3 * PITCH, GRID_Y + k // 3 * PITCH
        out = []
        for y in range(y0 + 8, y0 + SIDE - 8):
            for x in range(x0 + 8, x0 + SIDE - 8):
                p = pixels[y * 240 + x]
                out.append(((p >> 11) * 255 // 31, (p >> 5 & 63) * 255 // 63, (p & 31) * 255 // 31))
        return out

    def shows(self, k, n):
        """Cell `k` shows album `n`: its cover, or an initial and a
        name on one plain colour."""
        got = self.cell(k)
        if n in (BARE, PNG):
            return max(got.count(c) for c in set(got)) > len(got) * 3 // 4
        off = sum(abs(a - b) for g, w in zip(got, small(n)) for a, b in zip(g, w))
        return off < CLOSE * 3 * len(got)

    def until(self, albums, limit):
        """Laps until the cells show `albums`; the milliseconds it took."""
        for ms in range(0, limit, 100):
            if all(self.shows(k, n) for k, n in enumerate(albums)):
                return ms
            self.laps(100)
        self.shot('failed')
        missing = [NAMES[n] for k, n in enumerate(albums) if not self.shows(k, n)]
        raise AssertionError(f'after {limit} ms the grid lacks {missing}')


def first_time(raw):
    before, total = card()
    p = Player(raw, before, total)
    p.laps(3000)
    assert test_boot.library_how(p.board) == (1, 2), test_boot.library_how(p.board)
    p.do('press ok\npress ok')                      # Now Playing, paused
    p.settings()
    built = p.card()
    made = len(tw.writes(p.board))
    p.do('hold ok 800\nwheel 1\npress ok\nwheel 1\npress ok')   # Music, Albums
    p.shot('coming')
    ms = p.until(range(9), 12000)
    p.shot('albums')
    p.do('wheel 13')
    p.until(range(6, 14), 9000)
    p.shot('end')
    p.laps(1500)
    after = p.card()
    slots = kept(after)
    bare = sum(v is None for v in slots.values())
    assert len(slots) == len(NAMES) and bare == 2, (len(slots), bare)
    log = tw.writes(p.board, made)
    stray = {lba for lba, _ in log} - set(region(after))
    assert not stray, f'the grid wrote blocks {sorted(stray)[:8]}'
    assert len(log) == 12 * 6 + 2, len(log)
    tw.check_clean(after, total, 'the card with covers kept')
    tw.check_reach(before, after, 'the grid')
    cuts, _ = tw.check_cuts(built, log, total, 'the grid')
    assert p.underruns() == 0
    print(f'albums: nine covers decoded and shown in {ms} ms, 14 albums kept in {cuts} block '
          f'writes, fsck.fat passes the card after each; 0 underruns')
    return after, total, slots


def rebuilt(raw, blocks, total, was):
    blocks = tl.without(blocks, 'B       FLA')
    p = Player(raw, blocks, total)
    p.do('wait 1500\npress ok\npress ok\nwait 4000')
    assert test_boot.library_how(p.board) == (1, 2), 'the index was not built anew'
    after = p.card()
    assert region(after) != region(blocks), 'the index file is the old one'
    assert kept(after) == was, 'the covers were not carried over'
    p.settings()
    made = len(tw.writes(p.board))
    p.do('hold ok 800\nwheel 1\npress ok\nwheel 1\npress ok')
    left = [n for n in range(14) if n != 1]
    ms = p.until(left[:9], 600)
    p.laps(500)
    assert len(tw.writes(p.board)) == made, 'the grid wrote what it had'
    p.shot('kept')
    # Cold's track plays; its cover is the player's again.
    p.do('wheel 1\npress ok\nwait 300')
    p.shot('album')
    p.do('press ok\nwait 2500\npress ok')
    assert p.settings()['last'] == '/MUSIC/C.FLA'
    p.shot('player')
    colours = set(p.frame()[40 * 240 + 60:170 * 240 + 60:240])
    assert len(colours) > 8, 'the player shows no cover'
    # Artists, Quiet (its Blue is gone), as a grid.
    p.do('hold ok 800\nhold ok 800\nhold ok 800\nwheel -1\npress ok\nwheel 1\npress ok')
    quiet = [n for n in left if n % 3 == 1]
    p.until(quiet, 1500)
    p.shot('artist')
    tw.check_clean(p.card(), total, 'the index built anew')
    # Songs, by title: Night's is first, Low's third, then Kestrel's.
    p.do('hold ok 800\nhold ok 800\nwheel 2\npress ok')
    p.shot('songs')
    p.do('wheel 2\npress ok\nwait 1500\npress ok')
    keys = p.settings()
    assert (keys['scope'], keys['last']) == ('songs', '/MUSIC/L.FLA'), keys
    p.do('press ok\nhold volup 800\nwait 1500\npress ok')
    assert p.settings()['last'] == '/MUSIC/K.FLA', 'not the next title'
    tw.check_clean(p.card(), total, 'the index built anew')
    assert p.underruns() == 0
    print(f'rebuilt: with Blue deleted the index was built anew with the covers; the grid was '
          f'full {ms} ms after it opened, with no write; Cold played with its cover; '
          f'{len(quiet)} albums by Quiet; 0 underruns')
    return p.card()


def songs(raw, blocks, total):
    p = Player(raw, blocks, total)
    p.laps(1500)
    p.do('press ok\nhold volup 800\nwait 1500\npress ok')
    keys = p.settings()
    assert (keys['scope'], keys['last']) == ('songs', '/MUSIC/J.FLA'), keys
    # About, its Album row: the album J is on, which then plays.
    p.do('press power\npress power\npress power\nwheel 1\npress ok\nwait 500')
    p.shot('its_album')
    p.do('press ok\nwait 1500\npress ok')
    keys = p.settings()
    assert (keys['scope'], keys['last']) == ('album', '/MUSIC/J.FLA'), keys
    # Two albums of the grid queued whole.
    p.do('hold ok 1400\nwheel 1\npress ok\nwheel 1\npress ok\nwait 500')
    # Add, turned to Up next, then OK held to leave it.
    p.do('press power\npress power\npress volup\npress ok\nwheel 2\npress ok\nwait 500\n'
         'hold ok 800\nwait 300')
    queue = p.settings()['queue'].split()
    assert len(queue) == 3 and queue[1] != queue[2], queue
    p.do('hold ok 1200\nwait 300\npress ok\nhold volup 800\nwait 1500\npress ok')
    keys = p.settings()
    assert keys['last'] != '/MUSIC/J.FLA' and len(keys['queue'].split()) == 2, keys
    assert p.underruns() == 0
    print('songs: by title they played on from Low to Kestrel, and after a power cut to Juniper, '
          'whose album opened from the player and played; two albums queued, and the first of '
          'them played next; 0 underruns')


def main():
    started = time.monotonic()
    if len(sys.argv) > 1:
        Player.shots = sys.argv[1]
    raw = (FIRMWARE / 'out' / 'neo.img').read_bytes()
    blocks, total, slots = first_time(raw)
    songs(raw, rebuilt(raw, blocks, total, slots), total)
    print(f'test_albums: passed; {time.monotonic() - started:.0f} s')


if __name__ == '__main__':
    main()
