#!/usr/bin/env python3
"""A library of 20,000 tracks with long names and tags, in emulation.

The card is a real FAT32 volume (mkfs.fat, then mcopy of a tree built
here): /Big holds 1,000 FLAC tracks with audio, and /Library 19 artists of
10 albums of 100 tracks each, every name about 90 characters and every
track tagged with a title, album, artist and track number. /NEOCE.CFG
resumes the first track of /Big.

1. Rebuild: booted without /NEOCE.IDX (core 1 idle, with no track to
   play, so the build has core 0 to itself but for the interface), the image builds the index in
   slices of the thread's time and writes /NEOCE.IDX. Measured: the time
   from the first pass to the library being up, the RAM it takes, the
   index file's size, and the thread's longest pass meanwhile.
2. Reuse: booted again on the card as written (both cores), the image
   loads /NEOCE.IDX as soon as the volume mounts, and the census checks
   it in the background. Measured, core 0 at an assumed 200 MHz and the
   card model's timing (tests/mmc_model.py): the time from the mount to
   the index being usable, and to the census agreeing with it, with Vol+
   and Vol- tapped through the census (each tap's release to the DAC's
   volume write) and the resumed track playing on with no underrun; then,
   each from the key that asks for it to the last byte of the frame that
   shows it:
   - browse a folder: OK on /Big in the root list until its first rows
     are drawn;
   - jump by letter: /Big's names start A to Z, about 38 to a letter;
     in Find, each wheel detent of 25 forward and 25 back until the
     row it lands on and the letter are drawn (the binary search reads a
     few names from /NEOCE.IDX, not the folder's 1,000);
   - scroll a 1,000-entry list: every detent of 999 down /Big, each until
     its frame is drawn;
   - start a track: OK on the last row until its first sample plays;
   - show Now Playing: the same OK until Now Playing is drawn with the
     track's title.
   Each has a bound below; a miss fails the test.

Needs: ./build.sh (out/neo.img, target/core1), the core-1 vectors,
mkfs.fat and mcopy. With NEO_LIBRARY_CACHE set to a folder, the card and
the index the rebuild wrote are kept there, and a later run times the
reuse alone.

Usage: python3 firmware/tests/test_library.py
"""
import mmap
import os
import struct
import subprocess
import sys
import tempfile
import time
from pathlib import Path

FIRMWARE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(FIRMWARE / 'tests'))
sys.path.insert(0, str(FIRMWARE / 'core1' / 'harness'))
import machine  # noqa: E402
import test_boot  # noqa: E402
import test_ui  # noqa: E402
from machine import OK_KEY, POWER_KEY  # noqa: E402

ARTISTS, ALBUMS, TRACKS, BIG = 19, 10, 100, 1000
VOLUME_MB = 256
# Bounds, in emulated ms: a folder opens and a track starts within the
# interface's 100 ms; a scroll detent is drawn within 30 ms, two 16 ms
# frame periods, since a new row's name comes from /NEOCE.IDX at the card
# model's access time; the index is usable within
# 100 ms of the mount and the census checks it within 20 s, with volume
# keys reaching the DAC within 9 ms meanwhile; a rebuild takes 90 s at
# most (about 56 s at the card model's A1 timing).
BROWSE_MS, DETENT_MS, START_MS, NOW_MS, JUMP_MS = 100, 30, 100, 100, 100
LOAD_MS, REBUILD_MS = 100, 90_000
USABLE_MS, CHECK_MS, KEY_MS = 100, 20_000, 9
# Rows a list shows (neo_ui::ui::Ui::shown_rows): a quick turn's step.
ROWS = 7
LAP = 40_000_000


