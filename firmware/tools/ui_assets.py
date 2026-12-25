"""The interface's asset blob in the image: in stock module 61's code bytes.

The fonts and icon masks (crates/ui-assets/data/ui.blob) are about 37 KB
of read-only data. In module 0 they would take a fifth of its 171,028-byte
code region, so `pack_into` stores them instead at the start of stock
module 61's code region (80,560 bytes at file offset 0xC2628) and zeroes the
rest of it. Module 61's record and its data bytes stay stock, so the module
table is unchanged; module 0 reads the blob through the package reader at
boot (device/src/assets.rs). `check_packed` is the same rule, read back,
for tools/flash_gate.py.

Why module 61. It is stock's voice-recorder overlay (`U:\\RECORD`; only
its first 0x1AA4 bytes are nonzero, ref/analysis/module_catalog.md), a feature
the Neo has no microphone for, and nothing on the boot or update path runs
or reads it (`overlays_loaded` checks this on the stock image):

- This firmware's module 0 reads it as data, never as code.
- The boot validator, module 1, loads two overlays through the segment
  loader 0x03067870: module 2 (empty) and module 3 + the word that follows
  the package's module table, 1 in DP3_V137, so module 4, the panel driver.
- The installer, module 8, calls no segment loader at all. It copies the
  update file whole (header and mirror checked, ref/analysis/boot_slots.md), so
  the bytes of any module only travel with the file.
"""
import struct
import zlib
from pathlib import Path

FIRMWARE = Path(__file__).resolve().parents[1]
BLOB = FIRMWARE / 'crates' / 'ui-assets' / 'data' / 'ui.blob'
MODULE = 61
MAGIC = b'NEOUIA01'
VERSION = 2
CRC_AT = 16
HEADER = 96
SEGMENT_LOADERS = (0x03067870, 0x0306777A, 0x0306780A, 0x03064D40)


class Bad(ValueError):
    pass


def region(stock):
    """Stock module 61's code bytes in the file: (start, end)."""
    off, length = stock.module_region(MODULE, 'code')
    return off, off + length


def free(stock, raw):
    """The part of module 61's code bytes after the asset blob `raw` holds
    there, for overlays (tools/overlays.py): (start, end), empty when it
    holds no blob."""
    start, end = region(stock)
    if raw[start:start + 8] != MAGIC:
        return end, end
    length = struct.unpack_from('<I', raw, start + 12)[0]
    return min(end, start + length + -length % 4), end


def check_blob(blob):
    """The header fields, after the checks the device makes before using it."""
    if len(blob) < HEADER or blob[:8] != MAGIC:
        raise Bad('magic is not NEOUIA01')
    version, length, crc = struct.unpack_from('<III', blob, 8)
    if version != VERSION:
        raise Bad(f'version {version}, not {VERSION}')
    if length != len(blob):
        raise Bad(f'length {length} for {len(blob)} stored bytes')
    zeroed = bytearray(blob)
    struct.pack_into('<I', zeroed, CRC_AT, 0)
    if zlib.crc32(zeroed) != crc:
        raise Bad('CRC-32 does not match the header')
    return {'module': MODULE, 'bytes': length, 'crc32': f'{crc:#010x}'}


def pack_into(out, stock, blob):
    """Writes `blob` over module 61's code bytes in `out`, a copy of stock."""
    header = check_blob(blob)
    start, end = region(stock)
    if len(blob) > end - start:
        raise Bad(f'asset blob of {len(blob)} bytes overflows module 61 ({end - start} bytes)')
    out[start:end] = blob + bytes(end - start - len(blob))
    return header


def check_packed(stock, candidate, far=()):
    """Module 61's code bytes as flash_gate.py accepts them: stock, or a
    valid blob from the region's first byte and zeros after it, but for
    the overlays at the file spans `far`."""
    start, end = region(stock)
    raw = candidate.raw[start:end]
    if raw == stock.raw[start:end]:
        return 'stock'
    if len(raw) < HEADER:
        raise Bad('module 61 is too short for the blob header')
    length = struct.unpack_from('<I', raw, 12)[0]
    if not HEADER <= length <= len(raw):
        raise Bad(f'asset blob length {length} leaves module 61 ({len(raw)} bytes)')
    report = check_blob(raw[:length])
    rest = bytearray(raw[length:])
    for a, b in far:
        if not start <= a < end:
            continue
        rest[a - start - length:b - start - length] = bytes(b - a)
    if any(rest):
        at = start + length + next(i for i, b in enumerate(rest) if b)
        raise Bad(f'byte {at:#x} after the asset blob is not zero')
    return report


def overlays_loaded(stock, index):
    """The modules that module `index`'s code loads through the segment
    loader, as far as the argument is a constant or module 1's table word:
    a set of ints, or None when a call takes some other argument."""
    from capstone import CS_ARCH_ARM, CS_MODE_MCLASS, CS_MODE_THUMB, Cs
    cs = Cs(CS_ARCH_ARM, CS_MODE_THUMB | CS_MODE_MCLASS)
    off, length = stock.module_region(index, 'code')
    base = stock.modules[index]['code_exec']
    code, ins, at = stock.raw[off:off + length], [], 0
    while at < length:
        got = list(cs.disasm(code[at:], base + at))
        if not got:
            at += 2
            continue
        ins += got
        at = got[-1].address + got[-1].size - base
    table_word = struct.unpack_from('<I', stock.raw, 0x200 + 8 + 32 * len(stock.modules) + 0x1A4)[0]
    loaded = set()
    for k, i in enumerate(ins):
        if i.mnemonic not in ('bl', 'blx') or not i.op_str.startswith('#'):
            continue
        if int(i.op_str[1:], 16) not in SEGMENT_LOADERS:
            continue
        before = [f'{j.mnemonic} {j.op_str}' for j in ins[max(0, k - 4):k]]
        consts = [b.split('#')[1] for b in before if b.startswith('movs r0, #')]
        if consts:
            loaded.add(int(consts[-1], 0))
        elif 'ldr r0, [sp]' in before and 'adds r0, r0, #3' in before:
            loaded.add(table_word + 3)
        else:
            return None
    return loaded
