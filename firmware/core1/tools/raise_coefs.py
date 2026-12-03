#!/usr/bin/env python3
"""Write runtime/raise_coefs.h: the polyphase filters runtime/raise.c raises
a stream's rate with.

Each filter is a Kaiser-windowed sinc, `up` phases of `taps` taps, cut off
(-6 dB) at `cut` times the input's rate, just under its Nyquist frequency,
so the images above it are 80 dB down from 0.55 times the input's rate.
Every phase is scaled to sum to exactly 2^30, so a constant input gives the
same constant at every output, and its taps are stored newest sample last,
as raise.c's window holds them.

    python3 tools/raise_coefs.py            write the header
    python3 tools/raise_coefs.py --check    fail unless the header matches

SPDX-License-Identifier: GPL-3.0-or-later
"""
import math
import sys
from pathlib import Path

HEADER = Path(__file__).resolve().parent.parent / "runtime" / "raise_coefs.h"
ONE = 1 << 30
# Stopband attenuation the window aims at, in dB (Kaiser's formula for beta).
ATTENUATION_DB = 80
# (up, taps per phase, cut-off over the input rate): 2 for 16, 22.05 and
# 24 kHz, 3 for 64 and 128 kHz, 4 for 8, 11.025 and 12 kHz.
FILTERS = ((2, 48, 0.46), (3, 32, 0.45), (4, 40, 0.46))


def bessel_i0(x):
    term, total, k = 1.0, 1.0, 1
    while term > 1e-17 * total:
        term *= (x / (2 * k)) ** 2
        total += term
        k += 1
    return total


def prototype(up, taps, cut):
    n = up * taps
    beta = 0.1102 * (ATTENUATION_DB - 8.7)
    centre = (n - 1) / 2
    h = []
    for i in range(n):
        t = (i - centre) / up * 2 * cut
        sinc = 1.0 if t == 0 else math.sin(math.pi * t) / (math.pi * t)
        r = (i - centre) / centre
        h.append(sinc * bessel_i0(beta * math.sqrt(max(0.0, 1 - r * r))) / bessel_i0(beta))
    return h


def phases(up, taps, cut):
    """Phase p, tap j: the weight of x[n - taps + 1 + j] in output n*up + p."""
    h = prototype(up, taps, cut)
    out = []
    for p in range(up):
        real = [h[(taps - 1 - j) * up + p] for j in range(taps)]
        scale = ONE / sum(real)
        q = [round(c * scale) for c in real]
        # Put the rounding error on the largest tap, so the phase sums to ONE.
        big = max(range(taps), key=lambda j: abs(q[j]))
        q[big] += ONE - sum(q)
        out.append(q)
    return out


def render():
    lines = [
        "/*",
        " * raise_coefs.h: written by tools/raise_coefs.py; do not edit.",
        f" * Kaiser-windowed sincs ({ATTENUATION_DB} dB), Q30, each phase summing to 2^30,",
        " * newest sample last.",
        " *",
        " * SPDX-License-Identifier: GPL-3.0-or-later",
        " */",
        "#ifndef CE_RAISE_COEFS_H",
        "#define CE_RAISE_COEFS_H",
        "",
        "#include <stdint.h>",
        "",
    ]
    for up, taps, cut in FILTERS:
        lines.append(f"#define CE_RAISE_TAPS_{up} {taps}")
        lines.append(f"static const int32_t ce_raise_coefs_{up}[{up}][{taps}] = {{")
        for phase in phases(up, taps, cut):
            lines.append("\t{")
            for k in range(0, taps, 6):
                lines.append("\t\t" + " ".join(f"{c}," for c in phase[k:k + 6]))
            lines.append("\t},")
        lines.append("};")
        lines.append("")
    lines.append("#endif /* CE_RAISE_COEFS_H */")
    return "\n".join(lines) + "\n"


def main():
    text = render()
    if sys.argv[1:] == ["--check"]:
        if HEADER.read_text() != text:
            sys.exit(f"{HEADER} is stale: run tools/raise_coefs.py")
        return
    HEADER.write_text(text)


if __name__ == "__main__":
    main()
