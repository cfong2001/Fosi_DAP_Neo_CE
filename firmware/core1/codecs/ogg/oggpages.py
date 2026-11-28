"""Ogg page tools for the Opus and Vorbis vector generators.

Splits an Ogg file into pages, rebuilds pages with a fresh CRC, and makes
the container edits the vectors need: a damaged page, a new serial number
for a chained link, a cut. Imported by codecs/opus/gen_vectors.py and
codecs/vorbis/gen_vectors.py.

SPDX-License-Identifier: GPL-3.0-or-later
"""
import struct


def _crc_table():
    table = []
    for i in range(256):
        c = i << 24
        for _ in range(8):
            c = ((c << 1) ^ 0x04C11DB7 if c & 0x80000000 else c << 1) & 0xFFFFFFFF
        table.append(c)
    return table


_TABLE = _crc_table()


def crc(data):
    c = 0
    for b in data:
        c = ((c << 8) & 0xFFFFFFFF) ^ _TABLE[(c >> 24) ^ b]
    return c


class Page:
    def __init__(self, offset, flags, granule, serial, seq, lace, body):
        self.offset, self.flags, self.granule = offset, flags, granule
        self.serial, self.seq, self.lace, self.body = serial, seq, lace, body

    def packets_ending(self):
        """Number of packets that end on this page."""
        return sum(1 for v in self.lace if v < 255)

    def bytes(self):
        head = b"OggS" + struct.pack("<BBqIII", 0, self.flags, self.granule, self.serial, self.seq, 0)
        head += bytes([len(self.lace)]) + bytes(self.lace)
        raw = bytearray(head + self.body)
        struct.pack_into("<I", raw, 22, crc(raw))
        return bytes(raw)


def pages(data):
    """Every page of a well-formed Ogg file, in order."""
    out, at = [], 0
    while at < len(data):
        if data[at:at + 4] != b"OggS":
            raise ValueError(f"no page at {at}")
        flags, granule, serial, seq = struct.unpack_from("<BqII", data, at + 5)
        n = data[at + 26]
        lace = list(data[at + 27:at + 27 + n])
        start = at + 27 + n
        body = data[start:start + sum(lace)]
        out.append(Page(at, flags, granule, serial, seq, lace, body))
        at = start + len(body)
    return out


def join(page_list):
    return b"".join(p.bytes() for p in page_list)


def with_serial(data, serial):
    """The same stream with another serial number (a chained link needs its own)."""
    out = pages(data)
    for p in out:
        p.serial = serial
    return join(out)


def page_at_time(data, granule):
    """Index of the first page past the headers whose granule exceeds granule."""
    out = pages(data)
    return next(i for i, p in enumerate(out) if p.granule > granule and p.granule != -1 and i > 1)


def damage_body(data, index):
    """Overwrite page index's body with junk; its CRC no longer matches."""
    out = pages(data)
    p = out[index]
    raw = bytearray(data)
    start = p.offset + 27 + len(p.lace)
    for i in range(len(p.body)):
        raw[start + i] = (raw[start + i] ^ 0x5A ^ (i * 7)) & 0xFF
    return bytes(raw)


def damage_header(data, index):
    """Break page index's capture pattern and segment count, so that its length
    is wrong too and the reader must search for the next page."""
    out = pages(data)
    raw = bytearray(data)
    at = out[index].offset
    raw[at + 1] ^= 0xFF
    raw[at + 26] = (raw[at + 26] + 3) & 0xFF
    return bytes(raw)


def granule_before(data, offset):
    """Granule of the last page that ends at or before offset."""
    best = 0
    for p in pages(data):
        if p.offset + 27 + len(p.lace) + len(p.body) <= offset and p.granule != -1:
            best = p.granule
    return best
