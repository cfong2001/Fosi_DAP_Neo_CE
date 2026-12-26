#!/usr/bin/env python3
"""The audio output on the emulated player: every rate, the clocks and the
clicks.

One card holds short 1 kHz tones in WAV, played as one queue:

- three at 44.1 kHz, 16-bit stereo, 24-bit stereo and 16-bit mono: a
  change of width or channels at the same rate;
- then one at every rate the decoders emit from 8 to 192 kHz (core 1's
  limit, CE_PCM_RATE_MAX; 352.8 and 384 kHz never reach core 0), each
  rate a change from the one before.

tests/machine.py makes LRCK from the clock tree (the ACODEC PLL, I2S1's
divider, CKR) and faults if the DAC is told another rate, so every word
plays at the clock it was sent at. For each tone the test checks:

- it plays, from its first frame: core 1's PCM (raised as
  core1/harness/raise_model.py raises it, for a rate the DAC lacks) as
  two 24-bit words a frame, word for word, at the LRCK the DAC takes for
  it (32 kHz for 8 and 16 kHz, 192 kHz for 64 and 128 kHz);
- a change of width or channels at the same rate keeps the clocks: no bit
  clock stop or start and no mute from the first 44.1 kHz tone to the last,
  which join without a gap;
- a change of rate fades the tone out, mutes the DAC, stops the bit clock,
  starts it at the new rate, plays silence while muted and unmutes. The
  click is the worst distance, over the tone's last 300 frames, the silence
  and the next tone's first 400 frames, of what the DAC plays (silence
  while muted) from the ideal: the tone fading out in a straight line over
  2 ms, silence, the next tone as given. Each must be under -50 dBFS.

It reports each rate change's time, from the last frame of one tone to
the first of the next. It runs once with the image built here, and with
--before IMAGE it runs an older image and only reports.

Needs: ./build.sh (out/neo.img, target/core1).

Usage: python3 firmware/tests/test_output.py [image] [--before]
"""
import math
import struct
import sys
import time
from pathlib import Path

FIRMWARE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(FIRMWARE / 'tests'))
sys.path.insert(0, str(FIRMWARE / 'core1' / 'harness'))
import raise_model  # noqa: E402
import test_boot  # noqa: E402
import test_play as tp  # noqa: E402

TONE_HZ = 1000
AMPLITUDE_DB = -6
# Long enough that no four tones fit in core 1's PCM ring together: the
# player fails a fifth stream the link has no room for (LinkError::Busy).
TONE_MS = 400
WIDTHS = [(44100, 16, 2), (44100, 24, 2), (44100, 16, 1)]
RATES = [8000, 11025, 12000, 16000, 22050, 24000, 32000, 44100, 48000, 64000, 88200, 96000,
         128000, 176400, 192000]
CLICK_LIMIT_DB = -50
PLAY_LIMIT_MS = 12000
FULL_SCALE = 1 << 31
TAIL, HEAD = 300, 400
FINGERPRINT = 128


