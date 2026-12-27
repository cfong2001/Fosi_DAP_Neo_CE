#!/usr/bin/env python3
"""Core 0's RAM map: every region module 0 uses, what fills it, and a check.

Reads the module 0 ELF (sections, and symbols through arm-none-eabi-nm) and
prints each region of device/neo.ld with its use and what is left, then
every symbol of RAM of at least --large bytes. With --check it fails when:

1. a section lies outside its region, so this file and neo.ld disagree;
2. a region has less free than its reserve (RESERVE), or the overlay
   window cannot hold the largest overlay;
3. stock RAM that the update path hands to module 8 (crates/update's
   stock.rs: the name template, SAVEINFO, the fw2 and booted-slot globals,
   module 8's BSS) is not inside a symbol idle while it installs (IDLE):
   module 8 would overwrite something live;
4. a segment of a stock record that runs around this image (modules 1, 2
   and 4 before reset, module 8 in the update path) lies in RAM this
   image took because no record loads it (UNLOADED), or module 8's code
   and context words leave the gap between the overlay window and
   HIGH_RAM.

tests/test_update.py runs stock's own boot detection and installer in
emulation and requires that they write none of UNLOADED either, and
tests/machine.py refuses any write of this image outside its sections.
The stacks are not in the ELF's numbers: tests/test_latency.py measures
the handlers' peak and requires 1 KiB left.

Usage: python3 tools/ram_map.py [--check] [--large BYTES] [ELF]
"""
import argparse
import re
import subprocess
import sys
from pathlib import Path

FIRMWARE = Path(__file__).resolve().parents[1]
REPO = FIRMWARE / 'ref'
sys.path.insert(0, str(REPO / 'tools'))
sys.path.insert(0, str(FIRMWARE / 'tools'))
from rknano_image import Image  # noqa: E402

import pack  # noqa: E402

ELF = FIRMWARE / 'target' / 'thumbv7m-none-eabi' / 'release' / 'neo-device'
STOCK = REPO / 'DP3_V137.img'
STOCK_RS = FIRMWARE / 'crates' / 'update' / 'src' / 'stock.rs'

# device/neo.ld's regions: (name, start, end, sections, what).
STACK = ('STACK', 0x03000000, 0x03004000, (), 'the thread stack (fixed by the boot contract)')
RAM = ('RAM', 0x03004000, 0x03050000, ('.data', '.bss'), 'SYSRAM0: the entry vector, then .bss')
CODE = ('CODE', 0x03050000, 0x03077000, ('.code',), 'module 0 code room, loaded by module 1')
TAIL_RAM = ('TAIL_RAM', 0x03077000, 0x0307A000, ('.tail_ram',), 'the top of the stock code length, not loaded')
WINDOW = ('OVERLAY_WINDOW', 0x0307A000, 0x0307E53C, (), 'one overlay at a time')
MODULE8 = ('MODULE8', 0x0307E53C, 0x0307E95C, (), 'stock module 8 and two context words, only while it installs')
HIGH_RAM = ('HIGH_RAM', 0x0307E960, 0x0309F4AC, ('.high_ram',), 'SYSRAM1 above module 8, to module 39\'s top')
REGIONS = (STACK, RAM, CODE, TAIL_RAM, WINDOW, MODULE8, HIGH_RAM)
# Bytes each region keeps free at least: a build that takes more fails.
RESERVE = {'RAM': 1024, 'CODE': 1024, 'TAIL_RAM': 1024, 'HIGH_RAM': 1024}
# RAM no record of the boot chain or the update path loads, taken in unit
# 4e: SYSRAM0's last 16 KiB, the code length's top, the gap above module
# 8's context words, and the top of module 39's record.
UNLOADED = ((0x0304C000, 0x03050000), (0x03077000, 0x0307A000), (0x0307E95C, 0x0307F000),
            (0x0309F000, 0x0309F4AC))
# Symbols nothing uses while module 8 installs: interrupts are off and the
# library has not started (device/src/update.rs).
IDLE = ('neo_device::HANDLER_STACK', 'neo_device::library::ARENA')
# Stock modules that run around this image: 1, 2 and 4 before reset, 8 in
# the update path.
AROUND = (1, 2, 4, 8)


class Refused(Exception):
    pass


def stock_ram():
    """[(what, start, end)] of stock RAM crates/update/src/stock.rs gives module 8."""
    text = STOCK_RS.read_text()

    def const(name):
        m = re.search(rf'pub const {name}: (?:u32|usize) = (0x[0-9A-Fa-f_]+);', text)
        if not m:
            raise Refused(f'{STOCK_RS.name} has no const {name}')
        return int(m.group(1).replace('_', ''), 16)
    m = re.search(r'pub const TEMPLATE: &\[u8; (\d+)\]', text)
    if not m:
        raise Refused(f'{STOCK_RS.name} has no TEMPLATE')
    template = int(m.group(1))
    saveinfo = const('SAVEINFO')
    return [('the name template', const('TEMPLATE_AT'), const('TEMPLATE_AT') + template),
            ('SAVEINFO to the version halfword', saveinfo, saveinfo + const('VERSION') + 2),
            ('the fw2 base and booted-slot globals', const('FW2_AT'), const('BOOTED_AT') + 1),
            ('module 8\'s BSS', const('BSS_AT'), const('BSS_AT') + const('BSS_LEN'))]