def big_name(i):
    # The initials A to Z rise with i, so the order and the last row stay.
    letter = chr(ord('A') + i * 26 // BIG)
    return (f'{letter} Big Band Session Recording Number {i:04d} - A Rather Long Track Title '
            'For Testing.flac')


def lib_name(a, b, t):
    return f'{t:03d} - Track Title {t:03d} Of Album {b:02d} By Artist {a:02d} With Long Names.flac'


def tags(title, album, artist, number):
    return [f'TITLE={title}', f'ALBUM={album}', f'ARTIST={artist}', f'TRACKNUMBER={number}']


def minimal_flac(comments):
    """STREAMINFO and VORBIS_COMMENT only: a track the probe and the tag
    reader take, with no audio."""
    full = test_ui.flac(test_ui.SHORT, comments)
    at = 4
    while True:
        head, length = full[at], int.from_bytes(full[at + 1:at + 4], 'big')
        at += 4 + length
        if head & 0x80:
            return full[:at]


def tree(root):
    big = root / 'Big'
    big.mkdir()
    for i in range(BIG):
        title = f'Session Recording {i:04d}, a rather long title for the list'
        (big / big_name(i)).write_bytes(test_ui.flac(
            test_ui.SHORT, tags(title, 'The Big Band Sessions Collection', 'The Big Band', i + 1)))
    for a in range(ARTISTS):
        artist = f'Artist {a:02d} With A Long Artist Name'
        for b in range(ALBUMS):
            album = f'Album {b:02d} - A Long Album Title Here'
            folder = root / 'Library' / artist / album
            folder.mkdir(parents=True)
            for t in range(TRACKS):
                title = f'Track Title {t:03d} of an album with long track titles'
                (folder / lib_name(a, b, t)).write_bytes(minimal_flac(tags(title, album, artist, t + 1)))
    # The screen stays on: the timed rebuild outlasts the 30 s default.
    (root / 'NEOCE.CFG').write_bytes(
        f'neo-settings 1\ntaught on\nlast /Big/{big_name(0)}\nfocus off\nmotion off\nscreen-off 0\n'.encode().ljust(2048, b'\n'))


def make_card(path):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        tree(root)
        subprocess.run(['mkfs.fat', '-F', '32', '-s', '4', '-C', str(path), str(VOLUME_MB * 1024)],
                       check=True, capture_output=True)
        subprocess.run(['mcopy', '-s', '-i', str(path)] + [str(p) for p in root.iterdir()] + ['::/'],
                       check=True, capture_output=True, env=dict(os.environ, MTOOLS_SKIP_CHECK='1'))


class Card:
    """The image file as the card's blocks, writes kept apart."""

    def __init__(self, path):
        self.file = open(path, 'rb')
        self.map = mmap.mmap(self.file.fileno(), 0, access=mmap.ACCESS_READ)
        self.total = len(self.map) // 512
        self.written = {}

    def block(self, lba):
        if lba in self.written:
            return self.written[lba]
        return self.map[lba * 512:lba * 512 + 512]

    def source(self):
        return (self.block, self.total)


def report(board):
    bss = bytes(board.uc.mem_read(board.bss[0], board.bss[1] - board.bss[0]))
    at = bss.find(b'NEOPLAY1')
    return struct.unpack_from('<13I', bss, at + 8)


def library_counts(board):
    bss = bytes(board.uc.mem_read(board.bss[0], board.bss[1] - board.bss[0]))
    at = bss.find(test_boot.LISTING_MAGIC)
    return struct.unpack_from('<6I', bss, at + 24 + 4096)


def rebuild(raw, card):
    test_boot.BOOT_LIMIT = 400_000_000
    started = time.monotonic()
    # Core 1 runs and idles: with none, it never answers READY and the
    # watchdog (device/src/guard.rs) restarts the player, as it would one
    # whose core 1 hung.
    board = machine.Board(raw, card=card.source(), core1=True)
    board.pins = {POWER_KEY: 1, OK_KEY: 1, machine.WHEEL_A: 0, machine.WHEEL_B: 0}
    board.start(None, test_boot.BOOT_LIMIT)
    first = board.ms
    longest = 0
    while test_boot.library_how(board) == (1, 0):
        assert board.ms - first < REBUILD_MS, f'no index within {REBUILD_MS} ms'
        board.tick()
        longest = max(longest, board.lap(LAP))
    took = board.ms - first
    counts = library_counts(board)
    assert test_boot.library_how(board) == (1, 2), \
        f'library {test_boot.library_how(board)} after {took} ms: {counts}'
    assert counts[1] == BIG + ARTISTS * ALBUMS * TRACKS and counts[3] == 0, f'indexed {counts}'
    card.written.update(board.sd.card.written)
    idx = sum(1 for e in board.sd_events if e.startswith('block w'))
    print(f'rebuild: {counts[1]:,} tracks in {counts[0]:,} folders indexed {took:,} ms after the first '
          f'pass (core 1 idle), {counts[4] * 2:,} bytes of RAM ({counts[4] * 2 / counts[1]:.1f} a '
          f'track, before the play order\'s 2 a place); {idx:,} block writes for /NEOCE.IDX; longest pass '
          f'{longest:,} instructions ({longest * 1000 // board.core0_hz} ms at '
          f'{board.core0_hz / 1e6:.1f} MHz); {time.monotonic() - started:.0f} s')
    return took


class Device(test_ui.Device):
    """test_ui's device, timing what follows each input."""

    def drawn(self):
        return len(self.board.panel)

    def until_drawn(self, since, limit_ms, quiet=12, may_rest=False):
        """Laps until `quiet` ms pass without a byte for the panel; the ms of
        the last byte after mark `since` (ms, panel length), or None when
        `may_rest` and nothing was drawn."""
        start_ms, start_len = since
        length, idle = self.drawn(), 0
        # The lap that took the input may have drawn already.
        last = self.board.ms if length > start_len else None
        while idle < quiet:
            assert self.board.ms - start_ms < limit_ms * 20, 'the screen never settled'
            self.lap()
            if self.drawn() != length:
                length, last, idle = self.drawn(), self.board.ms, 0
            else:
                idle += 1
        if may_rest and last is None and length == start_len:
            return None
        assert last is not None and length > start_len, 'nothing was drawn'
        return last - start_ms

    def press(self):
        """OK down for 60 ms; returns (ms, panel length) as it comes up."""
        self.board.pins[OK_KEY] = 0
        self.laps(60)
        self.board.pins[OK_KEY] = 1
        mark = (self.board.ms, self.drawn())
        return mark

    def detent(self, sign):
        """One wheel detent; returns (ms, panel length) at the phase change
        that completed it."""
        while True:
            a, b = self.board.pins[test_ui.WHEEL_A], self.board.pins[test_ui.WHEEL_B]
            phase = {(1, 0): 0, (1, 1): 1, (0, 1): 2, (0, 0): 3}[(b, a)]
            a, b = test_ui.LEVELS[(phase + sign) % 4]
            mark = (self.board.ms, self.drawn())
            self.board.pins.update({test_ui.WHEEL_A: a, test_ui.WHEEL_B: b})
            self.lap()
            if self.mirror.poll(a, b):
                return mark


def reuse(raw, card):
    started = time.monotonic()
    test_boot.BOOT_LIMIT = test_ui.BOOT_LIMIT
    dev = Device(raw, card.source())
    board = dev.board
    assert test_boot.library_how(board) == (1, 1), f'library {test_boot.library_how(board)}'
    load = board.up_ms
    assert load <= LOAD_MS, f'the index loaded in {load} ms'
    _, mounted, up, _ = test_boot.library_check(board)
    usable = up - mounted
    assert usable <= USABLE_MS, f'the index was usable {usable} ms after the mount'
    # The census checks the loaded index in the background: Vol+ and Vol-
    # taps through it reach the DAC, and the resumed track plays on.
    taps, under = [], report(board)[2]
    while not test_boot.library_check(board)[0] or len(taps) < 4:
        assert board.ms - up < CHECK_MS, f'the census did not end within {CHECK_MS} ms'
        board.ladder = test_ui.LADDER['volup' if len(taps) % 2 else 'voldown']
        dev.laps(60)
        board.ladder = test_ui.NO_KEY
        tap = board.ms
        dev.laps(30)
        at = next((ms for line, ms in zip(board.i2c, board.i2c_ms)
                   if ms >= tap and line.startswith('i2c w 0x66 09000')), None)
        taps.append(None if at is None else at - tap)
    check, _, _, ended = test_boot.library_check(board)
    assert check == 1, f'the census disagreed with the index ({check})'
    keys = [t for t in taps if t is not None]
    assert keys and max(keys) <= KEY_MS, f'a volume key took {taps}'
    assert report(board)[2] == under, 'an underrun during the census'
    census = ended - mounted
    print(f'census: the index was usable {usable} ms after the mount; the census agreed {census:,} ms '
          f'after it; volume taps {taps} ms', flush=True)
    dev.laps(200)
    # Home: Music is the second row, and Folders its fifth.
    dev.wheel(1)
    dev.until_drawn(dev.press(), BROWSE_MS)
    dev.wheel(4)
    dev.until_drawn(dev.press(), BROWSE_MS)
    # The root lists Big, then Library.
    browse = dev.until_drawn(dev.press(), BROWSE_MS)
    assert browse <= BROWSE_MS, f'/Big drew in {browse} ms'
    # The jump: Find, through the 26 letters and back to row 0, which
    # the scroll below then starts from.
    board.pins[machine.POWER_KEY] = 1
    dev.laps(60)
    board.pins[machine.POWER_KEY] = 0
    dev.laps(20)
    jumps = [dev.until_drawn(dev.detent(sign), JUMP_MS, quiet=3) for sign in [1] * 25 + [-1] * 25]
    dev.press()                         # OK ends Find
    dev.laps(40)
    jump = max(jumps)
    assert jump <= JUMP_MS, f'a jump by letter drew in {jump} ms'
    # A quick turn steps a page a detent on a list this long
    # (neo_ui::input::list_steps): turn until the cursor rests on the last
    # row, where a detent draws nothing.
    detents = []
    while len(detents) < BIG:
        took = dev.until_drawn(dev.detent(1), DETENT_MS, quiet=3, may_rest=True)
        if took is None:
            break
        detents.append(took)
    pages = -(-(BIG - 2) // ROWS) + 1
    assert len(detents) <= pages, f'{len(detents)} detents to the last of {BIG} rows, not a page each'
    worst = max(detents)
    assert worst <= DETENT_MS, f'a scroll detent drew in {worst} ms'
    mark = dev.press()
    sent = len(board.played)
    now = dev.until_drawn(mark, NOW_MS)

    def first_sample():
        # The resumed track plays on until the start flushes the output:
        # the new track's first sample is the first after that silence.
        words = board.played[sent:]
        gap = next((i for i, (w, _) in enumerate(words) if not w), None)
        if gap is None:
            return None
        return next((ms for w, ms in words[gap:] if w), None)

    first = first_sample()
    while first is None:
        assert board.ms - mark[0] < 1000, 'the track did not start'
        dev.lap()
        first = first_sample()
    start = first - mark[0]
    assert start <= START_MS, f'the track started in {start} ms'
    assert now <= NOW_MS, f'Now Playing drew in {now} ms'
    assert report(board)[1] == BIG - 1, f'place {report(board)[1]} plays, not the last of /Big'
    out = Path('/tmp/neo-ui-shots')
    out.mkdir(exist_ok=True)
    (out / 'library_now_playing.png').write_bytes(test_ui.panel.to_png(dev.frame()))
    print(f'reuse: the index was usable {usable} ms after the mount ({load} ms after the first '
          f'pass); the census agreed {census:,} ms after the mount, {len(keys)} volume taps through '
          f'it reaching the DAC within {max(keys)} ms, no underrun; browse /Big {browse} ms; '
          f'jump by letter: 50 jumps each drawn within {jump} ms (median '
          f'{sorted(jumps)[len(jumps) // 2]}); '
          f'scroll 999 rows of 1,000 in {len(detents)} detents, a page each when quick: every detent '
          f'drawn within {worst} ms (median '
          f'{sorted(detents)[len(detents) // 2]}); start the last track {start} ms; Now Playing '
          f'{now} ms; stack {board.stack_used()} of 16384 bytes; {time.monotonic() - started:.0f} s')
    return load, usable, census, max(keys), browse, jump, worst, start, now


def main():
    raw = Path(os.environ.get('NEO_IMAGE', FIRMWARE / 'out' / 'neo.img')).read_bytes()
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / 'card.img'
        made = time.monotonic()
        make_card(path)
        print(f'card: {BIG + ARTISTS * ALBUMS * TRACKS:,} tracks in '
              f'{1 + 1 + ARTISTS * (1 + ALBUMS) + 1:,} folders on a {VOLUME_MB} MiB FAT32 volume, '
              f'made in {time.monotonic() - made:.0f} s')
        card = Card(path)
        cache = os.environ.get('NEO_LIBRARY_CACHE')
        if cache and (Path(cache) / 'written.pickle').exists():
            # A card this test built and indexed before, to time the reuse alone.
            import pickle
            import shutil
            shutil.copy(Path(cache) / 'card.img', path)
            card = Card(path)
            card.written = pickle.loads((Path(cache) / 'written.pickle').read_bytes())
            took = 0
        else:
            took = rebuild(raw, card)
            if cache:
                import pickle
                import shutil
                Path(cache).mkdir(parents=True, exist_ok=True)
                shutil.copy(path, Path(cache) / 'card.img')
                (Path(cache) / 'written.pickle').write_bytes(pickle.dumps(card.written))
        load, usable, census, key, browse, jump, worst, start, now = reuse(raw, card)
    print(f'test_library: 20,000 tracks; rebuild {took:,} ms, reuse {load} ms (usable {usable} ms '
          f'after the mount, census {census:,} ms, keys within {key} ms), browse {browse} ms, '
          f'jump by letter within {jump} ms, '
          f'scroll detents within {worst} ms, start {start} ms, Now Playing {now} ms')


if __name__ == '__main__':
    main()
