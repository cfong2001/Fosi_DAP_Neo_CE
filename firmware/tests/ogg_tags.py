"""Comments written into an Ogg Vorbis or Opus file, for the tests: the
comment packet of a core-1 vector replaced, over pages of a chosen size."""
import base64
import struct

# The segments of a page as taggers write it (mutagen: 4 KB) and as libogg
# does (all it holds).
SMALL, FULL = 16, 255


def _crc_table():
    table = []
    for i in range(256):
        r = i << 24
        for _ in range(8):
            r = (r << 1 ^ 0x04C11DB7 if r >> 31 else r << 1) & 0xFFFFFFFF
        table.append(r)
    return table


_TABLE = _crc_table()


def _crc(data):
    crc = 0
    for b in data:
        crc = (crc << 8 & 0xFFFFFFFF) ^ _TABLE[crc >> 24 ^ b]
    return crc


def _pages(data):
    """(flags, granule, serial, segment table, body) of each page."""
    at, out = 0, []
    while at < len(data):
        assert data[at:at + 4] == b'OggS'
        flags = data[at + 5]
        granule, serial = struct.unpack_from('<QI', data, at + 6)
        table = data[at + 27:at + 27 + data[at + 26]]
        body = at + 27 + len(table)
        out.append((flags, granule, serial, table, data[body:body + sum(table)]))
        at = body + sum(table)
    return out


def _page(flags, granule, serial, number, table, body):
    head = b'OggS' + struct.pack('<BBQIII', 0, flags, granule, serial, number, 0)
    head += bytes([len(table)]) + bytes(table)
    crc = _crc(head + body)
    return head[:22] + struct.pack('<I', crc) + head[26:] + body


def longer(data, times):
    """The Ogg file `data` with its audio `times` over, its granules going on."""
    pages = _pages(data)
    first = next(i for i, p in enumerate(pages) if p[1] not in (0, (1 << 64) - 1))
    span, out = pages[-1][1], b''
    every = pages[:first] + [(flags & ~4 if k + 1 < times else flags,
                              granule if granule == (1 << 64) - 1 else granule + k * span, *rest)
                             for k in range(times) for flags, granule, *rest in pages[first:]]
    for number, (flags, granule, serial, table, body) in enumerate(every):
        out += _page(flags, granule, serial, number, table, body)
    return out


def picture(jpeg, kind=3, mime=b'image/jpeg'):
    """METADATA_BLOCK_PICTURE's comment for `jpeg`."""
    block = struct.pack('>II', kind, len(mime)) + mime + struct.pack('>I', 0)
    block += struct.pack('>IIIII', 0, 0, 0, 0, len(jpeg)) + jpeg
    return b'METADATA_BLOCK_PICTURE=' + base64.b64encode(block)


def tagged(data, comments, segments=SMALL):
    """The Ogg file `data` with `comments` (bytes or str) in place of its
    own, the header packets after the first on pages of `segments`."""
    pages = _pages(data)
    opus = pages[0][4].startswith(b'OpusHead')
    serial, packets, packet, used = pages[0][2], [], b'', 1
    # The headers end a page: the comments and, in Vorbis, the setup.
    while len(packets) < (1 if opus else 2):
        _, _, _, table, body = pages[used]
        used, at = used + 1, 0
        for size in table:
            packet += body[at:at + size]
            at += size
            if size < 255:
                packets.append(packet)
                packet = b''
    text = [c if isinstance(c, bytes) else c.encode() for c in comments]
    body = struct.pack('<I', 4) + b'test' + struct.pack('<I', len(text))
    body += b''.join(struct.pack('<I', len(c)) + c for c in text)
    packets[0] = b'OpusTags' + body if opus else b'\x03vorbis' + body + b'\x01'
    table = b''.join(b'\xFF' * (len(p) // 255) + bytes([len(p) % 255]) for p in packets)
    body = b''.join(packets)
    out, number, at = [_page(*pages[0][:3], 0, *pages[0][3:])], 1, 0
    for k in range(0, len(table), segments):
        part = table[k:k + segments]
        # Bit 0: it goes on with a packet. No granule where none ends.
        flags = 1 if k and table[k - 1] == 255 else 0
        granule = 0 if min(part) < 255 else (1 << 64) - 1
        out.append(_page(flags, granule, serial, number, part, body[at:at + sum(part)]))
        number, at = number + 1, at + sum(part)
    for flags, granule, serial, part, body in pages[used:]:
        out.append(_page(flags, granule, serial, number, part, body))
        number += 1
    return b''.join(out)
