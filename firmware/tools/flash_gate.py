#!/usr/bin/env python3
"""Refuse a firmware image that the stock installer or boot path could reject.

The reference is stock DP3_V137.img. It is the template every image here is
packed from, and it has been flashed and booted on hardware. The gate checks
six things.

1. Package integrity, with the same audit CE runs before any flash
   (ref/tools/prepare_flash.py) and the layout-generalized validator.
2. Every byte outside modules 0, 33, 39, 61 and 71..80 equals the template. That keeps
   the boot validator (module 1), the installer (module 8), every other
   module and every resource exactly as flashed before. The only bytes
   allowed to differ are module 0's code and data regions, its 32-byte
   record, the header date, their copies in the header mirror, the trailer
   CRC, under rule 4, stock's core-1 decoder run and its ten records,
   under rule 5, module 61's code bytes, and under rule 6, module 39's and
   those of module 33's data that an overlay covers.
3. Module 0 keeps the boot contract: code at 0x03050000 within the stock
   length, an 8-byte entry vector at 0x03004000 whose SP is 0x03004000 and
   whose reset address lies in the code, and .bss inside system RAM.
4. Modules 71..80, stock's core-1 decoders, are either stock, or each one's
   record describes a valid CE core-1 image (header magic, ABI version,
   length and CRC-32, core1/ABI.md) at CE_CODE_LOAD with no data or .bss,
   stored inside stock's decoder run, with no overlap and zeros between
   them but for overlays of rule 6 (tools/core1_programs.py). Core 0 checks the same header again
   before it loads a program.
5. Module 61, stock's voice-recorder overlay, is either stock, or its code
   bytes hold the interface's asset blob (magic NEOUIA01, version, length
   and CRC-32) from their first byte, then zeros but for overlays of rule
   6; its record and data stay stock. Neither module 1 nor module 8 loads or reads module 61
   (tools/ui_assets.py says why); module 0 checks the blob again at boot.
6. Module 39, stock's case-folding helpers for stock module 0, is either
   stock, or its code bytes hold module 0's overlay blob (magic NEOOVL01,
   version, length and CRC-32, each overlay inside it with its own CRC-32
   and no larger than the window, and the CRC-32 of the module 0 code in
   this image, the one the overlays were linked with) from their first
   byte, then zeros; an overlay that does not fit is after module 61's
   asset blob, after the core-1 programs, or over module 33's data, which
   stock module 0 alone loads and whose other bytes stay stock. Its record and data stay stock. Neither module 1 nor
   module 8 loads or reads module 39 (tools/overlays.py); module 0 checks
   each overlay's CRC-32 again before it runs it.

It says nothing about whether the firmware works once it runs. That is
tests/test_boot.py's job, and then hardware's.
"""
import argparse
import datetime as dt
import hashlib
import json
import struct
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[1] / 'ref'
sys.path.insert(0, str(REPO / 'tools'))
sys.path.insert(0, str(REPO / 'patches' / 'framework' / 'tools'))
from prepare_flash import audit, image_date  # noqa: E402
from rknano_image import Image, rk_crc32  # noqa: E402,F401  (rk_crc32 for tests)
from validate_grown import validate_grown  # noqa: E402

import core1_programs  # noqa: E402
import overlays  # noqa: E402
import ui_assets  # noqa: E402

TEMPLATE = REPO / 'DP3_V137.img'
TEMPLATE_SHA256 = 'fcc1cd3e35b46f1f8dbcb8da39fcc5eb3f1d469cdfade5e9c6ea3bd71ac6deef'
RECORD0 = (0x208, 0x228)
DATE = (0, 4)
CODE_EXEC = 0x03050000
DATA_EXEC = 0x03004000
ENTRY_SP = 0x03004000
RAM_END = 0x03050000                # the end of SYSRAM0
STOCK_MODULES = {1: 'boot validator', 8: 'installer'}


class Refused(Exception):
    pass


def allowed_spans(template, candidate, decoders=False, assets=False, overlay_blob=False, far=()):
    """Byte ranges that replacing module 0, with `decoders` modules 71..80,
    with `assets` module 61's code and with `overlay_blob` module 39's
    code and the overlays `far` in module 33, may change, as (start, end)."""
    t = Image(template)
    c = Image(candidate)
    mirror = t.u32(0x1F4)
    spans = [DATE, RECORD0, (mirror + DATE[0], mirror + DATE[1]),
             (mirror + RECORD0[0], mirror + RECORD0[1]),
             (len(template) - 4, len(template))]
    for kind in ('code', 'data'):
        t_off, t_len = t.module_region(0, kind)
        c_off, c_len = c.module_region(0, kind)
        if c_off != t_off or c_len > t_len:
            raise Refused(f'module 0 {kind} moved or grew: file {c_off:#x}+{c_len:#x}, '
                          f'stock {t_off:#x}+{t_len:#x}')
        spans.append((t_off, t_off + t_len))
    if decoders:
        spans += [core1_programs.stock_region(t), core1_programs.RECORDS]
    if assets:
        spans.append(ui_assets.region(t))
    if overlay_blob:
        spans.append(overlays.region(t))
        start, end = overlays.last_room(t)
        spans += [(a, b) for a, b in far if start <= a and b <= end]
    return sorted(spans)