def tone(rate, bits, channels):
    """A 1 kHz tone from phase 0, a quarter period over TONE_MS, so it ends
    near its peak: the worst case for a cut."""
    frames = rate * TONE_MS // 1000 + rate // (4 * TONE_HZ)
    peak = (1 << (bits - 1)) - 1
    amplitude = peak * 10 ** (AMPLITUDE_DB / 20)
    pcm = bytearray()
    for n in range(frames):
        s = round(amplitude * math.sin(2 * math.pi * TONE_HZ * n / rate))
        pcm += s.to_bytes(bits // 8, 'little', signed=True) * channels
    return bytes(pcm)


def wav(pcm, rate, bits, channels):
    align = bits // 8 * channels
    fmt = struct.pack('<HHIIHH', 1, channels, rate, rate * align, align, bits)
    body = b'WAVE' + b'fmt ' + struct.pack('<I', len(fmt)) + fmt
    body += b'data' + struct.pack('<I', len(pcm)) + pcm
    return b'RIFF' + struct.pack('<I', len(body)) + body


def tracks():
    """(name, rate, bits, channels, output rate, expected words) in queue order."""
    out = []
    for i, (rate, bits, channels) in enumerate(WIDTHS + [(r, 16, 2) for r in RATES]):
        pcm = tone(rate, bits, channels)
        played = pcm
        if raise_model.factor(rate):
            played = raise_model.raise_pcm(pcm, rate, channels, bits)
        out.append((f'{i:02d}T{rate // 1000:03d}  WAV', rate, bits, channels,
                    raise_model.raised_rate(rate), tp.i2s_words(played, bits, channels), pcm))
    return out


def signed(word):
    return word - (1 << 32) if word >> 31 else word


def db(value):
    return 20 * math.log10(max(value, 0.5) / FULL_SCALE)


def heard(board):
    """The words as the DAC plays them, two 24-bit words a frame (an older
    image's packed 16-bit frames unpacked), silence while it is muted; the
    millisecond of each; and the audio events with their indices moved to
    match."""
    words, when, events = [], [], []
    muted, wpf, at = False, 2, 0
    for index, ms, kind, lrck, frame in board.audio_events + [(len(board.played), 0, 'end', None, None)]:
        for w, t in board.played[at:index]:
            pair = [(w & 0xFFFF) << 16, (w >> 16) << 16] if wpf == 1 else [w]
            words += [0] * len(pair) if muted else pair
            when += [t] * len(pair)
        at = index
        events.append((len(words), ms, kind, lrck, frame))
        if kind in ('mute', 'unmute'):
            muted = kind == 'mute'
        elif kind == 'tx on':
            wpf = frame
    return words, when, events[:-1]


def click(words, prev, last_end, first, expect, lead):
    """The worst distance of `words` from the ideal around a change of rate:
    the last TAIL frames of `prev` fading out in a straight line over its
    ramp, silence up to `first`, then HEAD frames of `expect` as given."""
    prev_words, prev_rate = prev[5], prev[4]
    prev_lead = next((i for i, w in enumerate(prev_words) if w), len(prev_words)) // 2 * 2
    tail = prev_words[prev_lead:][-2 * TAIL:]
    ramp_frames, _ = tp.ramp(prev_rate)
    worst = 0
    for i, w in enumerate(tail):
        from_end = (len(tail) - 1 - i) // 2
        gain = min(1.0, from_end / ramp_frames)
        worst = max(worst, abs(signed(words[last_end - len(tail) + i]) - signed(w) * gain))
    worst = max([worst] + [abs(signed(w)) for w in words[last_end:first - lead]])
    head = expect[:lead + 2 * HEAD]
    got = words[first - lead:first - lead + len(head)]
    return max([worst] + [abs(signed(a) - signed(b)) for a, b in zip(got, head)])


def find(packed, body, cursor):
    """The word index, from `cursor` and on a frame, where the first
    FINGERPRINT words of `body` play, or None."""
    print_ = struct.pack(f'<{min(FINGERPRINT, len(body))}I', *body[:FINGERPRINT])
    at = 4 * cursor
    while True:
        at = packed.find(print_, at)
        if at < 0:
            return None
        if at % 8 == 0:
            return at // 4
        at += 4


def events_between(events, begin, end, kinds):
    return [e for e in events if begin < e[0] < end and e[2] in kinds]


def clock_at(events, index):
    """(LRCK, words a frame) of the last bit clock start at or before word `index`."""
    on = [e for e in events if e[2] == 'tx on' and e[0] <= index]
    return (on[-1][3], on[-1][4]) if on else (None, None)


def run(raw, before):
    queue = tracks()
    volume = tp.fat32([(name, wav(pcm, rate, bits, ch)) for name, rate, bits, ch, _, _, pcm in queue])
    started = time.monotonic()
    board, _, _ = test_boot.boot(raw, card=volume, core1=True)
    clock = tp.Clock(board)
    clock.until(lambda: tp.report(board)[4], PLAY_LIMIT_MS, 'the end of the queue')
    _, _, underruns, failed = tp.report(board)[:4]
    words, when, events = heard(board)
    packed = struct.pack(f'<{len(words)}I', *words)
    problems, rows, clicks, changes = [], [], [], []
    cursor, last_end = 0, None
    for k, (name, rate, bits, channels, out_rate, expect, _) in enumerate(queue):
        label = f'{rate} Hz {bits}-bit {channels} ch'
        lead = next((i for i, w in enumerate(expect) if w), len(expect)) // 2 * 2
        body = expect[lead:]
        first = find(packed, body, cursor)
        if first is None:
            # Not where the tone's start should be: report it and look for
            # the next tone from the same place.
            heard_any = any(words[cursor:cursor + len(body)])
            problems.append(f'{label}: ' + ('does not play as given' if heard_any else 'nothing played'))
            rows.append((label, out_rate, None, 'differs' if heard_any else 'silent'))
            last_end = None
            continue
        lrck, wpf = clock_at(events, first)
        follows = k + 1 < len(queue) and queue[k + 1][4] != out_rate
        ramp_frames, _ = tp.ramp(out_rate)
        fade = 2 * ramp_frames if follows else 0
        exact = body[:len(body) - fade]
        got = words[first:first + len(exact)]
        status = 'as given'
        if got != exact:
            status = 'differs'
            problems.append(f'{label}: does not play as given from word {first}')
        if lrck != out_rate:
            problems.append(f'{label}: LRCK {float(lrck or 0):.0f} Hz, not {out_rate}')
        end = first + len(body)
        if events_between(events, first, end, ('tx on', 'tx off', 'mute', 'unmute')):
            problems.append(f'{label}: the clocks or the mute changed inside it')
        if last_end is not None and queue[k - 1][4] == out_rate:
            # The same rate: joined without a gap or a restart.
            if first - last_end > lead or events_between(events, last_end - 1, first + 1,
                                                         ('tx on', 'tx off', 'mute', 'unmute')):
                problems.append(f'{label}: does not join the tone before it')
        if last_end is not None and queue[k - 1][4] != out_rate:
            # A change of rate: the distance from the ideal fade, silence, start.
            worst = click(words, queue[k - 1], last_end, first, expect, lead)
            restarted = bool(events_between(events, last_end - 1, first + 1, ('tx on',)))
            muted = [e[2] for e in events_between(events, last_end - 1, first + 1, ('mute', 'unmute', 'tx on',
                                                                                     'tx off'))]
            changes.append((f'{queue[k - 1][1]} to {rate}', when[first - lead] - when[last_end - 1], db(worst),
                            restarted, muted))
            clicks.append(db(worst))
            if db(worst) >= CLICK_LIMIT_DB:
                problems.append(f'{queue[k - 1][1]} to {rate} Hz: click {db(worst):.1f} dBFS')
            if muted[:2] != ['mute', 'tx off'] or muted[-2:] != ['tx on', 'unmute']:
                problems.append(f'{queue[k - 1][1]} to {rate} Hz: clocks and mute went {muted}')
        rows.append((label, out_rate, lrck, status))
        cursor = last_end = end
    for label, out_rate, lrck, status in rows:
        print(f'  {label}: plays at {out_rate} Hz, LRCK {float(lrck or 0):.0f} Hz, {status}')
    for what, ms, click_db, restarted, seq in changes:
        print(f'  {what} Hz: {ms} ms from the last frame to the next tone\'s first, click '
              f'{click_db:.1f} dBFS, {" ".join(seq)}')
    print(f'underruns {underruns}, tracks failed {failed}; {board.ms} ms emulated in '
          f'{time.monotonic() - started:.0f} s')
    if underruns or failed:
        problems.append(f'{underruns} underruns, {failed} tracks failed')
    if changes:
        times = sorted(ms for _, ms, _, _, _ in changes)
        print(f'rate changes: {times[0]} to {times[-1]} ms, median {times[len(times) // 2]} ms; worst click '
              f'{max(clicks):.1f} dBFS')
    if before:
        print(f'before: {len(problems)} checks would fail, the first: {problems[:3]}')
        return
    assert not problems, '; '.join(problems)
    print('test_output: passed')


def main():
    args = [a for a in sys.argv[1:] if not a.startswith('--')]
    path = Path(args[0]) if args else FIRMWARE / 'out' / 'neo.img'
    run(path.read_bytes(), '--before' in sys.argv)


if __name__ == '__main__':
    main()
