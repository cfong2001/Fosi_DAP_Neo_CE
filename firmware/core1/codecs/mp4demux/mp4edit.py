"""MP4 rendering and box edits for the AAC and ALAC vectors.

codecs/aac/gen_vectors.py and codecs/alac/gen_vectors.py load this file.
A file is a list of [type, body] boxes; a container's body is its list of
children and a meta box's body is (version and flags, children). Edits
rebuild the file and keep every chunk offset pointing at its packet.

SPDX-License-Identifier: GPL-3.0-or-later
"""
import hashlib
import json
import struct
import subprocess

CONTAINERS = {b"moov", b"trak", b"mdia", b"minf", b"stbl", b"edts", b"udta", b"ilst", b"dinf"}
STBL = b"moov/trak/mdia/minf/stbl"


def parse(data):
    boxes, at = [], 0
    while at + 8 <= len(data):
        size, kind = struct.unpack_from(">I4s", data, at)
        head = 8
        if size == 1:
            size, head = struct.unpack_from(">Q", data, at + 8)[0], 16
        elif size == 0:
            size = len(data) - at
        body = data[at + head:at + size]
        if kind in CONTAINERS:
            body = parse(body)
        elif kind == b"meta":
            body = (body[:4], parse(body[4:]))
        boxes.append([kind, body])
        at += size
    return boxes


def build(boxes):
    out = b""
    for kind, body in boxes:
        if isinstance(body, list):
            body = build(body)
        elif isinstance(body, tuple):
            body = body[0] + build(body[1])
        out += struct.pack(">I4s", 8 + len(body), kind) + body
    return out


def children(box):
    return box[1][1] if isinstance(box[1], tuple) else box[1]


def find(boxes, path):
    """The first box at a slash-separated path, or None."""
    box = None
    for kind in path.split(b"/"):
        if box is not None:
            boxes = children(box)
        box = next((b for b in boxes if b[0] == kind), None)
        if box is None:
            return None
    return box


def full(version, flags=0):
    return struct.pack(">I", version << 24 | flags)


# Sample tables.

def tables(top):
    """(packet sizes, packet offsets, stsc runs, chunk offsets) of the first trak."""
    stbl = children(find(top, STBL))
    stsz = find(stbl, b"stsz")[1]
    constant, count = struct.unpack_from(">II", stsz, 4)
    sizes = [constant] * count if constant else list(struct.unpack_from(f">{count}I", stsz, 12))
    co = find(stbl, b"stco") or find(stbl, b"co64")
    n = struct.unpack_from(">I", co[1], 4)[0]
    chunks = list(struct.unpack_from(f">{n}{'I' if co[0] == b'stco' else 'Q'}", co[1], 8))
    stsc = find(stbl, b"stsc")[1]
    runs = [struct.unpack_from(">III", stsc, 8 + 12 * i)[:2] for i in range(struct.unpack_from(">I", stsc, 4)[0])]
    offsets = []
    for r, (first, per) in enumerate(runs):
        end = runs[r + 1][0] if r + 1 < len(runs) else len(chunks) + 1
        for chunk in range(first - 1, end - 1):
            at = chunks[chunk]
            for _ in range(per):
                if len(offsets) < len(sizes):
                    offsets.append(at)
                    at += sizes[len(offsets) - 1]
    return sizes, offsets, runs, chunks


def set_table(stbl, kind, payload):
    for box in stbl:
        if box[0] in ((b"stco", b"co64") if kind in (b"stco", b"co64") else (kind,)):
            box[0], box[1] = kind, payload
            return
    stbl.append([kind, payload])


def chunk_table(offsets, wide=False):
    kind = b"co64" if wide else b"stco"
    return kind, full(0) + struct.pack(f">I{len(offsets)}{'Q' if wide else 'I'}", len(offsets), *offsets)


def shift_chunks(top, delta):
    stbl = children(find(top, STBL))
    _, _, _, chunks = tables(top)
    wide = find(stbl, b"co64") is not None
    set_table(stbl, *chunk_table([c + delta for c in chunks], wide))


def faststart(data):
    """Move moov in front of mdat, as ffmpeg's -movflags +faststart does."""
    top = parse(data)
    moov = next(b for b in top if b[0] == b"moov")
    top.remove(moov)
    at = next(i for i, b in enumerate(top) if b[0] == b"mdat")
    shift_chunks([moov], len(build([moov])))
    top.insert(at, moov)
    return build(top)


