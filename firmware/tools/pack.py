#!/usr/bin/env python3
"""Pack the module 0 ELF and the core-1 programs into a DP3 update image
built from stock DP3_V137.img.

Module 0's code and data replace the stock bytes in place, zero-padded to the
stock regions, and its module record is rewritten to describe the new code,
data and .bss. The ten core-1 programs replace stock's decoders in modules 71
to 80 (tools/core1_programs.py), the interface's asset blob replaces
stock module 61's code bytes (tools/ui_assets.py), and module 0's overlays,
the ELF's `.overlay.<name>` sections, replace stock module 39's
(tools/overlays.py). The header mirror stays at the stock offset and the
trailer CRC is recomputed. Every other byte is the template's.
"""
import argparse
import hashlib
import struct
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[1] / 'ref'
sys.path.insert(0, str(REPO / 'tools'))
sys.path.insert(0, str(REPO / 'patches' / 'framework' / 'tools'))
from rknano_image import Image, rk_crc32  # noqa: E402
from validate_grown import validate_grown  # noqa: E402

import core1_programs  # noqa: E402
import overlays  # noqa: E402
import ui_assets  # noqa: E402

TEMPLATE = REPO / 'DP3_V137.img'
TEMPLATE_SHA256 = 'fcc1cd3e35b46f1f8dbcb8da39fcc5eb3f1d469cdfade5e9c6ea3bd71ac6deef'
CODE_EXEC = 0x03050000
DATA_EXEC = 0x03004000
ENTRY_VECTOR_LEN = 8
INITIAL_SP = 0x03004000
RAM_END = 0x03050000
RECORD = 0x208
RECORD_LEN = 32
HEADER_LEN = 0x200
MIRROR_POINTER = 0x1F4

SHF_ALLOC = 0x2
SHT_PROGBITS = 1
SHT_NOBITS = 8
EM_ARM = 40
LOADED_SECTIONS = {'.code': SHT_PROGBITS, '.data': SHT_PROGBITS,
                   '.bss': SHT_NOBITS, '.tail_ram': SHT_NOBITS, '.high_ram': SHT_NOBITS}


class Refused(Exception):
    pass


def elf_sections(raw):
    """Section name -> (type, addr, size, bytes or None) for an ELF32 LE ARM file."""
    if raw[:6] != b'\x7fELF\x01\x01':
        raise Refused('not a 32-bit little-endian ELF')
    if struct.unpack_from('<H', raw, 18)[0] != EM_ARM:
        raise Refused('ELF is not for ARM')
    shoff = struct.unpack_from('<I', raw, 32)[0]
    shentsize, shnum, shstrndx = struct.unpack_from('<HHH', raw, 46)
    headers = [struct.unpack_from('<10I', raw, shoff + i * shentsize) for i in range(shnum)]
    names = headers[shstrndx][4]
    sections = {}
    for name, kind, flags, addr, offset, size, *_ in headers:
        if not flags & SHF_ALLOC or not size:
            continue
        label = raw[names + name:raw.index(b'\0', names + name)].decode()
        payload = None if kind == SHT_NOBITS else raw[offset:offset + size]
        sections[label] = (kind, addr, size, payload)
    return sections


def thumb_target(word, code_len):
    return word & 1 and CODE_EXEC <= word & ~1 < CODE_EXEC + code_len


def overlay_sections(sections):
    """[(name, bytes)] of the ELF's overlays, each linked at the window."""
    found = []
    for label, (kind, addr, size, payload) in sorted(sections.items()):
        if not label.startswith(overlays.SECTION_PREFIX):
            continue
        name = label[len(overlays.SECTION_PREFIX):]
        if kind != SHT_PROGBITS or addr != overlays.WINDOW:
            raise Refused(f'overlay {name} is not code at the window {overlays.WINDOW:#x}')
        if addr + size > overlays.WINDOW_END:
            raise Refused(f'overlay {name} of {size} bytes overflows the window')
        found.append((name, payload))
    return found


def module_from_elf(raw, code_capacity):
    """(code, data, bss_addr, bss_len, overlays), each checked against the
    boot contract."""
    sections = elf_sections(raw)
    for label, (kind, *_rest) in sections.items():
        if label.startswith(overlays.SECTION_PREFIX):
            continue
        if LOADED_SECTIONS.get(label) != kind:
            raise Refused(f'allocated section {label} is outside the module 0 contract')
    if '.code' not in sections or '.data' not in sections:
        raise Refused('ELF lacks .code or .data')
    _, code_addr, _, code = sections['.code']
    _, data_addr, _, data = sections['.data']
    _, bss_addr, bss_len, _ = sections.get('.bss', (SHT_NOBITS, DATA_EXEC + ENTRY_VECTOR_LEN, 0, None))
    if code_addr != CODE_EXEC:
        raise Refused(f'.code is at {code_addr:#x}, not {CODE_EXEC:#x}')
    if len(code) > code_capacity:
        raise Refused(f'.code is {len(code):#x} bytes, over the stock module 0 code length {code_capacity:#x}')
    if data_addr != DATA_EXEC or len(data) != ENTRY_VECTOR_LEN:
        raise Refused(f'.data must be the {ENTRY_VECTOR_LEN}-byte entry vector at {DATA_EXEC:#x}')
    for label, vector in (('entry vector', data), ('code vector table', code)):
        sp, reset = struct.unpack_from('<II', vector)
        if sp != INITIAL_SP or not thumb_target(reset, len(code)):
            raise Refused(f'{label} is SP {sp:#x}, reset {reset:#x}: '
                          f'want SP {INITIAL_SP:#x} and a Thumb address in .code')
    if bss_addr < DATA_EXEC + ENTRY_VECTOR_LEN or bss_addr + bss_len > RAM_END:
        raise Refused(f'.bss {bss_addr:#x}+{bss_len:#x} leaves RAM {DATA_EXEC:#x}..{RAM_END:#x}')
    return code, data, bss_addr, bss_len, overlay_sections(sections)


