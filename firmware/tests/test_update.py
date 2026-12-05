#!/usr/bin/env python3
"""The stock update path, in emulation, against stock's own run.

The eMMC is laid out as on the measured unit (release/
FIRST_DEVICE_QUALIFICATION.md): an ID block whose firmware area is 96 MiB,
the packed image as fw1, and DAP Sys at device-3 sector 0x30000, an MBR
disk with its FAT32 volume 64 sectors in.

1. Stock: modules 0, 1 and 8 of DP3_V137.img under Unicorn on that eMMC
   (tests/stock_storage.py's controller model) run what stock's boot does:
   device-3 init 0x0305ebe4, the DAP Sys mount 0x0305791a(2), module 1's
   detection 0x0307d5cc, the SAVEINFO bytes module 21 sets, and the
   installer 0x0307e64c. Its writes, in order, are the reference.
2. This image boots on the same eMMC with RKNANOFW.IMG =
   release/DP3_V137_CE_minimal.img on DAP Sys. It must make exactly
   stock's writes in stock's order, leave both slots (device-3 sectors 0
   and 0x18000) holding the file's 13 MiB transfer, start the watchdog
   with the shortest timeout, say so on the screen, and the watchdog
   resets the chip.
3. No update file: no write, and boot reaches the main loop. The watchdog
   starts only after the update path, as the guard's (TORR 0xD).
4. A file with a bad magic (DP3_V137.IMG) and one whose mirror differs
   (RKNANOFW.IMG): no write, the reason on the screen, then the main loop,
   again with only the guard's watchdog.
5. The next boot with the file still on DAP Sys. Stock, on the eMMC its
   install left, with module 0's RAM reset, SAVEINFO as its settings save
   kept it and module 21's own Service handler 0x0307d2c4 run: it detects
   the file and installs it again, every block once more. This image, on
   the same eMMC with itself in the 0x7800 slot (a Rockusb-flashed unit
   whose newer header date wins the validator): fw1 already holds the
   file, so it writes nothing and says to remove the file.

Through 1 and 5, modules 1 and 8 write none of the RAM this image took
because no record of the boot chain or the update path loads it
(tools/ram_map.py, UNLOADED). Stock module 0's own file code does keep
a buffer there, just past its code (0x03079C14..0x03079E1C); this image
replaces that code, and tests/machine.py refuses any write of its own
run outside its sections.

Needs: ./build.sh (out/neo.img). Takes a few minutes: each install moves
26 MiB through the emulated controller.

Usage: python3 firmware/tests/test_update.py [image]
"""
import re
import struct
import sys
import time
from pathlib import Path

from unicorn import UC_HOOK_CODE, UC_HOOK_MEM_WRITE
from unicorn.arm_const import UC_ARM_REG_LR, UC_ARM_REG_PC, UC_ARM_REG_R0, UC_ARM_REG_R1, UC_ARM_REG_R2, UC_ARM_REG_R3, UC_ARM_REG_SP

FIRMWARE = Path(__file__).resolve().parents[1]
REPO = FIRMWARE / 'ref'
sys.path.insert(0, str(FIRMWARE / 'tests'))
sys.path.insert(0, str(FIRMWARE / 'tools'))
import mmc_model  # noqa: E402
import ram_map  # noqa: E402
import stock_oracle  # noqa: E402
import stock_storage  # noqa: E402
import test_play  # noqa: E402
from machine import Board, ChipReset  # noqa: E402
from rknano_image import Image  # noqa: E402

