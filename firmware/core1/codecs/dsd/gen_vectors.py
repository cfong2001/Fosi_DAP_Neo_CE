"""DSD vectors for harness/gen_vectors.py: DSF and DSDIFF files and their PCM.

No decoder is a bit-exact reference for DSD to PCM, so this file builds its
own from the taps in dsd_filters.h, the ones the decoder uses:

- an integer model of the decoder's arithmetic, written as a direct
  convolution over the DSD bits (the decoder uses byte lookup tables), whose
  output is the reference the harness requires bit-exact;
- a float model with the same taps and no integer rounding anywhere. Every
  sample of the integer model must be within 1 LSB of it;
- for entries with "snr", the in-band SNR of the integer model's output for
  a sine that the 5th-order sigma-delta modulator below encoded.

A base entry's "expr" is rendered by ffmpeg at "dsd_rate" and modulated
("modulator": "sdm"), or replaced by random bits ("random") where only the
load matters. "rate" and "frames" are the PCM the decoder produces; the
file holds frames * 32 (DSD256: * 64) DSD samples plus "extra_bits".

SPDX-License-Identifier: GPL-3.0-or-later
"""
import cmath
import hashlib
import math
import random
import re
import struct
from itertools import compress
from pathlib import Path

HERE = Path(__file__).resolve().parent
SILENCE = 0x69
HB_SPAN = 27
BITS = {}  # base name -> (dsd rate, [bits per channel], extra)


# ---- the filters, read from the header the decoder compiles ----


def taps():
    text = (HERE / "dsd_filters.h").read_text()
    found = {name: [int(v) for v in re.findall(r"-?\d+", body)]
             for name, body in re.findall(r"static const int32_t dsd_(\w+)\[\w+\] = \{[^\n]*\n(.*?)\};", text, re.S)}
    defines = {k: int(v) for k, v in re.findall(r"#define DSD_(\w+) (\d+)", text)}
    return found, defines


TAPS, DEFINES = taps()


def layout(multiple):
    """(step, window bytes, first-stage taps, first_out, lead) as dsd.c computes them."""
    step = 4 if multiple == 4 else 2
    window = DEFINES["S1_32_BYTES"] if multiple == 4 else DEFINES["S1_16_BYTES"]
    h = TAPS["s1_32"] if multiple == 4 else TAPS["s1_16"]
    first_u = (window + step - 1) // step - 1
    first_out = (first_u + HB_SPAN - 1) // 2
    lead = 2 * step * first_out - 11 * step - window // 2
    return step, window, h, first_out, lead


def multiple_of(rate):
    base = 48000 if rate % 48000 == 0 else 44100
    return rate // (64 * base)


def silence_bits(msb_first):
    return [SILENCE >> (7 - i if msb_first else i) & 1 for i in range(8)]


def model(bits, nbytes, msb_first, multiple, exact):
    """PCM frames of one channel: the integer model (exact) or the float one."""
    step, window, h, first_out, lead = layout(multiple)
    frames = nbytes // (2 * step)
    end = 2 * step * (first_out + frames)
    pad = silence_bits(msb_first)
    data = bits[:8 * nbytes] + [0] * (8 * nbytes - len(bits))  # a partial last byte is zero-filled
    stream = pad * lead + data + pad * (end - lead - nbytes)
    scale1 = 1 << DEFINES["S1_BITS"]
    hr = h[::-1] if exact else [v / scale1 for v in h[::-1]]
    total = sum(hr)
    length = len(hr)
    u = {}
    lo, hi = 2 * first_out - 25, 2 * (first_out + frames - 1) + 1
    for n in range(lo, hi + 1):
        newest = 8 * (n + 1) * step - 1
        u[n] = 2 * sum(compress(hr, stream[newest - length + 1:newest + 1])) - total
    hb = TAPS["hb"]
    scale2 = 1 << DEFINES["HB_BITS"]
    out = []
    for i in range(first_out, first_out + frames):
        c = 2 * i - 12
        if exact:
            acc = u[c] << (DEFINES["HB_BITS"] - 1)
            acc += sum(b * (u[c - 2 * k - 1] + u[c + 2 * k + 1]) for k, b in enumerate(hb))
            shift = DEFINES["S1_BITS"] + DEFINES["HB_BITS"] - 23
            v = (acc + (1 << (shift - 1))) >> shift
        else:
            y = u[c] * 0.5 + sum(b / scale2 * (u[c - 2 * k - 1] + u[c + 2 * k + 1]) for k, b in enumerate(hb))
            v = math.floor(y * (1 << 23) + 0.5)
        out.append(max(-0x800000, min(0x7FFFFF, v)))
    return out


