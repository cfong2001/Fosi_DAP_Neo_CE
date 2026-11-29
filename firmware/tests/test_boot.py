#!/usr/bin/env python3
"""Boot a packed image under Unicorn the way stock module 1 starts module 0.

The emulated loader copies module 0's code and data to the addresses in its
module record, leaves every other byte of RAM stale, then starts the core
from the entry vector at 0x03004000. Every fetch and data access must fall
inside a declared region with the right permission; the registers the
firmware may touch are the rows of crates/hal-regs/registers.txt.

The board is modelled only as far as the image needs: SysTick's
COUNTFLAG is set on every read (so a 1 ms delay costs one poll), GPIO2's
pad levels come from a script (power key, OK key, wheel), and GPIO0's
output writes are decoded as the panel sees them, a byte per WR rising
edge. I2C0 completes every stage at once and its transfers are decoded
into bytes, with a register file standing in for the CS43198 (as in
tests/stock_audio.py); I2S1's FIFO clear bit self-clears; the DMAC's
channel enable honours its write-enable bits and a suspended channel
reports its FIFO empty. A pass of the main loop ends at its wfi.

The run checks, in order: .bss is cleared before the first register access, the
power hold goes high before any panel byte, the panel receives stock's
init bytes (crates/hal/tests/stock/lcd_init.txt) and then a full test
screen, the backlight PWM starts, and the main loop idles at one wfi
without drawing. Then it turns the wheel and presses OK and expects
redraws. It presses OK and expects stock's DAC power-up, rate and volume
bytes on I2C, I2S1 transmitting at the mode's rate and width, and DMA
channel 5 running a closed descriptor chain whose blocks tile a ring in
data RAM that holds the tone; the wheel then sets the DAC volume, and a
second press mutes and powers down in stock's order. A third press plays
the next mode, 44.1 kHz at 24 bits.

A microSD card sits in the slot: tests/mmc_model.py's DW-MMC controller and
SD card, serving a crates/fs/tests/images volume. The image must list its
root directory into the RAM buffer tagged NEOLIST1 exactly as the volume's
manifest from the host tools has it; taken out, the card is powered off
and the listing cleared; put back, it is listed again. A run with an empty
slot must reach the main loop without sending the card a command.

It keeps the power key down from power-on without
switching off, and finally holds it for the long press and expects the
tone stopped, the backlight off, the panel asleep and, once the key is up,
the power hold low.

Before booting, it re-records stock's routines with tests/stock_oracle.py
and fails if the fixtures the Rust oracle tests read have drifted.

A second run starts from a hostile SP inside HIGH_RAM, where module 1 runs,
to show the reset path takes its own stack instead of trusting the loader's.

Usage: python3 firmware/tests/test_boot.py [image]  (default firmware/out/neo.img)
"""
import math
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
import mmc_model  # noqa: E402

