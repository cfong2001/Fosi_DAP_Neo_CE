#!/usr/bin/env python3
"""Generate every codec's test vectors and their references.

    gen_vectors.py --out build/vectors

Reads codecs/<name>/vectors.json for every codec that has one. Writes each
input file (NAME.wav unless the entry names another ffmpeg "format"),
NAME.ref (the expected PCM, s16le or s24le) and manifest.json (file, core-1
decoder, PCM format, expected status, optional SNR floor and SHA-256 of
every file, plus the ffmpeg version). Generated files stay out of git.
vectors.json pins them.

A vectors.json has three lists. Each "base" entry is a signal with an exact
frame count. Each "edit" entry derives a file from a base. Each "invalid"
entry must fail OPEN with the named status. By default a base is rendered
by ffmpeg from an aevalsrc expression with -bitexact, and its reference is
ffmpeg's own decode. A codec that needs more (its own encoder, edits of
its container) ships codecs/<name>/gen_vectors.py with

    make(kind, item, ctx) -> (input bytes, expected PCM bytes)

called for every entry, kind being "base", "edit" or "invalid". ctx is a
Context: ctx.default(kind, item) does the ffmpeg default, ctx.base(name)
returns an earlier base as (input, reference, format), and ctx.render,
ctx.reference, ctx.ffmpeg, ctx.out and ctx.build help build the rest.

SPDX-License-Identifier: GPL-3.0-or-later
"""
import argparse
import hashlib
import importlib.util
import json
import subprocess
from pathlib import Path

HERE = Path(__file__).resolve().parent
CODECS = HERE.parent / "codecs"
BITS = {"pcm_s16le": 16, "pcm_s24le": 24}


def specs(codecs=CODECS):
    """[(codec name, its vectors.json)] for every codec that has one, by name."""
    return [(path.parent.name, json.loads(path.read_text())) for path in sorted(codecs.glob("*/vectors.json"))]


def ffmpeg(*args):
    subprocess.run(["ffmpeg", "-v", "error", "-nostdin", "-y", *args], check=True)


def bits_of(item):
    return item.get("bits") or BITS[item["codec"]]


def channels_of(item):
    """The decoded channels: the signal's, unless the entry names them (a mono
    HE-AAC signal decodes to stereo)."""
    return item.get("channels", item["expr"].count("|") + 1)


def sha256(data):
    return hashlib.sha256(data).hexdigest()


class Context:
    """What a codec's make() gets: its vectors so far and the ffmpeg helpers."""

    def __init__(self, codec, out):
        self.codec, self.out, self.build = codec, out, out.parent
        self.bases = {}
        self.ffmpeg = ffmpeg

    def path(self, item):
        return self.out / f"{item['name']}.{item.get('format', 'wav')}"

    def render(self, item, path=None):
        """Render an aevalsrc expression with an exact frame count through the
        entry's ffmpeg encoder ("codec") and muxer ("format"). Returns the file."""
        path = path or self.path(item)
        source = f"aevalsrc=exprs='{item['expr']}':s={item['rate']}"
        ffmpeg("-f", "lavfi", "-i", source, "-af", f"atrim=end_sample={item['frames']}",
               "-c:a", item["codec"], "-bitexact", "-f", item.get("format", "wav"), str(path))
        return path.read_bytes()

    def reference(self, item, path=None):
        """ffmpeg's decode of the input file at the entry's reference depth."""
        raw = f"s{bits_of(item)}le"
        ref = self.out / f"{item['name']}.ref"
        ffmpeg("-i", str(path or self.path(item)), "-f", raw, "-c:a", f"pcm_{raw}", str(ref))
        return ref.read_bytes()

    def base(self, name):
        if name not in self.bases:
            raise SystemExit(f"{self.codec}: no base vector {name}")
        return self.bases[name]

    def default(self, kind, item):
        if "edit" in item:
            raise SystemExit(f"{self.codec}: {item['name']} is an edit; codecs/{self.codec}/gen_vectors.py "
                             "must make it")
        data = self.render(item)
        return data, self.reference(item) if kind == "base" else b""


def maker(codec):
    """The codec's make(), or the ffmpeg default."""
    path = CODECS / codec / "gen_vectors.py"
    if not path.exists():
        return lambda kind, item, ctx: ctx.default(kind, item)
    spec = importlib.util.spec_from_file_location(f"gen_vectors_{codec}", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module.make


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    out = args.out
    out.mkdir(parents=True, exist_ok=True)
    manifest = {"ffmpeg": subprocess.run(["ffmpeg", "-version"], capture_output=True, text=True,
                                         check=True).stdout.splitlines()[0], "vectors": {}}

    def record(codec, item, data, ref, fmt, open_status="OK"):
        name = item["name"]
        if name in manifest["vectors"]:
            raise SystemExit(f"{codec}: vector {name} is already defined by codec "
                             f"{manifest['vectors'][name]['decoder']}")
        entry = {"file": f"{name}.{item.get('format', 'wav')}", "decoder": item.get("decoder", codec),
                 "open": open_status, "sha256": sha256(data), "ref_sha256": sha256(ref), **fmt}
        if "min_snr_db" in item:
            entry["min_snr_db"] = item["min_snr_db"]
        (out / entry["file"]).write_bytes(data)
        (out / f"{name}.ref").write_bytes(ref)
        manifest["vectors"][name] = entry

    for codec, spec in specs():
        make, ctx = maker(codec), Context(codec, out)
        for base in spec.get("base", []):
            data, ref = make("base", base, ctx)
            channels, bits = channels_of(base), bits_of(base)
            fmt = {"rate": base["rate"], "channels": channels, "bits": bits, "frames": base["frames"]}
            if len(ref) != base["frames"] * channels * bits // 8:
                raise SystemExit(f"{base['name']}: the reference holds {len(ref)} bytes, "
                                 f"not {base['frames']} frames")
            ctx.bases[base["name"]] = (data, ref, fmt)
            record(codec, base, data, ref, fmt)
        for item in spec.get("edits", []):
            data, ref = make("edit", item, ctx)
            fmt = ctx.base(item["base"])[2]
            frame = fmt["channels"] * fmt["bits"] // 8
            record(codec, item, data, ref, {**fmt, "frames": len(ref) // frame})
        for item in spec.get("invalid", []):
            data, _ = make("invalid", item, ctx)
            record(codec, item, data, b"", {}, item["open"])
    (out / "manifest.json").write_text(json.dumps(manifest, indent=1) + "\n")
    print(f"{len(manifest['vectors'])} vectors in {out} ({manifest['ffmpeg']})")


if __name__ == "__main__":
    main()
