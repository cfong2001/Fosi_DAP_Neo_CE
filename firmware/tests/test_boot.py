#!/usr/bin/env python3
"""Boot a packed image under Unicorn the way stock module 1 starts module 0.

The emulated loader copies module 0's code and data to the addresses in its
module record, leaves every other byte of RAM stale, then starts the core
from the entry vector at 0x03004000. Every fetch and data access must fall
inside a declared region with the right permission; the registers the
firmware may touch are the rows of crates/hal-regs/registers.txt.

The board is modelled only as far as milestone 1 needs: SysTick's
COUNTFLAG is set on every read (so a 1 ms delay costs one poll), GPIO2's
pad levels come from a script (power key, OK key, wheel), and GPIO0's
output writes are decoded as the panel sees them, a byte per WR rising
edge. A pass of the main loop ends at its wfi.

The run checks, in order: .bss is cleared before the first register access, the
power hold goes high before any panel byte, the panel receives stock's
init bytes (crates/hal/tests/stock/lcd_init.txt) and then a full test
screen, the backlight PWM starts, and the main loop idles at one wfi
without drawing. Then it turns the wheel and presses OK and expects
redraws, keeps the power key down from power-on without switching off,
and finally holds it for the long press and expects the backlight off, the
panel asleep and, once the key is up, the power hold low.

Before booting, it re-records stock's routines with tests/stock_oracle.py
and fails if the fixtures the Rust oracle tests read have drifted.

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
sys.path.insert(0, str(FIRMWARE / 'tests'))
from rknano_image import Image  # noqa: E402
from stock_oracle import FIXTURES, register_names, stale_fixtures  # noqa: E402

STACK = (0x03000000, 0x03004000)
RAM = (0x03004000, 0x0304C000)
CODE_BASE = 0x03050000
HIGH_RAM = (0x0307A000, 0x0309F000)
SCS = (0xE000E000, 0xE000F000)
ENTRY_VECTOR = 0x03004000
STALE = 0xA5
WFI = b'\x30\xbf'
VTOR, SYST_CSR = 0xE000ED08, 0xE000E010
REGISTERS = set(register_names())
MMIO_REGISTERS = {r for r in REGISTERS if not SCS[0] <= r < SCS[1]}
GPIO0_DR, GPIO0_DDR = 0x40160000, 0x40160004
GPIO2_DR, GPIO2_EXT_PORT = 0x50030000, 0x50030050
PWM0_CTRL = 0x400F000C
WR, DC = 1 << 24, 1 << 25
POWER_HOLD, POWER_KEY, OK_KEY, WHEEL_A, WHEEL_B = 6, 5, 14, 12, 13
PIXELS = 240 * 320
BOOT_LIMIT = 8_000_000
LAP_LIMIT = 400
REDRAW_LIMIT = 400_000
POWER_OFF_HOLD_MS = 2000


def page_up(n):
    return (n + 0xFFF) & ~0xFFF


def stock_panel_bytes():
    """The bytes stock's panel init sends through its VOP, in order."""
    out = []
    for line in (FIXTURES / 'lcd_init.txt').read_text().splitlines():
        cols = line.split()
        if cols[:1] == ['w'] and int(cols[1], 16) in (0x60070028, 0x6007002C):
            out.append(('c' if int(cols[1], 16) == 0x60070028 else 'd', int(cols[2], 16) & 0xFF))
    return out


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
        for page in sorted({r & ~0xFFF for r in MMIO_REGISTERS}):
            self.uc.mem_map(page, 0x1000)
        self.uc.mem_write(CODE_BASE, raw[code_off:code_off + code_len])
        self.uc.mem_write(ENTRY_VECTOR, self.entry)

        self.steps = 0
        self.stop_at = None
        self.faults = []
        self.first_register = None  # (address, whether .bss was cleared then)
        self.pins = {}              # GPIO2 pad levels the script drives
        self.panel = []             # ('c' | 'd', byte) per WR rising edge
        self.gpio2_writes = []      # GPIO2.DR values, in order
        self.panel_at_hold = None   # panel bytes sent when the power hold first went high
        self.pwm_ctrl = []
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
        register = size == 4 and address in REGISTERS
        if register and self.first_register is None:
            self.first_register = (address, self.bss_is_cleared())
        if access == UC_MEM_WRITE:
            ok = inside(STACK) or inside(self.bss) or register
            if register:
                self._on_register_write(address, value & 0xFFFFFFFF)
        else:
            ok = inside(STACK) or inside(RAM) or inside(self.code) or register
            if address == SYST_CSR:
                self.poke(SYST_CSR, self.word(SYST_CSR) | 1 << 16)
            elif address == GPIO2_EXT_PORT:
                self.poke(GPIO2_EXT_PORT, sum(level << pin for pin, level in self.pins.items()))
        if not ok:
            kind = 'write' if access == UC_MEM_WRITE else 'read'
            self.faults.append(f'{kind} of {size} bytes at {address:#010x}')

    def _on_register_write(self, address, value):
        if address == GPIO0_DR:
            old, ddr = self.word(GPIO0_DR), self.word(GPIO0_DDR)
            if ddr & WR and not old & WR and value & WR:
                self.panel.append(('d' if value & DC else 'c', value >> 16 & 0xFF))
        elif address == GPIO2_DR:
            self.gpio2_writes.append(value)
            if value >> POWER_HOLD & 1 and self.panel_at_hold is None:
                self.panel_at_hold = len(self.panel)
        elif address == PWM0_CTRL:
            self.pwm_ctrl.append(value)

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

    def lap(self, limit=LAP_LIMIT):
        """One wake from wfi: run on to the next wfi."""
        return self.run_to_wfi(self.stop_at + 2, limit)

    def word(self, address):
        return struct.unpack('<I', self.uc.mem_read(address, 4))[0]

    def poke(self, address, value):
        self.uc.mem_write(address, struct.pack('<I', value))

    def bss_is_cleared(self):
        """No stale byte is left: reset zeroed it all (Rust may have set some since)."""
        return STALE not in bytes(self.uc.mem_read(self.bss[0], self.bss[1] - self.bss[0]))


