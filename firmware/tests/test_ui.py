#!/usr/bin/env python3
"""The interface on the emulated player, pixel for pixel against ui-sim.

The image boots under tests/machine.py with core 1, on a card built here:
a folder with two tagged FLAC tracks, one with a baseline JPEG cover in a
PICTURE block and one with a PNG cover (which this firmware does not
decode, so it shows the no-art tile), three tracks in the root with
Latin, Cyrillic and CJK titles (the last two drawn from stock's Font B,
read from the package on the eMMC), a folder of untagged tracks with
varied initials for the jump by letter, an M3U with a missing entry, a
sidecar .lrc beside the first track (UTF-8 with a byte order mark, CRLF,
an offset, Cyrillic and CJK lines), and /NEOCE.CFG (focus mode off,
resume at the first track). Find on Now Playing shows the lyrics. The steps end
with Find's letter, "Play next", "Add to queue", the queue view, a
skip to the queued track, a track after the queue played before it, and
the queue again after a second boot on the
card as the first left it (the settings written, the power cut). On the
way, the equalizer: the preset list, a row auditioned, the editor, a
grabbed band raised 1 dB, which makes a preset of the listener's own
("Bass boost edit"); after the second boot the list shows that preset
again, read back from /NEOCE.CFG.

The same card, as the device will read it (titles, album artist, codec,
rate, depth, size, the bitrate and length the device works out), is
written as crates/ui-sim/scenarios/05_device.txt with the same key
presses (`--write`; the simulator then renders its goldens). This test
checks that script is current, drives the emulated keys and wheel through
the same steps, rebuilds the panel's memory from the bytes the image
sent (tests/panel.py) at each shot, and requires it to equal the golden
PNG pixel for pixel. Playback is paused within the track's first second,
so the elapsed time and the bar match the script's `elapsed 0`.

It also reports the longest main-loop pass in instructions and the stack
used.

Usage: python3 firmware/tests/test_ui.py [--write] [image]
"""
import itertools
import struct
import sys
import time
from pathlib import Path

FIRMWARE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(FIRMWARE / 'tests'))
sys.path.insert(0, str(FIRMWARE / 'core1' / 'harness'))
import panel  # noqa: E402
import test_boot  # noqa: E402
from machine import NO_KEY, OK_KEY, POWER_KEY, WHEEL_A, WHEEL_B  # noqa: E402

SIM = FIRMWARE / 'crates' / 'ui-sim'
SCRIPT = SIM / 'scenarios' / '05_device.txt'
VECTORS = FIRMWARE / 'core1' / 'build' / 'vectors'
LONG = 'flac_44k1_s16_2ch'          # one second, 44.1 kHz, 16-bit stereo
SHORT = 'flac_44k1_s16_2ch_left'
ALBUM = ('Demonstration Ensemble', 'Horizons')
# (path, vector, title, cover file): the card's tracks in the library's
# order, a folder's own before those of the folders in it.
TRACKS = [
    ('Untitled.flac', SHORT, None, None),
    ('Время.flac', SHORT, 'Время', None),
    ('東京.flac', SHORT, '東京の夜', None),
    ('Horizons/01 Ember.flac', LONG, 'Ember', 'dawn.jpg'),
    ('Horizons/02 Tide.flac', SHORT, 'Tide', 'dusk.png'),
] + [(f'Letters/{name}.flac', SHORT, None, None) for name in (
    '2 Two', '10 Ten', 'Apple', 'Avocado', 'Banana', 'Cherry', 'Date', 'Élan', 'Fig',
    'The Grape', 'Kiwi', 'Lime')]
FIRST = 3                           # the track that plays: CFG's
# Sidecar lyrics: a file in crates/ui-sim/lyrics, or bytes (the sim's
# script then names none).
LYRICS = {'Horizons/01 Ember.flac': 'ember.lrc'}
# The ladder's readings for Vol+ and Vol- (crates/hal adc bands).
LADDER = {'volup': 20, 'voldown': 150}
PLAYLIST = ('Road trip.m3u', 'Road trip', ['Horizons/02 Tide.flac', 'Horizons/01 Ember.flac',
                                          'missing.flac'])
