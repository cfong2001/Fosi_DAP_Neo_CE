"""Module 0's overlays in the image: in stock module 39's code bytes.

An overlay is code that module 0 loads into the window at 0x0307A000 and
runs there (DESIGN.md, "Overlays"; device/src/overlay.rs). The final link
gives each one as an ELF section `.overlay.<name>` at the window, linked
against this module 0's own addresses. `pack_into` stores them in a blob
at the start of stock module 39's code region (138,928 bytes at file
offset 0x5B16C) and zeroes the rest of it; the module's record and data
bytes stay stock. `check_packed` is the same rule, read back, for
tools/flash_gate.py (rule 6).

The blob is a 32-byte header, a directory of 28-byte entries, then each
overlay's bytes, 4-aligned. Format version 2 differs from version 1 only
in the directory's size: it lists up to 24 overlays, not 8:

    header  magic NEOOVL01, version, blob length, CRC-32 of the blob with
            this field zero, count, window address, CRC-32 of module 0's
            code (the module 0 the overlays were linked with)
    entry   name (16 bytes, zero-padded), offset in the blob, length,
            CRC-32 of the overlay's bytes

Module 0 reads the header and the directory at boot, and an overlay with
its CRC-32 when it first runs.

Why module 39. Stock module 39 holds ASCII case-folding helpers for stock
module 0 (ref/analysis/module_catalog.md); its code bytes are 97.9% zero past
0xBF0, reserved for a larger window. This firmware replaces stock module 0,
so nothing calls it, and nothing on the boot or update path runs or reads
it: module 1 loads only modules 2 and 4, and module 8 loads none
(`ui_assets.overlays_loaded`). It is the largest such region.

An overlay that does not fit there goes after the interface's assets in
module 61, 4-aligned. Its entry's offset still counts from module 39's
first code byte, so the loader reads it like any other.
"""
import struct
import zlib

import ui_assets

MODULE = 39
MAGIC = b'NEOOVL01'
VERSION = 2
HEADER = 32
ENTRY = 28
NAME = 16
MAX = 24
CRC_AT = 16
WINDOW = 0x0307A000
WINDOW_END = 0x0307E53C
SECTION_PREFIX = '.overlay.'


class Bad(ValueError):
    pass


def region(stock):
    """Stock module 39's code bytes in the file: (start, end)."""
    off, length = stock.module_region(MODULE, 'code')
    return off, off + length


def build(overlays, module0_code, room, far):
    """The blob for `overlays`, a list of (name, bytes) in directory order,
    of at most `room` bytes, and what did not fit it, for `far` bytes after
    the blob's first."""
    if not 0 < len(overlays) <= MAX:
        raise Bad(f'{len(overlays)} overlays; the directory holds 1 to {MAX}')
    at = HEADER + ENTRY * len(overlays)
    directory, body, spill = b'', b'', b''
    for name, code in overlays:
        raw = name.encode()
        if not 0 < len(raw) < NAME or not name.isascii():
            raise Bad(f'overlay name {name!r} is not 1 to {NAME - 1} ASCII bytes')
        if len(code) > WINDOW_END - WINDOW:
            raise Bad(f'overlay {name} of {len(code)} bytes overflows the window '
                      f'({WINDOW_END - WINDOW} bytes)')
        padded = code + bytes(-len(code) % 4)
        fits = at + len(padded) <= room
        directory += raw.ljust(NAME, b'\0') + struct.pack('<III', at if fits else far + len(spill), len(code),
                                                         zlib.crc32(code))
        if fits:
            body += padded
            at += len(padded)
        else:
            spill += padded
    blob = bytearray(struct.pack('<8sIIIIII', MAGIC, VERSION, at, 0, len(overlays), WINDOW,
                                 zlib.crc32(module0_code)) + directory + body)
    struct.pack_into('<I', blob, CRC_AT, zlib.crc32(blob))
    return bytes(blob), spill