def symbols(elf):
    """[(address, size, name)] of RAM symbols, demangled."""
    out = subprocess.run(['arm-none-eabi-nm', '-S', '-C', str(elf)], check=True,
                         capture_output=True, text=True).stdout
    found = []
    for line in out.splitlines():
        parts = line.split(None, 3)
        if len(parts) == 4 and parts[2] in 'bBdD':
            found.append((int(parts[0], 16), int(parts[1], 16), parts[3]))
    return found


def region_of(address):
    return next((r for r in REGIONS if r[1] <= address < r[2]), None)


def measure(sections):
    """{region: (used, free)} and the overlays' sizes; refuses a section
    outside its region."""
    used = {r[0]: 0 for r in REGIONS}
    overlays = {}
    for label, (_, addr, size, _) in sections.items():
        if label.startswith('.overlay.'):
            if not (WINDOW[1] == addr and addr + size <= WINDOW[2]):
                raise Refused(f'overlay {label} at {addr:#x}+{size} leaves the window')
            overlays[label[len('.overlay.'):]] = size
            used[WINDOW[0]] = max(used[WINDOW[0]], size)
            continue
        region = next((r for r in REGIONS if label in r[3]), None)
        if region is None:
            raise Refused(f'section {label} belongs to no region of this map')
        if not (region[1] <= addr and addr + size <= region[2]):
            raise Refused(f'{label} at {addr:#x}..{addr + size:#x} leaves {region[0]} '
                          f'{region[1]:#x}..{region[2]:#x}')
        used[region[0]] += size
    used[STACK[0]] = STACK[2] - STACK[1]
    used[MODULE8[0]] = MODULE8[2] - MODULE8[1]
    return {name: (used[name], end - start - used[name]) for name, start, end, *_ in REGIONS}, overlays


def check_reserves(usage):
    for name, reserve in RESERVE.items():
        if usage[name][1] < reserve:
            raise Refused(f'{name} has {usage[name][1]} bytes free, under its reserve of {reserve}')


def check_module8(syms):
    idle = [(a, a + n, name) for a, n, name in syms if name in IDLE]
    if len(idle) != len(IDLE):
        raise Refused(f'symbols {IDLE} not all found')
    for what, start, end in stock_ram():
        if not any(a <= start and end <= b for a, b, _ in idle):
            raise Refused(f'{what} ({start:#x}..{end:#x}), which module 8 writes, is not inside '
                          f'a symbol idle while it installs ({", ".join(IDLE)})')


def check_records(stock):
    image = Image(stock)
    for index in AROUND:
        m = image.modules[index]
        for kind in ('code', 'data', 'bss'):
            start, n = m[f'{kind}_exec'], m[f'{kind}_len']
            for lo, hi in UNLOADED:
                if n and start < hi and lo < start + n:
                    raise Refused(f'module {index} {kind} {start:#x}..{start + n:#x} loads into '
                                  f'{lo:#x}..{hi:#x}, which this image takes')
    m = image.modules[8]
    if not (MODULE8[1] == m['code_exec'] and m['code_exec'] + m['code_len'] + 8 <= MODULE8[2] < HIGH_RAM[1]):
        raise Refused('module 8\'s code and context words leave the gap below HIGH_RAM')


def report(usage, overlays, syms, large):
    lines = ['region          range                   size     used     free  reserve  what']
    for name, start, end, _, what in REGIONS:
        used, free = usage[name]
        reserve = RESERVE.get(name, '')
        if name == WINDOW[0]:
            what = f'{what}: the largest of {", ".join(f"{k} {v:,}" for k, v in sorted(overlays.items()))}'
        lines.append(f'{name:<15} {start:#010x}..{end:#010x} {end - start:>8,} {used:>8,} {free:>8,} '
                     f'{reserve:>8}  {what}')
    ram = [n for n in ('RAM', 'TAIL_RAM', 'HIGH_RAM')]
    lines.append(f'free RAM: {sum(usage[n][1] for n in ram):,} bytes ('
                 + ', '.join(f'{n} {usage[n][1]:,}' for n in ram) + ')')
    lines.append(f'symbols of {large:,} bytes or more:')
    for addr, size, name in sorted(syms, key=lambda s: -s[1]):
        if size >= large:
            region = region_of(addr)
            lines.append(f'  {size:>8,}  {addr:#010x}  {region[0] if region else "?":<9} {name}')
    return '\n'.join(lines)


def main():
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument('elf', nargs='?', type=Path, default=ELF)
    ap.add_argument('--check', action='store_true', help='fail on any refusal')
    ap.add_argument('--large', type=int, default=1024, help='list symbols of at least this size')
    ap.add_argument('--stock', type=Path, default=STOCK)
    args = ap.parse_args()
    try:
        sections = pack.elf_sections(args.elf.read_bytes())
        syms = symbols(args.elf)
        usage, overlays = measure(sections)
        print(report(usage, overlays, syms, args.large))
        if args.check:
            check_reserves(usage)
            check_module8(syms)
            check_records(args.stock.read_bytes())
            print('ram map: every section in its region, every reserve kept, module 8\'s stock RAM '
                  'inside idle symbols, no record around this image loads RAM it took')
    except (Refused, pack.Refused) as e:
        print(f'ram map: refused: {e}', file=sys.stderr)
        sys.exit(1)


if __name__ == '__main__':
    main()