STACK = (0x03000000, 0x03004000)
RAM = (0x03004000, 0x0304C000)
CODE_BASE = 0x03050000
HIGH_RAM = (0x0307A000, 0x0309F000)
ENTRY_VECTOR = 0x03004000
STALE = 0xA5
WFI = b'\x30\xbf'
VTOR, SYST_CSR = 0xE000ED08, 0xE000E010
REGISTERS = set(register_names())
GPIO0_DR, GPIO0_DDR, GPIO0_EXT_PORT = 0x40160000, 0x40160004, 0x40160050
SDMMC = 0x60020000
CARD_DETECT = 11
VOLUME = 'fat32_mbr'
IMAGES = FIRMWARE / 'crates' / 'fs' / 'tests' / 'images'
LISTING_MAGIC = b'NEOLIST1'
INSERTION_LAPS = 300
GPIO2_DR, GPIO2_EXT_PORT = 0x50030000, 0x50030050
PWM0_CTRL = 0x400F000C
I2C0 = 0x40040000
I2C_CON, I2C_MRXADDR, I2C_MTXCNT, I2C_MRXCNT, I2C_IPD = (I2C0 + o for o in (0, 8, 0x10, 0x14, 0x1C))
I2C_TXDATA, I2C_RXDATA = I2C0 + 0x100, I2C0 + 0x200
I2S1 = 0x40030000
I2S_TXCR, I2S_CKR, I2S_DMACR, I2S_XFER, I2S_CLR, I2S_TXDR = (I2S1 + o for o in (0, 8, 0x10, 0x1C, 0x20, 0x24))
DMAC = 0x60000000
SAR5, LLP5, CTL5, CFG5, CH_EN = (DMAC + o for o in (0x1B8, 0x1C8, 0x1D0, 0x1F8, 0x3A0))
CHANNEL5 = 1 << 5
WR, DC = 1 << 24, 1 << 25
POWER_HOLD, POWER_KEY, OK_KEY, WHEEL_A, WHEEL_B = 6, 5, 14, 12, 13
DAC_RESET = 1
PIXELS = 240 * 320
BOOT_LIMIT = 8_000_000
LAP_LIMIT = 400
REDRAW_LIMIT = 400_000
TONE_LIMIT = 4_000_000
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

    def __init__(self, raw, volume=VOLUME):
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
        # Registers answer through callbacks. Unicorn 2.1.4 mis-executes a
        # load or store inside an IT block when a memory hook covers its
        # address, leaving the IT state live, so hooks only watch memory
        # where any access is already a fault.
        self.pages = sorted({r & ~0xFFF for r in REGISTERS})
        self.regs = {}
        self.sd_events = []         # 'cmd N ARG' and 'block r LBA', as the card sees them
        blocks, total = mmc_model.sparse((IMAGES / f'{volume}.sparse').read_bytes()) if volume \
            else (lambda lba: bytes(512), 0)
        self.sd = mmc_model.Controller(SDMMC, mmc_model.SdCard(blocks, total, self.sd_events),
                                       self.sd_events, log_registers=False)
        self.card_in = volume is not None
        for page in self.pages:
            self.uc.mmio_map(page, 0x1000, self._read_register, page, self._write_register, page)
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
        self.ipd = 0                # I2C0 pending events
        self.dac = {}               # CS43198 register file, map bytes -> value
        self.address_phase = None
        self.i2c = []               # 'i2c w 0x66 HEX' / 'i2c r 0x66 HEX 0xVV', as the fixtures
        self.uc.hook_add(UC_HOOK_CODE, self._on_code)
        forbidden_writes = ((ENTRY_VECTOR, self.bss[0]), (self.bss[1], RAM[1]),
                            (CODE_BASE, page_up(self.code[1])), HIGH_RAM)
        for begin, end in forbidden_writes:
            if begin < end:
                self.uc.hook_add(UC_HOOK_MEM_WRITE, self._on_forbidden, begin=begin, end=end - 1)
        self.uc.hook_add(UC_HOOK_MEM_READ, self._on_forbidden, begin=HIGH_RAM[0], end=HIGH_RAM[1] - 1)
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

    def _on_forbidden(self, uc, access, address, size, value, _):
        kind = 'write' if access == UC_MEM_WRITE else 'read'
        self.faults.append(f'{kind} of {size} bytes at {address:#010x}')

    def _register(self, address, size, kind):
        if size != 4 or address not in REGISTERS:
            self.faults.append(f'{kind} of {size} bytes at {address:#010x}, not a register')
        if self.first_register is None:
            self.first_register = (address, self.bss_is_cleared())

    def _read_register(self, uc, offset, size, page):
        address = page + offset
        self._register(address, size, 'read')
        if page == SDMMC:
            return self.sd.read(offset)
        if address == SYST_CSR:
            self.regs[SYST_CSR] = self.word(SYST_CSR) | 1 << 16
        elif address == I2C_IPD:
            return self.ipd
        elif address == CFG5 and self.word(CFG5) & 1 << 8:
            return self.word(CFG5) | 1 << 9
        elif address == GPIO2_EXT_PORT:
            return sum(level << pin for pin, level in self.pins.items())
        elif address == GPIO0_EXT_PORT:
            return 0 if self.card_in else 1 << CARD_DETECT
        return self.word(address)

    def _write_register(self, uc, offset, size, value, page):
        address = page + offset
        self._register(address, size, 'write')
        if page == SDMMC:
            self.sd.write(offset, value)
            return
        self._on_register_write(address, value)
        if address == I2S_CLR:
            value = 0
        elif address == CH_EN:
            enable = value >> 8 & 0xFF
            value = (self.word(CH_EN) & ~enable | value & enable) & 0xFF
        self.regs[address] = value

    def _on_register_write(self, address, value):
        if address == GPIO0_DR:
            old, ddr = self.word(GPIO0_DR), self.word(GPIO0_DDR)
            if ddr & WR and not old & WR and value & WR:
                self.panel.append(('d' if value & DC else 'c', value >> 16 & 0xFF))
        elif address == GPIO2_DR:
            self.gpio2_writes.append(value)
            if value >> DAC_RESET & 1:
                self.dac.clear()  # reset returns the CS43198's registers to their defaults
            if value >> POWER_HOLD & 1 and self.panel_at_hold is None:
                self.panel_at_hold = len(self.panel)
        elif address == PWM0_CTRL:
            self.pwm_ctrl.append(value)
        elif I2C0 <= address < I2C0 + 0x300:
            self._on_i2c_write(address, value)

    def _on_i2c_write(self, address, value):
        if address == I2C_IPD:
            self.ipd &= ~value
        elif address == I2C_CON and value & 1 << 3:
            self.ipd |= 1 << 4
        elif address == I2C_CON and value & 1 << 4:
            self.ipd |= 1 << 5
        elif address == I2C_MTXCNT:
            data = b''.join(self.word(I2C_TXDATA + 4 * i).to_bytes(4, 'little') for i in range(8))[:value]
            frame = data[1:]
            if len(frame) == 5:
                self.dac[frame[:3]] = frame[4]
                self.i2c.append(f'i2c w {data[0]:#04x} {frame.hex()}')
            else:
                self.address_phase = frame
            self.ipd |= 1 << 2
        elif address == I2C_MRXCNT:
            frame, self.address_phase = self.address_phase, None
            byte = self.dac.get(frame[:3], 0)
            self.poke(I2C_RXDATA, byte)
            self.i2c.append(f'i2c r {self.word(I2C_MRXADDR) & 0xFE:#04x} {frame.hex()} {byte:#04x}')
            self.ipd |= 1 << 3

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
        if address & ~0xFFF == SDMMC:
            return self.sd.regs.get(address - SDMMC, 0)
        if address & ~0xFFF in self.pages:
            return self.regs.get(address, 0)
        return struct.unpack('<I', self.uc.mem_read(address, 4))[0]

    def poke(self, address, value):
        if address & ~0xFFF in self.pages:
            self.regs[address] = value
        else:
            self.uc.mem_write(address, struct.pack('<I', value))

    def bss_is_cleared(self):
        """No stale byte is left: reset zeroed it all (Rust may have set some since)."""
        return STALE not in bytes(self.uc.mem_read(self.bss[0], self.bss[1] - self.bss[0]))


