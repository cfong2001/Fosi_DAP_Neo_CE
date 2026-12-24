#!/usr/bin/env python3
"""Output quality on the emulated player: the limiter, the dither, the
DAC's gain and balance.

1. The limiter. A 192 kHz, 24-bit stereo WAV holds a full-scale 1 kHz sine
   for 200 ms, then the same tone 20 dB down for 500 ms. /NEOCE.CFG turns
   the EQ on, flat, with a fixed +12 dB preamp, so the loud part asks for
   12 dB over full scale. Every word played must equal test_play's model
   (`dsp`: the chain, then the look-ahead limiter and TPDF dither), no
   sample may sit at full scale, and the model's gain must be back at
   unity by the end of the quiet part. The instructions core 1 spends in
   the limiter (tests/machine.py, `lim`) over the stream's length give
   its share of core 1 at 192 kHz stereo, which must stay under 5 %.
   (test_output plays every rate with the EQ off, word for word as given:
   the passthrough stays bit for bit.)

2. Gain and balance. A card whose /NEOCE.CFG says `dac-gain high` and
   `balance -5` plays a 48 kHz tone. After the DAC's power-up the gain
   register must hold 0x31 (OUT_FS 1.73 V with +1dB_EN), written while
   PDN_HP was set, and the two volume registers must differ by 10 half-dB
   steps, channel A (left) louder. Then, through the interface (Settings,
   Output gain), the gain goes back to low while the tone plays: the
   output must be silent from the DAC's mute to its unmute, and for 2 ms
   before the mute; PDN_HP must be set 8 ms before the gain is written
   and cleared 12 ms before the unmute (DS1156F2 7.5.1, 4.3, 5.6.1).
   Balance then goes to 3 (Settings, Balance), the settings are written
   to the card, and a second boot on that card powers the DAC up with the
   low gain, unchanged after, and the volumes 6 steps apart the other way.

3. The crossfeed. A 96 kHz, 24-bit stereo WAV with a different tone on each
   channel plays with `crossfeed strong` and the EQ off: every word must
   equal test_play's model (`crossfeed`, then the limiter and dither).
   Then the crossfeed goes off through the interface (Settings, two rows
   past Output gain) while the tones play: from then on, once what core 1
   had ahead has played, the words are the file's own again, bit for bit.

Needs: ./build.sh (out/neo.img, target/core1).

Usage: python3 firmware/tests/test_quality.py [image]
"""
import math
import struct
import sys
import time
from pathlib import Path

FIRMWARE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(FIRMWARE / 'tests'))
sys.path.insert(0, str(FIRMWARE / 'core1' / 'harness'))
import test_play as tp  # noqa: E402
import test_ui  # noqa: E402

LOUD_RATE, LOUD_MS, QUIET_MS = 192000, 200, 800
TONE_RATE, TONE_S = 48000, 6
CORE1_LIMIT = 0.05
# DAC registers (crates/hal/src/dac.rs), as tests/machine.py keys them.
POWER, GAIN, SIGNAL = bytes([2, 0, 0]), bytes([8, 0, 0]), bytes([9, 0, 3])
VOLUME_B, VOLUME_A = bytes([9, 0, 1]), bytes([9, 0, 2])
PDN_HP = 0x10


def wav(pcm, rate, bits, channels):
    align = bits // 8 * channels
    fmt = struct.pack('<HHIIHH', 1, channels, rate, rate * align, align, bits)
    body = b'WAVE' + b'fmt ' + struct.pack('<I', len(fmt)) + fmt
    body += b'data' + struct.pack('<I', len(pcm)) + pcm
    return b'RIFF' + struct.pack('<I', len(body)) + body


