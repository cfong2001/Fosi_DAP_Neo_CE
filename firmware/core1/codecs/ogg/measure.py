#!/usr/bin/env python3
"""SNR of the Opus and Vorbis decodes against ffmpeg's float decode.

    measure.py [--build build]

Run after `make check-host`. For every Opus and Vorbis vector it decodes the
input with ffmpeg to f32le (through the vector's ref_decoder when it names
one) and prints three figures over the samples whose reference stays within
full scale:

  s16      SNR of the harness output (build/out/host) against the harness
           reference, ffmpeg's s16 decode
  float    SNR of the harness output against ffmpeg's float decode
  ceiling  SNR of the float decode rounded to s16 against itself: the best
           any 16-bit output can reach on that signal

CE's Vorbis work (patches/vorbis_swap/corpus) measured full-precision Tremor
with round-to-nearest output within 0.01 to 0.21 dB of the ceiling.

SPDX-License-Identifier: GPL-3.0-or-later
"""
import argparse
import json
import math
import subprocess
import sys
from array import array
from pathlib import Path

HERE = Path(__file__).resolve().parent
CODECS = HERE.parent


def floats(path, decoder):
    # libopus decodes to s16 in ffmpeg unless asked for float.
    args = ["ffmpeg", "-v", "error", "-nostdin"] + (["-c:a", decoder, "-request_sample_fmt", "flt"] if decoder else []) + \
        ["-i", str(path), "-f", "f32le", "-"]
    out = array("f")
    out.frombytes(subprocess.run(args, capture_output=True, check=True).stdout)
    return out


def s16(path):
    out = array("h")
    out.frombytes(path.read_bytes())
    return out


def snr(ref, got, scale, keep):
    signal = noise = 0.0
    for i in keep:
        a = ref[i] * scale
        d = a - got[i]
        signal += a * a
        noise += d * d
    if noise == 0:
        return math.inf
    return 10 * math.log10(signal / noise) if signal else -math.inf


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--build", type=Path, default=Path("build"))
    args = parser.parse_args()
    vectors = json.loads((args.build / "vectors" / "manifest.json").read_text())["vectors"]
    decoders, links = {}, {}
    for codec in ("opus", "vorbis"):
        spec = json.loads((CODECS / codec / "vectors.json").read_text())
        for item in spec.get("base", []):
            decoders[item["name"]] = item.get("ref_decoder")
        for item in spec.get("edits", []):
            # A damaged page decodes differently in ffmpeg, which drops it.
            if item["edit"] in ("truncate", "chain"):
                decoders[item["name"]] = decoders.get(item["base"])
            # ffmpeg 6.1 misdecodes chained Vorbis: decode the links one by one.
            if item["edit"] == "chain":
                links[item["name"]] = item["bases"]
    print(f"{'vector':32} {'s16':>8} {'float':>8} {'ceiling':>8}  (dB)")
    for name, v in vectors.items():
        if v["decoder"] not in ("opus", "vorbis") or v["open"] != "OK" or name not in decoders:
            continue
        out = args.build / "out" / "host" / f"{name}.raw"
        if not out.exists():
            sys.exit(f"{out} is missing: run make check-host first")
        got, ref16 = s16(out), s16(args.build / "vectors" / f"{name}.ref")
        ref = array("f")
        for part in links.get(name, [name]):
            ref.extend(floats(args.build / "vectors" / vectors[part]["file"], decoders[name]))
        n = min(len(got), len(ref), len(ref16))
        keep = [i for i in range(n) if abs(ref[i]) <= 1.0]
        rounded = [max(-32768, min(32767, round(x * 32768))) for x in ref]
        print(f"{name:32} {snr(ref16, got, 1, keep):8.2f} {snr(ref, got, 32768, keep):8.2f} "
              f"{snr(ref, rounded, 32768, keep):8.2f}")


if __name__ == "__main__":
    main()
