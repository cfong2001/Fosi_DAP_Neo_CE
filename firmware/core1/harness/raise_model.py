"""runtime/raise.c in Python, for the harness to check it bit for bit.

SPDX-License-Identifier: GPL-3.0-or-later
"""
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "tools"))
import raise_coefs  # noqa: E402

FACTORS = {8000: (4, 1), 11025: (4, 1), 12000: (4, 1), 16000: (2, 1), 22050: (2, 1), 24000: (2, 1),
           64000: (3, 1), 128000: (3, 2)}
_PHASES = {up: raise_coefs.phases(up, taps, cut) for up, taps, cut in raise_coefs.FILTERS}


def factor(rate):
    """(up, down), or None for a rate that plays as it is."""
    return FACTORS.get(rate)


def raised_rate(rate):
    up, down = FACTORS.get(rate, (1, 1))
    return rate * up // down


def raised_frames(frames, rate):
    up, down = FACTORS.get(rate, (1, 1))
    return (frames * up + down - 1) // down


def raise_pcm(pcm, rate, channels, bits, skip=0):
    """Raises interleaved little-endian PCM from silence, as one stream,
    dropping the first `skip` upsampled samples (a seek's phase)."""
    up, down = FACTORS[rate]
    phases = _PHASES[up]
    taps = len(phases[0])
    width = bits // 8
    shift = 38 if bits == 16 else 30
    limit = (1 << (bits - 1)) - 1
    count = len(pcm) // width
    samples = [int.from_bytes(pcm[i * width:(i + 1) * width], "little", signed=True) << (24 - bits)
               for i in range(count)]
    history = [[0] * taps + samples[c::channels] for c in range(channels)]
    out = bytearray()
    for n in range(count // channels):
        for p in range(up):
            if skip:
                skip -= 1
                continue
            skip = down - 1
            h = phases[p]
            for c in range(channels):
                window = history[c][n + 1:n + 1 + taps]
                acc = sum(a * b for a, b in zip(h, window))
                v = (acc + (1 << (shift - 1))) >> shift
                v = max(-limit - 1, min(limit, v))
                out += v.to_bytes(width, "little", signed=True)
    return bytes(out)
