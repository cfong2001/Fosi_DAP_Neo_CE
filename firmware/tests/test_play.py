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

A second card nests its tracks in folders whose directory order is not
their natural order, and carries /NEOCE.CFG: the EQ on, ReplayGain by
track, the jack's pause off. The image must play the tracks in library
order, and each word must equal this script's own model of the fixed-point
chain (tests below, `dsp`), run on emu.py's PCM with the bands and gain
that neo-playback's host build designs for the same settings
(examples/dsp_ref.rs): bit for bit, with the filter state running on
across the gapless join and the ReplayGain gain, clip protected, changing
at its first sample. The instructions core 0 spends inside the DSP are
counted per sample and band. A third boot of that card plays its M3U,
pulls the headphones out (playback pauses) and resumes with OK, with every
word equal to emu.py.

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
LAP_LIMIT = 40_000_000
PLAY_LIMIT_MS = 6000
MUTE = ['i2c w 0x66 09000101ff', 'i2c w 0x66 09000201ff']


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

    blocks[DATA] = directory(entries, None, 0).ljust(SECTOR, b'\0')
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
    return info, i2s_words(pcm, info['bits'], info['channels']), pcm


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
    print(f'boot: {len(lines)} root entries listed; main loop after {steps} instructions')

    clock.until(lambda: report(board)[4], PLAY_LIMIT_MS, 'the end of the queue')
    transport, track, underruns, failed = report(board)[:4]
    assert failed == 0, f'{failed} tracks failed'
    loads = [e for e in board.core1_events if e.startswith('release')]
    played = [w for w, _ in board.played]
    when = [ms for _, ms in board.played]
    cursor = 0
    for name, vector in FILES:
        if vector is None:
            continue
        info, words, _ = refs[vector]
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
    print(f'stack: {board.stack_used()} of 16384 bytes used')
    check_library(raw, refs)
    print(f'test_play: passed in {time.monotonic() - started:.0f} s')


def nonzero_from(board, start):
    return [w for w, _ in board.played[start:] if w]


def check_controls(clock, refs):
    board = clock.board
    tracks = [refs[v][1] for _, v in FILES if v]
    first = [w for w in tracks[0] if w]
    # The queue ended: OK on Home opens Now Playing, where OK plays the
    # queue again from the first file.
    assert report(board)[0] == 0, 'still playing after the queue ended'
    press(clock, OK_KEY)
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
    # Holding Vol+ (ladder below 50) for the interface's long press skips
    # to the file after the cursor; paused first, so the files (each well
    # under the hold) do not move on by themselves meanwhile.
    press(clock, OK_KEY)
    track = report(board)[1]
    board.ladder = 20
    for _ in range(710):
        clock.lap()
    board.ladder = machine.NO_KEY
    clock.lap()
    assert report(board)[1] == track + 1, f'holding Vol+ left track {track} for {report(board)[1]}'
    skip_at = len(board.played)
    press(clock, OK_KEY)
    assert report(board)[0] == 1, 'OK did not resume after the skip'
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


def dsp(pcm, bits, channels, bands, gain, state):
    """neo_playback::dsp::Dsp::process, restated: the gain stage in Q4.28,
    then Direct Form I biquads in Q2.30 sharing histories, second-order
    error feedback, saturation at 2^29, rounding to the stream's depth."""
    unity, limit, mask = 1 << 28, 1 << 29, (1 << 30) - 1
    if not bands and gain == unity:
        return pcm
    width = bits // 8
    out = bytearray()
    for at in range(0, len(pcm) - width * channels + 1, width * channels):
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
            if width == 2:
                out += max(-32768, min(32767, (x + 128) >> 8)).to_bytes(2, 'little', signed=True)
            else:
                out += max(-(1 << 23), min((1 << 23) - 1, x)).to_bytes(3, 'little', signed=True)
    return bytes(out)


def play_card(raw, card, what):
    board, steps, _ = test_boot.boot(raw, card=card, core1=True)
    clock = Clock(board)
    assert report(board)[6] > 0, f'{what}: nothing queued'
    return board, clock, steps


