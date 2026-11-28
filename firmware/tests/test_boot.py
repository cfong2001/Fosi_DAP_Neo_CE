#!/usr/bin/env python3
"""Boot a packed image under Unicorn the way stock module 1 starts module 0.

The emulated loader copies module 0's code and data to the addresses in its
module record, leaves every other byte of RAM stale, then starts the core
from the entry vector at 0x03004000. The firmware must reach a wfi idle loop
within a bounded instruction count, with .bss zeroed, interrupts masked and
VTOR on its own vector table. Every fetch and data access must fall inside a
declared region with the right permission.

A second run starts from a hostile SP inside HIGH_RAM, where module 1 runs,
to show the reset path takes its own stack instead of trusting the loader's.

Usage: python3 firmware/tests/test_boot.py [image]  (default firmware/out/neo.img)
"""
import struct
import sys
from pathlib import Path

from unicorn import (UC_ARCH_ARM, UC_HOOK_CODE, UC_HOOK_MEM_INVALID, UC_HOOK_MEM_READ,
                     UC_HOOK_MEM_WRITE, UC_MEM_WRITE, UC_MODE_MCLASS, UC_MODE_THUMB, Uc, UcError)
from unicorn.arm_const import (UC_ARM_REG_PC, UC_ARM_REG_PRIMASK, UC_ARM_REG_SP,
                               UC_CPU_ARM_CORTEX_M3)

FIRMWARE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(FIRMWARE.parent / 'tools'))
from rknano_image import Image  # noqa: E402

STACK = (0x03000000, 0x03004000)
RAM = (0x03004000, 0x0304C000)
CODE_BASE = 0x03050000
HIGH_RAM = (0x0307A000, 0x0309F000)
SCS = (0xE000E000, 0xE000F000)
ENTRY_VECTOR = 0x03004000
STALE = 0xA5
WFI = b'\x30\xbf'
VTOR = 0xE000ED08
SYST_CSR = 0xE000E010
SCS_WRITABLE = ({0xE000ED24, SYST_CSR, VTOR, 0xE000ED0C}
                | {0xE000E180 + 4 * i for i in range(8)}
                | {0xE000E280 + 4 * i for i in range(8)})
IDLE_LAPS = 3
IDLE_LAP_LIMIT = 32


def page_up(n):
    return (n + 0xFFF) & ~0xFFF


class Board:
    """The emulated core with module 0 loaded and every access recorded."""

    def __init__(self, raw):
        image = Image(raw)
        record = image.modules[0]
        code_off, code_len = image.module_region(0, 'code')
        data_off, data_len = image.module_region(0, 'data')
        self.code = (CODE_BASE, CODE_BASE + code_len)
        self.bss = (record['bss_exec'], record['bss_exec'] + record['bss_len'])
        assert record['code_exec'] == CODE_BASE and record['data_exec'] == ENTRY_VECTOR
        self.entry = raw[data_off:data_off + data_len]

        self.uc = Uc(UC_ARCH_ARM, UC_MODE_THUMB | UC_MODE_MCLASS)
        self.uc.ctl_set_cpu_model(UC_CPU_ARM_CORTEX_M3)
        for start, end in (STACK, RAM, (CODE_BASE, page_up(self.code[1])), HIGH_RAM):
            self.uc.mem_map(start, end - start)
            self.uc.mem_write(start, bytes([STALE]) * (end - start))
        self.uc.mem_map(SCS[0], SCS[1] - SCS[0])
        self.uc.mem_write(CODE_BASE, raw[code_off:code_off + code_len])
        self.uc.mem_write(ENTRY_VECTOR, self.entry)

        self.steps = 0
        self.stop_at = None
        self.faults = []
        self.writes = []
        self.uc.hook_add(UC_HOOK_CODE, self._on_code)
        self.uc.hook_add(UC_HOOK_MEM_READ | UC_HOOK_MEM_WRITE, self._on_access)
        self.uc.hook_add(UC_HOOK_MEM_INVALID, self._on_invalid)

    def _on_code(self, uc, address, size, _):
        if not self.code[0] <= address < self.code[1]:
            self.faults.append(f'fetch at {address:#010x}, outside code {self.code[0]:#x}..{self.code[1]:#x}')
            uc.emu_stop()
        elif bytes(uc.mem_read(address, 2)) == WFI:
            self.stop_at = address
            uc.emu_stop()
        else:
            self.steps += 1

    def _on_access(self, uc, access, address, size, value, _):
        end = address + size
        inside = lambda region: region[0] <= address and end <= region[1]  # noqa: E731
        if access == UC_MEM_WRITE:
            self.writes.append((address, size))
            ok = inside(STACK) or inside(self.bss) or (inside(SCS) and address in SCS_WRITABLE)
        else:
            ok = inside(STACK) or inside(RAM) or inside(self.code)
        if not ok:
            kind = 'write' if access == UC_MEM_WRITE else 'read'
            self.faults.append(f'{kind} of {size} bytes at {address:#010x}')

    def _on_invalid(self, uc, access, address, size, value, _):
        self.faults.append(f'unmapped access {access} of {size} bytes at {address:#010x}')
        return False

    def run_to_wfi(self, start, limit):
        """Execute from start until the next wfi; return the instructions run before it."""
        self.steps, self.stop_at = 0, None
        try:
            self.uc.emu_start(start | 1, 0, count=limit)
        except UcError as err:
            raise AssertionError(f'{err} at pc {self.uc.reg_read(UC_ARM_REG_PC):#010x}') from None
        if self.faults:
            raise AssertionError('; '.join(self.faults[:5]))
        if self.stop_at is None:
            raise AssertionError(f'no wfi within {limit} instructions')
        return self.steps

    def word(self, address):
        return struct.unpack('<I', self.uc.mem_read(address, 4))[0]


