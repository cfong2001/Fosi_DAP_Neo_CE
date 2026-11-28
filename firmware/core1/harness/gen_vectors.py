#!/usr/bin/env python3
"""Generate the WAV test vectors and their ffmpeg references from vectors.json.

    gen_vectors.py --out build/vectors

Writes each input file (NAME.wav unless the entry names another ffmpeg
"format"), NAME.ref (the expected PCM, s16le or s24le) and manifest.json
(file, core-1 decoder, PCM format, expected status, optional SNR floor and
SHA-256 of every file, plus the ffmpeg version). Generated files stay out of
git. vectors.json pins them.

SPDX-License-Identifier: GPL-3.0-or-later
"""
import argparse
import hashlib
import json
import struct
import subprocess
from pathlib import Path

HERE = Path(__file__).resolve().parent
BITS = {"pcm_s16le": 16, "pcm_s24le": 24}


def ffmpeg(*args):
    subprocess.run(["ffmpeg", "-v", "error", "-nostdin", "-y", *args], check=True)


def render(spec, path):
    """Render an aevalsrc expression with an exact frame count."""
    source = f"aevalsrc=exprs='{spec['expr']}':s={spec['rate']}"
    ffmpeg("-f", "lavfi", "-i", source, "-af", f"atrim=end_sample={spec['frames']}",
           "-c:a", spec["codec"], "-bitexact", "-f", spec.get("format", "wav"), str(path))


def reference(wav, ref, bits):
    raw = f"s{bits}le"
    ffmpeg("-i", str(wav), "-f", raw, "-c:a", f"pcm_{raw}", str(ref))


def chunks(data):
    """Split a RIFF WAVE file into [(id, payload)]."""
    assert data[:4] == b"RIFF" and data[8:12] == b"WAVE"
    out, at = [], 12
    while at + 8 <= len(data):
        cid, size = data[at:at + 4], struct.unpack_from("<I", data, at + 4)[0]
        out.append((cid, data[at + 8:at + 8 + size]))
        at += 8 + size + (size & 1)
    return out


def riff(parts, riff_size=None):
    body = b"WAVE"
    for cid, payload in parts:
        body += cid + struct.pack("<I", len(payload)) + payload + b"\0" * (len(payload) & 1)
    return b"RIFF" + struct.pack("<I", len(body) if riff_size is None else riff_size) + body


def part(parts, cid):
    return next(payload for c, payload in parts if c == cid)


def extensible(fmt):
    tag, channels, rate, byte_rate, align, bits = struct.unpack_from("<HHIIHH", fmt)
    guid = bytes.fromhex("0100000000001000800000aa00389b71")
    mask = 0x4 if channels == 1 else 0x3
    return struct.pack("<HHIIHHHHI", 0xFFFE, channels, rate, byte_rate, align, bits, 22, bits, mask) + guid


def edit(name, base_wav, base_ref):
    """Return (wav bytes, expected PCM bytes) for an edit of a base vector."""
    parts = chunks(base_wav) if base_wav else []
    fmt = part(parts, b"fmt ") if parts else b""
    data = part(parts, b"data") if parts else b""
    others = [p for p in parts if p[0] not in (b"fmt ", b"data")]
    if name == "junk_odd_chunk":
        return riff([(b"fmt ", fmt), (b"junk", b"abc"), *others, (b"data", data)]), base_ref
    if name == "fmt_after_data":
        return riff([(b"data", data), *others, (b"fmt ", fmt)]), base_ref
    if name == "trailing_chunk":
        return riff([(b"fmt ", fmt), (b"data", data), (b"LIST", b"INFOISFT\x05\0\0\0test\0")]), base_ref
    if name == "streaming_size":
        wav = bytearray(riff([(b"fmt ", fmt), (b"data", data)], riff_size=0xFFFFFFFF))
        struct.pack_into("<I", wav, wav.index(b"data") + 4, 0xFFFFFFFF)
        return bytes(wav), base_ref
    if name == "truncated":
        align = struct.unpack_from("<H", fmt, 12)[0]
        keep = 1000 * align + 5
        wav = riff([(b"fmt ", fmt), (b"data", data)])
        return wav[:wav.index(b"data") + 8 + keep], base_ref[:1000 * align]
    if name == "extensible":
        return riff([(b"fmt ", extensible(fmt)), (b"data", data)]), base_ref
    if name == "empty_data":
        return riff([(b"fmt ", fmt), (b"data", b"")]), b""
    if name == "no_data":
        return riff([(b"fmt ", fmt)]), b""
    if name == "short_fmt":
        return riff([(b"fmt ", fmt[:14]), (b"data", data)]), b""
    if name == "not_riff":
        return hashlib.sha256(b"not riff").digest() * 32, b""
    if name == "empty_file":
        return b"", b""
    raise SystemExit(f"unknown edit {name}")


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    spec = json.loads((HERE / "vectors.json").read_text())
    out = args.out
    out.mkdir(parents=True, exist_ok=True)
    manifest = {"ffmpeg": subprocess.run(["ffmpeg", "-version"], capture_output=True, text=True,
                                         check=True).stdout.splitlines()[0], "vectors": {}}

    def record(item, data, ref, fmt, open_status="OK"):
        name = item["name"]
        entry = {"file": f"{name}.{item.get('format', 'wav')}", "decoder": item.get("decoder", "wav"),
                 "open": open_status, "sha256": sha256(data), "ref_sha256": sha256(ref), **fmt}
        if "min_snr_db" in item:
            entry["min_snr_db"] = item["min_snr_db"]
        (out / entry["file"]).write_bytes(data)
        (out / f"{name}.ref").write_bytes(ref)
        manifest["vectors"][name] = entry

    bases = {}
    for base in spec["base"]:
        wav, ref = out / f"{base['name']}.{base.get('format', 'wav')}", out / f"{base['name']}.ref"
        render(base, wav)
        bits = base.get("bits") or BITS[base["codec"]]
        reference(wav, ref, bits)
        channels = base["expr"].count("|") + 1
        fmt = {"rate": base["rate"], "channels": channels, "bits": bits, "frames": base["frames"]}
        if len(ref.read_bytes()) != base["frames"] * channels * bits // 8:
            raise SystemExit(f"{base['name']}: ffmpeg wrote {len(ref.read_bytes())} reference bytes")
        bases[base["name"]] = (wav.read_bytes(), ref.read_bytes(), fmt)
        record(base, *bases[base["name"]])
    for item in spec["edits"]:
        base_wav, base_ref, fmt = bases[item["base"]]
        wav, ref = edit(item["edit"], base_wav, base_ref)
        frame = fmt["channels"] * fmt["bits"] // 8
        record(item, wav, ref, {**fmt, "frames": len(ref) // frame})
    for item in spec["invalid"]:
        if "expr" in item:
            path = out / f"{item['name']}.{item.get('format', 'wav')}"
            render(item, path)
            data = path.read_bytes()
        else:
            data, _ = edit(item["edit"], bases[item["base"]][0] if "base" in item else b"", b"")
        record(item, data, b"", {}, item["open"])
    (out / "manifest.json").write_text(json.dumps(manifest, indent=1) + "\n")
    print(f"{len(manifest['vectors'])} vectors in {out} ({manifest['ffmpeg']})")


if __name__ == "__main__":
    main()