def check_words(board, expected, what):
    played = [w for w, _ in board.played]
    cursor = 0
    for vector, words in expected:
        begin, end, error = match(played, cursor, words)
        assert error is None, f'{what}, {vector}: {error} (from DMA word {begin})'
        cursor = end


def dsp_symbol():
    elf = FIRMWARE / 'target' / 'thumbv7m-none-eabi' / 'release' / 'neo-device'
    _, funcs = __import__('emu').symbols(elf)
    hits = [(a, a + n) for a, n, name in funcs if 'dsp' in name and 'process' in name]
    assert len(hits) == 1, f'Dsp::process not found once in the ELF: {hits}'
    return hits[0]


def check_library(raw, refs):
    cfg = eq_settings()
    playlist = b'#EXTM3U\r\nDISC10\\05OPUS.OPU\r\nnot there.flac\r\n/disc2/b/01flac.fla\r\n'
    board, clock, steps = play_card(raw, nested_card(refs, cfg, playlist), 'nested card')
    board.watch = dsp_symbol()
    core1_from, ms_from = board.core1.instructions, board.ms
    # Headphones out: with jack-pause off the card keeps playing.
    board.jack_in = 0
    for _ in range(400):
        clock.lap()
    assert report(board)[0] == 1 and report(board)[5] == 0, 'paused with jack-pause off'
    clock.until(lambda: report(board)[4], PLAY_LIMIT_MS, 'the end of the nested queue')
    core1_busy = (board.core1.instructions - core1_from) / ((board.ms - ms_from) * machine.CORE1_HZ / 1000)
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
        out = dsp(pcm, info['bits'], info['channels'], bands, gain, state)
        assert out != pcm
        expected.append((vector, i2s_words(out, info['bits'], info['channels'])))
        samples += len(pcm) // (info['bits'] // 8)
    assert active == len(bands), f'{active} EQ bands in use, the host designs {len(bands)}'
    check_words(board, expected, 'nested card')
    per = board.watched / (samples * len(bands))
    print(f'nested card: {queued} tracks in library order {[v.split("_")[0] for v in NESTED_ORDER]} '
          f'(directory order differs); {len(bands)} EQ bands and ReplayGain (FLAC +4 dB, clipped to '
          f'its 0.8 peak) equal the model bit for bit; headphones out kept playing (jack-pause off); '
          f'Dsp::process ran {board.watched} instructions, {per:.1f} per sample and band; core 1 '
          f'was busy {100 * core1_busy:.0f}% of its {machine.CORE1_HZ // 1_000_000} MHz decoding them; '
          f'longest core-0 pass {clock.busy} instructions (the walk, the EQ design)')

    cfg = settings(scope='playlist', playlist='/LIST.M3U')
    board, clock, _ = play_card(raw, nested_card(refs, cfg, playlist), 'playlist card')
    assert report(board)[6] == 2, f'the playlist queued {report(board)[6]} tracks, not 2'
    clock.until(lambda: len(board.played) > 4000 and any(w for w, _ in board.played[-100:]),
                2000, 'the first playlist track')
    board.jack_in = 0
    clock.until(lambda: report(board)[0] == 2, 200, 'a pause on unplugging')
    held = len(board.played)
    for _ in range(200):
        clock.lap()
    assert len(board.played) == held, 'the DMA kept playing with the headphones out'
    board.jack_in = 1
    press(clock, OK_KEY)  # Home: Now Playing
    press(clock, OK_KEY)
    assert report(board)[0] == 1, 'OK did not resume'
    clock.until(lambda: report(board)[4], PLAY_LIMIT_MS, 'the end of the playlist')
    assert report(board)[3] == 0, f'{report(board)[3]} playlist tracks failed'
    check_words(board, [(v, refs[v][1]) for v in PLAYLIST_ORDER], 'playlist card')
    print(f'playlist card: LIST.M3U played {[v.split("_")[0] for v in PLAYLIST_ORDER]} in its order, '
          f'the missing entry skipped; headphones out paused at once, OK resumed, every word equal '
          f'to emu.py; stack {board.stack_used()} of 16384 bytes used')


if __name__ == '__main__':
    main()