def rechunk(data, pattern, gap, wide=False):
    """Rewrite mdat as chunks of pattern[i % len] packets with `gap` junk bytes
    before each chunk, with a matching stsc and stco (co64 when wide). moov
    goes at the end."""
    top = parse(data)
    sizes, offsets, _, _ = tables(top)
    moov = next(b for b in top if b[0] == b"moov")
    head = build([b for b in top if b[0] == b"ftyp"])
    body, chunk_offsets, runs, k, i = b"", [], [], 0, 0
    while k < len(sizes):
        per = min(pattern[i % len(pattern)], len(sizes) - k)
        body += bytes((7 * j + i) & 0xFF for j in range(gap))
        chunk_offsets.append(len(head) + 8 + len(body))
        for p in range(k, k + per):
            body += data[offsets[p]:offsets[p] + sizes[p]]
        if not runs or runs[-1][1] != per:
            runs.append((len(chunk_offsets), per))
        k += per
        i += 1
    stbl = children(find([moov], STBL))
    set_table(stbl, b"stsc", full(0) + struct.pack(">I", len(runs)) +
              b"".join(struct.pack(">III", first, per, 1) for first, per in runs))
    set_table(stbl, *chunk_table(chunk_offsets, wide))
    return head + build([[b"mdat", body], moov])


def ilst(top):
    udta = find(top, b"moov/udta")
    if udta is None:
        udta = [b"udta", []]
        children(find(top, b"moov")).append(udta)
    meta = find(children(udta), b"meta")
    if meta is None:
        meta = [b"meta", (full(0), [[b"hdlr", full(0) + b"\0\0\0\0mdirappl" + bytes(9)]])]
        children(udta).append(meta)
    items = find(children(meta), b"ilst")
    if items is None:
        items = [b"ilst", []]
        children(meta).append(items)
    return children(items)


def add_smpb(data, priming, padding, frames):
    """Drop the edit list and tag the gapless info as iTunes does."""
    top = parse(data)
    trak = children(find(top, b"moov/trak"))
    trak[:] = [b for b in trak if b[0] != b"edts"]
    text = f" 00000000 {priming:08X} {padding:08X} {frames:016X} 00000000 00000000 00000000 00000000"
    ilst(top).append([b"----", [[b"mean", full(0) + b"com.apple.iTunes"], [b"name", full(0) + b"iTunSMPB"],
                                [b"data", struct.pack(">II", 1, 0) + text.encode()]]])
    return build(top)


def add_covr(data, size):
    """A cover art item of `size` bytes, in front of the other items."""
    top = parse(data)
    art = b"\xff\xd8\xff\xe0" + hashlib.shake_256(b"covr").digest(size - 4)
    ilst(top).insert(0, [b"covr", [[b"data", struct.pack(">II", 13, 0) + art]]])
    return build(top)


def set_edits(data, entries, movie_timescale=None):
    """Replace the edit list with (duration, media_time) entries. Durations
    are in the movie timescale, which movie_timescale replaces."""
    top = parse(data)
    if movie_timescale is not None:
        mvhd = find(top, b"moov/mvhd")
        mvhd[1] = mvhd[1][:12] + struct.pack(">I", movie_timescale) + mvhd[1][16:]
    trak = children(find(top, b"moov/trak"))
    trak[:] = [b for b in trak if b[0] != b"edts"]
    elst = full(0) + struct.pack(">I", len(entries)) + b"".join(
        struct.pack(">IiI", d, m, 0x10000) for d, m in entries)
    trak.insert(1, [b"edts", [[b"elst", elst]]])
    return build(top)


def edit_box(data, path, edit):
    """Replace the body of the box at path with edit(body)."""
    top = parse(data)
    box = find(top, path)
    box[1] = edit(box[1])
    return build(top)


# ffmpeg.

def render(ctx, item, path, extra=()):
    """Encode the entry's aevalsrc signal to MP4 with ffmpeg."""
    source = f"aevalsrc=exprs='{item['expr']}':s={item['rate']}"
    args = ["-f", "lavfi", "-i", source, "-af", f"atrim=end_sample={item['frames']}", "-c:a", item["codec"]]
    for key, flag in (("bitrate", "-b:a"), ("sample_fmt", "-sample_fmt"), ("profile", "-profile:a")):
        if key in item:
            args += [flag, str(item[key])]
    if item.get("timescale"):
        args += ["-movie_timescale", str(item["rate"])]
    if item.get("faststart"):
        args += ["-movflags", "+faststart"]
    args += item.get("ffmpeg_args", [])
    ctx.ffmpeg(*args, *extra, "-bitexact", "-f", "mp4", str(path))
    return path.read_bytes()


