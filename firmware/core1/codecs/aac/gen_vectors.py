"""AAC vectors: ffmpeg's aac encoder in MP4, fdk-aac's aac-enc for HE-AAC,
and edits of those files.

harness/gen_vectors.py calls make() for every entry of vectors.json. The
rendering, references and container edits are codecs/mp4demux/mp4edit.py,
which the ALAC vectors share. ffmpeg's encoder primes 1024 samples and its
edit list names them. An entry with "encoder": "fdk-aac" is encoded by
aac-enc (codec.mk builds it) to ADTS with object type "aot", remuxed by
ffmpeg into MP4 with implicit SBR signalling, and given an edit list that
trims "delay" samples of priming.

SPDX-License-Identifier: GPL-3.0-or-later
"""
import importlib.util
import subprocess
from pathlib import Path

HERE = Path(__file__).resolve().parent
_spec = importlib.util.spec_from_file_location("mp4edit", HERE.parent / "mp4demux" / "mp4edit.py")
mp4edit = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(mp4edit)

VECTORS = mp4edit.Vectors(HERE / "vectors.json", packet_frames=1024, delay=1024)


RATES = [96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000]


def explicit_sbr(asc):
    """The AudioSpecificConfig with object type 5 (SBR) in place of LC."""
    return bytes([5 << 3 | asc[0] & 7]) + asc[1:]


def bits_to_bytes(fields):
    """Pack (value, width) fields MSB first, zero-padded to a byte."""
    value = width = 0
    for v, w in fields:
        value, width = value << w | v, width + w
    pad = -width % 8
    return (value << pad).to_bytes((width + pad) // 8, "big")


def he_config(item, signal):
    """The AudioSpecificConfig of an fdk-aac HE-AAC entry, signalled
    "explicit" (object type 5 or 29 around the LC core) or "sync_extension"
    (an LC config followed by the SBR and, for PS, the PS sync extension)."""
    core, out = RATES.index(item["rate"] // 2), RATES.index(item["rate"])
    channels = 1 if item["aot"] == 29 else item["expr"].count("|") + 1
    lc = [(2, 5), (core, 4), (channels, 4), (0, 3)]
    if signal == "explicit":
        return bits_to_bytes([(item["aot"], 5), (core, 4), (channels, 4), (out, 4)] + lc[:1] + lc[3:])
    ps = [(0x548, 11), (1, 1)] if item["aot"] == 29 else []
    return bits_to_bytes(lc + [(0x2B7, 11), (5, 5), (1, 1), (out, 4)] + ps)


def two_elements(packet):
    """An AAC frame with its elements twice: the bits before ID_END (111),
    the frame's last set bits, then the same again and ID_END."""
    bits = "".join(f"{b:08b}" for b in packet)
    end = bits.rindex("1") - 2
    if bits[end:end + 3] != "111":
        raise SystemExit("two_elements: no ID_END")
    doubled = bits[:end] * 2 + "111"
    doubled += "0" * (-len(doubled) % 8)
    return int(doubled, 2).to_bytes(len(doubled) // 8, "big")


def fdk_render(item, ctx):
    """Encode the entry with aac-enc, remux to MP4 and trim the priming."""
    name, wav, adts = item["name"], ctx.out / f"{item['name']}.src.wav", ctx.out / f"{item['name']}.adts"
    source = f"aevalsrc=exprs='{item['expr']}':s={item['rate']}"
    ctx.ffmpeg("-f", "lavfi", "-i", source, "-af", f"atrim=end_sample={item['frames']}", "-c:a", "pcm_s16le",
               "-bitexact", str(wav))
    subprocess.run([str(ctx.build / "fdk-aac" / "aac-enc"), "-t", str(item["aot"]), "-r", str(item["bitrate"]),
                    str(wav), str(adts)], check=True, capture_output=True)
    path = ctx.path(item)
    ctx.ffmpeg("-i", str(adts), "-c:a", "copy", "-bitexact", "-f", "mp4", str(path))
    data = mp4edit.set_edits(path.read_bytes(), [(item["frames"], item["delay"])], movie_timescale=item["rate"])
    wav.unlink()
    adts.unlink()
    return data


def reference_of(ctx, item, data, channels):
    path = ctx.path(item)
    path.write_bytes(data)
    return mp4edit.reference(ctx, item, path, channels * 2)


def make(kind, item, ctx):
    """Return (input bytes, expected PCM bytes) for one vectors.json entry."""
    if item.get("encoder") == "fdk-aac":
        data = fdk_render(item, ctx)
        return data, reference_of(ctx, item, data, item.get("channels", item["expr"].count("|") + 1))
    if item.get("edit") in ("explicit", "sync_extension"):
        base = next(b for b in VECTORS.spec["base"] if b["name"] == item["base"])
        data, _, fmt = ctx.base(item["base"])
        data = mp4edit.set_config(data, he_config(base, item["edit"]))
        return data, reference_of(ctx, item, data, fmt["channels"])
    if item.get("edit") == "two_elements":
        data = ctx.base(item["base"])[0]
        return mp4edit.replace_packets(data, [two_elements(p) for p in mp4edit.packets(data)]), b""
    if item.get("edit") == "he_aac":
        data = ctx.base(item["base"])[0]
        at, length = mp4edit.esds_config(data)
        return data[:at] + explicit_sbr(data[at:at + length]) + data[at + length:], b""
    return VECTORS.make(kind, item, ctx)