def check_blob(blob, module0_code, far=0, spill=b''):
    """The directory, after the checks the device makes and more: the
    blob's CRC-32, each overlay inside it, after the directory, apart from
    the others and no larger than the window, and module 0 the one the
    overlays were linked with. `spill` is what may hold overlays `far`
    bytes after the blob's first."""
    if len(blob) < HEADER or blob[:8] != MAGIC:
        raise Bad('magic is not NEOOVL01')
    _, version, length, crc, count, window, module0_crc = struct.unpack_from('<8sIIIIII', blob)
    if version != VERSION:
        raise Bad(f'version {version}, not {VERSION}')
    if length != len(blob):
        raise Bad(f'length {length} for {len(blob)} stored bytes')
    zeroed = bytearray(blob)
    struct.pack_into('<I', zeroed, CRC_AT, 0)
    if zlib.crc32(zeroed) != crc:
        raise Bad('CRC-32 does not match the header')
    if window != WINDOW:
        raise Bad(f'window {window:#x}, not {WINDOW:#x}')
    if module0_crc != zlib.crc32(module0_code):
        raise Bad('the overlays were linked with another module 0')
    if not 0 < count <= MAX:
        raise Bad(f'{count} overlays; the directory holds 1 to {MAX}')
    end_of_directory = HEADER + ENTRY * count
    entries, spans = {}, []
    for k in range(count):
        raw = blob[HEADER + ENTRY * k:HEADER + ENTRY * (k + 1)]
        name = raw[:NAME].rstrip(b'\0')
        offset, size, code_crc = struct.unpack_from('<III', raw, NAME)
        if not name or b'\0' in name or not name.isascii() or name.decode() in entries:
            raise Bad(f'directory entry {k} has a bad or repeated name')
        if end_of_directory <= offset <= offset + size <= length:
            code = blob[offset:offset + size]
        elif far <= offset <= offset + size <= far + len(spill):
            code = spill[offset - far:offset - far + size]
        else:
            raise Bad(f'overlay {name.decode()} at {offset:#x}+{size:#x} leaves the blob')
        if size > WINDOW_END - WINDOW:
            raise Bad(f'overlay {name.decode()} of {size} bytes overflows the window')
        if zlib.crc32(code) != code_crc:
            raise Bad(f'overlay {name.decode()}: CRC-32 does not match its entry')
        entries[name.decode()] = size
        spans.append((offset, offset + size))
    spans.sort()
    for (_, a_end), (b_start, _) in zip(spans, spans[1:]):
        if b_start < a_end:
            raise Bad(f'overlays overlap at {b_start:#x}')
    return {'module': MODULE, 'bytes': length, 'crc32': f'{crc:#010x}', 'overlays': entries,
            'far': [span for span in spans if span[0] >= length]}


def pack_into(out, stock, overlays, module0_code):
    """Writes `overlays` over module 39's code bytes in `out`, and those
    that do not fit after the assets `out` holds in module 61."""
    start, end = region(stock)
    free, far_end = ui_assets.free(stock, out)
    blob, spill = build(overlays, module0_code, end - start, free - start)
    if len(spill) > far_end - free:
        raise Bad(f'{len(spill)} bytes of overlays do not fit in module {MODULE}, nor after the assets in '
                  f'module {ui_assets.MODULE} ({far_end - free} bytes)')
    report = check_blob(blob, module0_code, free - start, spill)
    out[start:end] = blob + bytes(end - start - len(blob))
    out[free:free + len(spill)] = spill
    return report


def check_packed(stock, candidate):
    """Module 39's code bytes as flash_gate.py accepts them: stock, or a
    valid blob linked with the candidate's module 0, from the region's
    first byte, and zeros after it. ui_assets.py's `check_packed` takes
    the report for the overlays in module 61."""
    start, end = region(stock)
    raw = candidate.raw[start:end]
    if raw == stock.raw[start:end]:
        return 'stock'
    if len(raw) < HEADER:
        raise Bad(f'module {MODULE} is too short for the overlay header')
    if raw[:8] != MAGIC:
        raise Bad('magic is not NEOOVL01')
    length = struct.unpack_from('<I', raw, 12)[0]
    if not HEADER <= length <= len(raw):
        raise Bad(f'overlay blob length {length} leaves module {MODULE} ({len(raw)} bytes)')
    code_off, code_len = candidate.module_region(0, 'code')
    free, far_end = ui_assets.free(stock, candidate.raw)
    report = check_blob(raw[:length], candidate.raw[code_off:code_off + code_len], free - start,
                        candidate.raw[free:far_end])
    report['far'] = [(start + a, start + b) for a, b in report['far']]
    if any(raw[length:]):
        at = start + length + next(i for i, b in enumerate(raw[length:]) if b)
        raise Bad(f'byte {at:#x} after the overlay blob is not zero')
    return report