def reference(channels, nbytes, msb_first, multiple, name):
    exact = [model(bits, nbytes, msb_first, multiple, True) for bits in channels]
    for c, bits in enumerate(channels):
        floats = model(bits, nbytes, msb_first, multiple, False)
        worst = max((abs(a - b) for a, b in zip(exact[c], floats)), default=0)
        if worst > 1:
            raise SystemExit(f"{name}: channel {c} is {worst} LSB from the float model")
    pcm = bytearray()
    for frame in zip(*exact):
        for v in frame:
            pcm += (v & 0xFFFFFF).to_bytes(3, "little")
    return bytes(pcm), exact


# ---- the sigma-delta modulator ----


def poly(roots):
    coef = [1 + 0j]
    for r in roots:
        coef = [a - r * b for a, b in zip(coef + [0], [0] + coef)]
    return [c.real for c in coef]


def ntf(order=5, peak=1.5):
    """NTF (1 - 1/z)^order / D(z), D a Butterworth high-pass by bilinear
    transform, its cut-off set so that the NTF peaks at `peak` (Lee's rule)."""
    def denominator(cutoff):
        poles = []
        for k in range(order):
            p = cmath.exp(1j * math.pi * (2 * k + order + 1) / (2 * order))
            s = cutoff / p
            poles.append((1 + s / 2) / (1 - s / 2))
        return poly(poles)

    numerator = poly([1] * order)
    lo, hi = 1e-4, 2.0
    for _ in range(60):
        mid = (lo + hi) / 2
        d = denominator(mid)
        gain = abs(sum(numerator[k] * (-1) ** k for k in range(order + 1)) /
                   sum(d[k] * (-1) ** k for k in range(order + 1)))
        lo, hi = (lo, mid) if gain > peak else (mid, hi)
    return numerator, denominator(lo)


NUM, DEN = ntf()


def modulate(samples):
    """1-bit sigma-delta: y = sign(x + g), g = ((N - D) / D) e, e = y - x - g,
    so Y = X + NTF * E. Transposed direct form II, 5 states."""
    b = [n - d for n, d in zip(NUM, DEN)][1:]
    a = DEN[1:]
    s1 = s2 = s3 = s4 = s5 = 0.0
    b1, b2, b3, b4, b5 = b
    a1, a2, a3, a4, a5 = a
    out = []
    append = out.append
    for x in samples:
        w = x + s1
        y = 1.0 if w >= 0 else -1.0
        e = y - w
        g = s1
        s1 = s2 + b1 * e - a1 * g
        s2 = s3 + b2 * e - a2 * g
        s3 = s4 + b3 * e - a3 * g
        s4 = s5 + b4 * e - a4 * g
        s5 = b5 * e - a5 * g
        append(y > 0)
    if abs(s1) > 1e3:
        raise SystemExit("the modulator went unstable")
    return [int(v) for v in out]