def probe_duration(path):
    """ffmpeg's own length of the stream in samples (edit list applied)."""
    out = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "a:0", "-show_entries",
                          "stream=duration_ts,start_pts", "-of", "json", str(path)],
                         capture_output=True, text=True, check=True).stdout
    stream = json.loads(out)["streams"][0]
    if int(stream.get("start_pts", 0)) != 0:
        raise SystemExit(f"{path}: ffmpeg starts the stream at {stream['start_pts']}")
    return int(stream["duration_ts"])


def reference(ctx, item, path, frame_bytes):
    """ffmpeg's decode of path, cut at ffmpeg's own stream length. ffmpeg 6
    skips the encoder delay the edit list names but decodes the last packet
    whole, so its raw output can run past the stream's duration."""
    raw = ctx.reference(item, path)
    frames = probe_duration(path)
    if len(raw) < frames * frame_bytes:
        raise SystemExit(f"{item['name']}: ffmpeg decodes {len(raw) // frame_bytes} frames, "
                         f"shorter than its stream length {frames}")
    return raw[:frames * frame_bytes]


def complete_packets(data, limit):
    """Packets that end at or before byte `limit`, in packet order."""
    sizes, offsets, _, _ = tables(parse(data))
    count = 0
    while count < len(sizes) and offsets[count] + sizes[count] <= limit:
        count += 1
    return count


def patch(data, marker, offset, value):
    """Overwrite bytes at `offset` from the only occurrence of marker."""
    at = data.find(marker)
    if at < 0 or data.find(marker, at + 1) >= 0:
        raise SystemExit(f"marker {marker!r} is not unique")
    return data[:at + offset] + value + data[at + offset + len(value):]


def end_of_moov_less(data):
    """The file cut just before its moov box (moov at the end)."""
    top, at = parse(data), 0
    for kind, body in top:
        if kind == b"moov":
            return data[:at]
        at += len(build([[kind, body]]))
    raise SystemExit("no moov")