def boot(raw, initial_sp=None):
    board = Board(raw)
    sp, reset = struct.unpack('<II', board.entry)
    board.uc.reg_write(UC_ARM_REG_SP, sp if initial_sp is None else initial_sp)
    bss_words = (board.bss[1] - board.bss[0]) // 4
    limit = 256 + 8 * bss_words
    steps = board.run_to_wfi(reset, limit)
    idle = board.stop_at

    bss = bytes(board.uc.mem_read(board.bss[0], board.bss[1] - board.bss[0]))
    assert bss == bytes(len(bss)), '.bss is not zero when the idle loop is reached'
    assert bytes(board.uc.mem_read(ENTRY_VECTOR, 8)) == board.entry, 'entry vector was overwritten'
    assert board.uc.reg_read(UC_ARM_REG_PRIMASK) == 1, 'interrupts are not masked at idle'
    assert STACK[0] <= board.uc.reg_read(UC_ARM_REG_SP) <= STACK[1], 'SP is outside the stack region'
    assert board.word(VTOR) == CODE_BASE, f'VTOR is {board.word(VTOR):#x}, not {CODE_BASE:#x}'
    assert board.word(SYST_CSR) == 0, 'SysTick is still enabled'
    boot_writes = len(board.writes)

    for _ in range(IDLE_LAPS):
        lap = board.run_to_wfi(idle + 2, IDLE_LAP_LIMIT)
        assert board.stop_at == idle, f'idle loop left wfi {idle:#x} for {board.stop_at:#x}'
        assert lap <= IDLE_LAP_LIMIT
    return dict(steps=steps, limit=limit, idle=idle, bss=board.bss, code=board.code,
                writes=boot_writes, laps=IDLE_LAPS)


def main():
    path = Path(sys.argv[1]) if len(sys.argv) > 1 else FIRMWARE / 'out' / 'neo.img'
    raw = path.read_bytes()
    for label, sp in (('entry-vector SP', None), ('hostile SP in HIGH_RAM', HIGH_RAM[1])):
        r = boot(raw, sp)
        print(f'{label}: wfi idle loop at {r["idle"]:#010x} after {r["steps"]} instructions '
              f'(bound {r["limit"]}), {r["laps"]} idle laps back to the same wfi')
    print(f'.bss {r["bss"][0]:#010x}..{r["bss"][1]:#010x} zeroed from stale {STALE:#04x}; '
          f'PRIMASK set; VTOR {CODE_BASE:#010x}; SysTick off')
    print(f'accesses checked: fetch code {r["code"][0]:#010x}..{r["code"][1]:#010x}; '
          f'read stack, RAM, code; write stack {STACK[0]:#010x}..{STACK[1]:#010x}, .bss, '
          f'{len(SCS_WRITABLE)} SCS registers; HIGH_RAM untouched; {r["writes"]} boot writes')
    print('test_boot: passed')


if __name__ == '__main__':
    main()