def signal(item, ctx, count, rate, channels):
    if item.get("modulator") == "square":
        return [[i // 1500 % 2 for i in range(count)] for _ in range(channels)]
    if item.get("modulator") == "random":
        rng = random.Random(item["name"])
        return [[rng.getrandbits(1) for _ in range(count)] for _ in range(channels)]
    raw = ctx.out / f"{item['name']}.f64"
    ctx.ffmpeg("-f", "lavfi", "-i", f"aevalsrc=exprs='{item['expr']}':s={rate}", "-af", f"atrim=end_sample={count}",
               "-f", "f64le", "-c:a", "pcm_f64le", str(raw))
    data = raw.read_bytes()
    raw.unlink()
    values = struct.unpack(f"<{len(data) // 8}d", data)
    return [modulate(values[c::channels]) for c in range(channels)]


# ---- containers ----


def pack(bits, msb_first):
    out = bytearray((len(bits) + 7) // 8)
    for i, bit in enumerate(bits):
        if bit:
            out[i >> 3] |= 1 << (7 - (i & 7) if msb_first else i & 7)
    return bytes(out)


def dsf(channels, rate, msb_first=False, metadata=b"", block=4096, keep_groups=None, **header):
    data = [pack(bits, msb_first) for bits in channels]
    groups = max((len(d) + block - 1) // block for d in data)
    body = bytearray()
    for g in range(groups if keep_groups is None else keep_groups):
        for d in data:
            body += d[g * block:(g + 1) * block].ljust(block, b"\0")
    declared = groups * block * len(channels)
    fmt = struct.pack("<4sQIIIIIIQII", b"fmt ", 52, 1, header.get("format", 0), 2,
                      header.get("count", len(channels)), header.get("fs", rate), 8 if msb_first else 1,
                      len(channels[0]), block, 0)
    chunk = b"data" + struct.pack("<Q", 12 + declared) + bytes(body)
    size = 28 + len(fmt) + 12 + declared + len(metadata)
    pointer = 28 + len(fmt) + len(chunk) if metadata else 0
    return b"DSD " + struct.pack("<QQQ", 28, size, pointer) + fmt + chunk + metadata


def iff(cid, payload):
    return cid + struct.pack(">Q", len(payload)) + payload + b"\0" * (len(payload) & 1)


def dff(channels, rate, compression=b"DSD ", before=(), after=(), sound=b"DSD "):
    data = [pack(bits, True) for bits in channels]
    inter = bytes(b for frame in zip(*data) for b in frame)
    names = [b"SLFT", b"SRGT"] if len(channels) == 2 else [b"C   "]
    label = b"not compressed" if compression == b"DSD " else b"DST Encoded"
    name = bytes([len(label)]) + label
    prop = b"SND " + iff(b"FS  ", struct.pack(">I", rate)) + \
        iff(b"CHNL", struct.pack(">H", len(channels)) + b"".join(names)) + \
        iff(b"CMPR", compression + name) + iff(b"ABSS", struct.pack(">HBBI", 0, 0, 0, 0)) + \
        iff(b"LSCO", struct.pack(">H", 0))
    body = b"DSD " + iff(b"FVER", struct.pack(">I", 0x01050000))
    body += b"".join(iff(c, p) for c, p in before)
    body += iff(b"PROP", prop) if sound != b"first" else b""
    body += iff(b"DSD " if sound == b"first" else sound, inter)
    body += iff(b"PROP", prop) if sound == b"first" else b""
    body += b"".join(iff(c, p) for c, p in after)
    return b"FRM8" + struct.pack(">Q", len(body)) + body


# ---- the SNR of a decoded sine ----


def fft(x):
    n = len(x)
    levels = n.bit_length() - 1
    a = [x[int(f"{i:0{levels}b}"[::-1], 2)] for i in range(n)]
    size = 2
    while size <= n:
        w = cmath.exp(-2j * math.pi / size)
        for start in range(0, n, size):
            t = 1
            for k in range(start, start + size // 2):
                u, v = a[k], a[k + size // 2] * t
                a[k], a[k + size // 2] = u + v, u - v
                t *= w
        size *= 2
    return a


def snr_db(samples, rate, cycles, band=20000.0, n=16384):
    """In-band SNR over 30 Hz to band of n samples from the middle of the
    output. The sine makes exactly `cycles` cycles in n samples, so with no
    window all of its power is in bin `cycles` (+-2 kept for safety)."""
    start = (len(samples) - n) // 2
    spectrum = fft(samples[start:start + n])
    sig = noise = 0.0
    for k in range(max(1, round(30 * n / rate)), int(band * n / rate) + 1):
        p = abs(spectrum[k]) ** 2
        if abs(k - cycles) <= 2:
            sig += p
        else:
            noise += p
    return 10 * math.log10(sig / noise)


# ---- vectors ----


def base(item, ctx):
    rate = item["dsd_rate"]
    multiple = multiple_of(rate)
    channels = item["expr"].count("|") + 1
    count = item["frames"] * (64 if multiple == 4 else 32) + item.get("extra_bits", 0)
    bits = signal(item, ctx, count, rate, channels)
    BITS[item["name"]] = (rate, bits)
    msb = item["format"] == "dff" or item.get("order") == "msb"
    data = dff(bits, rate) if item["format"] == "dff" else dsf(bits, rate, msb_first=msb)
    # DSF counts samples, so a partial last byte does not play; DSDIFF counts bytes.
    nbytes = (count + 7) // 8 if item["format"] == "dff" else count // 8
    ref, exact = reference(bits, nbytes, msb, multiple, item["name"])
    if "snr" in item:
        for c, cycles in enumerate(item["snr"]["cycles"]):
            got = snr_db(exact[c], item["rate"], cycles)
            if got < item["snr"]["min_db"]:
                raise SystemExit(f"{item['name']}: channel {c} SNR {got:.1f} dB < {item['snr']['min_db']} dB")
            print(f"{item['name']}: channel {c} in-band SNR {got:.1f} dB")
    return data, ref


def edit(item):
    name = item["edit"]
    if name == "not_dsd":
        return hashlib.sha256(b"not dsd").digest() * 32, b""
    if name == "empty":
        return b"", b""
    rate, bits = BITS[item["base"]]
    multiple = multiple_of(rate)
    nbytes = len(bits[0]) // 8
    if item["format"] == "dff":
        nbytes = (len(bits[0]) + 7) // 8

    def ref(msb, n=nbytes):
        return reference(bits, n, msb, multiple, item["name"])[0]
    if name == "dsf_id3":
        tag = b"ID3\x04\x00\x00\x00\x00\x00\x20" + b"\0" * 32
        return dsf(bits, rate, metadata=tag), ref(False)
    if name == "dsf_msb":
        return dsf(bits, rate, msb_first=True), ref(True)
    if name == "dff":
        return dff(bits, rate), ref(True)
    if name == "dff_chunks":
        diin = iff(b"DITI", struct.pack(">I", 5) + b"title") + iff(b"DIAR", struct.pack(">I", 6) + b"artist")
        return dff(bits, rate, before=[(b"COMT", struct.pack(">H", 0)), (b"DIIN", diin)],
                   after=[(b"ID3 ", b"ID3\x04\x00\x00\x00\x00\x00\x05abcde")]), ref(True)
    if name == "dsf_truncated":
        return dsf(bits, rate, keep_groups=2), ref(False, min(nbytes, 2 * 4096))
    if name == "dff_dst":
        return dff(bits, rate, compression=b"DST "), b""
    if name == "dff_no_prop":
        return dff(bits, rate, sound=b"first"), b""
    if name == "dsd512":
        return dsf(bits, rate, fs=22579200), b""
    if name == "dsf_6ch":
        return dsf(bits, rate, count=6), b""
    if name == "dsf_format":
        return dsf(bits, rate, format=1), b""
    if name == "dsf_short":
        return dsf(bits, rate)[:60], b""
    raise SystemExit(f"dsd: unknown edit {name}")


def make(kind, item, ctx):
    if "edit" in item:
        return edit(item)
    return base(item, ctx)