def boot(raw, initial_sp=None):
    board = Board(raw)
    # Power key down (it was pressed to switch on), OK up, wheel at rest.
    board.pins = {POWER_KEY: 1, OK_KEY: 1, WHEEL_A: 0, WHEEL_B: 0}
    sp, reset = struct.unpack('<II', board.entry)
    board.uc.reg_write(UC_ARM_REG_SP, sp if initial_sp is None else initial_sp)
    steps = board.run_to_wfi(reset, BOOT_LIMIT)

    address, cleared = board.first_register
    assert cleared, f'.bss still holds stale bytes at the first register access ({address:#x})'
    assert bytes(board.uc.mem_read(ENTRY_VECTOR, 8)) == board.entry, 'entry vector was overwritten'
    assert board.uc.reg_read(UC_ARM_REG_PRIMASK) == 1, 'interrupts are not masked at idle'
    assert STACK[0] <= board.uc.reg_read(UC_ARM_REG_SP) <= STACK[1], 'SP is outside the stack region'
    assert board.word(VTOR) == CODE_BASE, f'VTOR is {board.word(VTOR):#x}, not {CODE_BASE:#x}'
    assert board.word(SYST_CSR) & 0x7 == 0x7, 'SysTick is not ticking with its wake-up enabled'
    assert board.gpio2_writes[0] >> POWER_HOLD & 1 and board.panel_at_hold == 0, \
        'the first GPIO2 write must raise the power hold, before any panel byte'

    init = stock_panel_bytes()
    assert len(init) > 60 and board.panel[:len(init)] == init, 'panel init bytes differ from stock'
    pixel_bytes = sum(1 for kind, _ in board.panel[len(init):] if kind == 'd')
    assert pixel_bytes >= 2 * PIXELS, f'test screen sent {pixel_bytes} data bytes, under one frame'
    assert board.pwm_ctrl[-1] == 0x00010003, 'backlight PWM did not start'
    return board, steps, len(init)


def idle_laps(board, count):
    idle, sent = board.stop_at, len(board.panel)
    for _ in range(count):
        board.lap()
        assert board.stop_at == idle, f'idle loop left wfi {idle:#x} for {board.stop_at:#x}'
    assert len(board.panel) == sent, 'the idle loop drew without any input'