UPDATE = REPO / 'release' / 'DP3_V137_CE_minimal.img'
STOCK = REPO / 'DP3_V137.img'
FONT = FIRMWARE / 'crates' / 'hal' / 'src' / 'font.rs'
EMMC_BLOCKS = 0x78000            # 240 MiB, the measured unit's flash-info
DEVICE3 = 0x2000
FIRMWARE_MIB = 96                # DAP Sys at device-3 sector 0x30000
FIRMWARE_SECTORS = FIRMWARE_MIB << 11
FW2 = FIRMWARE_SECTORS >> 1
DAP_SYS = DEVICE3 + FIRMWARE_SECTORS
PARTITION = 0x40
TRANSFER = 0xD00000              # (mirror + 0x104000) & ~0xFFFFF for the file
MODULE8_CODE = (0x0307E53C, 0x0307E95C)   # module 8 and the two context words
WDT = {0x40120000: 'CR', 0x40120004: 'TORR', 0x4012000C: 'CRR'}
# The guard's start after the update path returns (device/src/guard.rs).
GUARD_START = [('CR', 0x16), ('TORR', 0xD), ('CRR', 0x76), ('CR', 0x17)]
BOOT_LIMIT = 40_000_000
INSTALL_LIMIT = 4_000_000_000


def emmc(fw1, files):
    """The block source: ID block, fw1 and DAP Sys holding `files`."""
    fat, fat_total = test_play.fat32(files)
    idb = bytearray(1024)
    struct.pack_into('<I', idb, 0, 0xFCDC8C3B)
    idb[0x20A:0x20E] = b'NANO'
    struct.pack_into('<H', idb, 0x202, FIRMWARE_MIB)
    mbr = bytearray(512)
    mbr[446 + 4] = 0x0C
    struct.pack_into('<II', mbr, 446 + 8, PARTITION, fat_total)
    mbr[510:512] = b'\x55\xaa'

    def block(lba):
        if 0x40 <= lba < 0x42:
            return bytes(idb[(lba - 0x40) * 512:][:512])
        at = (lba - DEVICE3) * 512
        if 0 <= at < len(fw1):
            return fw1[at:at + 512].ljust(512, b'\0')
        if lba == DAP_SYS:
            return bytes(mbr)
        if 0 <= lba - DAP_SYS - PARTITION < fat_total:
            return fat(lba - DAP_SYS - PARTITION)
        return bytes(512)
    return block


def writes(events, card):
    """(lba, data) per block written, in order."""
    out = []
    for event in events:
        if event.startswith('block w '):
            out.append(int(event.split()[2]))
    return out, dict(card.written)


class Writable(mmc_model.Emmc):
    def __init__(self, blocks, total, events):
        super().__init__(blocks, total, events, writable=True)


# The code of modules 1 and 8, which run around this image (module 8 over
# module 1's tail).
AROUND = (0x0307D164, 0x0307E954)


def watch_unloaded(uc):
    """Every (pc, address) of a write into ram_map.UNLOADED, as it happens."""
    seen = []

    def hook(uc, _access, address, *_):
        seen.append((uc.reg_read(UC_ARM_REG_PC), address))
    for lo, hi in ram_map.UNLOADED:
        uc.hook_add(UC_HOOK_MEM_WRITE, hook, begin=lo, end=hi - 1)
    return seen


