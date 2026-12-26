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
reference PCM for that file, packed as I2S words (each sample one word,
left-justified, 16-bit ones in the top half; mono on both channels). The
reference opens each file as core 0 does, with CE_OPEN_RAISE, so a rate the
DAC lacks comes raised. Silence between streams, where the output drains and
restarts at a new rate, is skipped; inside a stream any gap is a mismatch.
The image's own underrun count must be zero.

Then OK pauses and resumes a replay without losing a sample, holding Vol+
skips, the wheel sets the DAC volume, and the long press stops playback
with stock's mute and power-down bytes before switching off. A pause, a
resume fade over 40 ms, a start after a stop ramps the gain over 2 ms
(neo_playback::output): the words of a ramp must equal the reference
scaled by exactly the documented ramp, and every other word must equal
the reference as given (`match_ramped`).

A second card nests its tracks in folders whose directory order is not
their natural order, and carries /NEOCE.CFG: the EQ on, ReplayGain by
track, the jack's pause off. The image must play the tracks in library
order, and each word must equal this script's own model of the fixed-point
chain (tests below, `dsp`), run on emu.py's PCM with the bands and gain
that neo-playback's host build designs for the same settings
(examples/dsp_ref.rs): bit for bit, with the filter state running on
across the gapless join and the ReplayGain gain, clip protected, changing
at its first sample, then the limiter's look-ahead and TPDF dither
(`Limiter`, core1/runtime/limit.c), flushed at each stream's end. Core 1
runs the chain (core1/runtime/eq.c), and the instructions it spends there
are counted per sample and band, and the limiter's per sample. A third boot of that card plays its M3U,
pulls the headphones out (playback pauses) and resumes with OK, with every
word equal to emu.py.

Emulated time: each core runs one instruction a cycle (an assumption) of
the clock the CRU words describe (tests/machine.py), so a long pass of the
main loop takes its time while the DMA keeps reading. The longest pass is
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
# The first lasts a second: a pause and a resume fade inside it.
FILES = [
    ('README  TXT', None),
    ('01FLAC  FLA', 'flac_44k1_s16_2ch'),
    ('02AAC   M4A', 'aac_square_44k1_2ch'),
    ('03MP3   MP3', 'l3_gap_1'),
    ('04WMA   WMA', 'wma2_short_44k1_2ch_128k'),
    ('05OPUS  OPU', 'opus_voice_12k_1ch'),
]
LAP_LIMIT = 40_000_000
PLAY_LIMIT_MS = 6000
MUTE = ['i2c w 0x66 09000101ff', 'i2c w 0x66 09000201ff']
# The output's own mute before it stops the clocks (neo_hal::dac::mute).
PCM_MUTE = ['i2c w 0x66 090003018f']


# A FAT32 volume, written directly: 512-byte clusters, files contiguous.

SECTOR, RESERVED, FATS, CLUSTERS = 512, 32, 2, 66000
FAT_SECTORS = ((CLUSTERS + 2) * 4 + SECTOR - 1) // SECTOR
DATA = RESERVED + FATS * FAT_SECTORS
EOC = 0x0FFFFFFF