def sine(rate, bits, parts):
    """1 kHz from phase 0 at each (dB, ms) in turn, stereo."""
    pcm, n, peak = bytearray(), 0, (1 << (bits - 1)) - 1
    for db, ms in parts:
        amplitude = peak * 10 ** (db / 20)
        for _ in range(rate * ms // 1000):
            s = round(amplitude * math.sin(2 * math.pi * 1000 * n / rate))
            pcm += s.to_bytes(bits // 8, 'little', signed=True) * 2
            n += 1
    return bytes(pcm)


def cfg(*lines):
    return ('neo-settings 1\nfocus off\n' + ''.join(f'{line}\n' for line in lines)).encode().ljust(1024, b'\n')


class Device(test_ui.Device):
    def __init__(self, raw, entries):
        super().__init__(raw, test_ui.fat32(entries))
        self.entries = entries

    def until(self, done, limit_ms, what):
        start = self.board.ms
        while not done():
            assert self.board.ms - start < limit_ms, f'{what} not within {limit_ms} ms'
            self.lap()


def limiter(raw):
    pcm = sine(LOUD_RATE, 24, [(0, LOUD_MS), (-20, QUIET_MS)])
    settings = cfg('eq on', 'eq-gains ' + ' '.join(['0'] * 31), 'eq-preamp 120', 'repeat off',
                   'last /Loud.wav')
    dev = Device(raw, [('NEOCE.CFG', settings), ('Loud.wav', wav(pcm, LOUD_RATE, 24, 2))])
    board = dev.board
    # Core 1 limits the stream ahead of what plays, into its ring, so the
    # count runs from boot: nothing else on this card reaches the limiter.
    dev.until(lambda: tp.report(board)[4], 4000, 'the end of the stream')
    lim = board.core1.lim
    gain, bands = tp.dsp_params(settings, LOUD_RATE)
    state = {}
    out = tp.dsp(pcm, 24, 2, bands, gain, state, LOUD_RATE)
    model = state['lim']
    words = tp.i2s_words(out, 24, 2)
    tp.check_words(board, [('Loud.wav', words, LOUD_RATE)], 'limiter')
    played = [w for w, _ in board.played]
    full = sum(1 for w in played if w == 0x80000000)
    assert full == 0, f'{full} samples at full scale'
    peak = max(abs(w - (1 << 32) if w >> 31 else w) >> 8 for w in played)
    assert model.g == tp.LIM_ONE, f'the gain is {model.g / tp.LIM_ONE:.4f} at the end'
    frames = len(pcm) // 6
    share = lim / (frames / LOUD_RATE * board.core1_hz)
    assert share < CORE1_LIMIT, f'the limiter took {100 * share:.1f} % of core 1'
    print(f'limiter: +12 dB on a full-scale 192 kHz 24-bit sine, every word equal to the model, '
          f'peak {peak} of 8388607 ({20 * math.log10(peak / 8388608):.6f} dBFS), no sample at full '
          f'scale; the gain back at unity in the quiet part; {lim / frames / 2:.1f} instructions per '
          f'sample in the limiter and dither, {100 * share:.2f} % of core 1 at '
          f'{board.core1_hz // 1_000_000} MHz; {board.ms} ms emulated')


def writes(board, since=0):
    return [(line, ms) for line, ms in zip(board.i2c[since:], board.i2c_ms[since:])
            if line.startswith('i2c w 0x66 ')]


def register(line):
    frame = bytes.fromhex(line.split()[3])
    return frame[:3], frame[4]


def check_gain_change(board, since, value, what):
    """The writes from `since` hold one gain change to `value`, PDN_HP set
    around it for the datasheet's times; returns (mute ms, unmute ms)."""
    sent = [(register(line), ms) for line, ms in writes(board, since)]
    gains = [i for i, ((reg, _), _) in enumerate(sent) if reg == GAIN]
    assert len(gains) == 1 and sent[gains[0]][0][1] == value, f'{what}: gain writes {gains}'
    g = gains[0]
    down = max(i for i, ((reg, v), _) in enumerate(sent[:g]) if reg == POWER)
    up = min(i for i, ((reg, v), _) in enumerate(sent) if reg == POWER and i > g)
    assert sent[down][0][1] & PDN_HP and not sent[up][0][1] & PDN_HP, f'{what}: PDN_HP not around the gain'
    mute = max(i for i, ((reg, v), _) in enumerate(sent[:down]) if reg == SIGNAL)
    assert sent[mute][0][1] & 0x03 == 0x03, f'{what}: not muted before PDN_HP'
    assert sent[g][1] - sent[down][1] >= 8, f'{what}: {sent[g][1] - sent[down][1]} ms after PDN_HP'
    later = [i for i, ((reg, v), _) in enumerate(sent) if reg == SIGNAL and i > up]
    unmute = later[0] if later else None
    if unmute is not None:
        assert sent[unmute][1] - sent[up][1] >= 12, f'{what}: unmuted {sent[unmute][1] - sent[up][1]} ms after'
    return sent[mute][1], sent[unmute][1] if unmute is not None else None


def volumes(board):
    return board.dac[VOLUME_B], board.dac[VOLUME_A]


def settings_written(board, block):
    """The settings file as last written: 4 KiB, 8 sectors."""
    written = board.sd.card.written
    lba = next(n for n, b in written.items() if b.startswith(b'neo-settings'))
    text = b''.join(written.get(lba + i) or block(lba + i) for i in range(8))
    return text.split(b'\n\n')[0].decode()


def gain_and_balance(raw):
    tone = wav(sine(TONE_RATE, 16, [(-6, TONE_S * 1000)]), TONE_RATE, 16, 2)
    entries = [('NEOCE.CFG', cfg('dac-gain high', 'balance -5', 'repeat one', 'last /Tone.wav')),
               ('Tone.wav', tone)]
    dev = Device(raw, entries)
    board = dev.board
    dev.until(lambda: any(w for w, _ in board.played), 4000, 'the tone')
    dev.laps(300)
    assert board.dac[GAIN] == 0x31, f'gain register {board.dac[GAIN]:#04x} after boot'
    # The power-up writes the low gain; the change to high follows it.
    first = next(i for i, line in enumerate(board.i2c)
                 if line.startswith('i2c w 0x66 ') and register(line)[0] == GAIN)
    assert register(board.i2c[first])[1] == 0x10
    check_gain_change(board, first + 1, 0x31, 'boot, high')
    b, a = volumes(board)
    assert b - a == 10, f'volumes B {b:#04x}, A {a:#04x}: not 10 steps apart, A louder'
    boot_volumes = (b, a)
    # Settings: Home's sixth row, then Output gain, its fourteenth.
    for line in ('wheel 5', 'press ok', 'wheel 13'):
        dev.step(line)
    since, played_from = len(board.i2c), len(board.played)
    dev.step('press ok')
    dev.laps(100)
    mute_ms, unmute_ms = check_gain_change(board, since, 0x10, 'Output gain, low')
    assert unmute_ms is not None, 'the DAC stayed muted after the gain change'
    events = [e for e in board.audio_events if e[0] >= played_from and e[2] in ('mute', 'unmute')]
    assert [e[2] for e in events[:2]] == ['mute', 'unmute'], f'mute events {events}'
    (mute_at, *_), (unmute_at, *_) = events[:2]
    quiet_from = mute_at - 2 * TONE_RATE * 2 // 1000
    loud = [w for w, _ in board.played[quiet_from:unmute_at] if w]
    assert not loud, f'{len(loud)} words not silent from 2 ms before the mute to the unmute'
    after = [w for w, _ in board.played[unmute_at + 2 * TONE_RATE // 100:][:2000]]
    assert any(after), 'the tone did not come back after the gain change'
    held = (unmute_at - mute_at) // 2 * 1000 // TONE_RATE
    # Balance: the next row; 8 steps right of -5 is 3.
    since = len(board.i2c)
    for line in ('wheel 1', 'press ok', 'wheel 8', 'press ok'):
        dev.step(line)
    b, a = volumes(board)
    assert a - b == 6, f'volumes B {b:#04x}, A {a:#04x}: not 6 steps apart, B louder'
    assert all(register(line)[0] != GAIN for line, _ in writes(board, since)), 'balance wrote the gain'
    dev.laps(3500)
    block, total = test_ui.fat32(entries)
    text = settings_written(board, block)
    assert '\ndac-gain low\n' in text and '\nbalance 3\n' in text, f'settings written:\n{text}'
    # The second boot, on the card as written.
    written = dict(board.sd.card.written)
    again = test_ui.Device(raw, (lambda n: written.get(n) or block(n), total))
    again.laps(300)
    gains = [register(line)[1] for line, _ in writes(again.board) if register(line)[0] == GAIN]
    assert gains == [0x10], f'second boot: gain writes {gains}'
    assert volumes(again.board) == (b, a), f'second boot: volumes {volumes(again.board)}, not {(b, a)}'
    print(f'gain and balance: booted with dac-gain high and balance -5, the gain register 0x31 written '
          f'with PDN_HP set and volumes B {boot_volumes[0]:#04x} A {boot_volumes[1]:#04x}; Output gain '
          f'to low while playing: silent from 2 ms before the mute, muted {unmute_ms - mute_ms} ms '
          f'({held} ms of output), PDN_HP 8 ms before the write and 12 ms before the unmute; balance 3: '
          f'B {b:#04x} A {a:#04x}; written as "dac-gain low" and "balance 3", and the second boot '
          f'wrote the low gain once and the same volumes')


def crossfeed(raw):
    rate, seconds = 96000, 5
    pcm = bytearray()
    for n in range(rate * seconds):
        for hz, peak in ((220, 6_000_000), (331, 4_000_000)):
            pcm += round(peak * math.sin(2 * math.pi * hz * n / rate)).to_bytes(3, 'little', signed=True)
    pcm = bytes(pcm)
    dev = Device(raw, [('NEOCE.CFG', cfg('crossfeed strong', 'repeat off', 'last /Wide.wav')),
                       ('Wide.wav', wav(pcm, rate, 24, 2))])
    board = dev.board
    dev.until(lambda: any(w for w, _ in board.played), 4000, 'the tones')
    # Settings, then Crossfeed: strong, then off.
    for line in ('wheel 5', 'press ok', 'wheel 15'):
        dev.step(line)
    changed_at = len(board.played)
    dev.step('press ok')
    dev.until(lambda: tp.report(board)[4], 1000 * seconds + 1000, 'the end of the stream')
    assert tp.report(board)[2] == 0, f'{tp.report(board)[2]} underruns'
    played = [w for w, _ in board.played]
    first = next(i for i, w in enumerate(played) if w) // 2 * 2
    # The model, over what played before the change; the first frame of the
    # file is silence but for its dither.
    crossed = changed_at - first
    out = tp.dsp(pcm[:crossed * 3 + 6000], 24, 2, [], 1 << 28, {}, rate, end=False, cross=tp.CROSS['strong'])
    words = tp.i2s_words(out, 24, 2)
    lead = next(i for i, w in enumerate(words) if w) // 2 * 2
    same = next((i for i, (a, b) in enumerate(zip(played[first:], words[lead:])) if a != b), len(words))
    assert same >= crossed - lead, f'word {same} of {crossed} differs from the model'
    given = tp.i2s_words(pcm, 24, 2)
    tail = given[-2 * rate:]
    at = max(i for i, w in enumerate(played) if w) + 1
    at += (at - first) % 2
    end = next((e for e in range(at - 8, at + 9) if played[e - len(tail):e] == tail), None)
    assert end is not None, 'the last second is not the file bit for bit after the crossfeed went off'
    print(f'crossfeed: strong at 96 kHz, 24 bits, {crossed} words equal to the model; off while playing, '
          f'and the last second is the file bit for bit; no underrun')


def main():
    path = Path(sys.argv[1]) if len(sys.argv) > 1 else FIRMWARE / 'out' / 'neo.img'
    raw = path.read_bytes()
    started = time.monotonic()
    limiter(raw)
    gain_and_balance(raw)
    crossfeed(raw)
    print(f'test_quality: passed in {time.monotonic() - started:.0f} s')


if __name__ == '__main__':
    main()