def stock_install(fw1, files):
    """Stock's boot-time detection and module 21's install, under Unicorn."""
    image = Image(STOCK.read_bytes())
    storage = stock_storage.Storage(stock_oracle.Stock, image, stock_storage.EMMC, Writable,
                                    emmc(fw1, files), EMMC_BLOCKS)
    stock = storage.stock
    storage.unloaded = watch_unloaded(stock.uc)
    for index in (1, 8):          # module 8 loads over module 1's tail, as in stock
        record = image.modules[index]
        for kind in ('code', 'data'):
            off, length = image.module_region(index, kind)
            stock.uc.mem_write(record[f'{kind}_exec'], image.raw[off:off + length])
    # Leaves: the debug log, the watchdog restart, the scheduler lock pair,
    # and three of module 1's helpers that touch no storage.
    for address in (0x0305C86A, 0x030611E0, 0x0307E500, 0x03067BD2, 0x0305CEEC):
        stock.stubs[address] = None
    for address in (0x0306660A, 0x03066662):
        stock.stubs[address] = lambda: 0

    def call(function, *args):
        for reg, arg in zip((UC_ARM_REG_R0, UC_ARM_REG_R1, UC_ARM_REG_R2, UC_ARM_REG_R3), args):
            stock.uc.reg_write(reg, arg)
        stock.uc.reg_write(UC_ARM_REG_SP, 0x03004000)
        stock.uc.reg_write(UC_ARM_REG_LR, stock_oracle.SENTINEL | 1)
        stock.uc.emu_start(function | 1, stock_oracle.SENTINEL, count=INSTALL_LIMIT)
        return stock.uc.reg_read(UC_ARM_REG_R0)
    stock.call = call
    assert storage.run(0x0305EBE4)[0] == 0, 'stock device-3 init failed'
    assert (stock.word(0x0302433C), stock.word(0x03024340)) == (FIRMWARE_SECTORS, FW2)
    assert storage.run(0x0305791A, 2)[0] == 0, 'stock did not mount DAP Sys'
    storage.run(0x0307D5CC)
    version = struct.unpack('<H', stock.uc.mem_read(stock_oracle.SAVEINFO + 0x2DB, 2))[0]
    flags = stock.word(0x03023CF8 + 4 * (0x18C >> 5))
    assert flags >> (0x18C & 31) & 1, 'module 1 posted no update'
    for offset, value in ((0x29, b'\x02'), (0x3E, b'\x01\x00'), (0x0F, b'\x02'), (0x0E, b'\x02')):
        stock.uc.mem_write(stock_oracle.SAVEINFO + offset, value)
    result, events = storage.run(0x0307E64C)
    return result, version, writes(events, storage.card), storage


def stock_reboot(storage):
    """Stock's next boot on the eMMC its install left, the file still there:
    module 0's reset (data reloaded, .bss 0x030059ac..0x030247c0 zeroed),
    SAVEINFO as the settings save 0x0306ca10 at 0x0307d43c kept it, module
    1's detection, then module 21's Service. Returns whether it entered the
    installer, the installer's result and the blocks written."""
    image, stock = Image(STOCK.read_bytes()), storage.stock
    saveinfo = bytes(stock.uc.mem_read(stock_oracle.SAVEINFO, 0x300))

    def load(index, kinds=('code', 'data')):
        for kind in kinds:
            off, length = image.module_region(index, kind)
            stock.uc.mem_write(image.modules[index][f'{kind}_exec'], image.raw[off:off + length])
    load(0, ('data',))
    stock.uc.mem_write(0x030059AC, bytes(0x1EE14))
    stock.uc.mem_write(stock_oracle.SAVEINFO, saveinfo)
    load(1)
    assert storage.run(0x0305EBE4)[0] == 0 and storage.run(0x0305791A, 2)[0] == 0
    storage.run(0x0307D5CC)
    assert stock.word(0x03023CF8 + 4 * (0x18C >> 5)) >> (0x18C & 31) & 1, 'no update posted'
    load(21)
    load(8, ('code',))
    stock.uc.mem_write(0x030249D0, bytes(0x4000))
    # Drawing, the time getters, the settings read and save, audio stop
    # and the loader (module 8 is in place) are leaves; the success path's
    # `b .` at 0x0307d444 ends the run.
    for address in (0x0306316E, 0x0306314A, 0x03063700, 0x03063242, 0x0306448A, 0x0306CA8C,
                    0x0306CA10, 0x030570A4, 0x03067870):
        stock.stubs[address] = None
    stock.stubs[0x0307D444] = lambda: stock.jump(stock_oracle.SENTINEL)
    entered = []
    stock.uc.hook_add(UC_HOOK_CODE, lambda uc, address, size, _: entered.append(uc.reg_read(UC_ARM_REG_R0)),
                      begin=0x0307D388, end=0x0307D388)
    _, events = storage.run(0x0307D2C4)
    return entered, sum(e.startswith('block w ') for e in events)