def first_foreign_difference(template, candidate, spans):
    i = 0
    for start, end in spans + [(len(template), len(template))]:
        if template[i:start] != candidate[i:start]:
            j = next(k for k in range(i, start) if template[k] != candidate[k])
            return j
        i = max(i, end)
    return None


def owner(template, offset):
    """Name what a file offset belongs to, for the refusal message."""
    t = Image(template)
    for m in t.modules:
        for kind in ('code', 'data'):
            off, n = t.module_region(m['index'], kind)
            if n and off <= offset < off + n:
                return f'module {m["index"]} {kind}'
    for name, s in t.sections.items():
        if s['offset'] <= offset < s['offset'] + s['length']:
            return f'{name} resources'
    return 'header or padding'


def check_module0(candidate):
    c = Image(candidate)
    m = c.modules[0]
    code_off, code_len = c.module_region(0, 'code')
    data_off, data_len = c.module_region(0, 'data')
    if m['code_exec'] != CODE_EXEC:
        raise Refused(f'module 0 code executes at {m["code_exec"]:#x}, not {CODE_EXEC:#x}')
    if m['data_exec'] != DATA_EXEC or data_len != 8:
        raise Refused(f'module 0 data must be the 8-byte entry vector at {DATA_EXEC:#x}, '
                      f'found {data_len} bytes at {m["data_exec"]:#x}')
    sp, reset = struct.unpack_from('<II', candidate, data_off)
    if sp != ENTRY_SP:
        raise Refused(f'entry vector SP {sp:#x}, not {ENTRY_SP:#x}')
    if not reset & 1 or not CODE_EXEC <= (reset & ~1) < CODE_EXEC + code_len:
        raise Refused(f'entry vector reset {reset:#x} is not a Thumb address inside module 0 code')
    bss_lo, bss_hi = m['bss_exec'], m['bss_exec'] + m['bss_len']
    if m['bss_len'] and not (DATA_EXEC + 8 <= bss_lo and bss_hi <= RAM_END):
        raise Refused(f'module 0 .bss {bss_lo:#x}..{bss_hi:#x} leaves system RAM')
    return {'code_bytes': code_len, 'entry_reset': hex(reset),
            'bss': f'{bss_lo:#x}..{bss_hi:#x}'}


def gate(candidate, template):
    if hashlib.sha256(template).hexdigest() != TEMPLATE_SHA256:
        raise Refused('reference is not stock DP3_V137.img')
    if len(candidate) != len(template):
        raise Refused(f'length {len(candidate)} differs from stock {len(template)}')
    try:
        pkg = audit(candidate)
        validate_grown(candidate)
    except ValueError as e:
        raise Refused(f'package check: {e}') from e
    t, c = Image(template), Image(candidate)
    try:
        linked = overlays.check_packed(t, c)
    except overlays.Bad as e:
        raise Refused(f'overlays: {e}') from e
    far = linked['far'] if linked != 'stock' else ()
    try:
        decoders = core1_programs.check_packed(t, c, far)
    except core1_programs.Bad as e:
        raise Refused(f'core-1 modules: {e}') from e
    try:
        assets = ui_assets.check_packed(t, c, far)
    except ui_assets.Bad as e:
        raise Refused(f'interface assets: {e}') from e
    spans = allowed_spans(template, candidate, decoders != 'stock', assets != 'stock',
                          linked != 'stock', far)
    at = first_foreign_difference(template, candidate, spans)
    if at is not None:
        raise Refused(f'byte {at:#x} ({owner(template, at)}) differs from the flashed template')
    for index, name in STOCK_MODULES.items():
        if t.modules[index] != c.modules[index]:
            raise Refused(f'module {index} ({name}) record differs from stock')
    report = {'candidate_sha256': pkg['sha256'],
              'header_date': pkg['header_date'],
              'template_header_date': image_date(template).isoformat(),
              'package': 'passed', 'outside_modules_0_33_39_61_and_71_80': 'identical to stock V137',
              'core1_modules': decoders if decoders == 'stock' else
              {str(i): entry for i, entry in decoders.items()},
              'ui_assets': assets,
              'overlays': linked,
              'stock_modules_unchanged': sorted(STOCK_MODULES.values()),
              'module0': check_module0(candidate),
              'scope': 'flash and boot-path acceptance only; runtime behaviour is not checked'}
    if dt.date.fromisoformat(pkg['header_date']) <= image_date(template):
        report['warning'] = 'header date is not newer than stock V137'
    return report


def main():
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument('image', type=Path)
    ap.add_argument('--template', type=Path, default=TEMPLATE)
    a = ap.parse_args()
    try:
        report = gate(a.image.read_bytes(), a.template.read_bytes())
    except Refused as e:
        print(f'flash gate: refused: {e}', file=sys.stderr)
        return 1
    print(json.dumps(report, indent=1))
    print('flash gate: passed', file=sys.stderr)
    return 0


if __name__ == '__main__':
    sys.exit(main())
