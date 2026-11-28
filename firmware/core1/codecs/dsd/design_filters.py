#!/usr/bin/env python3
"""Design the DSD-to-PCM decimation filters and write dsd_filters.h.

    python3 design_filters.py          (needs numpy; not run by make)

FILTERS.md explains the cascade. Three linear-phase FIR filters:

  s1_16  decimate by 16 from the DSD rate, for DSD64 and DSD128
  s1_32  decimate by 32 from the DSD rate, for DSD256
  hb     half-band, decimate by 2 to the output rate, for all three

The first stage only has to reject the bands that fold onto the audio
band, [k*fs/D - fp, k*fs/D + fp]; the half-band rejects what is left above
the output Nyquist rate. The first stages are weighted least-squares fits
with a heavy weight on the alias bands and almost none between them (Lawson
reweighting does not converge on this many-band problem); the half-band is
a least-squares fit refined by Lawson's iteration toward equiripple. Taps
are rounded to 28 fractional bits for s1 (the decoder sums table entries of
8 taps exactly in int32) and 30 for hb. The script picks the shortest
length whose rounded response meets the spec and prints the responses.

SPDX-License-Identifier: GPL-3.0-or-later
"""
from pathlib import Path

import numpy as np

HERE = Path(__file__).resolve().parent
S1_BITS, HB_BITS = 28, 30
PASS_PP_DB = 0.03  # passband, peak to peak
STOP_WEIGHT = 3e6
STOP_DB = 120.0


def lawson(basis, target, weight, update, iterations=60):
    """Weighted least squares, then Lawson reweighting on the `update` points."""
    w = weight.copy()
    for _ in range(iterations):
        sw = np.sqrt(w)
        coef, *_ = np.linalg.lstsq(basis * sw[:, None], target * sw, rcond=None)
        err = np.abs(basis @ coef - target) * weight
        w = np.where(update, w * (err + 1e-30), w)
        w = np.where(update, w / w[update].sum() * update.sum(), w)
    return coef