def glyphs():
    rows = re.findall(r'\[((?:0x[0-9A-Fa-f]{2},?\s*){16})\]', FONT.read_text())
    return {tuple(int(v, 16) for v in re.findall(r'0x[0-9A-Fa-f]{2}', row)): chr(0x20 + i)
            for i, row in enumerate(rows)}


def lines(panel):
    """The text lines drawn, in order: each white-on-black 16-row window."""
    font, out, i = glyphs(), [], 0
    window = [0, 0, 0, 0]
    while i < len(panel):
        kind, byte = panel[i]
        i += 1
        if kind != 'c':
            continue
        if byte in (0x2A, 0x2B):
            data = [b for _, b in panel[i:i + 4]]
            i += 4
            start, end = data[0] << 8 | data[1], data[2] << 8 | data[3]
            if byte == 0x2A:
                window[0], window[1] = start, end
            else:
                window[2], window[3] = start, end
        elif byte == 0x2C:
            width, height = window[1] - window[0] + 1, window[3] - window[2] + 1
            count = 2 * width * height
            data = [b for _, b in panel[i:i + count]]
            i += count
            if height != 16 or width % 8:
                continue
            pixels = [data[k] << 8 | data[k + 1] for k in range(0, len(data), 2)]
            text = ''
            for cell in range(width // 8):
                rows = tuple(sum(0x80 >> c for c in range(8) if pixels[r * width + cell * 8 + c] == 0xFFFF)
                             for r in range(16))
                text += font.get(rows, '\0')
            if '\0' not in text:
                out.append(text.rstrip())
    return out


def guard_only(watchdog):
    """The guard started the watchdog and fed it; nothing set the shortest timeout."""
    return watchdog[:4] == GUARD_START and ('TORR', 0) not in watchdog


def boot(fw1, files, limit=BOOT_LIMIT):
    board = Board(fw1, emmc=emmc(fw1, files), overlay=MODULE8_CODE, emmc_blocks_total=EMMC_BLOCKS)
    watchdog = []
    on_write = board._on_register_write

    def record(address, value):
        if address in WDT:
            watchdog.append((WDT[address], value))
        on_write(address, value)
    board._on_register_write = record
    started = time.time()
    board.start(limit=limit)
    return board, watchdog, time.time() - started


def main():
    path = Path(sys.argv[1]) if len(sys.argv) > 1 else FIRMWARE / 'out' / 'neo.img'
    fw1 = path.read_bytes()
    update = UPDATE.read_bytes()
    files = [('README  TXT', b'DAP Sys\n'), ('RKNANOFWIMG', update)]

    started = time.time()
    result, version, (stock_order, stock_blocks), storage = stock_install(fw1, files)
    assert result == 0 and version == 0xFFFF, f'stock install returned {result:#x}, version {version:#x}'
    around = [(pc, at) for pc, at in storage.unloaded if AROUND[0] <= pc < AROUND[1]]
    assert not around, f'module 1 or 8 wrote RAM this image took: {around[:4]}'
    print(f'stock: modules 0, 1 and 8 chose RKNANOFW.IMG and wrote {len(stock_order)} blocks '
          f'in {time.time() - started:.0f} s; modules 1 and 8 wrote none of the RAM this image took '
          f'({sum(hi - lo for lo, hi in ram_map.UNLOADED):,} bytes); stock module 0 wrote '
          + (f'{min(at for _, at in storage.unloaded):#010x}..{max(at for _, at in storage.unloaded) + 4:#010x}'
             if storage.unloaded else 'none'))

    board, watchdog, seconds = boot(fw1, files, INSTALL_LIMIT)
    order, blocks = writes(board.emmc_events, board.emmc.card)
    if order != stock_order:
        first = next((i for i, (a, b) in enumerate(zip(order, stock_order)) if a != b),
                     min(len(order), len(stock_order)))
        raise AssertionError(f'write {first} of {len(order)} differs from stock\'s {len(stock_order)}')
    assert blocks == stock_blocks, 'written data differs from stock'
    for name, start in (('fw1', 0), ('fw2', FW2)):
        got = b''.join(blocks[DEVICE3 + start + n] for n in range(TRANSFER // 512))
        assert got == update[:TRANSFER], f'{name} does not hold the file'
    assert watchdog == [('CR', 0x16), ('TORR', 0), ('CRR', 0x76), ('CR', 0x17)], watchdog
    shown = lines(board.panel)
    assert 'Installed. Restarting.' in shown, shown
    try:
        board.run_for(100)
        raise AssertionError('the watchdog did not reset the chip after the install')
    except ChipReset:
        pass
    print(f'this image: the same {len(order)} block writes in stock\'s order and data ({seconds:.0f} s); '
          f'fw1 and fw2 (sector {FW2:#x}) hold the file\'s {TRANSFER >> 20} MiB; watchdog started '
          f'with TORR 0 and reset the chip; screen: {shown[-1]!r}; stack {board.stack_used()} of 16384 bytes '
          f'used')

    board, watchdog, _ = boot(fw1, files[:1])
    assert not board.emmc.card.written and guard_only(watchdog), 'wrote without an update file'
    print(f'no update file: no write, main loop wfi at {board.stop_at:#010x}')

    header = bytearray(update[:0x200000])
    header[0x1F8] ^= 0x20
    mirror = bytearray(update)
    mirror[0x10] ^= 1
    for name, data, reason in (('DP3_V137IMG', bytes(header), 'not a firmware image'),
                               ('RKNANOFWIMG', bytes(mirror), 'its header copy differs')):
        board, watchdog, _ = boot(fw1, files[:1] + [(name, data)])
        assert not board.emmc.card.written and guard_only(watchdog), f'{name}: wrote a refused file'
        shown = lines(board.panel)
        assert 'Not installed:' in shown and reason in shown, shown
        print(f'{name[:8].rstrip()}.{name[8:]} ({reason}): no write, the reason shown, then the '
              f'main loop at {board.stop_at:#010x}')
    started = time.time()
    entered, rewritten = stock_reboot(storage)
    assert entered == [0] and rewritten == len(stock_order), (entered, rewritten)
    around = [(pc, at) for pc, at in storage.unloaded if AROUND[0] <= pc < AROUND[1]]
    assert not around, f'module 1, 21 or 8 wrote RAM this image took: {around[:4]}'
    installed = storage.card.written
    for start in (0, FW2):
        assert all(installed[DEVICE3 + start + n] == update[n * 512:n * 512 + 512]
                   for n in range(TRANSFER // 512))
    print(f'stock, next boot with the file still there: module 21 installed it again, all {rewritten} '
          f'blocks rewritten; modules 1 and 8 wrote none of the RAM this image took '
          f'({time.time() - started:.0f} s)')

    left = dict(installed)
    base = emmc(fw1, files)
    shadow = 0x7800 * 512

    def reboot(lba):
        at = (lba - DEVICE3) * 512 - shadow
        if 0 <= at < len(fw1):
            return fw1[at:at + 512].ljust(512, b'\0')
        return left.get(lba) or base(lba)
    started = time.time()
    board = Board(fw1, emmc=reboot, overlay=MODULE8_CODE, emmc_blocks_total=EMMC_BLOCKS)
    board.start(limit=INSTALL_LIMIT)
    assert not board.emmc.card.written, 'reinstalled a file fw1 already holds'
    shown = lines(board.panel)
    assert 'Update already installed.' in shown and 'Remove the file from DAP Sys.' in shown, shown
    print(f'this image, next boot (itself in slot 0x7800, fw1 = the file): no write, \'Update already '
          f'installed.\' shown, main loop at {board.stop_at:#010x} ({time.time() - started:.0f} s)')
    print('test_update: passed')


if __name__ == '__main__':
    main()
