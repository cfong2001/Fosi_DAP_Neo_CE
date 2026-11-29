#!/usr/bin/env python3
"""Play a card of music on both cores in emulation, sample for sample.

tests/machine.py runs the packed image on core 0 and core 1's programs
under a second Unicorn engine, both on one HIGHRAM buffer and one mailbox.
The eMMC holds the image as fw1, so core 0 finds the programs the way it
does on the player: the booted package's module table, modules 71 to 80.
The microSD card holds a FAT32 volume written here: core-1 test vectors in
five codecs (FLAC, AAC, MP3, WMA, Opus) at the two I2S rate families,
with a text file and a directory among them.

The image must list the root, start playing the first file at boot, and
play every audio file in directory order. The DMA model takes words from
the I2S ring at each stream's rate as emulated time passes. For each file
the words it took must equal, word for word, core1/harness/emu.py's
reference PCM for that file, packed as I2S words (16-bit frames one word,
left in the low half; 24-bit samples one word each, left-justified; mono
on both channels). Silence between streams, where the output drains and
restarts at a new rate, is skipped; inside a stream any gap is a mismatch.
The image's own underrun count must be zero.

Then OK pauses and resumes a replay without losing a sample, holding Vol+
skips, the wheel sets the DAC volume, and the long press stops playback
with stock's mute and power-down bytes before switching off.

Emulated time: SysTick ticks, one per main-loop pass and one per delay
poll, each run at once so a wait inside a pass takes its time; core 1 runs
core1-emu's nominal 100 MHz. Core 0's own execution time inside a pass is
not counted, so the timing is optimistic for core 0; the longest pass is
reported in instructions.

Needs: ./build.sh (out/neo.img, target/core1), and the core-1 vectors
(make -C core1 vectors).

Usage: python3 firmware/tests/test_play.py [image]
"""
import struct
import sys
import time
from pathlib import Path

FIRMWARE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(FIRMWARE / 'tests'))
sys.path.insert(0, str(FIRMWARE / 'core1' / 'harness'))
import machine  # noqa: E402
import test_boot  # noqa: E402
from machine import CORE1_BUILD, OK_KEY, POWER_KEY, WHEEL_A, WHEEL_B  # noqa: E402

VECTORS = FIRMWARE / 'core1' / 'build' / 'vectors'
# Root entries in directory order: (8.3 name, vector or None for a text file).
FILES = [
    ('README  TXT', None),
    ('01FLAC  FLA', 'flac_44k1_s16_2ch_left'),
    ('02AAC   M4A', 'aac_square_44k1_2ch'),
    ('03MP3   MP3', 'l3_gap_1'),
    ('04WMA   WMA', 'wma2_short_44k1_2ch_128k'),
    ('05OPUS  OPU', 'opus_voice_12k_1ch'),
]
LAP_LIMIT = 20_000_000
PLAY_LIMIT_MS = 6000
MUTE = ['i2c w 0x66 09000101ff', 'i2c w 0x66 09000201ff']


# A FAT32 volume, written directly: 512-byte clusters, files contiguous.

SECTOR, RESERVED, FATS, CLUSTERS = 512, 32, 2, 66000
FAT_SECTORS = ((CLUSTERS + 2) * 4 + SECTOR - 1) // SECTOR
DATA = RESERVED + FATS * FAT_SECTORS
EOC = 0x0FFFFFFF


