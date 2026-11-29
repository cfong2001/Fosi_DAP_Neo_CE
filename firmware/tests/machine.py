"""The emulated player: core 0 running the packed image, and core 1.

Core 0 is loaded the way stock module 1 starts module 0: module 0's code
and data copied to the addresses in its record, every other byte of RAM
stale, the core started from the entry vector at 0x03004000. Code is the
only executable memory; every data access must fall inside a declared
region, and every register the image touches must be a row of
crates/hal-regs/registers.txt, accessed as a word. A pass of the main loop
ends at its wfi.

The board is modelled only as far as the image needs:

- SysTick's COUNTFLAG is set on every read, so a 1 ms delay costs one poll,
  and each such read counts as a millisecond of emulated time.
- GPIO2's pad levels come from a script (power key, OK key, wheel), as do
  GPIO0's card detect and headphone jack inputs; GPIO0's output writes are
  decoded as the panel sees them, a byte per WR edge.
- I2C0 completes every stage at once and its transfers are decoded into
  bytes, with a register file standing in for the CS43198.
- I2S1's FIFO clear self-clears. DMA channel 5 honours its enable's
  write-enable bits, reports its FIFO empty when suspended, and, while I2S1
  transmits, reads the descriptor chain from RAM at the DAC's rate and
  width, word by word into `played`, moving SAR5 as it goes.
- The SARADC finishes a conversion as soon as it starts, reading `ladder`.
- The microSD slot and the eMMC are tests/mmc_model.py's DW-MMC controllers
  and cards. The eMMC holds the packed image as fw1, at device-3 sector 0.
- HIGHRAM is one buffer that core 0 and core 1 both map, and the mailbox
  one register file both cores reach. CRU reset line 0x32 holds core 1;
  releasing it restarts core 1 at the reset vector of the image core 0
  copied in. Core 1 is the program's own code under Unicorn, given
  CORE1_HZ / 1000 instructions per emulated millisecond, as
  crates/core1-emu does; it stops early when it reaches ce_port_wait, and
  only ever at the start of a block, as core1/harness/emu.py does.
"""
import ctypes
import struct
import sys
from pathlib import Path

from capstone import CS_ARCH_ARM, CS_MODE_MCLASS, CS_MODE_THUMB, Cs
from unicorn import (UC_ARCH_ARM, UC_HOOK_BLOCK, UC_HOOK_CODE, UC_HOOK_MEM_INVALID, UC_HOOK_MEM_READ,
                     UC_HOOK_MEM_WRITE, UC_MEM_WRITE, UC_MODE_MCLASS, UC_MODE_THUMB, UC_PROT_EXEC,
                     UC_PROT_READ, UC_PROT_WRITE, Uc, UcError)
from unicorn.arm_const import UC_ARM_REG_PC, UC_ARM_REG_SP, UC_CPU_ARM_CORTEX_M3

FIRMWARE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(FIRMWARE.parent / 'tools'))
sys.path.insert(0, str(FIRMWARE / 'tests'))
sys.path.insert(0, str(FIRMWARE / 'core1' / 'harness'))
from rknano_image import Image  # noqa: E402
from stock_oracle import register_names  # noqa: E402
import mmc_model  # noqa: E402

STACK = (0x03000000, 0x03004000)
RAM = (0x03004000, 0x0304C000)
CODE_BASE = 0x03050000
HIGH_RAM = (0x0307A000, 0x0309F000)
# The part of HIGH_RAM module 0 keeps its own data in (device/neo.ld), above
# stock module 8's window, so the installer and the interface never share.
IMAGE_HIGH_RAM = (0x0307F000, 0x0309F000)
HIGHRAM = (0x01000000, 0x01060000)
CODE_WINDOW = 0x20000
ENTRY_VECTOR = 0x03004000
STALE = 0xA5
WFI = b'\x30\xbf'
VTOR, SYST_CSR = 0xE000ED08, 0xE000E010
REGISTERS = set(register_names())
GPIO0_DR, GPIO0_DDR, GPIO0_EXT_PORT = 0x40160000, 0x40160004, 0x40160050
SDMMC, EMMC = 0x60020000, 0x60030000
CARD_DETECT = 11
JACK_SENSE = 13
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
SARADC_DATA, SARADC_CTRL = 0x400D0000, 0x400D0008
ADC_START, ADC_DONE = 1 << 4, 1 << 6
NO_KEY = 1023
MBOX = 0x40110000
A2B_STATUS, A2B_CMD0, A2B_DAT0 = 0x04, 0x08, 0x0C
B2A_STATUS, B2A_CMD0, B2A_DAT0 = 0x2C, 0x30, 0x34
SOFTRST3, CORE1_HOLD, CORE1_RELEASE = 0x401800CC, 0x00040004, 0x00040000
WR, DC = 1 << 24, 1 << 25
POWER_HOLD, POWER_KEY, OK_KEY, WHEEL_A, WHEEL_B = 6, 5, 14, 12, 13
DAC_RESET = 1
DAC_RATE = bytes([0x01, 0x00, 0x0B])
DAC_RATES = {1: 44100, 2: 48000, 3: 88200, 4: 96000, 5: 176400, 6: 192000}
DEVICE3 = 0x2000
EMMC_BLOCKS = 0x20000
CORE1_HZ = 100_000_000
CORE1_BUILD = FIRMWARE / 'target' / 'core1'