def design_s1(taps, decimation, fp, grid=24):
    """Odd-length symmetric lowpass: passband [0, fp], stopbands k/D +- fp."""
    r = (taps - 1) // 2
    f = np.linspace(0, 0.5, grid * taps)
    stop = np.zeros_like(f, dtype=bool)
    for k in range(1, decimation // 2 + 1):
        stop |= np.abs(f - k / decimation) <= fp
    pas = f <= fp
    care = pas | stop
    basis = np.cos(2 * np.pi * np.outer(f, np.arange(r + 1)))
    target = pas.astype(float)
    weight = np.where(pas, 1.0, np.where(stop, STOP_WEIGHT, 1e-8))
    a = lawson(basis, target, weight, care, iterations=1)
    h = np.concatenate([a[:0:-1] / 2, [a[0]], a[1:] / 2])
    return h


def design_hb(taps, fp, grid=64):
    """Half-band of length 4K-1: centre 1/2, odd offsets b_k, even zero."""
    k = (taps + 1) // 4
    f = np.linspace(0, fp, grid * taps)
    basis = 2 * np.cos(2 * np.pi * np.outer(f, 2 * np.arange(1, k + 1) - 1))
    b = lawson(basis, np.full_like(f, 0.5), np.ones_like(f), np.ones_like(f, dtype=bool))
    h = np.zeros(taps)
    c = (taps - 1) // 2
    h[c] = 0.5
    for i, v in enumerate(b):
        h[c - (2 * i + 1)] = h[c + (2 * i + 1)] = v
    return h


def response(h, f):
    n = np.arange(len(h))
    return np.abs(np.exp(-2j * np.pi * np.outer(f, n)) @ h)


def measure(h, fp, stops):
    f = np.linspace(0, fp, 4000)
    p = 20 * np.log10(response(h, f))
    worst = -np.inf
    for lo, hi in stops:
        g = np.linspace(lo, min(hi, 0.5), 2000)
        worst = max(worst, 20 * np.log10(response(h, g).max()))
    return p.min(), p.max(), worst


def quantise(h, bits):
    return [int(round(v * (1 << bits))) for v in h]


def smallest(build, check, sizes):
    for size in sizes:
        h = build(size)
        if check(h):
            return size, h
    raise SystemExit("no length meets the spec")


def main():
    lines = []
    report = []
    specs = [("s1_16", 16, 20.0 / 2822.4), ("s1_32", 32, 40.0 / 11289.6)]
    for name, decimation, fp in specs:
        stops = [(k / decimation - fp, k / decimation + fp) for k in range(1, decimation // 2 + 1)]

        def ok(h, fp=fp, stops=stops):
            lo, hi, stop = measure(np.array(quantise(h, S1_BITS)) / (1 << S1_BITS), fp, stops)
            return hi - lo <= PASS_PP_DB and stop <= -STOP_DB

        size, h = smallest(lambda m, d=decimation, fp=fp: design_s1(8 * m - 1, d, fp), ok,
                           range(decimation // 8 * 3, 64))
        q = quantise(h, S1_BITS)
        lo, hi, stop = measure(np.array(q) / (1 << S1_BITS), fp, stops)
        report.append(f"{name}: {8 * size - 1} taps over {size} bytes, passband 0..{fp:.6f} fs "
                      f"{lo:+.5f}..{hi:+.5f} dB, alias bands <= {stop:.1f} dB, sum|h| "
                      f"{sum(abs(v) for v in q) / (1 << S1_BITS):.3f}")
        lines.append(f"#define DSD_{name.upper()}_BYTES {size}")
        lines.append(f"static const int32_t dsd_{name}[{8 * size}] = {{")
        q = q + [0]
        lines += ["\t" + ", ".join(str(v) for v in q[i:i + 8]) + "," for i in range(0, len(q), 8)]
        lines.append("};")
    fp = 40.0 / 352.8

    def ok_hb(h):
        lo, hi, stop = measure(np.array(quantise(h, HB_BITS)) / (1 << HB_BITS), fp, [(0.5 - fp, 0.5)])
        return hi - lo <= PASS_PP_DB and stop <= -STOP_DB

    size, h = smallest(lambda k: design_hb(4 * k - 1, fp), ok_hb, range(3, 40))
    q = quantise(h, HB_BITS)
    lo, hi, stop = measure(np.array(q) / (1 << HB_BITS), fp, [(0.5 - fp, 0.5)])
    report.append(f"hb: {4 * size - 1} taps, {size} distinct, passband 0..{fp:.4f} fs_in "
                  f"{lo:+.6f}..{hi:+.6f} dB, stopband {0.5 - fp:.4f}..0.5 fs_in <= {stop:.1f} dB")
    centre = (len(q) - 1) // 2
    side = [q[centre + 2 * i + 1] for i in range(size)]
    lines.append(f"#define DSD_HB_TAPS {size}")
    lines.append(f"static const int32_t dsd_hb[DSD_HB_TAPS] = {{ /* taps at centre +- 1, 3, 5, ... */")
    lines += ["\t" + ", ".join(str(v) for v in side[i:i + 6]) + "," for i in range(0, len(side), 6)]
    lines.append("};")
    header = ["/*", " * dsd_filters.h: decimation filter taps, written by design_filters.py.", " *"]
    header += [f" * {line}" for line in report]
    header += [" *", f" * s1 taps carry {S1_BITS} fractional bits, hb taps {HB_BITS}; the hb centre tap",
               f" * is 1/2. FILTERS.md describes the cascade.", " *",
               " * SPDX-License-Identifier: GPL-3.0-or-later", " */", "#ifndef DSD_FILTERS_H",
               "#define DSD_FILTERS_H", "", "#include <stdint.h>", "",
               f"#define DSD_S1_BITS {S1_BITS}", f"#define DSD_HB_BITS {HB_BITS}", ""]
    (HERE / "dsd_filters.h").write_text("\n".join(header + lines + ["", "#endif", ""]))
    print("\n".join(report))


if __name__ == "__main__":
    main()
