#!/usr/bin/env python3
"""Twelve tracks of 100 ms on the emulated player, at mixed rates and codecs.

Core 1 decodes a short track far faster than it plays, so its PCM ring holds
several whole tracks at once, and the link keeps a record for each stream
until core 0 has read its last byte (neo_link::MAX_STREAMS, four). Before
unit 4n the player posted the next OPEN as soon as a track ended and the
fifth stream failed with LinkError::Busy; now it waits for a record
(Stage::Following) while the ring still plays.

One card holds, in library order:

- eight WAV tones of 100 ms in one program: five at 44.1 kHz (16-bit and
  24-bit stereo, 16-bit mono), two at 48 kHz and one at 8 kHz, which core 1
  raises to 32 kHz;
- then four core-1 test vectors of 100 ms in four other programs: FLAC and
  AAC at 44.1 kHz, ALAC at 88.2 kHz, DSD at 176.4 kHz.

The queue plays once from boot; then OK plays it again from the first
track, and in that run every track must play in order, word for word as
core 1's reference gives it (core1/harness/emu.py for the vectors,
raise_model.py for the raised tone), with no track failed and no underrun.
Tracks of one program at one rate must join with no gap, and a track before
a change of rate fades out over the documented 2 ms. The time from each
track's last word to the next one's first is reported.

Needs: ./build.sh (out/neo.img, target/core1), and the core-1 vectors.

Usage: python3 firmware/tests/test_short.py [image] [--before]
"""
import os
import pickle
import struct
import sys
import time
from pathlib import Path

FIRMWARE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(FIRMWARE / 'tests'))
sys.path.insert(0, str(FIRMWARE / 'core1' / 'harness'))
import raise_model  # noqa: E402
import test_boot  # noqa: E402
import test_output as to  # noqa: E402
import test_play as tp  # noqa: E402

to.TONE_MS = 100
PLAY_LIMIT_MS = 8000
# (rate, bits, channels) of the WAV tones, then the vectors.
TONES = [(44100, 16, 2), (44100, 16, 2), (44100, 24, 2), (44100, 16, 1), (44100, 16, 2),
         (48000, 16, 2), (48000, 16, 2), (8000, 16, 1)]
VECTORS = [('flac_square_s24_2ch', 'FLA'), ('aac_square_44k1_2ch', 'M4A'),
           ('alac_sine_88k2_s24_1ch', 'M4A'), ('dsd128_dsf_1ch_sine', 'DSF')]


def tracks():
    """(name, program, output rate, expected I2S words, file bytes) in library order."""
    out = []
    for i, (rate, bits, channels) in enumerate(TONES):
        pcm = to.tone(rate, bits, channels)
        played = raise_model.raise_pcm(pcm, rate, channels, bits) if raise_model.factor(rate) else pcm
        out.append((f'{i:02d}WAV   WAV', 'wav', raise_model.raised_rate(rate),
                    tp.i2s_words(played, bits, channels), to.wav(pcm, rate, bits, channels)))
    for k, (vector, ext) in enumerate(VECTORS):
        info, words, _ = tp.reference(vector)
        name = f'{len(TONES) + k:02d}{info["decoder"].upper():<6}{ext}'
        out.append((name, info['decoder'], info['rate'], words,
                    (tp.VECTORS / info['file']).read_bytes()))
    return out


def frames_from(board, start):
    """The words played from `start` and the millisecond of each, each run
    of the bit clock from a frame's first word: the DMA model can stop the
    clock after an odd count of words, where the chip's FIFO clear drops
    the half frame."""
    words, when = [], []
    starts = sorted({index for index, _, kind, _, _ in board.audio_events
                     if kind == 'tx on' and index > start} | {start, len(board.played)})
    for begin, end in zip(starts, starts[1:]):
        if len(words) % 2:
            words.append(0)
            when.append(when[-1])
        words += [w for w, _ in board.played[begin:end]]
        when += [ms for _, ms in board.played[begin:end]]
    return words, when


def run(raw, before):
    queue = tracks()
    volume = tp.fat32([(name, data) for name, _, _, _, data in queue])
    started = time.monotonic()
    board, _, _ = test_boot.boot(raw, card=volume, core1=True)
    clock = tp.Clock(board)
    clock.until(lambda: tp.report(board)[4], PLAY_LIMIT_MS, 'the end of the queue')
    # The queue played once from boot, while the library came up; OK on
    # Home opens Now Playing and OK there plays it again from the first
    # track, which is the run checked word for word.
    before_underruns = tp.report(board)[2]
    tp.press(clock, tp.OK_KEY)
    replay = len(board.played)
    tp.press(clock, tp.OK_KEY)
    clock.until(lambda: tp.report(board)[0] == 1, 1000, 'the replay')
    clock.until(lambda: tp.report(board)[0] == 0, PLAY_LIMIT_MS, 'the end of the replay')
    _, _, underruns, failed = tp.report(board)[:4]
    underruns -= before_underruns
    words, when = frames_from(board, replay)
    if os.environ.get('NEO_SHORT_DUMP'):
        with open(os.environ['NEO_SHORT_DUMP'], 'wb') as f:
            pickle.dump((words, when, board.audio_events, replay, queue), f)
    packed = struct.pack(f'<{len(words)}I', *words)
    problems, joins = [], []
    cursor, last_end = 0, None
    for k, (name, program, rate, expect, _) in enumerate(queue):
        lead = next((i for i, w in enumerate(expect) if w), len(expect)) // 2 * 2
        if k == 0:
            # Compared past the time a fade-in would take.
            lead += 2 * tp.ramp(rate)[0]
        body = expect[lead:]
        first = to.find(packed, body, cursor)
        if first is None:
            problems.append(f'track {k} ({name.strip()}): not played as given from where it should start')
            last_end = None
            continue
        follows = k + 1 < len(queue) and queue[k + 1][2] != rate
        ramp_frames, _ = tp.ramp(rate)
        exact = body[:len(body) - (2 * ramp_frames if follows else 0)]
        if words[first:first + len(exact)] != exact:
            problems.append(f'track {k} ({name.strip()}): differs from word {first}')
        end = first + len(body)
        if last_end is not None:
            prev = queue[k - 1]
            gap = first - last_end
            ms = when[first] - when[last_end - 1]
            kind = ('join' if prev[1] == program and prev[2] == rate else
                    'reload' if prev[2] == rate else 'rate change')
            joins.append((k, kind, gap // 2, ms))
            if kind == 'join' and gap > lead:
                problems.append(f'track {k}: {gap // 2} frames of gap after track {k - 1}')
        cursor = last_end = end
    for k, kind, frames, ms in joins:
        print(f'  track {k - 1} to {k} ({kind}): {frames} frames between, {ms} ms')
    print(f'{len(queue)} tracks, underruns {underruns}, tracks failed {failed}; {board.ms} ms emulated '
          f'in {time.monotonic() - started:.0f} s')
    if underruns or failed:
        problems.append(f'{underruns} underruns, {failed} tracks failed')
    if before:
        print(f'before: {len(problems)} checks would fail, the first: {problems[:3]}')
        return
    assert not problems, '; '.join(problems)
    print('test_short: passed')


def main():
    args = [a for a in sys.argv[1:] if not a.startswith('--')]
    path = Path(args[0]) if args else FIRMWARE / 'out' / 'neo.img'
    run(path.read_bytes(), '--before' in sys.argv)


if __name__ == '__main__':
    main()
