"""Vector making shared by the Opus and Vorbis generators.

A base entry renders its aevalsrc signal with the entry's ffmpeg encoder,
extra encoder and muxer arguments ("args") and muxer ("format"); its
reference is ffmpeg's own decode at 16 bits, through the decoder
"ref_decoder" names when it names one, and cut to `frames` when "trim_ref"
says that ffmpeg does not trim the stream's end itself. An edit entry changes the Ogg
container of one or more bases (oggpages.py), and its reference is derived
from theirs:

  damage_body    page `page` gets a junk body: its CRC fails and it is
                 dropped. The vector's signal is silent there, so the
                 decoder's concealment (silence, or Opus loss concealment)
                 matches the undamaged reference.
  damage_header  page `page` gets a broken capture pattern and segment count,
                 so the reader resyncs on the next capture pattern.
  truncate       the file is cut inside its page `page`: the stream ends at
                 the granule of the page before, and so does the reference.
  chain          the bases ("bases") one after another as a chained stream,
                 each link with its own serial number; the reference is the
                 links' references in order.

An invalid entry is either a rendered base that the codec must refuse
("expr" with an encoder) or an edit: not_ogg, empty, or set_byte (rewrite
byte `byte` of the body of page `page`, 0 by default, of the base, keeping
the CRC valid).

SPDX-License-Identifier: GPL-3.0-or-later
"""
import hashlib
import struct
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import oggpages  # noqa: E402


def render(ctx, item, path):
    source = f"aevalsrc=exprs='{item['expr']}':s={item['rate']}"
    if "layout" in item:
        source += f":c={item['layout']}"
    ctx.ffmpeg("-f", "lavfi", "-i", source, "-af", f"atrim=end_sample={item['frames']}",
               "-c:a", item["codec"], *item.get("args", []), "-bitexact", "-f", item["format"], str(path))
    return path.read_bytes()


def reference(ctx, item, path):
    """ffmpeg's s16 decode, with the decoder the entry names (its default
    decoder when it names none)."""
    if "ref_decoder" not in item:
        return ctx.reference(item, path)
    ref = ctx.out / f"{item['name']}.ref"
    ctx.ffmpeg("-c:a", item["ref_decoder"], "-i", str(path), "-f", "s16le", "-c:a", "pcm_s16le", str(ref))
    return ref.read_bytes()


def frame_bytes(base_fmt):
    return base_fmt["channels"] * base_fmt["bits"] // 8


def pre_skip(data):
    """Opus pre-skip from OpusHead, 0 for other streams."""
    first = oggpages.pages(data)[0].body
    return struct.unpack_from("<H", first, 10)[0] if first[:8] == b"OpusHead" else 0


def edit(ctx, item):
    kind = item["edit"]
    if kind == "chain":
        links, refs = [], []
        for i, name in enumerate(item["bases"]):
            data, ref, _ = ctx.base(name)
            links.append(oggpages.with_serial(data, 0x10000 * (i + 1) + 0x0CE1))
            refs.append(ref)
        return b"".join(links), b"".join(refs)
    data, ref, fmt = ctx.base(item["base"])
    pages = oggpages.pages(data)
    if kind == "damage_body":
        return oggpages.damage_body(data, item["page"]), ref
    if kind == "damage_header":
        return oggpages.damage_header(data, item["page"]), ref
    if kind == "truncate":
        page = pages[item["page"]]
        cut = page.offset + (27 + len(page.lace) + len(page.body)) // 2
        frames = pages[item["page"] - 1].granule - pre_skip(data)
        return data[:cut], ref[:frames * frame_bytes(fmt)]
    raise SystemExit(f"unknown edit {kind}")


def invalid(ctx, item):
    kind = item.get("edit")
    if kind is None:
        return render(ctx, item, ctx.path(item))
    if kind == "not_ogg":
        return hashlib.sha256(b"not ogg").digest() * 64
    if kind == "empty":
        return b""
    if kind == "set_byte":
        pages = oggpages.pages(ctx.base(item["base"])[0])
        page = pages[item.get("page", 0)]
        body = bytearray(page.body)
        body[item["byte"]] = item["value"]
        page.body = bytes(body)
        return oggpages.join(pages)
    raise SystemExit(f"unknown invalid edit {kind}")


def make(kind, item, ctx):
    if kind == "base":
        data = render(ctx, item, ctx.path(item))
        ref = reference(ctx, item, ctx.path(item))
        if item.get("trim_ref"):
            ref = ref[:item["frames"] * (item["expr"].count("|") + 1) * 2]
        return data, ref
    if kind == "edit":
        return edit(ctx, item)
    return invalid(ctx, item), b""