def boot(raw, initial_sp=None, volume=VOLUME):
    board = Board(raw, volume)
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


def drawn_after(board, limit=REDRAW_LIMIT, **pins):
    """Sets pad levels, runs one pass of the main loop and returns the bytes it drew."""
    board.pins.update({globals()[name]: level for name, level in pins.items()})
    sent = len(board.panel)
    board.lap(limit)
    return len(board.panel) - sent


def check_inputs(board):
    # From rest (A, B) = (0, 0), a rising quadrature cycle: the third phase
    # change completes the first step, the fifth the second (stock's decoder).
    drawn = [drawn_after(board, WHEEL_A=a, WHEEL_B=b) for a, b in ((0, 1), (1, 1), (1, 0), (0, 0), (0, 1))]
    assert drawn[:2] == [0, 0] and drawn[2] > 0 and drawn[3] == 0 and drawn[4] > 0, \
        f'wheel steps did not redraw the count where expected: {drawn}'
    idle_laps(board, 3)


def stock_i2c(name, case=None):
    """The I2C transfers of a stock fixture, or of one of its cases."""
    lines, current = [], None
    for line in (FIXTURES / f'{name}.txt').read_text().splitlines():
        if line.startswith('case '):
            current = line[5:]
        elif line.startswith('i2c ') and (case is None or current == case):
            lines.append(line)
    return lines


def volume_writes(level):
    value = 0x78 - level
    return [f'i2c w 0x66 0900{channel}01{value:02x}' for channel in ('01', '02')]