class Vectors:
    """make() for a codec whose packets decode to packet_frames samples and
    whose ffmpeg encoder names `delay` samples of priming in its edit list."""

    def __init__(self, spec_path, packet_frames, delay):
        self.spec = json.loads(spec_path.read_text())
        self.packet_frames, self.delay = packet_frames, delay

    def frame_bytes(self, item):
        return (item["expr"].count("|") + 1) * item["bits"] // 8

    def played(self, data, limit, frames):
        """Frames out when packets end at byte `limit`: the decodable packets'
        samples, less the delay, capped at the stream length."""
        decoded = complete_packets(data, limit) * self.packet_frames
        return max(0, min(decoded, self.delay + frames) - self.delay)

    def check_io_errors(self, item, data):
        for error in self.spec.get("io_errors", []):
            if error["vector"] == item["name"]:
                frames = self.played(data, error["at"], item["frames"])
                if frames != error["frames"]:
                    raise SystemExit(f"{error['name']}: a read error at byte {error['at']} of this "
                                     f"encoding leaves {frames} frames, not {error['frames']}")

    def make(self, kind, item, ctx):
        if "edit" not in item:
            path = ctx.path(item)
            data = render(ctx, item, path)
            if kind == "invalid":
                return data, b""
            self.check_io_errors(item, data)
            return data, reference(ctx, item, path, self.frame_bytes(item))
        base = ctx.base(item["base"]) if "base" in item else (b"", b"", None)
        made = self.edit(item, *base)
        if made is None:
            raise SystemExit(f"{item['name']}: unknown edit {item['edit']}")
        return made[0], made[1] if kind == "edit" else b""

    def edit(self, item, data, ref, fmt):
        name = item["edit"]
        if fmt is not None:
            frames, rate = fmt["frames"], fmt["rate"]
            frame = fmt["channels"] * fmt["bits"] // 8
            packets = len(tables(parse(data))[0])
            padding = packets * self.packet_frames - self.delay - frames
        if name == "smpb_covr_faststart":
            data = add_covr(add_smpb(data, self.delay, padding, frames), item.get("covr", 300000))
            return faststart(data), ref
        if name == "smpb_padding":
            return add_smpb(data, self.delay, padding, 0), ref
        if name == "covr":
            return add_covr(data, item["covr"]), ref
        if name == "truncated":
            cut = data[:len(data) * 3 // 5]
            return cut, ref[:self.played(cut, len(cut), frames) * frame]
        if name == "co64_runs":
            return rechunk(data, [1, 3, 2, 7], 13, wide=True), ref
        if name == "elst_empty_first":
            return set_edits(data, [(500, -1), (frames, self.delay)], movie_timescale=rate), ref
        if name == "elst_trim":
            start, count = item["start"], item["count"]
            return (set_edits(data, [(count, self.delay + start)], movie_timescale=rate),
                    ref[start * frame:(start + count) * frame])
        if name == "no_moov":
            return end_of_moov_less(data), b""
        if name == "garbage":
            return hashlib.shake_256(b"not an mp4").digest(4096), b""
        if name == "empty":
            return b"", b""
        if name == "timescale":
            return edit_box(data, b"moov/trak/mdia/mdhd",
                            lambda b: b[:12] + struct.pack(">I", 2 * rate) + b[16:]), b""
        if name == "stsz_overrun":
            return patch(data, b"stsz", 12, struct.pack(">I", 0x40000000)), b""
        if name == "box_overrun":
            return patch(data, b"stts", -4, struct.pack(">I", 0x7FFFFFF0)), b""
        if name == "stsc_zero":
            return patch(data, b"stsc", 12, struct.pack(">I", 0)), b""
        return None


def esds_config(data):
    """(offset, length) of the AudioSpecificConfig in the file's esds."""
    at = data.index(b"esds") + 8

    def descriptor(tag):
        nonlocal at
        if data[at] != tag:
            raise SystemExit(f"esds: no descriptor {tag}")
        at += 1
        length = 0
        while True:
            byte = data[at]
            at += 1
            length = length << 7 | byte & 0x7F
            if not byte & 0x80:
                return length

    descriptor(3)
    at += 3
    descriptor(4)
    at += 13
    length = descriptor(5)
    return at, length


def set_config(data, config):
    """Replace the AudioSpecificConfig in the esds with `config`, of any
    length, and fix every size that holds it. moov must follow mdat."""
    top = parse(data)
    if [b[0] for b in top].index(b"moov") < [b[0] for b in top].index(b"mdat"):
        raise SystemExit("set_config: moov before mdat")
    stsd = find(top, STBL + b"/stsd")
    body = bytearray(stsd[1])
    esds = body.index(b"esds")
    at, lengths = esds + 8, []

    def descriptor(tag):
        nonlocal at
        if body[at] != tag:
            raise SystemExit(f"esds: no descriptor {tag}")
        start, length = at + 1, 0
        at += 1
        while True:
            at += 1
            length = length << 7 | body[at - 1] & 0x7F
            if not body[at - 1] & 0x80:
                lengths.append((start, at - start, length))
                return length

    descriptor(3)
    at += 3
    descriptor(4)
    at += 13
    old = descriptor(5)
    delta = len(config) - old
    for start, count, length in lengths:
        value = length + delta
        if value >= 1 << (7 * count):
            raise SystemExit("set_config: descriptor length does not fit")
        for i in range(count):
            body[start + i] = (value >> (7 * (count - 1 - i))) & 0x7F | (0x80 if i < count - 1 else 0)
    body[at:at + old] = config
    for box_at in (esds - 4, 8):  # the esds box, then the sample entry that holds it
        struct.pack_into(">I", body, box_at, struct.unpack_from(">I", body, box_at)[0] + delta)
    stsd[1] = bytes(body)
    return build(top)


def replace_packets(data, packets):
    """The file with its packets replaced, in one chunk; moov at the end."""
    top = parse(data)
    moov = next(b for b in top if b[0] == b"moov")
    head = build([b for b in top if b[0] == b"ftyp"])
    stbl = children(find([moov], STBL))
    set_table(stbl, b"stsz", full(0) + struct.pack(f">II{len(packets)}I", 0, len(packets),
                                                     *(len(p) for p in packets)))
    set_table(stbl, b"stsc", full(0) + struct.pack(">IIII", 1, 1, len(packets), 1))
    set_table(stbl, *chunk_table([len(head) + 8]))
    return head + build([[b"mdat", b"".join(packets)], moov])


def packets(data):
    """Every packet of the first trak, in order."""
    sizes, offsets, _, _ = tables(parse(data))
    return [data[o:o + s] for o, s in zip(offsets, sizes)]
