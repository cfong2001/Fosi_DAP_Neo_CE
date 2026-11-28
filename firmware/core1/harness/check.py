#!/usr/bin/env python3
"""Run every scenario through the host harness.

    check.py host --build build    ce_host output against the ffmpeg references

A scenario is a list of inputs played back to back, with an optional seek
or storage error. The host run checks each scenario with three core-0
schedules (seeds) and keeps the first seed's output.

Lossless codecs must match exactly. compare() also reports the SNR so that
lossy codecs can set a floor in dB instead.

SPDX-License-Identifier: GPL-3.0-or-later
"""
import argparse
import json
import math
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
HOST_SEEDS = (1, 2, 3)


def scenarios(vectors, vectors_dir):
    """Return [(name, inputs, options, expected PCM, expected streams)]."""
    refs = {}

    def ref(name):
        if name not in refs:
            refs[name] = (vectors_dir / f"{name}.ref").read_bytes()
        return refs[name]

    def stream(name, end="END"):
        v = vectors[name]
        if v["open"] != "OK":
            return {"open": v["open"]}
        return {"open": "OK", "end": end, "rate": v["rate"], "channels": v["channels"], "bits": v["bits"],
                "total_frames": v["frames"]}

    def frame(name):
        return vectors[name]["channels"] * vectors[name]["bits"] // 8

    out = [(name, [name], [], ref(name), [stream(name)]) for name in vectors]
    for name, at, to in (("sine_44k1_s16_2ch", 1000, 30000), ("noise_96k_s24_2ch", 20000, 100),
                         ("sweep_48k_s16_2ch", 5000, 72000), ("odd_48k_s24_1ch", 12000, 0),
                         ("sweep_192k_s24_2ch", 47999, 47998)):
        f = frame(name)
        expect = ref(name)[:at * f] + ref(name)[to * f:]
        out.append((f"seek_{name}_{at}_{to}", [name], ["--seek", f"{at}:{to}"], expect, [stream(name)]))
    for label, names in (("gapless_same_format", ["sine_44k1_s16_2ch", "junk_odd_chunk", "streaming_size"]),
                         ("gapless_mixed", ["one_frame_44k1_s16_2ch", "empty_data", "bad_u8", "odd_48k_s24_1ch",
                                            "bad_empty_file", "square_44k1_s24_2ch"])):
        out.append((label, names, [], b"".join(ref(n) for n in names), [stream(n) for n in names]))
    name, error_at = "sweep_48k_s16_2ch", 100001
    data_start = (vectors_dir / f"{name}.wav").read_bytes().index(b"data") + 8
    played = (error_at - data_start) // frame(name) * frame(name)
    out.append(("io_error", [name], ["--io-error-at", str(error_at)], ref(name)[:played],
                [stream(name, end="IO")]))
    return out


def compare(expected, got, bits):
    """Return (exact, snr_db, first differing byte or None)."""
    if expected == got:
        return True, math.inf, None
    first = next((i for i, (a, b) in enumerate(zip(expected, got)) if a != b), min(len(expected), len(got)))
    width = bits // 8
    count = min(len(expected), len(got)) // width
    signal = noise = 0
    for i in range(count):
        a = int.from_bytes(expected[i * width:(i + 1) * width], "little", signed=True)
        b = int.from_bytes(got[i * width:(i + 1) * width], "little", signed=True)
        signal += a * a
        noise += (a - b) ** 2
    missing = abs(len(expected) - len(got)) // width
    noise += missing * (1 << (2 * bits - 2))
    snr = math.inf if noise == 0 else 10 * math.log10(signal / noise) if signal else -math.inf
    return False, snr, first


def bits_of(streams):
    return next((s["bits"] for s in streams if "bits" in s), 16)


def run_host(build, vectors_dir, scenario_list, out_dir):
    failures = 0
    for name, inputs, options, expect, streams in scenario_list:
        paths = [str(vectors_dir / f"{n}.wav") for n in inputs]
        problems = []
        for seed in HOST_SEEDS:
            raw = out_dir / (f"{name}.raw" if seed == HOST_SEEDS[0] else f"{name}.seed{seed}.raw")
            result = subprocess.run([str(build / "host" / "ce_host"), "--seed", str(seed), *options, str(raw), *paths],
                                    capture_output=True, text=True)
            problem = None
            if result.returncode != 0:
                problem = result.stderr.strip() or f"exit {result.returncode}"
            else:
                report = json.loads(result.stdout)
                exact, snr, first = compare(expect, raw.read_bytes(), bits_of(streams))
                if report["streams"] != streams:
                    problem = f"streams {report['streams']} != {streams}"
                elif not exact:
                    problem = f"PCM differs at byte {first}, SNR {snr:.1f} dB"
                if seed == HOST_SEEDS[0]:
                    (out_dir / f"{name}.json").write_text(result.stdout)
                else:
                    raw.unlink()
            if problem:
                problems.append(f"seed {seed}: {problem}")
        failures += len(problems)
        print("\n".join(f"FAIL {name} {p}" for p in problems) if problems else f"ok   {name}")
    total = len(scenario_list) * len(HOST_SEEDS)
    print(f"host: {total - failures}/{total} runs bit-exact ({len(scenario_list)} scenarios x {len(HOST_SEEDS)} seeds)")
    return failures


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("mode", choices=("host",))
    parser.add_argument("--build", type=Path, default=Path("build"))
    args = parser.parse_args()
    vectors_dir = args.build / "vectors"
    manifest = json.loads((vectors_dir / "manifest.json").read_text())
    scenario_list = scenarios(manifest["vectors"], vectors_dir)
    host_dir = args.build / "out" / "host"
    host_dir.mkdir(parents=True, exist_ok=True)
    failures = run_host(args.build, vectors_dir, scenario_list, host_dir)
    sys.exit(1 if failures else 0)


if __name__ == "__main__":
    main()