def press_ok(board):
    """Presses and releases OK; returns the I2C transfers the press made."""
    sent = len(board.i2c)
    assert drawn_after(board, TONE_LIMIT, OK_KEY=0) > 0, 'OK press not shown'
    made = board.i2c[sent:]
    assert drawn_after(board, OK_KEY=1) > 0, 'OK release not shown'
    return made


def dma_chain(board):
    """Walks channel 5's descriptors from LLP5; returns the ring they tile."""
    first = address = board.word(LLP5)
    items = []
    while not items or address != first:
        assert len(items) < 64, 'the descriptor chain does not close'
        items.append([board.word(address + 4 * i) for i in range(5)] + [address])
        address = items[-1][2]
    ring = items[0][0]
    offset = 0
    for source, destination, _, control, words, at in items:
        assert source == ring + offset, f'descriptor {at:#x} reads {source:#x}, not the next block'
        assert destination == I2S_TXDR and control == 0x18909124 and 0 < words <= 4088
        offset += 4 * words
    end = ring + offset
    assert board.bss[0] <= ring and end <= board.bss[1] and end <= RAM[1], 'the ring is not in data RAM'
    for *_, at in items:
        assert board.bss[0] <= at < board.bss[1] and not ring <= at < end, f'descriptor {at:#x} misplaced'
    assert board.word(SAR5) == ring and board.word(CH_EN) & CHANNEL5, 'channel 5 is not running the chain'
    return ring, offset // 4, len(items)


def check_tone_ring(board, ring, words):
    """Mode 0 is 44.1 kHz at 16 bits: 441 Hz, a 100-frame period, both halves."""
    data = struct.unpack(f'<{words}I', board.uc.mem_read(ring, 4 * words))
    for frame, word in enumerate(data):
        expected = round(8192 * math.sin(2 * math.pi * (frame % 100) / 100))
        for half in (word & 0xFFFF, word >> 16):
            assert abs((half ^ 0x8000) - 0x8000 - expected) <= 1, f'ring word {frame} is {word:#x}'


def check_tone(board):
    up = stock_i2c('dac_power_up')
    made = press_ok(board)
    expected = up + stock_i2c('dac_controls', 'rate 44100') + stock_i2c('dac_controls', 'volume 50 12')
    assert made == expected, 'first tone: I2C transfers differ from stock power-up, rate and volume'
    assert (board.word(I2S_TXCR), board.word(I2S_CKR)) == (0x000F, 0x00033F3F), 'I2S1 not 44.1 kHz, 16-bit'
    assert board.word(I2S_XFER) & 1 and board.word(I2S_DMACR) == 0x110, 'I2S1 not transmitting from DMA'
    ring, words, blocks = dma_chain(board)
    check_tone_ring(board, ring, words)
    idle_laps(board, 3)

    sent = len(board.i2c)
    for a, b in ((1, 1), (1, 0), (0, 0), (0, 1), (1, 1)):
        drawn_after(board, WHEEL_A=a, WHEEL_B=b)
    turned = board.i2c[sent:]
    steps = len(turned) // 2
    assert steps and turned == sum((volume_writes(50 + k) for k in range(1, steps + 1)), []), \
        f'the wheel did not step the DAC volume: {turned}'

    made = press_ok(board)
    mute = ['i2c w 0x66 09000101ff', 'i2c w 0x66 09000201ff']
    assert made == mute + stock_i2c('dac_power_down'), 'stop: not muted then powered down as stock'
    assert not board.word(CH_EN) & CHANNEL5 and not board.word(I2S_XFER) & 1, 'stop left the DMA or I2S running'

    made = press_ok(board)
    assert made == up + stock_i2c('dac_controls', 'rate 44100') + volume_writes(50 + steps), \
        'second tone: DAC transfers differ'
    assert board.word(I2S_TXCR) == 0x401F, 'second tone: not the 24-bit mode'
    dma_chain(board)
    return ring, words, blocks, steps


def manifest_root(volume):
    """The root entries tools/gen_images.py put on a volume, as the listing
    writes them: `D name` or `F name size`."""
    lines = []
    for line in (IMAGES / f'{volume}.txt').read_text().splitlines():
        cols = line.split()
        if cols[0] not in ('D', 'F'):
            continue
        path = bytes.fromhex(cols[1]).decode()
        if path.count('/') == 1:
            lines.append(f'D {path[1:]}' if cols[0] == 'D' else f'F {path[1:]} {cols[2]}')
    return sorted(lines)


