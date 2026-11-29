"""ASF reading and writing for the WMA vectors (codecs/wma/gen_vectors.py).

read() splits a file into its header (the header object, unchanged), its
packet size and the media objects of every stream with their presentation
times. write() lays objects out again in packets of a chosen shape, so that
the edits cover what ffmpeg's muxer does not write: one payload a packet,
no error correction data, compressed payloads, another stream, a preroll.

SPDX-License-Identifier: GPL-3.0-or-later
"""
import struct
import uuid

HEADER = uuid.UUID("75B22630-668E-11CF-A6D9-00AA0062CE6C").bytes_le
DATA = uuid.UUID("75B22636-668E-11CF-A6D9-00AA0062CE6C").bytes_le
FILE_PROPERTIES = uuid.UUID("8CABDCA1-A947-11CF-8EE4-00C00C205365").bytes_le
STREAM_PROPERTIES = uuid.UUID("B7DC0791-A9B7-11CF-8EE6-00C00C205365").bytes_le
CONTENT_ENCRYPTION = uuid.UUID("2211B3FB-BD23-11D2-B4B7-00A0C955FC6E").bytes_le
AUDIO_SPREAD = uuid.UUID("BFC3CD50-618F-11CF-8BB2-00AA00B4E220").bytes_le
VIDEO_MEDIA = uuid.UUID("BC19EFC0-5B4D-11CF-A8FD-00805F5C442B").bytes_le


def objects_in(data, start, end):
    """[(guid, offset, size)] of the objects between start and end."""
    out = []
    while start + 24 <= end:
        size = struct.unpack_from("<Q", data, start + 16)[0]
        out.append((data[start:start + 16], start, size))
        start += size
    return out


def header_object(data, guid):
    """Offset of the first header sub-object with this GUID."""
    size = struct.unpack_from("<Q", data, 16)[0]
    return next(at for g, at, _ in objects_in(data, 30, size) if g == guid)


def field(data, at, kind):
    size = (0, 1, 2, 4)[kind]
    return (0, data[at], struct.unpack_from("<H", data, at)[0], struct.unpack_from("<I", data, at)[0])[kind], at + size


def read(data):
    """(header bytes, packet size, [(stream, pts, bytes)] in order)."""
    header_size = struct.unpack_from("<Q", data, 16)[0]
    props = header_object(data, FILE_PROPERTIES)
    packet_size = struct.unpack_from("<I", data, props + 92)[0]
    assert data[header_size:header_size + 16] == DATA
    count = struct.unpack_from("<Q", data, header_size + 40)[0]
    at = header_size + 50
    building, objects = {}, []
    for _ in range(count):
        p, end = at, at + packet_size
        if data[p] & 0x80:
            p += 1 + (data[p] & 0x0F)
        flags, prop = data[p], data[p + 1]
        p += 2
        length, p = field(data, p, flags >> 5 & 3)
        _, p = field(data, p, flags >> 1 & 3)
        padding, p = field(data, p, flags >> 3 & 3)
        p += 6
        length = length or packet_size
        n, len_type = 1, 0
        if flags & 1:
            n, len_type = data[p] & 0x3F, data[p] >> 6
            p += 1
        for _ in range(n):
            stream = data[p] & 0x7F
            number, p = field(data, p + 1, prop >> 4 & 3)
            offset, p = field(data, p, prop >> 2 & 3)
            replicated, p = field(data, p, prop & 3)
            rep = data[p:p + replicated]
            p += replicated
            if flags & 1:
                size, p = field(data, p, len_type)
            else:
                size = at + length - padding - p
            body = data[p:p + size]
            p += size
            if replicated == 1:
                q, pts = 0, offset
                while q < len(body):
                    objects.append((stream, pts, body[q + 1:q + 1 + body[q]]))
                    q += 1 + body[q]
                    pts += rep[0]
                continue
            total, pts = struct.unpack_from("<II", rep)
            piece = building.setdefault((stream, number), [pts, total, b""])
            assert len(piece[2]) == offset
            piece[2] += body
            if len(piece[2]) == total:
                objects.append((stream, pts, piece[2]))
                del building[(stream, number)]
        at = end
    return data[:header_size], packet_size, objects


def payload(stream, number, offset, rep, body, multiple):
    out = bytes([0x80 | stream, number & 0xFF]) + struct.pack("<IB", offset, len(rep)) + rep
    return out + (struct.pack("<H", len(body)) if multiple else b"") + body


def write(header, packet_size, objects, multiple=True, error_correction=True, compressed=False,
          preroll=None):
    """The file with these objects in packets of packet_size bytes."""
    head = (b"\x82\x00\x00" if error_correction else b"")
    fixed = len(head) + 2 + 2 + 6 + (1 if multiple else 0)
    packets, payloads, used = [], [], fixed

    def flush():
        nonlocal payloads, used
        if not payloads:
            return
        flags = 0x10 | (1 if multiple else 0)
        body = head + bytes([flags, 0x5D]) + struct.pack("<HIH", packet_size - used, 0, 0)
        if multiple:
            body += bytes([0x80 | len(payloads)])
        body += b"".join(payloads)
        packets.append(body + bytes(packet_size - len(body)))
        payloads, used = [], fixed

    numbers = {}
    pending = list(objects)
    while pending:
        if compressed:
            # One payload of consecutive objects of one stream, equally spaced in time.
            stream, pts, _ = pending[0]
            run = [pending.pop(0)]
            while pending and pending[0][0] == stream and len(run) < 8:
                run.append(pending.pop(0))
            delta = (run[1][1] - run[0][1]) if len(run) > 1 else 0
            assert all(b[1] - a[1] == delta for a, b in zip(run, run[1:])), "objects not equally spaced"
            body = b"".join(bytes([len(o[2])]) + o[2] for o in run)
            p = payload(stream, numbers.get(stream, 0), pts, bytes([delta]), body, multiple)
            numbers[stream] = numbers.get(stream, 0) + len(run)
            if used + len(p) > packet_size or not multiple:
                flush()
            payloads.append(p)
            used += len(p)
            flush() if not multiple else None
            continue
        stream, pts, data = pending.pop(0)
        number = numbers.get(stream, 0)
        numbers[stream] = number + 1
        offset = 0
        while offset < len(data):
            room = packet_size - used - (2 + 4 + 1 + 8 + (2 if multiple else 0))
            if room <= 0:
                flush()
                continue
            piece = data[offset:offset + room]
            payloads.append(payload(stream, number, offset, struct.pack("<II", len(data), pts), piece, multiple))
            used += len(payloads[-1])
            offset += len(piece)
            if not multiple:
                flush()
    flush()
    out = bytearray(header)
    props = header_object(out, FILE_PROPERTIES)
    struct.pack_into("<Q", out, props + 56, len(packets))
    struct.pack_into("<II", out, props + 92, packet_size, packet_size)
    if preroll is not None:
        struct.pack_into("<Q", out, props + 80, preroll)
    data_object = DATA + struct.pack("<Q", 50 + packet_size * len(packets)) + bytes(16) + \
        struct.pack("<QH", len(packets), 0x0101)
    out += data_object + b"".join(packets)
    struct.pack_into("<Q", out, props + 40, len(out))
    return bytes(out)


def stream_properties(data):
    """Offset of the first stream properties object."""
    return header_object(data, STREAM_PROPERTIES)
