#!/usr/bin/env python3
"""List core1/harness/check.py's scenarios and vectors for the Rust oracle.

    scenarios.py BUILD

One tab-separated line each:

    scenario NAME DECODER SEEK IO_ERROR_AT INPUTS STREAMS EMU_RAW
    vector   NAME DECODER OPEN FILE

SEEK is AT:TO and IO_ERROR_AT an offset, or "-". INPUTS are files joined by
",". STREAMS is emu.py's stream report from BUILD/out/emu/NAME.json, each
stream OPEN/END/RATE/CHANNELS/BITS/TOTAL_FRAMES or just OPEN, joined by ",".
EMU_RAW is emu.py's PCM. Run `make check` in firmware/core1 first.

SPDX-License-Identifier: GPL-3.0-or-later
"""
import json
import sys
from pathlib import Path

HARNESS = Path(__file__).resolve().parents[3] / "core1" / "harness"
sys.path.insert(0, str(HARNESS))
import check  # noqa: E402
import gen_vectors  # noqa: E402


def stream_text(s):
    if s["open"] != "OK":
        return s["open"]
    return "/".join(str(s[k]) for k in ("open", "end", "rate", "channels", "bits", "total_frames"))


def main():
    build = Path(sys.argv[1]).resolve()
    vectors_dir = build / "vectors"
    vectors = json.loads((vectors_dir / "manifest.json").read_text())["vectors"]
    for name, v in vectors.items():
        print("\t".join(["vector", name, v["decoder"], v["open"], str(vectors_dir / v["file"])]))
    for name, inputs, options, _, _, _ in check.scenarios(vectors, vectors_dir, gen_vectors.specs()):
        emu = build / "out" / "emu"
        report = json.loads((emu / f"{name}.json").read_text())
        seek = options[1] if "--seek" in options else "-"
        io_error_at = options[1] if "--io-error-at" in options else "-"
        files = ",".join(str(vectors_dir / vectors[n]["file"]) for n in inputs)
        streams = ",".join(stream_text(s) for s in report["streams"])
        print("\t".join(["scenario", name, check.decoder_of(vectors, inputs), seek, io_error_at, files,
                         streams, str(emu / f"{name}.raw")]))


if __name__ == "__main__":
    main()