def pack(template, elf, programs=None, assets=None):
    """The packed image and what went where. `programs` maps each core-1
    program name to its image; None keeps stock's decoders (tests only).
    `assets` is the interface's blob; None keeps stock's module 61. An ELF
    without overlays keeps stock's module 39."""
    if hashlib.sha256(template).hexdigest() != TEMPLATE_SHA256:
        raise Refused('template is not stock DP3_V137.img (SHA-256 mismatch)')
    stock = Image(template)
    code_off, code_capacity = stock.module_region(0, 'code')
    data_off, data_capacity = stock.module_region(0, 'data')
    code, data, bss_addr, bss_len, linked = module_from_elf(elf, code_capacity)

    out = bytearray(template)
    out[code_off:code_off + code_capacity] = code.ljust(code_capacity, b'\0')
    out[data_off:data_off + data_capacity] = data.ljust(data_capacity, b'\0')
    record = stock.modules[0]
    struct.pack_into('<8I', out, RECORD, record['code_load'], CODE_EXEC, len(code),
                     record['data_load'], DATA_EXEC, len(data), bss_addr, bss_len)
    placed = []
    if programs is not None:
        try:
            placed = core1_programs.pack_into(out, stock, programs)
        except core1_programs.Bad as err:
            raise Refused(str(err)) from None
    if assets is not None:
        try:
            ui_assets.pack_into(out, stock, assets)
        except ui_assets.Bad as err:
            raise Refused(str(err)) from None
    if linked:
        try:
            held = overlays.pack_into(out, stock, linked, code)['far']
        except overlays.Bad as err:
            raise Refused(str(err)) from None
    mirror = stock.u32(MIRROR_POINTER)
    out[mirror:mirror + HEADER_LEN] = out[:HEADER_LEN]
    struct.pack_into('<I', out, len(out) - 4, rk_crc32(out[:-4]))

    allowed = [(code_off, code_off + code_capacity), (data_off, data_off + data_capacity),
               (RECORD, RECORD + RECORD_LEN), (mirror, mirror + HEADER_LEN),
               (len(out) - 4, len(out))]
    if programs is not None:
        allowed += [core1_programs.stock_region(stock), core1_programs.RECORDS]
    if assets is not None:
        allowed.append(ui_assets.region(stock))
    if linked:
        start, _ = overlays.region(stock)
        allowed += [overlays.region(stock)] + [(start + a, start + b) for a, b in held]
    masked = bytearray(out)
    for start, end in allowed:
        masked[start:end] = template[start:end]
    if masked != template:
        raise AssertionError('packed image differs from the template outside modules 0, 33, 39, 61 and 71..80')
    image = bytes(out)
    summary = validate_grown(image).summary()
    if not (summary['crc_valid'] and summary['header_mirror_valid']):
        raise AssertionError('rknano_image rejects the packed image')
    far = ()
    if linked:
        far = overlays.check_packed(stock, Image(image))['far']
    if programs is not None:
        core1_programs.check_packed(stock, Image(image), far)
    if assets is not None:
        ui_assets.check_packed(stock, Image(image), far)
    return image, len(code), bss_addr, bss_len, placed, linked


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument('--elf', type=Path, required=True)
    ap.add_argument('--out', type=Path, required=True)
    ap.add_argument('--core1', type=Path, required=True,
                    help='directory holding the ten core-1 program images, <name>.bin')
    ap.add_argument('--assets', type=Path, default=ui_assets.BLOB,
                    help='the interface asset blob (crates/ui-assets/data/ui.blob)')
    ap.add_argument('--template', type=Path, default=TEMPLATE)
    args = ap.parse_args()
    try:
        programs = core1_programs.load_programs(args.core1)
        image, code_len, bss_addr, bss_len, placed, linked = pack(args.template.read_bytes(),
                                                          args.elf.read_bytes(), programs,
                                                          args.assets.read_bytes())
    except Refused as err:
        sys.exit(f'pack.py: refused: {err}')
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_bytes(image)
    print(f'module 0: code {code_len:#x} bytes at {CODE_EXEC:#x}, entry vector at {DATA_EXEC:#x}, '
          f'.bss {bss_len:#x} bytes at {bss_addr:#x}')
    start, _ = ui_assets.region(Image(image))
    print(f'module {ui_assets.MODULE}: interface assets, {args.assets.stat().st_size} bytes at file '
          f'offset {start:#x}')
    for name, code in linked:
        print(f'module {overlays.MODULE}: overlay {name}, {len(code)} bytes, run at '
              f'{overlays.WINDOW:#x}')
    for index, name, offset, length in placed:
        print(f'module {index}: core-1 program {name}, {length} bytes at file offset {offset:#x}')
    print(f'{args.out}: {len(image)} bytes, validate_grown passed, CRC and header mirror valid')


if __name__ == '__main__':
    main()