def fat32(entries):
    """(block source, block count) for a volume whose root holds `entries`,
    (11-byte name, bytes or None for a directory), in that order."""
    blocks = {}
    fat = {0: 0x0FFFFFF8, 1: EOC, 2: EOC}
    root = bytearray()
    cluster = 3
    for name, data in entries:
        size = len(data) if data is not None else 0
        payload = data if data is not None else (
            dirent(b'.          ', 0x10, cluster, 0) + dirent(b'..         ', 0x10, 0, 0))
        count = max(1, (len(payload) + SECTOR - 1) // SECTOR)
        for i in range(count):
            fat[cluster + i] = cluster + i + 1 if i + 1 < count else EOC
            blocks[DATA + cluster - 2 + i] = payload[i * SECTOR:(i + 1) * SECTOR].ljust(SECTOR, b'\0')
        root += dirent(name.encode(), 0x20 if data is not None else 0x10, cluster, size)
        cluster += count
    blocks[DATA] = bytes(root).ljust(SECTOR, b'\0')
    boot = bytearray(SECTOR)
    boot[0:3] = b'\xEB\x58\x90'
    boot[3:11] = b'MSWIN4.1'
    total = DATA + CLUSTERS
    struct.pack_into('<HBHBHHBHHHII', boot, 11, SECTOR, 1, RESERVED, FATS, 0, 0, 0xF8, 0, 32, 64, 0, total)
    struct.pack_into('<IHHIHH', boot, 36, FAT_SECTORS, 0, 0, 2, 1, 6)
    boot[64], boot[66] = 0x80, 0x29
    boot[67:71] = b'NEO1'
    boot[71:82] = b'NEO TEST   '
    boot[82:90] = b'FAT32   '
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


def dirent(name, attributes, cluster, size):
    entry = bytearray(32)
    entry[0:11] = name
    entry[11] = attributes
    struct.pack_into('<HH', entry, 20, cluster >> 16, 0)
    struct.pack_into('<HHHI', entry, 22, 0, 0x5781, cluster & 0xFFFF, size)
    return bytes(entry)


# Reference PCM from emu.py, as the I2S words the DMA should move.

def reference(vector):
    import json
    import tempfile
    import check
    import emu
    from abi import ABI
    info = json.loads((VECTORS / 'manifest.json').read_text())['vectors'][vector]
    elf, image = check.program_for(CORE1_BUILD, info['decoder'])
    with tempfile.TemporaryDirectory() as tmp:
        out = Path(tmp) / 'ref.raw'
        emu.play(elf, image, ABI[f'CE_CODEC_{info["decoder"].upper()}'],
                 [str(VECTORS / info['file'])], out)
        pcm = out.read_bytes()
    return info, i2s_words(pcm, info['bits'], info['channels'])


def i2s_words(pcm, bits, channels):
    words = []
    frame = bits // 8 * channels
    for at in range(0, len(pcm) - frame + 1, frame):
        if bits == 16:
            left = pcm[at:at + 2]
            right = pcm[at + 2:at + 4] if channels == 2 else left
            words.append(int.from_bytes(left + right, 'little'))
        else:
            left = int.from_bytes(pcm[at:at + 3], 'little') << 8
            right = int.from_bytes(pcm[at + 3:at + 6], 'little') << 8 if channels == 2 else left
            words += [left, right]
    return words


def match(played, cursor, expected):
    """Where `expected` (from its first non-zero word) starts in `played` at
    or after `cursor`, past silence only; or a message saying why not."""
    lead = next((i for i, w in enumerate(expected) if w), len(expected))
    body = expected[lead:]
    at = cursor
    while at < len(played) and played[at] == 0:
        at += 1
    got = played[at:at + len(body)]
    if got == body:
        return at, at + len(body), None
    if len(got) < len(body):
        return at, None, f'only {len(got)} of {len(body)} words played'
    first = next(i for i, (a, b) in enumerate(zip(got, body)) if a != b)
    return at, None, f'word {lead + first} is {got[first]:#010x}, reference {body[first]:#010x}'


def report(board):
    bss = bytes(board.uc.mem_read(board.bss[0], board.bss[1] - board.bss[0]))
    at = bss.find(b'NEOPLAY1')
    assert at >= 0 and at % 4 == 0, 'no NEOPLAY1 report in .bss'
    return struct.unpack_from('<5I', bss, at + 8)


class Clock:
    """Runs the machine a main-loop pass, one tick, at a time."""

    def __init__(self, board):
        self.board = board
        self.busy = 0

    @property
    def ms(self):
        return self.board.ms

    def lap(self, limit=LAP_LIMIT):
        self.board.tick()
        steps = self.board.lap(limit)
        self.busy = max(self.busy, steps)
        return steps

    def until(self, done, limit_ms, what):
        start = self.ms
        while not done():
            assert self.ms - start < limit_ms, f'{what} not within {limit_ms} ms'
            self.lap()


def press(clock, pin, ms=60):
    board = clock.board
    level = 0 if pin == OK_KEY else 1
    board.pins[pin] = level
    for _ in range(ms):
        clock.lap()
    board.pins[pin] = 1 - level


def main():
    path = Path(sys.argv[1]) if len(sys.argv) > 1 else FIRMWARE / 'out' / 'neo.img'
    raw = path.read_bytes()
    started = time.monotonic()
    refs = {}
    entries = []
    for name, vector in FILES:
        if vector is None:
            entries.append((name, b'Music for the Neo.\r\n'))
            continue
        info, words = reference(vector)
        refs[vector] = (info, words)
        entries.append((name, (VECTORS / info['file']).read_bytes()))
    entries.insert(3, ('ALBUM      ', None))
    print(f'reference PCM: emu.py on {len(refs)} files, {sum(len(w) for _, w in refs.values())} I2S words')

    board, steps, _ = test_boot.boot(raw, card=fat32(entries), core1=True)
    clock = Clock(board)
    _, _, lines = test_boot.listing(board)
    want = [f'F {n[:8].rstrip()}.{n[8:].rstrip()}' if n[8:].strip() else f'D {n.rstrip()}'
            for n, _ in entries]
    assert [' '.join(line.split()[:2]) for line in lines] == want, f'root listed as {lines}'
    print(f'boot: {len(lines)} root entries listed; main loop after {steps} instructions')

    clock.until(lambda: report(board)[4], PLAY_LIMIT_MS, 'the end of the queue')
    transport, track, underruns, failed, _ = report(board)
    assert failed == 0, f'{failed} tracks failed'
    loads = [e for e in board.core1_events if e.startswith('release')]
    played = [w for w, _ in board.played]
    when = [ms for _, ms in board.played]
    cursor = 0
    for name, vector in FILES:
        if vector is None:
            continue
        info, words = refs[vector]
        begin, end, error = match(played, cursor, words)
        assert error is None, f'{vector}: {error} (from DMA word {begin})'
        print(f'  {vector}: {info["decoder"]} {info["rate"]} Hz {info["bits"]}-bit '
              f'{info["channels"]} ch, {len(words)} words equal emu.py, played '
              f'{when[begin]}..{when[end - 1]} ms')
        cursor = end
    assert underruns == 0, f'{underruns} underruns'
    print(f'playback: {len(refs)} files in {clock.ms} ms emulated, {underruns} underruns, '
          f'programs loaded {[e.split()[1] for e in loads]}, longest core-0 pass {clock.busy} '
          f'instructions')

    check_controls(clock, refs)
    print(f'test_play: passed in {time.monotonic() - started:.0f} s')


def nonzero_from(board, start):
    return [w for w, _ in board.played[start:] if w]


def check_controls(clock, refs):
    board = clock.board
    tracks = [refs[v][1] for _, v in FILES if v]
    first = [w for w in tracks[0] if w]
    # The queue ended: OK plays it again from the first file.
    assert report(board)[0] == 0, 'still playing after the queue ended'
    replay = len(board.played)
    press(clock, OK_KEY)
    clock.until(lambda: len(nonzero_from(board, replay)) > 3000, 3000, 'replay')
    # OK pauses: the DMA stops at once; OK again resumes where it stopped.
    press(clock, OK_KEY)
    assert report(board)[0] == 2, 'OK did not pause'
    paused_at = len(board.played)
    for _ in range(200):
        clock.lap()
    assert len(board.played) == paused_at, 'the DMA kept playing while paused'
    press(clock, OK_KEY)
    assert report(board)[0] == 1, 'OK did not resume'
    clock.until(lambda: len(nonzero_from(board, replay)) >= len(first), 3000, 'the first file')
    got = nonzero_from(board, replay)[:len(first)]
    assert got == first, 'the replayed first file, paused and resumed, differs from emu.py ' \
        f'at word {next(i for i, (a, b) in enumerate(zip(got, first)) if a != b)}'
    # Holding Vol+ (ladder below 50) skips to the file after the cursor.
    board.ladder = 20
    for _ in range(495):
        clock.lap()
    track = report(board)[1]
    skip_at = len(board.played)
    for _ in range(10):
        clock.lap()
    board.ladder = machine.NO_KEY
    clock.lap()
    assert report(board)[1] == track + 1, f'holding Vol+ left track {track} for {report(board)[1]}'
    after = [w for w in tracks[track + 1] if w][:2000]
    clock.until(lambda: len(nonzero_from(board, skip_at)) >= 2 * len(after) + 20000, 3000, 'skip')
    played = nonzero_from(board, skip_at)
    starts = [i for i in range(len(played) - len(after) + 1) if played[i:i + len(after)] == after]
    assert starts, f'file {track + 1} did not start after the skip'
    # The wheel steps the DAC volume.
    sent = len(board.i2c)
    for a, b in ((0, 1), (1, 1), (1, 0), (0, 0)):
        board.pins.update({WHEEL_A: a, WHEEL_B: b})
        clock.lap()
    turned = board.i2c[sent:]
    assert turned and all(t.startswith('i2c w 0x66 090001') or t.startswith('i2c w 0x66 090002')
                          for t in turned), f'the wheel did not set the volume: {turned}'
    # Long press: stop with stock's mute and power-down, then off.
    board.pins[POWER_KEY] = 0
    clock.lap()
    board.pins[POWER_KEY] = 1
    for _ in range(test_boot.POWER_OFF_HOLD_MS + 50):
        clock.lap()
        if board.pwm_ctrl[-1] & 1 == 0:
            break
    down = test_boot.stock_i2c_lines('dac_power_down')
    tail = board.i2c[-(len(MUTE) + len(down)):]
    assert tail == MUTE + down, f'power off did not mute and power down as stock: {tail}'
    assert board.word(machine.SOFTRST3) == machine.CORE1_HOLD, 'core 1 not held at power off'
    print('controls: OK replays the queue; a pause and resume inside the first file loses no '
          'sample (equal to emu.py); holding Vol+ skips to the next file; the wheel sets the DAC '
          'volume; the long press mutes, powers the DAC down as stock and holds core 1')


if __name__ == '__main__':
    main()