CFG = b'neo-settings 1\ntaught on\nfocus off\nlast /Horizons/01 Ember.flac\n'.ljust(1024, b'\n')
# The steps, as simulator script lines; the emulation does the same.
STEPS = '''\
shot dev_home
press ok
press ok
shot dev_now_playing
press power
wait 2000
shot dev_lyrics
press ok
wait 2000
shot dev_lyrics_off
press power
press power
press volup
press volup
press ok
shot dev_favourite
wait 2000
hold ok 800
press power
press power
press power
shot dev_track_info
hold ok 800
hold ok 800
wheel 1
press ok
shot dev_music
press ok
shot dev_artists
press ok
shot dev_artist
press ok
shot dev_album
hold ok 800
hold ok 800
hold ok 800
wheel 1
press ok
shot dev_albums
hold ok 800
wheel 1
press ok
shot dev_songs
hold ok 800
wheel 2
press ok
shot dev_browse_root
press ok
shot dev_browse_folder
hold ok 800
hold ok 800
hold ok 800
wheel 1
press ok
shot dev_playlists
press ok
shot dev_favourites
hold ok 800
hold ok 800
wheel 3
press ok
shot dev_settings
press ok
shot dev_eq
wheel 1
wait 300
shot dev_eq_preview
press ok
wheel 20
press ok
shot dev_eq_edit
wheel 1
press ok
press ok
wheel 1
wait 200
wheel 1
shot dev_eq_band
press ok
hold ok 800
hold ok 800
shot dev_eq_custom
hold ok 800
wheel 3
press ok
shot dev_dac_filter
hold ok 800
wheel 1
press ok
shot dev_power
hold ok 800
hold ok 800
wheel -4
press ok
press ok
wheel 1
press ok
press power
wheel 4
shot dev_letter
press ok
shot dev_letter_landed
press power
press power
press voldown
press voldown
press ok
shot dev_queue_next
wheel 2
press volup
press ok
wheel -1
press ok
hold ok 800
wait 2000
hold ok 800
hold ok 800
hold ok 800
wheel 2
press ok
shot dev_queue
wheel 1
press power
press power
press ok
hold ok 800
wait 2000
shot dev_queue_removed
hold ok 800
hold volup 800
shot dev_queue_plays
press ok
wait 2000
shot dev_queue_after
EQ_AGAIN
hold ok 800
hold power 800
shot dev_lock
'''
# From the queue view to the preset list, which shows the preset the
# first boot made, read back from /NEOCE.CFG on the second.
EQ_AGAIN = '''hold ok 800
wheel 2
press ok
press ok
shot dev_eq_saved
'''
STEPS = STEPS.replace('EQ_AGAIN\n', EQ_AGAIN)

# After a power cut: the second boot's steps, to the same queue view.
AFTER = '''wheel 3
press ok
wait 2000
shot dev_queue_after
''' + EQ_AGAIN

QUEUED = 100                        # lines of the queue view down to its first row
BAR = 232                           # columns left of a list's scroll bar

# Each shot waits for what moves to come to rest (crates/ui ui.rs SLIDE_MS
# and MELT_MS): the device animates, the simulator's goldens stand still.
SETTLE_MS = 500
STEPS, AFTER = (s.replace('shot ', f'wait {SETTLE_MS}\nshot ') for s in (STEPS, AFTER))
# The first track plays for a second only: Home, where nothing moves, is
# compared at once, and the next shot waits in the pause.
STEPS = STEPS.replace(f'wait {SETTLE_MS}\n', '', 1)


# The card: FAT32 with long names, files contiguous.

SECTOR, RESERVED, FATS, CLUSTERS = 512, 32, 2, 66000
FAT_SECTORS = ((CLUSTERS + 2) * 4 + SECTOR - 1) // SECTOR
DATA = RESERVED + FATS * FAT_SECTORS
EOC = 0x0FFFFFFF


def lfn_entries(name, short):
    units = list(name.encode('utf-16-le'))
    units = [units[i] | units[i + 1] << 8 for i in range(0, len(units), 2)] + [0]
    units += [0xFFFF] * (-len(units) % 13)
    check = 0
    for b in short:
        check = ((check >> 1) | (check << 7 & 0x80)) + b & 0xFF
    parts = [units[i:i + 13] for i in range(0, len(units), 13)]
    out = b''
    for seq in range(len(parts), 0, -1):
        p = parts[seq - 1]
        e = bytearray(32)
        e[0] = seq | (0x40 if seq == len(parts) else 0)
        struct.pack_into('<5H', e, 1, *p[:5])
        e[11], e[13] = 0x0F, check
        struct.pack_into('<6H', e, 14, *p[5:11])
        struct.pack_into('<2H', e, 28, *p[11:13])
        out += bytes(e)
    return out


