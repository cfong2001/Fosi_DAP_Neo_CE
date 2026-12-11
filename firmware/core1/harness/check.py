#!/usr/bin/env python3
"""Run every scenario through the host harness or the emulated harness.

    check.py host --build build    ce_host output against the ffmpeg references
    check.py emu --build build     emulated core-1 output against ce_host output

A scenario is a list of inputs for one decoder, played back to back, with an
optional seek or storage error. Every vector is a scenario. Each codec's
vectors.json adds its "seeks", "gapless" and "io_errors" scenarios. Every
vector at a rate core 1 raises (raise_model.py) plays again with
CE_OPEN_RAISE, against its reference raised by the model; two of them seek
while raised, and two in the same format play gapless as one raised stream. Both
runs use the program that carries the decoder: build/<decoder>.elf when its
header lists the codec, else the first build/*.bin that does. The host run
gives ce_host that program's ring and arena sizes and checks each scenario
with three core-0 schedules (seeds), the last with the smallest rings the
ABI allows, and keeps the first seed's output. The emulated run uses that
seed and must match it byte for byte, with the same stream report.

Lossless codecs must match ffmpeg exactly. A vector with "min_snr_db" in
vectors.json passes against ffmpeg at that SNR or better, and so do the
scenarios that start with it unless a seek names its own "min_snr_db". The emulated run
must always match the host harness exactly.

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
import gen_vectors  # noqa: E402
import raise_model  # noqa: E402
HOST_SEEDS = (1, 2, 3)
RAISE = ["--open-flags", "2"]
# (vector, output frame of the seek, output frame it seeks to) while raised:
# core 1 restarts the filter from silence at the source frame the target
# falls in, at the target's phase.
RAISED_GAPLESS = ("l3_cbr64_24k_js", "l3_tags")
RAISED_SEEKS = (("flac_8k_s16_1ch", 3001, 20002), ("ape_same_22k05_s16_2ch_c3000", 5000, 9001))
MIN_LOAD_SECONDS = 0.2


def scenarios(vectors, vectors_dir, specs):
    """Return [(name, inputs, options, expected PCM, expected streams, SNR
    floor)]. The decoder and SNR floor come from the first input."""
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

    def floor(name):
        return vectors[name].get("min_snr_db")

    out = [(name, [name], [], ref(name), [stream(name)], floor(name)) for name in vectors]
    def raised(name, end="END"):
        v = stream(name, end)
        return {**v, "rate": raise_model.raised_rate(v["rate"]),
                "total_frames": raise_model.raised_frames(v["total_frames"], v["rate"])}

    def raise_ref(name, start=0, skip=0):
        v = vectors[name]
        return raise_model.raise_pcm(ref(name)[start * frame(name):], v["rate"], v["channels"], v["bits"], skip)

    def raised_floor(name):
        # Raising weights a lossy decoder's error by the filter's response:
        # 1 dB of slack on its floor.
        return None if floor(name) is None else floor(name) - 1

    for name, v in vectors.items():
        if v["open"] == "OK" and raise_model.factor(v["rate"]):
            out.append((f"raise_{name}", [name], RAISE, raise_ref(name), [raised(name)], raised_floor(name)))
    first, second = RAISED_GAPLESS
    v = vectors[first]
    out.append((f"raise_gapless_{first}_{second}", [first, second], RAISE,
                raise_model.raise_pcm(ref(first) + ref(second), v["rate"], v["channels"], v["bits"]),
                [raised(first), raised(second)], raised_floor(first)))
    for name, at, to in RAISED_SEEKS:
        up, down = raise_model.factor(vectors[name]["rate"])
        f = frame(name)
        expect = raise_ref(name)[:at * f] + raise_ref(name, to * down // up, to * down % up)
        out.append((f"raise_seek_{name}_{at}_{to}", [name], RAISE + ["--seek", f"{at}:{to}"], expect,
                    [raised(name)], raised_floor(name)))
    for _, spec in specs:
        for seek in spec.get("seeks", []):
            name, at, to = seek["vector"], seek["at"], seek["to"]
            f = frame(name)
            expect = ref(name)[:at * f] + ref(name)[to * f:]
            out.append((f"seek_{name}_{at}_{to}", [name], ["--seek", f"{at}:{to}"], expect, [stream(name)],
                        seek.get("min_snr_db", floor(name))))
        for gapless in spec.get("gapless", []):
            names = gapless["vectors"]
            out.append((gapless["name"], names, [], b"".join(ref(n) for n in names), [stream(n) for n in names],
                        floor(names[0])))
        for error in spec.get("io_errors", []):
            name = error["vector"]
            out.append((error["name"], [name], ["--io-error-at", str(error["at"])],
                        ref(name)[:error["frames"] * frame(name)], [stream(name, end="IO")], floor(name)))
    names = [scenario[0] for scenario in out]
    if len(set(names)) != len(names):
        raise SystemExit(f"scenario names repeat: {sorted({n for n in names if names.count(n) > 1})}")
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


def decoder_of(vectors, inputs):
    decoders = {vectors[n]["decoder"] for n in inputs}
    if len(decoders) != 1:
        raise SystemExit(f"scenario mixes decoders {decoders}")
    return decoders.pop()


def host_split(build, decoder, splits={}):
    """(input ring, PCM ring, arena) bytes of the program that carries decoder."""
    if decoder not in splits:
        import emu
        elf, image = program_for(build, decoder)
        header, sym = emu.check_image(image), emu.symbols(elf)[0]
        splits[decoder] = (header["in_ring_bytes"], header["out_ring_bytes"],
                           sym["__ce_arena_end"] - sym["__ce_arena_start"])
    return splits[decoder]


def run_host(build, vectors, vectors_dir, scenario_list, out_dir):
    from abi import ABI
    failures = exact_runs = 0
    for name, inputs, options, expect, streams, min_snr in scenario_list:
        paths = [str(vectors_dir / vectors[n]["file"]) for n in inputs]
        decoder = decoder_of(vectors, inputs)
        in_ring, out_ring, arena = host_split(build, decoder)
        problems = []
        for seed in HOST_SEEDS:
            raw = out_dir / (f"{name}.raw" if seed == HOST_SEEDS[0] else f"{name}.seed{seed}.raw")
            if seed == HOST_SEEDS[-1]:
                in_ring = out_ring = ABI["CE_RING_MIN"]
            result = subprocess.run([str(build / "host" / "ce_host"), "--codec", decoder, "--seed", str(seed),
                                     "--split", f"{in_ring}:{out_ring}:{arena}", *options, str(raw), *paths],
                                    capture_output=True, text=True)
            problem = None
            if result.returncode != 0:
                problem = result.stderr.strip() or f"exit {result.returncode}"
            else:
                report = json.loads(result.stdout)
                exact, snr, first = compare(expect, raw.read_bytes(), bits_of(streams))
                exact_runs += exact
                if report["streams"] != streams:
                    problem = f"streams {report['streams']} != {streams}"
                elif not exact and (min_snr is None or snr < min_snr):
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
    print(f"host: {total - failures}/{total} runs pass, {exact_runs} bit-exact against ffmpeg "
          f"({len(scenario_list)} scenarios x {len(HOST_SEEDS)} seeds)")
    return failures


def audio_seconds(streams):
    return sum(s["total_frames"] / s["rate"] for s in streams if s.get("end") == "END" and s["total_frames"])


def program_for(build, decoder):
    """(ELF, image) of the program that carries decoder: build/<decoder>.bin
    when its header lists the codec, else the first build/*.bin that does."""
    import emu
    from abi import ABI
    bit = 1 << ABI[f"CE_CODEC_{decoder.upper()}"]
    named = build / f"{decoder}.bin"
    for path in [named] * named.exists() + sorted(build.glob("*.bin")):
        image = path.read_bytes()
        if emu.check_image(image)["codec_mask"] & bit:
            return path.with_suffix(".elf"), image
    raise SystemExit(f"no program in {build} carries the {decoder} codec")


def run_emu(build, vectors, vectors_dir, scenario_list, host_dir, out_dir):
    import emu
    from abi import ABI
    failures = 0
    loads = []
    for name, inputs, options, _, streams, _ in scenario_list:
        decoder = decoder_of(vectors, inputs)
        elf, image = program_for(build, decoder)
        host_raw = host_dir / f"{name}.raw"
        host_report = json.loads((host_dir / f"{name}.json").read_text())
        raw = out_dir / f"{name}.raw"
        given = dict(zip(options[::2], options[1::2]))
        seek = tuple(int(v) for v in given["--seek"].split(":")) if "--seek" in given else None
        io_error_at = int(given["--io-error-at"]) if "--io-error-at" in given else None
        try:
            report = emu.play(elf, image, ABI[f"CE_CODEC_{decoder.upper()}"],
                              [str(vectors_dir / vectors[n]["file"]) for n in inputs], raw,
                              seed=HOST_SEEDS[0], seek=seek, io_error_at=io_error_at,
                              open_flags=int(given.get("--open-flags", "0"), 0))
        except emu.Failure as error:
            failures += 1
            print(f"FAIL {name}: {error}")
            continue
        (out_dir / f"{name}.json").write_text(json.dumps(report) + "\n")
        problem = None
        if report["streams"] != host_report["streams"]:
            problem = f"streams {report['streams']} != host {host_report['streams']}"
        elif raw.read_bytes() != host_raw.read_bytes():
            problem = "PCM differs from the host harness"
        if problem:
            failures += 1
            print(f"FAIL {name}: {problem}")
            continue
        seconds = audio_seconds(report["streams"])
        print(f"ok   {name}: {report['instructions']} instructions, stack {report['stack_used']}/"
              f"{report['stack_size']} bytes")
        if len(inputs) == 1 and not options and seconds >= MIN_LOAD_SECONDS:
            s = report["streams"][0]
            top, count = report["top_functions"][0]
            loads.append((name, s, (report["instructions"] - report["boot_instructions"]) / seconds,
                          top, count / report["instructions"]))
    print(f"emu: {len(scenario_list) - failures}/{len(scenario_list)} scenarios byte-identical to the host harness")
    print("\nEmulated (not measured) core-1 instructions per second of audio, boot excluded:")
    for name, s, per_second, top, share in sorted(loads, key=lambda item: item[2]):
        print(f"  {per_second / 1e6:6.3f} M/s  {s['rate']:>6} Hz {s['bits']}-bit {s['channels']} ch"
              f"  {name}  ({top} {share:.0%})")
    return failures


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("mode", choices=("host", "emu"))
    parser.add_argument("--build", type=Path, default=Path("build"))
    args = parser.parse_args()
    vectors_dir = args.build / "vectors"
    manifest = json.loads((vectors_dir / "manifest.json").read_text())
    scenario_list = scenarios(manifest["vectors"], vectors_dir, gen_vectors.specs())
    host_dir = args.build / "out" / "host"
    host_dir.mkdir(parents=True, exist_ok=True)
    if args.mode == "host":
        failures = run_host(args.build, manifest["vectors"], vectors_dir, scenario_list, host_dir)
    else:
        emu_dir = args.build / "out" / "emu"
        emu_dir.mkdir(parents=True, exist_ok=True)
        failures = run_emu(args.build, manifest["vectors"], vectors_dir, scenario_list, host_dir, emu_dir)
    sys.exit(1 if failures else 0)


if __name__ == "__main__":
    main()
