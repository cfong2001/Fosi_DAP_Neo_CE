"""The core-1 programs in the image: CE's ten in place of stock's decoders.

Stock DP3_V137 keeps its ten core-1 decoders in modules 71 to 80, one
contiguous run of 629,240 bytes from file offset 0xD6128. CE's ten programs
take about 565 KB, so `pack_into` writes them one after another into that
run, zeroes the rest, and points each module record at its program: code
at CE_CODE_LOAD (0x01000000, where core 0 copies an image and where stock's
records put their code too), no data and no .bss. Every other byte and
record stays stock. `check_packed` is the same rule, read back, for
tools/flash_gate.py.

The module for each program follows stock's own codec order where one
exists (ref/analysis/core1_loader_protocol.md section 2): 71 MP3, 72 WMA,
73 AAC (mp4), 74 WAV, 75 Ogg Vorbis, 76 FLAC, 77 ALAC, 78 APE, 79 DSD
(stock's DFF slot; one program plays DFF and DSF), and 80, stock's DSF
slot, holds Opus.
"""
import struct
import sys
import zlib
from pathlib import Path

FIRMWARE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(FIRMWARE / 'core1' / 'harness'))
from abi import ABI  # noqa: E402

MODULES = {71: 'mp3', 72: 'wma', 73: 'mp4', 74: 'wav', 75: 'vorbis',
           76: 'flac', 77: 'alac', 78: 'ape', 79: 'dsd', 80: 'opus'}
FIRST, LAST = min(MODULES), max(MODULES)
RECORD_TABLE = 0x208
RECORD_LEN = 32
RECORDS = (RECORD_TABLE + FIRST * RECORD_LEN, RECORD_TABLE + (LAST + 1) * RECORD_LEN)
LOAD_BASE_FIELD = 0x200
DATA_WINDOW = 0x01020000


class Bad(ValueError):
    pass


def stock_region(stock):
    """The file bytes stock's modules 71..80 occupy: (start, end). Their code
    and data regions tile it with no gap, which this checks."""
    spans = sorted(stock.module_region(i, kind) for i in MODULES for kind in ('code', 'data'))
    start, end = spans[0][0], spans[0][0]
    for off, length in spans:
        if off != end:
            raise Bad(f'stock decoder modules leave a gap at {end:#x}')
        end = off + length
    return start, end


def free(stock, raw):
    """The part of stock's decoder run after the last program `raw` holds
    there, for overlays (tools/overlays.py): (start, end), empty when it
    holds stock's."""
    start, end = stock_region(stock)
    image = type(stock)(bytes(raw))
    ends = [sum(image.module_region(i, 'code')) for i in MODULES
            if image.modules[i]['code_exec'] == ABI['CE_CODE_LOAD'] and not image.modules[i]['data_len']]
    if len(ends) < len(MODULES) or not all(start <= e <= end for e in ends):
        return end, end
    return min(end, (max(ends) + 3) & ~3), end


def check_program(blob):
    """The header fields of a core-1 image, after the checks core 0 makes
    before loading one (core1/ABI.md, Load and start, step 1)."""
    base = ABI['CE_IMAGE_HEADER_OFFSET']
    if len(blob) < base + 44:
        raise Bad('shorter than a core-1 image header')
    magic, version, size, crc, mask, ram, in_ring, out_ring = struct.unpack_from('<8I', blob, base)
    if magic != ABI['CE_IMAGE_MAGIC']:
        raise Bad(f'header magic {magic:#x} is not a CE core-1 image')
    if version != ABI['CE_ABI_VERSION']:
        raise Bad(f'ABI version {version}, not {ABI["CE_ABI_VERSION"]}')
    if size != len(blob) or size > ABI['CE_CODE_SIZE']:
        raise Bad(f'image_bytes {size} for {len(blob)} stored bytes')
    zeroed = bytearray(blob)
    struct.pack_into('<I', zeroed, base + ABI['CE_IMG_OFS_IMAGE_CRC32'], 0)
    if zlib.crc32(zeroed) != crc:
        raise Bad('CRC-32 does not match the header')
    name_at = base + ABI['CE_IMG_OFS_NAME']
    name = blob[name_at:name_at + ABI['CE_IMG_NAME_BYTES']].rstrip(b'\0').decode()
    return {'name': name, 'codec_mask': mask, 'bytes': size, 'crc32': f'{crc:#010x}'}


def load_programs(directory):
    return {name: (Path(directory) / f'{name}.bin').read_bytes() for name in MODULES.values()}


def pack_into(out, stock, programs):
    """Writes `programs` (name -> image bytes) over stock's decoder modules
    in `out`, a copy of the stock image. Returns what went where."""
    start, end = stock_region(stock)
    load_base = stock.u32(LOAD_BASE_FIELD)
    out[start:end] = bytes(end - start)
    at, placed = start, []
    for index, name in sorted(MODULES.items()):
        blob = programs[name]
        header = check_program(blob)
        if at + len(blob) > end:
            raise Bad(f'core-1 programs overflow the stock decoder modules at {name}')
        out[at:at + len(blob)] = blob
        load = at - 0x200 + load_base
        struct.pack_into('<8I', out, RECORD_TABLE + index * RECORD_LEN, load, ABI['CE_CODE_LOAD'],
                         len(blob), load + len(blob), DATA_WINDOW, 0, DATA_WINDOW, 0)
        placed.append((index, header['name'], at, len(blob)))
        at = (at + len(blob) + 3) & ~3
    return placed


def check_packed(stock, candidate, far=()):
    """Modules 71..80 of `candidate` as flash_gate.py accepts them: either
    byte-identical to stock, or each record describes a valid CE core-1
    image stored inside stock's decoder run, the images do not overlap and
    every other byte of the run is zero, but for the overlays at the file
    spans `far`. Returns the report entry."""
    start, end = stock_region(stock)
    far = [(a, b) for a, b in far if start <= a < end]
    lo, hi = RECORDS
    if candidate.raw[start:end] == stock.raw[start:end] and candidate.raw[lo:hi] == stock.raw[lo:hi]:
        return 'stock'
    spans, report = [], {}
    for index in MODULES:
        m = candidate.modules[index]
        off, length = candidate.module_region(index, 'code')
        if m['code_exec'] != ABI['CE_CODE_LOAD'] or m['data_len'] or m['bss_len']:
            raise Bad(f'module {index} record is not a core-1 image at {ABI["CE_CODE_LOAD"]:#x} '
                      f'with no data or .bss')
        if not start <= off <= off + length <= end:
            raise Bad(f'module {index} code {off:#x}+{length:#x} leaves the stock decoder '
                      f'range {start:#x}..{end:#x}')
        try:
            report[index] = check_program(candidate.raw[off:off + length])
        except Bad as e:
            raise Bad(f'module {index}: {e}') from None
        spans.append((off, off + length))
    spans = sorted(spans + far)
    for (_, a_end), (b_start, _) in zip(spans, spans[1:]):
        if b_start < a_end:
            raise Bad(f'core-1 programs overlap at {b_start:#x}')
    i = start
    for s, e in spans + [(end, end)]:
        if any(candidate.raw[i:s]):
            raise Bad(f'byte {next(k for k in range(i, s) if candidate.raw[k]):#x} between '
                      f'core-1 programs is not zero')
        i = e
    return report