def fat32(entries):
    """(block source, block count) for a volume whose root holds `entries`,
    in that order: (11-byte name, bytes for a file, None for an empty
    directory or a list of entries for one)."""
    blocks = {}
    fat = {0: 0x0FFFFFF8, 1: EOC, 2: EOC}
    next_cluster = [3]

    def chain(payload):
        first = next_cluster[0]
        count = max(1, (len(payload) + SECTOR - 1) // SECTOR)
        for i in range(count):
            fat[first + i] = first + i + 1 if i + 1 < count else EOC
            blocks[DATA + first - 2 + i] = payload[i * SECTOR:(i + 1) * SECTOR].ljust(SECTOR, b'\0')
        next_cluster[0] += count
        return first

    def directory(children, own, parent):
        table = bytearray()
        if own is not None:
            table += dirent(b'.          ', 0x10, own, 0) + dirent(b'..         ', 0x10, parent, 0)
        for name, data in children:
            if isinstance(data, bytes):
                table += dirent(name.encode(), 0x20, chain(data), len(data))
            else:
                # Reserve the directory's cluster first, then fill it.
                count = (2 + len(data or [])) * 32 // SECTOR + 1
                first = next_cluster[0]
                next_cluster[0] += count
                for i in range(count):
                    fat[first + i] = first + i + 1 if i + 1 < count else EOC
                body = directory(data or [], first, own or 0)
                for i in range(count):
                    blocks[DATA + first - 2 + i] = body[i * SECTOR:(i + 1) * SECTOR].ljust(SECTOR, b'\0')
                table += dirent(name.encode(), 0x10, first, 0)
        return bytes(table)

    # The root starts at cluster 2; past 16 entries it chains on into
    # clusters after the files.
    root = directory(entries, None, 0)
    blocks[DATA] = root[:SECTOR].ljust(SECTOR, b'\0')
    last = 2
    for at in range(SECTOR, len(root), SECTOR):
        cluster = next_cluster[0]
        next_cluster[0] += 1
        fat[last], fat[cluster] = cluster, EOC
        blocks[DATA + cluster - 2] = root[at:at + SECTOR].ljust(SECTOR, b'\0')
        last = cluster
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
    import raise_model
    elf, image = check.program_for(CORE1_BUILD, info['decoder'])
    with tempfile.TemporaryDirectory() as tmp:
        out = Path(tmp) / 'ref.raw'
        emu.play(elf, image, ABI[f'CE_CODEC_{info["decoder"].upper()}'],
                 [str(VECTORS / info['file'])], out, open_flags=ABI['CE_OPEN_RAISE'])
        pcm = out.read_bytes()
    info = {**info, 'rate': raise_model.raised_rate(info['rate']),
            'frames': raise_model.raised_frames(info['frames'], info['rate'])}
    return info, i2s_words(pcm, info['bits'], info['channels']), pcm


def i2s_words(pcm, bits, channels):
    """Two words a frame, each sample left-justified."""
    words = []
    size = bits // 8
    frame = size * channels
    for at in range(0, len(pcm) - frame + 1, frame):
        left = int.from_bytes(pcm[at:at + size], 'little') << (32 - bits)
        right = int.from_bytes(pcm[at + size:at + 2 * size], 'little') << (32 - bits) if channels == 2 else left
        words += [left, right]
    return words


def match(played, cursor, expected, fade_rate=None):
    """Where `expected` (from its first non-zero word) starts in `played` at
    or after `cursor`, past silence only; or a message saying why not. With
    `fade_rate`, the stream's last frames fade out over the ramp at that
    rate, as before a change of rate (two words a frame)."""
    if fade_rate:
        frames, step = ramp(fade_rate)
        expected = list(expected)
        start = len(expected) - 2 * frames
        for i in range(max(0, start), len(expected)):
            expected[i] = scale(expected[i], 24, max(0, UNIT - ((i - start) // 2 + 1) * step))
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


# The output's ramps (crates/playback/src/output.rs): linear in Q24 over
# RAMP_MS, or over FADE_MS for a pause and a resume, frame k of a fade-out at UNIT - (k + 1) * step and of a fade-in
# at (k + 1) * step, clamped, step being UNIT over the ramp's frames.
RAMP_MS, FADE_MS, UNIT = 2, 40, 1 << 24
# The hold that makes a press long, for every key but Power (crates/ui input.rs).
LONG_PRESS_MS = 350
OK_PRESS_MS = 450


def ramp(rate, ms=RAMP_MS):
    """(frames, step) of a ramp of `ms` at `rate`."""
    frames = max(1, rate * ms // 1000)
    step = -(-UNIT // frames)
    return -(-UNIT // step), step


def scale(word, bits, gain):
    """One I2S word through the gain, as the output's 24-bit words take it
    whatever the stream's depth."""
    signed = word - (1 << 32) if word >> 31 else word
    return (((signed >> 8) * gain >> 24) << 8) & 0xFFFFFFFF


def match_ramped(played, cursor, expected, bits, rate):
    """Like `match`, but the stream may fade in at its start, and fade out
    and back in (a pause) anywhere, each ramp exactly as documented.
    Returns (begin, end, error, ramps)."""
    wpf = 2
    start_ramp, pause_ramp = ramp(rate), ramp(rate, FADE_MS)
    lead = next((i for i, w in enumerate(expected) if w), len(expected)) // wpf * wpf
    body = expected[lead:]
    zero = [0] * wpf
    frame = lambda seq, at: seq[at:at + wpf]  # noqa: E731

    def fits(i, j, frames, gain_of):
        """Played from i is body from j through the ramp `gain_of(k)`."""
        for k in range(frames):
            want = [scale(w, bits, gain_of(k)) for w in frame(body, j + k * wpf)]
            if frame(played, i + k * wpf) != want or len(want) < wpf:
                return False
        return True

    def fade_out(kind):
        return lambda k: max(0, UNIT - (k + 1) * kind[1])

    def fade_in_from(i, j, kind):
        """Where a fade-in of body[j:] ends, if one starts at or a little
        before played[i] (its first frames may scale to silence)."""
        frames, step = kind
        for back in range(frames + 1):
            at = i - back * wpf
            if at >= 0 and fits(at, j, frames, lambda k: min(UNIT, (k + 1) * step)):
                return at + frames * wpf
        return None

    i = cursor
    while i < len(played) and played[i] == 0:
        i += 1
    i -= (i - cursor) % wpf
    begin, j, ramps = i, 0, 0
    if frame(played, i) != frame(body, 0):
        end = fade_in_from(i, 0, start_ramp)
        if end is None:
            return begin, None, 'neither the reference nor a fade-in of it at its start', 0
        i, j, ramps = end, start_ramp[0] * wpf, 1
    frames = pause_ramp[0]
    while j < len(body):
        if i + wpf > len(played):
            return begin, None, f'only {j} of {len(body)} words played', ramps
        if frame(played, i) == frame(body, j):
            i, j = i + wpf, j + wpf
            continue
        # A fade-out starts here, or a few frames back (its first frames
        # may round to the samples as given).
        for back in range(frames + 1):
            if j - back * wpf >= 0 and fits(i - back * wpf, j - back * wpf, frames, fade_out(pause_ramp)):
                i, j = i + (frames - back) * wpf, j + (frames - back) * wpf
                break
        else:
            # The stream's last frames, faded out before a change of rate.
            short = start_ramp[0]
            for back in range(short + 1):
                if j + (short - back) * wpf == len(body) and fits(
                        i - back * wpf, j - back * wpf, short, fade_out(start_ramp)):
                    return begin, i + (short - back) * wpf, None, ramps + 1
            return begin, None, (f'word {lead + j} is {played[i]:#010x}, reference {body[j]:#010x}, '
                                 'and no ramp explains it'), ramps
        if j >= len(body):
            # The stream's own end, faded out before a change of rate.
            return begin, i, None, ramps + 1
        while i < len(played) and frame(played, i) == zero:
            i += wpf
        end = fade_in_from(i, j, pause_ramp)
        if end is None:
            return begin, None, f'no fade-in after the hold at word {lead + j}', ramps
        i, j, ramps = end, j + frames * wpf, ramps + 2
    return begin, i, None, ramps


def report(board):
    bss = bytes(board.uc.mem_read(board.bss[0], board.bss[1] - board.bss[0]))
    at = bss.find(b'NEOPLAY1')
    assert at >= 0 and at % 4 == 0, 'no NEOPLAY1 report in .bss'
    return struct.unpack_from('<11I', bss, at + 8)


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
    """A short press: the interface acts when the key comes up."""
    board = clock.board
    level = 0 if pin == OK_KEY else 1
    board.pins[pin] = level
    for _ in range(ms):
        clock.lap()
    board.pins[pin] = 1 - level
    # The key counts as up after 3 samples (crates/hal keys::Debounce).
    for _ in range(3):
        clock.lap()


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
        info, words, pcm = reference(vector)
        refs[vector] = (info, words, pcm)
        entries.append((name, (VECTORS / info['file']).read_bytes()))
    entries.insert(3, ('ALBUM      ', None))
    print(f'reference PCM: emu.py on {len(refs)} files, {sum(len(r[1]) for r in refs.values())} I2S words')

    board, steps, _ = test_boot.boot(raw, card=fat32(entries), core1=True)
    clock = Clock(board)
    _, _, lines = test_boot.listing(board)
    want = [f'F {n[:8].rstrip()}.{n[8:].rstrip()}' if n[8:].strip() else f'D {n.rstrip()}'
            for n, _ in entries]
    assert [' '.join(line.split()[:2]) for line in lines] == want, f'root listed as {lines}'
    print(f'boot: {len(lines)} root entries listed; main loop after {steps} instructions, the '
          f'library up {board.up_ms} ms later')

    clock.until(lambda: report(board)[4], PLAY_LIMIT_MS, 'the end of the queue')
    transport, track, underruns, failed = report(board)[:4]
    assert failed == 0, f'{failed} tracks failed'
    loads = [e for e in board.core1_events if e.startswith('release')]
    played = [w for w, _ in board.played]
    when = [ms for _, ms in board.played]
    cursor = 0
    order = [v for _, v in FILES if v]
    for name, vector in FILES:
        if vector is None:
            continue
        info, words, _ = refs[vector]
        # A track before one at another rate fades out (Sink::change).
        k = order.index(vector)
        later = refs[order[k + 1]][0]['rate'] if k + 1 < len(order) else info['rate']
        begin, end, error = match(played, cursor, words, info['rate'] if later != info['rate'] else None)
        assert error is None, f'{vector}: {error} (from DMA word {begin})'
        print(f'  {vector}: {info["decoder"]} {info["rate"]} Hz {info["bits"]}-bit '
              f'{info["channels"]} ch, {len(words)} words equal emu.py, played '
              f'{when[begin]}..{when[end - 1]} ms')
        cursor = end
    assert underruns == 0, f'{underruns} underruns'
    first_ms = next(ms for w, ms in board.played if w)
    print(f'boot: the first sample of the first track at {first_ms} ms after reset')
    print(f'playback: {len(refs)} files in {clock.ms} ms emulated, {underruns} underruns, '
          f'programs loaded {[e.split()[1] for e in loads]}, longest core-0 pass {clock.busy} '
          f'instructions')

    check_controls(clock, refs)
    print(f'stack: {board.stack_used()} of 16384 bytes used')
    for vector in NESTED_ORDER:
        if vector not in refs:
            refs[vector] = reference(vector)
    check_library(raw, refs)
    print(f'test_play: passed in {time.monotonic() - started:.0f} s')


def nonzero_from(board, start):
    return [w for w, _ in board.played[start:] if w]


def silent_after(board, start, ms):
    """The DMA plays on for `ms` from `start` (a word index) with nothing
    but silence once the fade-out (two halves and FADE_MS) is through."""
    for _ in range(ms):
        board.lap(LAP_LIMIT)
    words = [w for w, _ in board.played[start:]]
    fade = 2 * 512 + 2 * 96 * FADE_MS
    return len(words) > fade and not any(words[fade:])


def check_controls(clock, refs):
    board = clock.board
    first_info, first, _ = refs[FILES[1][1]]
    tracks = [refs[v][1] for _, v in FILES if v]
    # The queue ended: OK on Home opens Now Playing, where OK plays the
    # queue again from the first file (as given: the rate changed since the
    # last file, so the output starts afresh).
    assert report(board)[0] == 0, 'still playing after the queue ended'
    press(clock, OK_KEY)
    replay = len(board.played)
    press(clock, OK_KEY)
    clock.until(lambda: len(nonzero_from(board, replay)) > 3000, 3000, 'replay')
    # OK pauses: the sound fades out and the DMA plays silence; OK again
    # fades back in where it stopped.
    press(clock, OK_KEY)
    assert report(board)[0] == 2, 'OK did not pause'
    assert silent_after(board, len(board.played), 200), 'sound went on while paused'
    press(clock, OK_KEY)
    assert report(board)[0] == 1, 'OK did not resume'
    # The rest of the file, from the resume on, two words a frame.
    resumed = len(board.played)
    clock.until(lambda: len(board.played) - resumed >= len(first), 3000, "the first file")
    played = [w for w, _ in board.played]
    _, _, error, ramps = match_ramped(played, replay, first, first_info['bits'], first_info['rate'])
    assert error is None, f'the replayed first file, paused and resumed: {error}'
    assert ramps == 2, f'{ramps} ramps, not the pause\'s two'
    # Holding Vol+ (ladder below 50) for the interface's long press skips
    # to the file after the cursor; paused first, so the files (some
    # shorter than the hold) do not move on by themselves meanwhile.
    press(clock, OK_KEY)
    track = report(board)[1]
    board.ladder = 20
    held = board.ms
    while board.ms - held < LONG_PRESS_MS + 10:
        clock.lap()
    board.ladder = machine.NO_KEY
    clock.lap()
    assert report(board)[1] == track + 1, f'holding Vol+ left track {track} for {report(board)[1]}'
    skip_at = len(board.played)
    press(clock, OK_KEY)
    assert report(board)[0] == 1, 'OK did not resume after the skip'
    # Past its fade-in, the next file plays as given.
    words = tracks[track + 1]
    after = words[next(i for i, w in enumerate(words) if w) + 400:][:2000]
    clock.until(lambda: len(board.played) - skip_at >= 2 * len(after) + 20000, 3000, 'skip')
    played = [w for w, _ in board.played[skip_at:]]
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
    # Long press: stop with stock's mute, the output's, stock's power-down,
    # then off.
    board.pins[POWER_KEY] = 0
    for _ in range(5):
        clock.lap()
    board.pins[POWER_KEY] = 1
    pressed = board.ms
    while board.ms - pressed < test_boot.POWER_OFF_HOLD_MS + 50:
        clock.lap()
        if board.pwm_ctrl[-1] & 1 == 0:
            break
    down = test_boot.stock_i2c_lines('dac_power_down')
    tail = board.i2c[-(len(MUTE) + len(PCM_MUTE) + len(down)):]
    assert tail == MUTE + PCM_MUTE + down, f'power off did not mute and power down as stock: {tail}'
    assert board.word(machine.SOFTRST3) == machine.CORE1_HOLD, 'core 1 not held at power off'
    print('controls: OK replays the queue; a pause and resume inside the first file loses no '
          f'sample (equal to emu.py but for its {FADE_MS} ms fades); holding Vol+ skips to the next file; '
          'the wheel sets the DAC volume; the long press mutes, powers the DAC down as stock and '
          'holds core 1')


# The second card: folders, settings, ReplayGain tags and a playlist.

# An AutoEQ-like curve: every band in use, in tenths of a dB.
EQ_GAINS = [60, 55, 48, 40, 30, 20, 10, 5, -10, -15, -20, -18, -12, -5, 3, 5, 12, 20, 30, 25, 15,
            8, -20, -35, -50, -30, 10, 40, 60, 80, -40]
FLAC_RG = ('+4.00 dB', '0.800000')
NESTED_ORDER = ['aac_square_44k1_2ch', 'flac_44k1_s16_2ch_left', 'opus_voice_12k_1ch']
PLAYLIST_ORDER = ['opus_voice_12k_1ch', 'flac_44k1_s16_2ch_left']


def settings(**keys):
    text = 'neo-settings 1\n' + ''.join(f'{k.replace("_", "-")} {v}\n' for k, v in keys.items())
    return text.encode().ljust(1024, b'\n')


def eq_settings():
    return settings(eq='on', eq_gains=' '.join(map(str, EQ_GAINS)), eq_preamp='auto',
                    replaygain='track', clip_protect='on', jack_pause='off')


def flac_with_comments(data, comments):
    """The FLAC file with its VORBIS_COMMENT block replaced by `comments`."""
    out, at = bytearray(data[:4]), 4
    while True:
        head, length = data[at], int.from_bytes(data[at + 1:at + 4], 'big')
        block = data[at:at + 4 + length]
        if head & 0x7F == 4:
            body = struct.pack('<I', 0) + struct.pack('<I', len(comments))
            for c in comments:
                body += struct.pack('<I', len(c)) + c.encode()
            block = bytes([head]) + len(body).to_bytes(3, 'big') + body
        out += block
        at += 4 + length
        if head & 0x80:
            return bytes(out + data[at:])


def nested_card(refs, cfg, playlist):
    file = lambda v: (VECTORS / refs[v][0]['file']).read_bytes()
    flac = flac_with_comments(file('flac_44k1_s16_2ch_left'), [
        'TITLE=Left', f'REPLAYGAIN_TRACK_GAIN={FLAC_RG[0]}', f'REPLAYGAIN_TRACK_PEAK={FLAC_RG[1]}'])
    return fat32([
        ('NEOCE   CFG', cfg),
        ('DISC10     ', [('05OPUS  OPU', file('opus_voice_12k_1ch'))]),
        ('NOTES   TXT', b'not audio\r\n'),
        ('DISC2      ', [('B          ', [('01FLAC  FLA', flac)]),
                         ('02AAC   M4A', file('aac_square_44k1_2ch'))]),
        ('LIST    M3U', playlist),
    ])


def dsp_params(cfg, rate, gain=None):
    """(gain, bands) neo-playback designs for the settings, from its host
    build."""
    import json
    import subprocess
    import tempfile
    with tempfile.NamedTemporaryFile(suffix='.cfg') as f:
        f.write(cfg)
        f.flush()
        args = [f.name, str(rate)] + (list(gain) if gain else [])
        out = subprocess.run(['cargo', 'run', '-q', '--release', '-p', 'neo-playback', '--example',
                              'dsp_ref', '--', *args], cwd=FIRMWARE, check=True,
                             capture_output=True, text=True).stdout
    params = json.loads(out)
    return params['gain'], params['bands']


LIM_ONE, LIM_SEED, M32 = 1 << 30, 0x2545F491, 0xFFFFFFFF
# The ceilings at each depth (ce_core1_abi.h): a dither LSB under full scale.
LIM_CEILING = {2: 0x007FFE00, 3: 0x007FFFFE}


class Limiter:
    """neo_playback::dsp::Limiter and core1/runtime/limit.c, restated: a
    line of rate / 500 frames (at most `line`, the program's), a gain in
    Q30 that falls in a straight line to the ceiling over the line's
    length, holds a line and a frame after the last peak, and rises by
    1/2^11 (to 48 kHz) of its distance from unity a frame; then TPDF
    dither of one LSB of the stream's depth from a xorshift32 generator,
    and rounding."""

    def __init__(self):
        self.g, self.seed, self.floor, self.step, self.hold = LIM_ONE, LIM_SEED, LIM_ONE, 0, 0
        self.fill, self.at, self.look, self.line = 0, 0, None, []

    def open(self, rate, line):
        look = max(1, min(rate // 500, line))
        if look != self.look:
            self.fill, self.at = 0, 0
            self.line = [[0, 0] for _ in range(look)]
        self.look = look
        self.release = 11 if rate <= 48000 else 12 if rate <= 96000 else 13

    def idle(self):
        return self.g == LIM_ONE

    def out(self, x, width):
        v = (x * self.g) >> 22
        r = self.seed
        r ^= (r << 13) & M32
        r ^= r >> 17
        r ^= (r << 5) & M32
        self.seed = r
        if width == 2:
            return max(-32768, min(32767, (v + (r >> 16) + (r & 0xFFFF) - 0xFFFF + 0x8000) >> 16))
        return max(-(1 << 23), min((1 << 23) - 1, (v + (r >> 24) + (r >> 16 & 0xFF) - 0xFF + 0x80) >> 8))

    def frames(self, xs, skip, width, channels):
        c, look, out = LIM_CEILING[width], self.look, []
        for i, (a, b) in enumerate(xs):
            p = max(abs(a), abs(b))
            if p > c:
                if p * self.floor > c << 30:
                    n, d = c << 8, (p >> 6) + 1
                    q1 = n // d
                    r = (q1 << 16) + ((((n - q1 * d) << 8) // d) << 8)
                    self.step = max(self.step, (self.g - r + look - 1) // look)
                    self.floor = r
                self.hold = look + 1
            if self.g > self.floor:
                self.g -= self.step
                if self.g <= self.floor:
                    self.g, self.step = self.floor, 0
            elif self.hold > 0:
                self.hold -= 1
            elif self.g < LIM_ONE:
                up = (LIM_ONE - self.g) >> self.release
                self.g = self.g + up if up > 0 else LIM_ONE
                self.floor = self.g
            slot = self.line[self.at]
            y = slot[:]
            slot[0], slot[1] = a, b
            self.at = (self.at + 1) % look
            if i >= skip:
                out += [self.out(v, width) for v in y[:channels]]
        return out

    def run(self, xs, width, channels):
        skip = min(self.look - self.fill, len(xs))
        self.fill += skip
        return self.frames(xs, skip, width, channels)

    def flush(self, width, channels):
        held = self.fill
        if held == 0:
            return []
        out = self.frames([(0, 0)] * self.look, self.look - held, width, channels)
        self.fill, self.at, self.floor, self.step, self.hold = 0, 0, self.g, 0, 0
        return out


# The crossfeed's strengths (neo_playback::dsp::Cross::level) and constants
# (ce_core1_abi.h).
CROSS = {'light': 32888, 'medium': 43760, 'strong': 48929}
XF_CORNER = 4398


def crossfeed(frames, level, rate, state):
    """neo_playback::dsp::Crossfeed, restated, at a steady `level`: the
    side through a one-pole low-pass, off the left and onto the right."""
    corner, limit = (XF_CORNER << 16) // (rate + XF_CORNER), 1 << 29
    side, rest = state.setdefault('cross', (0, 0))
    out = []
    for left, right in frames:
        acc = ((left - right >> 1) - side) * corner + rest
        side, rest = side + (acc >> 16), acc & 0xFFFF
        cross = side * level >> 16
        out.append([max(-limit, min(limit - 1, v)) for v in (left - cross, right + cross)])
    state['cross'] = side, rest
    return out


def dsp(pcm, bits, channels, bands, gain, state, rate, line=256, end=True, cross=0):
    """neo_playback::dsp::Dsp::process, restated: the gain stage in Q4.28,
    then Direct Form I biquads in Q2.30 sharing histories, second-order
    error feedback, saturation at 2^29; then the `crossfeed` at strength
    `cross`; then the `Limiter`, on through
    `state` and flushed when the stream `end`s."""
    unity, limit, mask = 1 << 28, 1 << 29, (1 << 30) - 1
    lim = state.setdefault('lim', Limiter())
    if channels == 1:
        cross = 0
    if not bands and gain == unity and not cross and lim.idle():
        return pcm
    lim.open(rate, line)
    width = bits // 8
    xs = []
    for at in range(0, len(pcm) - width * channels + 1, width * channels):
        frame = [0, 0]
        for ch in range(channels):
            s = int.from_bytes(pcm[at + ch * width:at + (ch + 1) * width], 'little', signed=True)
            x = s << 8 if width == 2 else s
            if gain != unity:
                x = max(-limit, min(limit - 1, (x * gain + (1 << 27)) >> 28))
            h, e = state.setdefault(ch, ([0] * (2 + 2 * len(bands)), [[0, 0] for _ in bands]))
            x1, x2 = h[0], h[1]
            h[0], h[1] = x, x1
            for k, (b0, b1, b2, a1, a2) in enumerate(bands):
                y1, y2 = h[2 + 2 * k], h[3 + 2 * k]
                acc = b0 * x + b1 * x1 + b2 * x2 + a1 * y1 + a2 * y2 + 2 * e[k][0] - e[k][1]
                y = max(-limit, min(limit - 1, acc >> 30))
                e[k] = [acc & mask, e[k][0]]
                h[2 + 2 * k], h[3 + 2 * k] = y, y1
                x, x1, x2 = y, y1, y2
            frame[ch] = x
        xs.append(frame)
    if cross:
        xs = crossfeed(xs, cross, rate, state)
    samples = lim.run(xs, width, channels) + (lim.flush(width, channels) if end else [])
    return b''.join(v.to_bytes(width, 'little', signed=True) for v in samples)


def play_card(raw, card, what, watch=(0, 0)):
    board, steps, _ = test_boot.boot(raw, card=card, core1=True, watch=watch)
    clock = Clock(board)
    assert report(board)[6] > 0, f'{what}: nothing queued'
    return board, clock, steps


def check_words(board, expected, what):
    """`expected` is (vector, words, rate) in play order; a track before
    one at another rate fades out."""
    played = [w for w, _ in board.played]
    cursor = 0
    for k, (vector, words, rate) in enumerate(expected):
        later = expected[k + 1][2] if k + 1 < len(expected) else rate
        begin, end, error = match(played, cursor, words, rate if later != rate else None)
        assert error is None, f'{what}, {vector}: {error} (from DMA word {begin})'
        cursor = end


def core0_filters():
    """Whether module 0's resident code holds a PCM filter (Dsp::process).

    The USB DAC session runs the same filter from the usb overlay, which
    sits at or above the end of the resident code, so overlay symbols do
    not count."""
    elf = FIRMWARE / 'target' / 'thumbv7m-none-eabi' / 'release' / 'neo-device'
    _, funcs = __import__('emu').symbols(elf)
    return any('dsp' in name and 'process' in name and addr < 0x03077000
               for addr, _, name in funcs)


def check_library(raw, refs):
    cfg = eq_settings()
    playlist = b'#EXTM3U\r\nDISC10\\05OPUS.OPU\r\nnot there.flac\r\n/disc2/b/01flac.fla\r\n'
    assert not core0_filters(), 'module 0 still filters PCM: the EQ belongs to core 1'
    board, clock, steps = play_card(raw, nested_card(refs, cfg, playlist), 'nested card')
    core1_from, ms_from = board.core1.instructions, board.ms
    # Headphones out: with jack-pause off the card keeps playing.
    board.jack_in = 0
    for _ in range(400):
        clock.lap()
    assert report(board)[0] == 1 and report(board)[5] == 0, 'paused with jack-pause off'
    clock.until(lambda: report(board)[4], PLAY_LIMIT_MS, 'the end of the nested queue')
    core1_busy = (board.core1.instructions - core1_from) / ((board.ms - ms_from) * board.core1_hz / 1000)
    _, _, underruns, failed, _, _, queued, _, active = report(board)[:9]
    assert (failed, underruns, queued) == (0, 0, 3), f'nested card: {report(board)}'
    expected, state, last, samples = [], {}, None, 0
    for vector in NESTED_ORDER:
        info, _, pcm = refs[vector]
        fmt = (info['rate'], info['bits'], info['channels'])
        if fmt != last:
            state, last = {}, fmt
        tags = ['4000', '800000'] if vector.startswith('flac') else None
        gain, bands = dsp_params(cfg, info['rate'], tags)
        line = 128 if vector.startswith('aac') else 256
        out = dsp(pcm, info['bits'], info['channels'], bands, gain, state, info['rate'], line)
        assert out != pcm
        expected.append((vector, i2s_words(out, info['bits'], info['channels']), info['rate']))
        samples += len(pcm) // (info['bits'] // 8)
    assert active == len(bands), f'{active} EQ bands in use, the host designs {len(bands)}'
    check_words(board, expected, 'nested card')
    per = board.core1.eq / (samples * len(bands))
    lim_per = board.core1.lim / samples
    print(f'nested card: {queued} tracks in library order {[v.split("_")[0] for v in NESTED_ORDER]} '
          f'(directory order differs); {len(bands)} EQ bands and ReplayGain (FLAC +4 dB, clipped to '
          f'its 0.8 peak) equal the model bit for bit; headphones out kept playing (jack-pause off); '
          f'core 1 ran the EQ in {board.core1.eq} instructions, {per:.1f} per sample and band, the '
          f'limiter and dither in {lim_per:.1f} per sample, and was busy {100 * core1_busy:.0f}% of its {board.core1_hz // 1_000_000} MHz decoding and '
          f'filtering them; '
          f'longest core-0 pass {clock.busy} instructions (the walk, the EQ design)')

    cfg = settings(scope='playlist', playlist='/LIST.M3U')
    board, clock, _ = play_card(raw, nested_card(refs, cfg, playlist), 'playlist card')
    assert report(board)[6] == 2, f'the playlist queued {report(board)[6]} tracks, not 2'
    clock.until(lambda: len(board.played) > 4000 and any(w for w, _ in board.played[-100:]),
                2000, 'the first playlist track')
    board.jack_in = 0
    clock.until(lambda: report(board)[0] == 2, 200, 'a pause on unplugging')
    assert silent_after(board, len(board.played), 200), 'sound went on with the headphones out'
    board.jack_in = 1
    press(clock, OK_KEY)  # Home: Now Playing
    press(clock, OK_KEY)
    assert report(board)[0] == 1, 'OK did not resume'
    clock.until(lambda: report(board)[4], PLAY_LIMIT_MS, 'the end of the playlist')
    assert report(board)[3] == 0, f'{report(board)[3]} playlist tracks failed'
    played = [w for w, _ in board.played]
    cursor = 0
    for v in PLAYLIST_ORDER:
        info, words, _ = refs[v]
        _, cursor, error, _ = match_ramped(played, cursor, words, info['bits'], info['rate'])
        assert error is None, f'playlist card, {v}: {error}'
    print(f'playlist card: LIST.M3U played {[v.split("_")[0] for v in PLAYLIST_ORDER]} in its order, '
          f'the missing entry skipped; headphones out paused at once, OK resumed, every word equal '
          f'to emu.py but for the pause\'s ramps; stack {board.stack_used()} of 16384 bytes used')


if __name__ == '__main__':
    main()