def page_up(n):
    return (n + 0xFFF) & ~0xFFF


class Highram:
    """The SRAM both cores map: one buffer, two views."""

    def __init__(self):
        self.size = HIGHRAM[1] - HIGHRAM[0]
        self.buffer = ctypes.create_string_buffer(self.size)

    def at(self, offset):
        return ctypes.c_void_p(ctypes.addressof(self.buffer) + offset)

    def read(self, address, length):
        return self.buffer.raw[address - HIGHRAM[0]:address - HIGHRAM[0] + length]


class Mailbox:
    """Unit 0, channel 0 in each direction. The receiver clears a status
    bit by writing it; a data write sets it."""

    def __init__(self):
        self.regs = {}

    def read(self, offset):
        return self.regs.get(offset, 0)

    def write(self, offset, value):
        if offset in (A2B_STATUS, B2A_STATUS):
            self.regs[offset] = self.read(offset) & ~value
            return
        self.regs[offset] = value
        if offset == A2B_DAT0:
            self.regs[A2B_STATUS] = self.read(A2B_STATUS) | 1
        elif offset == B2A_DAT0:
            self.regs[B2A_STATUS] = self.read(B2A_STATUS) | 1


class Core1:
    """Core 1 under Unicorn on the shared HIGHRAM and mailbox."""

    def __init__(self, highram, mailbox, build=CORE1_BUILD):
        self.highram, self.mailbox, self.build = highram, mailbox, build
        self.running = False
        self.failure = None
        self.program = None
        self.instructions = 0
        self.cs = Cs(CS_ARCH_ARM, CS_MODE_THUMB | CS_MODE_MCLASS)
        self.block_sizes = {}
        self.wait = None
        self.skip_at = None
        self.used = self.budget = 0
        self.pc = 0
        self.u = None

    def _engine(self):
        """A fresh core: what a reset gives, every register at its reset value."""
        highram = self.highram
        u = Uc(UC_ARCH_ARM, UC_MODE_THUMB | UC_MODE_MCLASS)
        u.ctl_set_cpu_model(UC_CPU_ARM_CORTEX_M3)
        rw = UC_PROT_READ | UC_PROT_WRITE
        u.mem_map_ptr(0, CODE_WINDOW, UC_PROT_READ | UC_PROT_EXEC, highram.at(0))
        u.mem_map_ptr(0x01020000, 0x1000, UC_PROT_READ, highram.at(0x20000))
        u.mem_map_ptr(0x01021000, highram.size - 0x21000, rw, highram.at(0x21000))
        u.mmio_map(MBOX, 0x1000, self._mb_read, None, self._mb_write, None)
        u.mmio_map(VTOR & ~0xFFF, 0x1000, lambda *a: 0, None, self._scb_write, None)
        u.hook_add(UC_HOOK_MEM_INVALID, self._invalid)
        u.hook_add(UC_HOOK_BLOCK, self._block)
        return u

    def _fail(self, message):
        self.failure = self.failure or message
        self.u.emu_stop()

    def _invalid(self, uc, access, address, size, value, _):
        self._fail(f'core 1: access {access} at {address:#010x} ({size} bytes), '
                   f'pc {uc.reg_read(UC_ARM_REG_PC):#x}')
        return False

    def _mb_read(self, uc, offset, size, _):
        if offset != B2A_STATUS:
            self._fail(f'core 1 read the mailbox at +{offset:#x}')
        return self.mailbox.read(offset)

    def _mb_write(self, uc, offset, size, value, _):
        if offset not in (B2A_CMD0, B2A_DAT0):
            self._fail(f'core 1 wrote the mailbox at +{offset:#x}')
        self.mailbox.write(offset, value)

    def _scb_write(self, uc, offset, size, value, _):
        if offset != VTOR & 0xFFF or value != 0:
            self._fail(f'core 1 system control write {value:#x} at +{offset:#x}')

    def _block(self, uc, address, size, _):
        """Slices end at block starts only: Unicorn cannot resume inside an
        IT block, which an instruction count could stop in."""
        if address == self.skip_at:
            self.skip_at = None
        elif address == self.wait or self.used >= self.budget:
            uc.emu_stop()
            return
        key = (address, size)
        count = self.block_sizes.get(key)
        if count is None:
            count = len(list(self.cs.disasm(bytes(uc.mem_read(address, size)), address)))
            self.block_sizes[key] = count
        self.used += count

    def release(self):
        """Core 0 released the reset line: boot the image it copied in."""
        name = self.highram.read(HIGHRAM[0] + 0x60, 12).rstrip(b'\0').decode(errors='replace')
        elf = self.build / f'{name}.elf'
        self.program = name
        self.wait = symbols(elf).get('ce_port_wait') if elf.exists() else None
        self.block_sizes = {}
        self.u = self._engine()
        sp, reset = struct.unpack('<II', self.highram.read(HIGHRAM[0], 8))
        self.u.reg_write(UC_ARM_REG_SP, sp)
        self.pc = reset & ~1
        self.running = True

    def hold(self):
        self.running = False

    def run(self, budget):
        """About `budget` instructions, or until core 1 waits."""
        if not self.running:
            return
        self.skip_at, self.used, self.budget = self.pc, 0, budget
        try:
            self.u.emu_start(self.pc | 1, 0xFFFFFFFF)
        except UcError as err:
            self._fail(f'core 1: {err} at pc {self.u.reg_read(UC_ARM_REG_PC):#x}')
        if self.failure:
            raise AssertionError(self.failure)
        self.pc = self.u.reg_read(UC_ARM_REG_PC)
        self.instructions += self.used