def fat32(tree):
    """(block source, block count) for a volume whose root is `tree`: a
    list of (long name, bytes for a file or a list for a folder)."""
    blocks, fat, nxt, serial = {}, {0: 0x0FFFFFF8, 1: EOC, 2: EOC}, [3], [0]

    def chain(payload):
        first, count = nxt[0], max(1, -(-len(payload) // SECTOR))
        for i in range(count):
            fat[first + i] = first + i + 1 if i + 1 < count else EOC
            blocks[DATA + first - 2 + i] = payload[i * SECTOR:(i + 1) * SECTOR].ljust(SECTOR, b'\0')
        nxt[0] += count
        return first

    def entry(name, attr, cluster, size):
        serial[0] += 1
        short = f'F{serial[0]:06d} '.encode() + b'   '
        e = bytearray(32)
        e[0:11], e[11] = short, attr
        struct.pack_into('<HH', e, 20, cluster >> 16, 0)
        struct.pack_into('<HHHI', e, 22, 0, 0x5781, cluster & 0xFFFF, size)
        return lfn_entries(name, short) + bytes(e)

    def directory(children, own, parent):
        table = bytearray()
        if own is not None:
            for dot, c in ((b'.          ', own), (b'..         ', parent)):
                e = bytearray(32)
                e[0:11], e[11] = dot, 0x10
                struct.pack_into('<HHHI', e, 22, 0, 0x5781, c & 0xFFFF, 0)
                table += e
        for name, data in children:
            if isinstance(data, bytes):
                table += entry(name, 0x20, chain(data), len(data))
            else:
                count = 4
                first = nxt[0]
                nxt[0] += count
                for i in range(count):
                    fat[first + i] = first + i + 1 if i + 1 < count else EOC
                body = directory(data, first, own or 0)
                for i in range(count):
                    blocks[DATA + first - 2 + i] = body[i * SECTOR:(i + 1) * SECTOR].ljust(SECTOR, b'\0')
                table += entry(name, 0x10, first, 0)
        return bytes(table)

    root = directory(tree, None, 0)
    for i in range(0, max(len(root), 1), SECTOR):
        blocks[DATA + i // SECTOR] = root[i:i + SECTOR].ljust(SECTOR, b'\0')
    fat[2] = EOC
    boot = bytearray(SECTOR)
    boot[0:3], boot[3:11] = b'\xEB\x58\x90', b'MSWIN4.1'
    total = DATA + CLUSTERS
    struct.pack_into('<HBHBHHBHHHII', boot, 11, SECTOR, 1, RESERVED, FATS, 0, 0, 0xF8, 0, 32, 64, 0, total)
    struct.pack_into('<IHHIHH', boot, 36, FAT_SECTORS, 0, 0, 2, 1, 6)
    boot[64], boot[66], boot[67:71], boot[71:82], boot[82:90] = 0x80, 0x29, b'NEO2', b'NEO UI     ', b'FAT32   '
    boot[510:512] = b'\x55\xAA'
    blocks[0] = bytes(boot)
    table = bytearray(FAT_SECTORS * SECTOR)
    for index, value in fat.items():
        struct.pack_into('<I', table, 4 * index, value)
    for copy in range(FATS):
        for i in range(FAT_SECTORS):
            chunk = bytes(table[i * SECTOR:(i + 1) * SECTOR])
            if any(chunk):
                blocks[RESERVED + copy * FAT_SECTORS + i] = chunk
    return (lambda lba: blocks.get(lba, bytes(SECTOR))), total


def flac(vector, comments, picture=None):
    """The vector's FLAC with only STREAMINFO, then a VORBIS_COMMENT block
    and an optional PICTURE block (front cover)."""
    data = (VECTORS / vector_info(vector)['file']).read_bytes()
    assert data[:4] == b'fLaC'
    at, info = 4, None
    while True:
        head, length = data[at], int.from_bytes(data[at + 1:at + 4], 'big')
        if head & 0x7F == 0:
            info = data[at + 4:at + 4 + length]
        at += 4 + length
        if head & 0x80:
            break
    body = struct.pack('<I', 0) + struct.pack('<I', len(comments))
    for c in comments:
        body += struct.pack('<I', len(c.encode())) + c.encode()
    blocks = [(0, info), (4, body)]
    if picture:
        mime = b'image/jpeg' if picture.endswith('.jpg') else b'image/png'
        image = (SIM / 'covers' / picture).read_bytes()
        pic = struct.pack('>II', 3, len(mime)) + mime + struct.pack('>I', 0)
        pic += struct.pack('>IIIII', 0, 0, 0, 0, len(image)) + image
        blocks.append((6, pic))
    out = bytearray(b'fLaC')
    for i, (kind, payload) in enumerate(blocks):
        out.append(kind | (0x80 if i == len(blocks) - 1 else 0))
        out += len(payload).to_bytes(3, 'big') + payload
    return bytes(out + data[at:])


_manifest = None


def vector_info(vector):
    global _manifest
    if _manifest is None:
        import json
        _manifest = json.loads((VECTORS / 'manifest.json').read_text())['vectors']
    return _manifest[vector]


def card():
    """The FAT32 card and the simulator script describing it."""
    files, lines = {}, ['# Written by tests/test_ui.py --write: the card it gives the emulated',
                        '# player, as the device reads it, then the same key presses.',
                        'world Folders', 'clock off', 'battery off', 'bluetooth off',
                        'headphones on', 'theme dark', 'theater on', 'focus off', 'mode once',
                        'autooff 10', 'eq off', 'dac 0', 'power 60 30 10', 'noart off']
    lines += ['folder Horizons', 'folder Letters']
    for path, vector, title, cover in TRACKS:
        comments = [f'TITLE={title}'] if title else []
        if path.startswith('Horizons/'):
            comments += [f'ARTIST={ALBUM[0]}', f'ALBUM={ALBUM[1]}', 'GENRE=Ambient']
        data = flac(vector, comments, cover)
        files[path] = data
        info = vector_info(vector)
        ms = info['frames'] * 1000 // info['rate']
        kbps = len(data) * 8 // ms
        tagged = path.startswith('Horizons/')
        sim_cover = cover if cover and cover.endswith('.jpg') else ''
        lrc = LYRICS.get(path)
        sim_lrc = ''
        if lrc is not None:
            sim_lrc = f' | {lrc}' if isinstance(lrc, str) else ''
            text = (SIM / 'lyrics' / lrc).read_bytes() if isinstance(lrc, str) else lrc
            files[path.rsplit('.', 1)[0] + '.lrc'] = text
        lines.append(f'track {path} | {title or ""} | {ALBUM[0] if tagged else ""} | '
                     f'{ALBUM[1] if tagged else ""} | FLAC | {info["rate"]} {info["bits"]} {kbps} '
                     f'{len(data)} {ms} | {sim_cover}{sim_lrc}')
    name, label, entries = PLAYLIST
    files[name] = ('#EXTM3U\r\n' + ''.join(e + '\r\n' for e in entries)).encode()
    found = sum(1 for e in entries if e in files)
    lines.append(f'playlist {name} | {label} | {len(entries)} {found} {len(entries) - found}')
    lines += [f'play {FIRST}', 'elapsed 0', '']
    tree = [('NEOCE.CFG', CFG)]
    folders = {}
    for path, data in files.items():
        if '/' in path:
            d, f = path.split('/', 1)
            folders.setdefault(d, []).append((f, data))
        else:
            tree.append((path, data))
    tree[1:1] = [(d, kids) for d, kids in folders.items()]
    return fat32(tree), '\n'.join(lines) + STEPS


class Wheel:
    """crates/hal keys::Detents, the device's decoder, so the script knows
    when a detent has registered."""

    PHASE = {(1, 0): 0, (1, 1): 1, (0, 1): 2, (0, 0): 3}  # (B, A) -> phase

    def __init__(self, a=0, b=0):
        self.phase, self.offset, self.dir = self.PHASE[(b, a)], 0, 0

    def poll(self, a, b):
        now = self.PHASE[(b, a)]
        moved = {0: 0, 1: 1, 3: -1, 2: 2 * self.dir}[(now - self.phase) % 4]
        self.phase = now
        if moved:
            self.dir = 1 if moved > 0 else -1
        self.offset += moved
        if self.offset >= 2:
            self.offset -= 2
            return 1
        if self.offset <= -2:
            self.offset += 2
            return -1
        return 0


LEVELS = {0: (0, 1), 1: (1, 1), 2: (1, 0), 3: (0, 0)}  # phase -> (A, B)


# The first pass indexes the card, decodes the first track's cover and
# draws the whole screen.
BOOT_LIMIT = 400_000_000


class Device:
    def __init__(self, raw, volume):
        test_boot.BOOT_LIMIT = BOOT_LIMIT
        self.board, self.steps, _ = test_boot.boot(raw, card=volume, core1=True)
        self.busy = 0
        self.mirror = Wheel()
        self.mirror.poll(0, 0)
        # Let go of the power key that switched the player on.
        self.board.pins[POWER_KEY] = 0
        self.lap()

    def lap(self):
        self.board.tick()
        self.busy = max(self.busy, self.board.lap(40_000_000))

    def laps(self, n):
        for _ in range(n):
            self.lap()

    def ok(self, ms):
        self.board.pins[OK_KEY] = 0
        self.laps(ms)
        self.board.pins[OK_KEY] = 1
        self.laps(20)

    def hold_ok(self, ms):
        """Holds OK for `ms` by the clock: a pass that stores a cover takes
        longer than the others, and OK held for a second goes Home."""
        until = self.board.ms + ms
        self.board.pins[OK_KEY] = 0
        while self.board.ms < until:
            self.lap()
        self.board.pins[OK_KEY] = 1
        self.laps(20)

    def key(self, name, down):
        if name == 'ok':
            self.board.pins[OK_KEY] = 0 if down else 1
        else:
            self.board.ladder = LADDER[name] if down else NO_KEY
        self.laps(20)

    def step(self, line):
        """One line of STEPS but a shot."""
        cmd, *rest = line.split()
        if cmd == 'press' and rest[0] == 'ok':
            self.ok(60)
        elif cmd == 'press' and rest[0] == 'power':
            self.power()
        elif cmd == 'press':
            self.board.ladder = LADDER[rest[0]]
            self.laps(60)
            self.board.ladder = NO_KEY
            self.laps(20)
        elif cmd in ('down', 'up'):
            self.key(rest[0], cmd == 'down')
        elif cmd == 'hold' and rest[0] == 'ok':
            self.hold_ok(int(rest[1]))
        elif cmd == 'hold' and rest[0] == 'power':
            self.power(int(rest[1]))
        elif cmd == 'hold':
            self.board.ladder = LADDER[rest[0]]
            self.laps(int(rest[1]))
            self.board.ladder = NO_KEY
            self.laps(20)
        elif cmd == 'wheel':
            self.wheel(int(rest[0]))
        elif cmd == 'wait':
            self.laps(int(rest[0]))

    def power(self, ms=60):
        self.board.pins[POWER_KEY] = 1
        self.laps(ms)
        self.board.pins[POWER_KEY] = 0
        self.laps(20)

    def wheel(self, steps):
        """Turns phase by phase until `steps` detents registered."""
        done, sign = 0, 1 if steps > 0 else -1
        while done != steps:
            a, b = self.board.pins[WHEEL_A], self.board.pins[WHEEL_B]
            phase = {(1, 0): 0, (1, 1): 1, (0, 1): 2, (0, 0): 3}[(b, a)]
            a, b = LEVELS[(phase + sign) % 4]
            self.board.pins.update({WHEEL_A: a, WHEEL_B: b})
            self.lap()
            done += self.mirror.poll(a, b)
        self.laps(20)

    def frame(self):
        # On from the frame before, not from the first byte sent.
        shown, fed = getattr(self, 'shown', None) or (panel.Frame(), 0)
        shown.feed(itertools.islice(self.board.panel, fed, None))
        self.shown = shown, len(self.board.panel)
        return list(shown.pixels)


def main():
    args = [a for a in sys.argv[1:] if a != '--write']
    (volume, script) = card()
    if '--write' in sys.argv:
        SCRIPT.write_text(script)
        print(f'wrote {SCRIPT.relative_to(FIRMWARE)}; now run cargo run -p neo-ui-sim')
        return
    assert SCRIPT.read_text() == script, \
        f'{SCRIPT.name} is stale: run tests/test_ui.py --write, then cargo run -p neo-ui-sim'
    path = Path(args[0]) if args else FIRMWARE / 'out' / 'neo.img'
    started = time.monotonic()
    # The first boot makes the index file, which takes most of the second the
    # first track plays for. The walk is on a card that has it.
    first = Device(path.read_bytes(), volume)
    first.laps(600)
    made, (fresh, total) = dict(first.board.sd.card.written), volume
    assert any(b.startswith(b'NIX2') for b in made.values()), 'the first boot wrote no index'
    volume = (lambda n: made.get(n) or fresh(n)), total
    dev = Device(path.read_bytes(), volume)
    report = lambda: struct.unpack_from('<11I', bytes(dev.board.uc.mem_read(  # noqa: E731
        dev.board.bss[0], dev.board.bss[1] - dev.board.bss[0])), bytes(dev.board.uc.mem_read(
            dev.board.bss[0], dev.board.bss[1] - dev.board.bss[0])).find(b'NEOPLAY1') + 8)
    assert report()[10] == 1, 'the interface assets did not load from module 61'
    for _ in range(4000):
        dev.lap()
        if any(w for w, _ in dev.board.played):
            break
    else:
        raise AssertionError('nothing played within 4 s')
    first = next(ms for w, ms in dev.board.played if w)
    print(f'boot: main loop after {dev.steps} instructions; Ember playing after {first} ms')
    out = Path('/tmp/neo-ui-shots')
    failures, shots = [], 0

    def saved():
        return next(b for b in dev.board.sd.card.written.values() if b.startswith(b'neo-settings'))

    def walk(dev, steps, tag=''):
        nonlocal shots
        for line in steps.splitlines():
            cmd, *rest = line.split()
            dev.step(line)
            if cmd != 'shot':
                continue
            shots += 1
            got = dev.frame()
            want = panel.png_pixels((SIM / 'goldens' / f'{rest[0]}.png').read_bytes())
            if tag and rest[0] == 'dev_queue_after':
                # Cut off in a queued track, the player goes on from that
                # one's place in the library: the queued row alone is the
                # same, not how far the list goes on beside it.
                got, want = ([p for i, p in enumerate(f[:QUEUED * 240]) if i % 240 < BAR]
                             for f in (got, want))
            bad = sum(1 for a, b in zip(got, want) if a != b)
            if bad:
                out.mkdir(exist_ok=True)
                (out / f'{rest[0]}{tag}.png').write_bytes(panel.to_png(dev.frame()))
                failures.append(f'{rest[0]}{tag}: {bad} pixels differ (device frame in {out})')
            else:
                print(f'  {rest[0]}{tag}: equal to the golden, {len(got)} pixels')

    walk(dev, STEPS)
    assert report()[0] == 2, 'playback is not paused at the end'
    # The power cut: once the settings are written (3 s after the last
    # change), the image boots again on the card as the first boot left it
    # and shows the same queue, from /NEOCE.CFG.
    dev.laps(4000)
    written = dict(dev.board.sd.card.written)
    block, total = volume

    def text(lba):
        """The settings file from `lba`: 4 KiB, 8 sectors, as last written."""
        return b''.join(written.get(lba + i) or block(lba + i) for i in range(8))

    # The settings as last written: the copy holding the custom preset. A
    # file too small for them is replaced by a new one of 4 KiB.
    lba = next(n for n, b in written.items()
               if b.startswith(b'neo-settings') and b'\neq-custom-' in text(n))
    cfg = text(lba).split(b'\n\n')[0] + b'\n'   # padded with newlines
    assert b'\nqueue ' in cfg, 'the settings written hold no queue'
    # The resumed track lasts 0.2 s: repeated, so the queue stays to be seen.
    assert b'\nrepeat off\n' in cfg
    custom = next(line for line in cfg.decode().splitlines() if line.startswith('eq-custom-'))
    assert custom.startswith('eq-custom-1 Bass boost edit: '), custom
    assert b'\neq-preset Bass boost edit\n' in cfg
    edited = text(lba).replace(b'\nrepeat off\n', b'\nrepeat one\n')
    for i in range(8):
        written[lba + i] = edited[512 * i:512 * (i + 1)]
    again = Device(path.read_bytes(), (lambda n: written.get(n) or block(n), total))
    again.laps(2000)
    walk(again, AFTER, ' (second boot)')
    assert not failures, '; '.join(failures)
    queue = next(line for line in cfg.decode().splitlines() if line.startswith('queue '))
    print(f'test_ui: {shots} screens equal ui-sim\'s goldens pixel for pixel, the last two '
          f'after a second boot (settings lines "{queue}" and "{custom}"); longest main-loop pass {dev.busy} '
          f'instructions; stack {dev.board.stack_used()} of 16384 bytes; '
          f'{time.monotonic() - started:.0f} s')


if __name__ == '__main__':
    main()