def drawn_after(board, **pins):
    """Sets pad levels, runs one pass of the main loop and returns the bytes it drew."""
    board.pins.update({globals()[name]: level for name, level in pins.items()})
    sent = len(board.panel)
    board.lap(REDRAW_LIMIT)
    return len(board.panel) - sent


def check_inputs(board):
    # From rest (A, B) = (0, 0), a rising quadrature cycle: the third phase
    # change completes the first step, the fifth the second (stock's decoder).
    drawn = [drawn_after(board, WHEEL_A=a, WHEEL_B=b) for a, b in ((0, 1), (1, 1), (1, 0), (0, 0), (0, 1))]
    assert drawn[:2] == [0, 0] and drawn[2] > 0 and drawn[3] == 0 and drawn[4] > 0, \
        f'wheel steps did not redraw the count where expected: {drawn}'
    assert drawn_after(board, OK_KEY=0) > 0, 'OK press not shown'
    assert drawn_after(board, OK_KEY=1) > 0, 'OK release not shown'
    idle_laps(board, 3)


def check_power_off(board):
    # The power key has been down since power-on: holding it on must not switch off.
    for _ in range(POWER_OFF_HOLD_MS + 500):
        board.lap(REDRAW_LIMIT)
    assert board.pwm_ctrl[-1] & 1, 'switched off on the power-on press'
    drawn_after(board, POWER_KEY=0)
    drawn_after(board, POWER_KEY=1)
    sent = len(board.panel)
    for held in range(2, POWER_OFF_HOLD_MS + 50):
        board.lap(REDRAW_LIMIT)
        if board.pwm_ctrl[-1] & 1 == 0:
            break
    assert board.pwm_ctrl[-1] & 1 == 0, 'backlight still on after the long press'
    assert held >= POWER_OFF_HOLD_MS, f'switched off after a {held} ms hold, not {POWER_OFF_HOLD_MS}'
    assert ('c', 0x28) in board.panel[sent:] and ('c', 0x10) in board.panel[sent:], 'panel not put to sleep'
    for _ in range(100):
        board.lap()
    assert board.word(GPIO2_DR) >> POWER_HOLD & 1, 'power hold dropped while the key is still down'
    board.pins[POWER_KEY] = 0
    for _ in range(100):
        board.lap()
    assert not board.word(GPIO2_DR) >> POWER_HOLD & 1, 'power hold still high after release'
    return held


def main():
    path = Path(sys.argv[1]) if len(sys.argv) > 1 else FIRMWARE / 'out' / 'neo.img'
    raw = path.read_bytes()
    stale = stale_fixtures()
    assert not stale, f'stock fixtures differ from stock_oracle.py\'s recording: {stale}'
    print('stock fixtures: re-recorded from DP3_V137.img and unchanged')
    board, steps, _ = boot(raw, HIGH_RAM[1])
    print(f'hostile SP in HIGH_RAM: main loop wfi at {board.stop_at:#010x} after {steps} instructions')

    board, steps, init = boot(raw)
    print(f'entry-vector SP: main loop wfi at {board.stop_at:#010x} after {steps} instructions '
          f'(bound {BOOT_LIMIT}); .bss cleared first; power hold high before the first panel byte')
    print(f'panel: stock init ({init} bytes) then {len(board.panel) - init} test-screen bytes; '
          f'backlight PWM CTRL {board.pwm_ctrl[-1]:#x}')
    idle_laps(board, 3)
    check_inputs(board)
    print('inputs: wheel steps redraw the count on stock\'s edges; OK redraws its square; '
          'idle passes draw nothing')
    held = check_power_off(board)
    print(f'power: the power-on press never switches off; a {held} ms hold darkens the backlight '
          f'and sleeps the panel; the hold drops only after the key is up')
    print(f'accesses checked: fetch code {board.code[0]:#010x}..{board.code[1]:#010x}; write stack, '
          f'.bss and {len(REGISTERS)} registers from registers.txt; HIGH_RAM untouched')
    print('test_boot: passed')


if __name__ == '__main__':
    main()