def symbols(elf):
    from emu import symbols as read_symbols
    table, _ = read_symbols(elf)
    return table


def emmc_blocks(image):
    """The eMMC with `image` as fw1 at device-3 sector 0."""
    def block(lba):
        at = (lba - DEVICE3) * 512
        if 0 <= at < len(image):
            return image[at:at + 512].ljust(512, b'\0')
        return bytes(512)
    return block


class Board:
    """Core 0 with module 0 loaded, its accesses checked, and the devices."""

    def __init__(self, raw, card=None, emmc=True, core1=False, overlay=None, emmc_blocks_total=None):
        """`emmc` may be a block source in place of the image as fw1; with
        `emmc_blocks_total` the eMMC has that size and takes writes.
        `overlay` is a (start, end) range of HIGH_RAM that may be written,
        read and run: stock module 8's window, for tests/test_update.py."""
        image = Image(raw)
        record = image.modules[0]
        code_off, code_len = image.module_region(0, 'code')
        data_off, data_len = image.module_region(0, 'data')
        self.code = (CODE_BASE, CODE_BASE + code_len)
        self.bss = (record['bss_exec'], record['bss_exec'] + record['bss_len'])
        assert record['code_exec'] == CODE_BASE and record['data_exec'] == ENTRY_VECTOR
        self.entry = raw[data_off:data_off + data_len]
        code = raw[code_off:code_off + code_len]

        self.uc = Uc(UC_ARCH_ARM, UC_MODE_THUMB | UC_MODE_MCLASS)
        self.uc.ctl_set_cpu_model(UC_CPU_ARM_CORTEX_M3)
        rw = UC_PROT_READ | UC_PROT_WRITE
        for start, end in (STACK, RAM, HIGH_RAM):
            self.uc.mem_map(start, end - start, rw | (UC_PROT_EXEC if overlay and start == HIGH_RAM[0] else 0))
            self.uc.mem_write(start, bytes([STALE]) * (end - start))
        self.uc.mem_map(CODE_BASE, page_up(code_len), UC_PROT_READ | UC_PROT_EXEC)
        self.highram = Highram()
        self.uc.mem_map_ptr(HIGHRAM[0], self.highram.size, rw, self.highram.at(0))
        self.mailbox = Mailbox()
        self.core1 = Core1(self.highram, self.mailbox) if core1 else None
        # Registers answer through callbacks. Unicorn 2.1.4 mis-executes a
        # load or store inside an IT block when a memory hook covers its
        # address, leaving the IT state live, so hooks only watch memory
        # where any access is already a fault.
        self.pages = sorted({r & ~0xFFF for r in REGISTERS})
        self.regs = {}
        self.sd_events = []         # 'cmd N ARG' and 'block r LBA', as the card sees them
        blocks, total = card if card else (lambda lba: bytes(512), 0)
        self.sd = mmc_model.Controller(SDMMC, mmc_model.SdCard(blocks, total, self.sd_events),
                                       self.sd_events, log_registers=False)
        self.card_in = card is not None
        self.jack_in = 1            # GPIO0.13, high while headphones are in
        self.emmc_events = []
        source = emmc if callable(emmc) else emmc_blocks(raw) if emmc else (lambda lba: bytes(512))
        internal = mmc_model.Emmc(source, emmc_blocks_total or EMMC_BLOCKS, self.emmc_events,
                                  writable=emmc_blocks_total is not None)
        self.emmc = mmc_model.Controller(EMMC, internal, self.emmc_events, log_registers=False)
        for page in self.pages:
            self.uc.mmio_map(page, 0x1000, self._read_register, page, self._write_register, page)
        self.uc.mem_write(CODE_BASE, code)
        self.uc.mem_write(ENTRY_VECTOR, self.entry)

        self.steps = 0
        self.watch = (0, 0)         # a code range whose instructions are counted apart
        self.watched = 0
        self.stop_at = None
        self.faults = []
        self.first_register = None  # (address, whether .bss was cleared then)
        self.pins = {}              # GPIO2 pad levels the script drives
        self.ladder = NO_KEY        # the SARADC channel 1 reading
        self.panel = []             # ('c' | 'd', byte) per WR rising edge
        self.gpio2_writes = []      # GPIO2.DR values, in order
        self.panel_at_hold = None   # panel bytes sent when the power hold first went high
        self.pwm_ctrl = []
        self.ipd = 0                # I2C0 pending events
        self.dac = {}               # CS43198 register file, map bytes -> value
        self.address_phase = None
        self.i2c = []               # 'i2c w 0x66 HEX' / 'i2c r 0x66 HEX 0xVV', as the fixtures
        self.ms = 0                 # emulated time
        self.dma = None             # [SAR, words left in the block, next item]
        self.played = []            # (word, ms) per word the DMA moved to the FIFO
        self.dma_credit = 0.0
        self.core1_events = []
        self.cs = Cs(CS_ARCH_ARM, CS_MODE_THUMB | CS_MODE_MCLASS)
        self.block_sizes = {}
        self.uc.hook_add(UC_HOOK_BLOCK, self._on_block)
        for at in range(0, code_len - 1, 2):
            if code[at:at + 2] == WFI:
                self.uc.hook_add(UC_HOOK_CODE, self._on_wfi, begin=CODE_BASE + at, end=CODE_BASE + at)
        low = (HIGH_RAM[0], IMAGE_HIGH_RAM[0])
        high = [(low[0], overlay[0]), (overlay[1], low[1])] if overlay else [low]
        forbidden_writes = [(ENTRY_VECTOR, self.bss[0]), (self.bss[1], RAM[1])] + high
        for begin, end in forbidden_writes:
            if begin < end:
                self.uc.hook_add(UC_HOOK_MEM_WRITE, self._on_forbidden, begin=begin, end=end - 1)
        for begin, end in high:
            self.uc.hook_add(UC_HOOK_MEM_READ, self._on_forbidden, begin=begin, end=end - 1)
        self.uc.hook_add(UC_HOOK_MEM_INVALID, self._on_invalid)

    # Core 0's execution.

    def _on_block(self, uc, address, size, _):
        key = (address, size)
        count = self.block_sizes.get(key)
        if count is None:
            count = len(list(self.cs.disasm(bytes(uc.mem_read(address, size)), address)))
            self.block_sizes[key] = count
        self.steps += count
        if self.watch[0] <= address < self.watch[1]:
            self.watched += count

    def _on_wfi(self, uc, address, size, _):
        self.stop_at = address
        uc.emu_stop()

    def _on_forbidden(self, uc, access, address, size, value, _):
        kind = 'write' if access == UC_MEM_WRITE else 'read'
        self.faults.append(f'{kind} of {size} bytes at {address:#010x}')

    def _on_invalid(self, uc, access, address, size, value, _):
        self.faults.append(f'unmapped or protected access {access} of {size} bytes at {address:#010x}')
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

    def lap(self, limit=400):
        """One wake from wfi: run on to the next wfi."""
        return self.run_to_wfi(self.stop_at + 2, limit)

    def tick(self):
        """One emulated millisecond for everything but core 0: core 1 runs
        its share and the DMA moves its words."""
        self.ms += 1
        if self.core1:
            self.core1.run(CORE1_HZ // 1000)
        self.advance(1, self.ms)

    # Registers.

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
        if page == EMMC:
            return self.emmc.read(offset)
        if page == MBOX:
            return self.mailbox.read(offset)
        if address == SYST_CSR:
            self.regs[SYST_CSR] = self.word(SYST_CSR) | 1 << 16
            # A delay poll: a millisecond passes while core 0 waits in it.
            self.tick()
        elif address == I2C_IPD:
            return self.ipd
        elif address == CFG5 and self.word(CFG5) & 1 << 8:
            return self.word(CFG5) | 1 << 9
        elif address == GPIO2_EXT_PORT:
            return sum(level << pin for pin, level in self.pins.items())
        elif address == GPIO0_EXT_PORT:
            return (0 if self.card_in else 1 << CARD_DETECT) | (self.jack_in << JACK_SENSE)
        elif address == SARADC_DATA:
            return self.ladder
        return self.word(address)

    def _write_register(self, uc, offset, size, value, page):
        address = page + offset
        self._register(address, size, 'write')
        if page == SDMMC:
            self.sd.write(offset, value)
            return
        if page == EMMC:
            self.emmc.write(offset, value)
            return
        if page == MBOX:
            self.mailbox.write(offset, value)
            return
        self._on_register_write(address, value)
        if address == I2S_CLR:
            value = 0
        elif address == CH_EN:
            enable = value >> 8 & 0xFF
            value = (self.word(CH_EN) & ~enable | value & enable) & 0xFF
            if value & CHANNEL5 and not self.word(CH_EN) & CHANNEL5:
                self.dma = self._item(self.word(LLP5))
                self.regs[SAR5] = self.dma[0]
            elif not value & CHANNEL5:
                self.dma = None
        elif address == SARADC_CTRL and value & ADC_START:
            value |= ADC_DONE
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
        elif address == SOFTRST3 and self.core1:
            if value == CORE1_HOLD:
                self.core1.hold()
                self.core1_events.append('hold')
            elif value == CORE1_RELEASE:
                self.core1.release()
                self.core1_events.append(f'release {self.core1.program}')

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

    # The DMA and I2S, in emulated time.

    def _item(self, address):
        source, _, following, _, words = struct.unpack('<5I', self.uc.mem_read(address, 20))
        return [source, words, following]

    def transmitting(self):
        return bool(self.dma) and self.word(I2S_XFER) & 1 and self.word(CH_EN) & CHANNEL5

    def output_rate(self):
        """Words per second the I2S link takes: the DAC's rate, the width."""
        rate = DAC_RATES.get(self.dac.get(DAC_RATE, 0), 0)
        words = 2 if self.word(I2S_TXCR) == 0x401F else 1
        return rate * words

    def advance(self, ms, now):
        """Moves the DMA on by `ms` of emulated time ending at `now`."""
        if not self.transmitting():
            self.dma_credit = 0.0
            return
        self.dma_credit += self.output_rate() * ms / 1000
        n = int(self.dma_credit)
        self.dma_credit -= n
        dma = self.dma
        while n:
            if dma[1] == 0:
                dma[:] = self._item(dma[2])
                continue
            k = min(n, dma[1])
            words = struct.unpack(f'<{k}I', self.uc.mem_read(dma[0], 4 * k))
            self.played.extend((w, now) for w in words)
            dma[0] += 4 * k
            dma[1] -= k
            n -= k
        self.regs[SAR5] = dma[0] if dma[1] else self._item(dma[2])[0]

    # Memory.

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

    def stack_used(self):
        """Bytes of the stack ever written: below them it is still stale."""
        data = bytes(self.uc.mem_read(STACK[0], STACK[1] - STACK[0]))
        return len(data) - next((i for i, b in enumerate(data) if b != STALE), len(data))

    def bss_is_cleared(self):
        """No stale byte is left: reset zeroed it all (Rust may have set some since)."""
        return STALE not in bytes(self.uc.mem_read(self.bss[0], self.bss[1] - self.bss[0]))

    def start(self, initial_sp=None, limit=8_000_000):
        """Starts core 0 from the entry vector, to its first wfi."""
        sp, reset = struct.unpack('<II', self.entry)
        self.uc.reg_write(UC_ARM_REG_SP, sp if initial_sp is None else initial_sp)
        return self.run_to_wfi(reset, limit)