def listing(board):
    """The listing buffer: (state, code, entry lines)."""
    bss = bytes(board.uc.mem_read(board.bss[0], board.bss[1] - board.bss[0]))
    at = bss.find(LISTING_MAGIC)
    assert at >= 0 and at % 4 == 0, 'no listing buffer in .bss'
    state, code, length, entries = struct.unpack_from('<4I', bss, at + 8)
    text = bss[at + 24:at + 24 + length].decode()
    lines = text.splitlines()
    assert len(lines) == entries, f'listing has {len(lines)} lines for {entries} entries'
    return state, code, lines


def check_storage(board):
    state, code, lines = listing(board)
    assert (state, code) == (1, 0), f'card not listed: state {state}, code {code:#x}'
    want = manifest_root(VOLUME)
    assert sorted(lines) == want, f'root listing differs from the manifest:\n{lines}\n{want}'
    commands = [e for e in board.sd_events if e.startswith('cmd ')]
    assert board.sd.card.width == 4 and board.sd.card.high_speed, 'card left at 1 bit or default speed'
    blocks = sum(1 for e in board.sd_events if e.startswith('block r'))

    board.card_in = False
    board.lap(REDRAW_LIMIT)
    assert listing(board)[:2] == (0, 0) and board.sd.regs.get(mmc_model.PWREN) == 0, \
        'removed card not powered off and cleared'
    sent = len(board.sd_events)
    board.card_in = True
    for laps in range(1, INSERTION_LAPS + 1):
        board.lap(REDRAW_LIMIT)
        if listing(board)[0] == 1:
            break
    again = listing(board)
    assert again == (1, 0, lines), 'reinserted card not listed again'
    assert any(e == 'cmd 0 0x00000000' for e in board.sd_events[sent:]), 'reinserted card not reset'
    assert not any(e.startswith('block w') for e in board.sd_events), 'the image wrote to the card'
    return len(lines), len(commands), blocks, laps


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
    assert board.i2c[-len(stock_i2c('dac_power_down')):] == stock_i2c('dac_power_down') \
        and not board.word(CH_EN) & CHANNEL5, 'the tone was not stopped before power off'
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

    board, steps, _ = boot(raw, volume=None)
    state, _, lines = listing(board)
    assert (state, lines) == (0, []) and not board.sd_events, 'an empty slot was listed or sent a command'
    print(f'empty slot: main loop wfi at {board.stop_at:#010x} after {steps} instructions, no card command')

    board, steps, init = boot(raw)
    print(f'entry-vector SP: main loop wfi at {board.stop_at:#010x} after {steps} instructions '
          f'(bound {BOOT_LIMIT}); .bss cleared first; power hold high before the first panel byte')
    print(f'panel: stock init ({init} bytes) then {len(board.panel) - init} test-screen bytes; '
          f'backlight PWM CTRL {board.pwm_ctrl[-1]:#x}')
    idle_laps(board, 3)
    check_inputs(board)
    print('inputs: wheel steps redraw the count on stock\'s edges; idle passes draw nothing')
    entries, commands, blocks, laps = check_storage(board)
    print(f'storage: {VOLUME} listed {entries} root entries as its manifest has them, after {commands} '
          f'commands and {blocks} block reads (4-bit, high speed); removal powers the card off; '
          f'reinserted, it is listed again after {laps} ms')
    ring, words, blocks, steps = check_tone(board)
    print(f'tone: OK sends stock\'s DAC power-up, rate and volume bytes; DMA channel 5 loops {blocks} '
          f'descriptors over a {words}-word ring at {ring:#010x} in .bss holding 441 Hz; the wheel '
          f'stepped the volume {steps} times; OK again mutes and powers down as stock; the next press '
          f'plays 44.1 kHz at 24 bits')
    held = check_power_off(board)
    print(f'power: the power-on press never switches off; a {held} ms hold darkens the backlight '
          f'and sleeps the panel; the hold drops only after the key is up')
    print(f'accesses checked: fetch code {board.code[0]:#010x}..{board.code[1]:#010x}; write stack, '
          f'.bss and {len(REGISTERS)} registers from registers.txt; HIGH_RAM untouched')
    print('test_boot: passed')


if __name__ == '__main__':
    main()
