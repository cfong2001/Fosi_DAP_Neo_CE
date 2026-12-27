"""The emulated player: core 0 running the packed image, and core 1.

Core 0 is loaded the way stock module 1 starts module 0: module 0's code
and data copied to the addresses in its record, every other byte of RAM
stale, the core started from the entry vector at 0x03004000. Code is the
only executable memory; every data access must fall inside a declared
region, and every register the image touches must be a row of
crates/hal-regs/registers.txt, accessed as a word. A pass of the main loop
ends at its wfi.

The board is modelled only as far as the image needs:

- Each core runs one instruction per cycle (an assumption; NEO_TIMING sets
  m3_timing.py's instead) of the clock the CRU words describe at that
  moment (TRM chapter 3):
  core 0 the system core's clock, core 1 the calculation core's. Until
  the image writes them the words read the TRM's reset values, which put
  the PLL off and core 0 on the crystal / 2 (12 MHz), core 1 on the
  crystal (24 MHz). Core 0's own work takes emulated time: every
  core0_hz / 1000 instructions are a millisecond, in which core 1 runs
  core1_hz / 1000 and the DMA moves its words. `now` counts core-0
  cycles since power-on.
- The PLL reports lock (PLL_CON1 bit 10) once it is powered up. Moving a
  core onto the PLL while it is powered down, or in fractional mode, is a
  fault, and so is the system core at 180 MHz or more, or core 1 at 300 MHz
  or more, without its SRAMs' extra response cycle (GRF.INTER_CON0), the
  rule stock keeps.
- SysTick counts the system core's clock (CLKSOURCE set) or its stclk and
  wraps every RVR + 1 counts, seen at millisecond boundaries: the
  first boundary after a wrap sets COUNTFLAG and, with TICKINT, pends the
  exception. A wfi sleeps until an interrupt is pending, and a COUNTFLAG
  poll that finds no wrap since the last read waits for the next one, so
  a 1 ms delay costs one poll when the tick is 1 ms.
- Interrupts: SysTick (with TICKINT) pends its exception every
  millisecond, ICSR.PENDSVSET pends PendSV, the DMAC's line (IRQ 6)
  rises when channel 5 completes a block whose control word has its
  interrupt enable and whose block interrupt is unmasked, and NVIC.ISPR
  pends a line from software. The
  NVIC model honours ISER/ICER, IPR and SHPR priorities, AIRCR's grouping,
  PRIMASK and BASEPRI. An exception is taken at the start of a block, as
  hardware would at an instruction boundary: the frame is pushed on the
  stack in use (PSP or MSP), the handler runs on MSP, and its EXC_RETURN
  unstacks it.
- GPIO2's pad levels come from a script (power key, OK key, wheel), as do
  GPIO0's card detect and headphone jack inputs.
- The VOP puts every byte on the panel's bus in `panel` as the panel sees
  it: a CMD write is a command byte, a DATA write one byte with no split,
  two (high first) with split two, four (each halfword high first, the
  lower halfword first) with split four. Each bus byte takes VOP.TIMING's
  three phases (a zero field counts as one) of the VOP's clock, the
  system core's (hclk), so each phase is one core-0 cycle. A register write while the VOP is working, or a DATA
  write with VOP_FIFO entries queued, holds core 0 until the VOP has room,
  as an AHB wait would; VOP.STATUS reads working until the last byte is out.
- DMA channel 0, with stock's VOP control word and request line 14, feeds
  the VOP's FIFO from RAM: its words reach the bus back to back at the
  bus's pace, and its enable clears once the last word is in the FIFO. Each
  run is logged in `vop_runs`.
- I2C0 completes every stage at once and its transfers are decoded into
  bytes, with a register file standing in for the CS43198.
- I2S1's FIFO clear self-clears. DMA channel 5 honours its enable's
  write-enable bits, reports its FIFO empty when suspended, and, while I2S1
  transmits, reads the descriptor chain from RAM at the DAC's rate and
  width, word by word into `played`, moving SAR5 as it goes. The rate is
  LRCK as the clock tree makes it: the ACODEC PLL from 24 MHz, I2S1's
  divider in CLKSEL3 and CKR's MCLK and frame dividers. It holds only
  while I2S1 takes MCLK from the ACODEC PLL (CLKSEL3 bit 15), which no CRU
  clock word moves, and it must be the rate the DAC was told (ASP_SPRATE);
  anything else is a fault. `audio_events` logs each start and stop of
  the bit clock and each mute and unmute of the DAC (PCM signal control,
  both MUTE bits) against the index into `played`.
- The SARADC finishes a conversion as soon as it starts, reading `ladder`
  on channel 1 and `battery` on channel 0 (0, no cell, by default).
- The microSD slot and the eMMC are tests/mmc_model.py's DW-MMC controllers
  and cards. The eMMC holds the packed image as fw1, at device-3 sector 0.
  The microSD card takes the SD specification's typical time for each
  command, data word and busy period (mmc_model.py, "Card timing"): a
  register poll that would find nothing new holds core 0 until the next
  change or the next millisecond, whichever comes first, as its loop
  would spin, so the tick and interrupts still come. The eMMC answers at
  once, unless NEO_EMMC_US says how long it takes (mmc_model.py).
- The USB controller is tests/usb_model.py's DesignWare OTG core as a
  device, with a host behind it once a test plugs one in (`usb.plug`).
  GRF.STATUS bit 1 reads `usb_power`; the host's packets take their bus
  time in core-0 cycles.
- HIGHRAM is one buffer that core 0 and core 1 both map, and the mailbox
  one register file both cores reach. CRU reset line 0x32 holds core 1;
  releasing it restarts core 1 at the reset vector of the image core 0
  copied in. Core 1 is the program's own code under Unicorn, given
  core1_hz / 1000 instructions per emulated millisecond; it stops early when it sleeps (ce_port_sleep; before unit 4p it spun in ce_port_wait), and
  only ever at the start of a block, as core1/harness/emu.py does. The
  instructions it spends in the EQ (core1/runtime/eq.c and eq_band.S, the
  functions named ce_eq_* and eq_*) are counted apart, in `eq`, and those
  in the limiter (core1/runtime/limit.c, ce_lim_* and lim_*) in `lim`.
- The watchdog counts pclk (hclk >> CLKSEL1 PCLK_SHIFT) a millisecond at a
  time while its clock gate (line 0x8F) is open and its reset (line 0x1F)
  released, from the CR write that enables it. Each timeout is
  2^(16 + TORR) cycles; with CR bit 1 the first pends IRQ 24 and the second
  resets the chip, as does the first without it. A 0x76 to CRR starts the
  count again and drops the interrupt. A reset raises ChipReset from the
  run that reaches it; `tail_ram()` is what survives it for the next Board
  (`retained`).
- An undefined instruction (a panic's `udf`), which stops Unicorn with
  UC_ERR_INSN_INVALID, is taken as a HardFault (vector 3), stacked as
  hardware stacks it, and logged in `traps`.
- A `b .` (a hang, or the guard's wait for its reset) runs to the end of
  the millisecond in one step: nothing it does differs instruction by
  instruction.
"""
import collections
import ctypes
import datetime
import struct
from fractions import Fraction
import sys
from pathlib import Path

from capstone import CS_ARCH_ARM, CS_MODE_MCLASS, CS_MODE_THUMB, Cs
from unicorn import (UC_ARCH_ARM, UC_HOOK_BLOCK, UC_HOOK_CODE, UC_HOOK_INTR, UC_HOOK_MEM_INVALID,
                     UC_HOOK_MEM_READ, UC_HOOK_MEM_WRITE, UC_MEM_WRITE, UC_MODE_MCLASS, UC_MODE_THUMB,
                     UC_PROT_EXEC, UC_PROT_READ, UC_PROT_WRITE, Uc, UcError)
from unicorn.unicorn_const import UC_ERR_INSN_INVALID
from unicorn.arm_const import (UC_ARM_REG_BASEPRI, UC_ARM_REG_CONTROL, UC_ARM_REG_LR, UC_ARM_REG_MSP,
                               UC_ARM_REG_PC, UC_ARM_REG_PRIMASK, UC_ARM_REG_PSP, UC_ARM_REG_R0,
                               UC_ARM_REG_R1, UC_ARM_REG_R2, UC_ARM_REG_R3, UC_ARM_REG_R12, UC_ARM_REG_SP,
                               UC_ARM_REG_XPSR, UC_CPU_ARM_CORTEX_M3)

FIRMWARE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(FIRMWARE / 'ref' / 'tools'))
sys.path.insert(0, str(FIRMWARE / 'tests'))
sys.path.insert(0, str(FIRMWARE / 'core1' / 'harness'))
from rknano_image import Image  # noqa: E402
from stock_oracle import register_names  # noqa: E402
import m3_timing  # noqa: E402
import mmc_model  # noqa: E402
import usb_model  # noqa: E402

STACK = (0x03000000, 0x03004000)
RAM = (0x03004000, 0x03050000)
CODE_BASE = 0x03050000
# The top of module 0's code room, which device/neo.ld keeps as RAM.
TAIL_RAM = (0x03077000, 0x0307A000)
HIGH_RAM = (0x0307A000, 0x030A0000)
# The part of HIGH_RAM module 0 keeps its own data in (device/neo.ld), above
# stock module 8's code and context words, so the installer and the
# interface never share; above it, to the page's end, nothing is allowed.
IMAGE_HIGH_RAM = (0x0307E960, 0x0309F4AC)
# Where module 0 runs its overlays (device/neo.ld), below stock module 8's
# code: always readable, writable and executable.
OVERLAY_WINDOW = (0x0307A000, 0x0307E53C)
HIGHRAM = (0x01000000, 0x01060000)
CODE_WINDOW = 0x20000
ENTRY_VECTOR = 0x03004000
STALE = 0xA5
WFI = b'\x30\xbf'
VTOR, SYST_CSR, SYST_RVR, SYST_CVR = 0xE000ED08, 0xE000E010, 0xE000E014, 0xE000E018
# A wfi or COUNTFLAG poll with nothing to end it on hardware never returns.
SLEEP_LIMIT_MS = 10_000
REGISTERS = set(register_names())
GPIO0_EXT_PORT = 0x40160050
CRU_PLL_CON0, CRU_PLL_CON1, CRU_PLL_CON2 = 0x40180000, 0x40180004, 0x40180008
CRU_MODE, CRU_CLKSEL0, CRU_CLKSEL1, CRU_CLKSEL3 = 0x40180010, 0x40180014, 0x40180018, 0x40180020
CRU_CLKSEL7 = 0x40180030
GRF_INTER_CON0 = 0x500100C4
# What the clock words read before anything writes them: the TRM's reset
# values (ref/analysis/rknanod_trm.md, "Clocks").
CLOCK_RESET = {CRU_PLL_CON0: 0x4064, CRU_PLL_CON1: 0x1042, CRU_PLL_CON2: 0x1, CRU_MODE: 0,
               CRU_CLKSEL0: 0x331, CRU_CLKSEL1: 0x100, CRU_CLKSEL3: 0x7, GRF_INTER_CON0: 0x1, CRU_CLKSEL7: 0}
# Those whose high half enables writes to the low half.
CLOCK_MASKED = {CRU_PLL_CON0, CRU_PLL_CON1, CRU_MODE, CRU_CLKSEL0, CRU_CLKSEL1, CRU_CLKSEL3, CRU_CLKSEL7, GRF_INTER_CON0}
# The SRAMs' extra response cycle (GRF.INTER_CON0, TRM 12.3.1), which stock
# turns on before the system core reaches 180 MHz (the system SRAMs) or the
# calculation core 300 MHz (HIGHRAM), 0x03051ce2.
SYSTEM_RAM_CYCLE, SYSTEM_RAM_HZ = 0x3040, 180_000_000
HIGHRAM_CYCLE, HIGHRAM_HZ = 0xC000, 300_000_000
PLL_LOCK, PLL_INTEGER, PLL_POWER_DOWN = 1 << 10, 1 << 12, 1 << 14
CRYSTAL_HZ, USB_PHY_HZ = 24_000_000, 480_000_000
I2S1_FROM_ACODEC = 1 << 15
VOP = 0x60070000
VOP_CON, VOP_TIMING, VOP_STATUS, VOP_CMD, VOP_DATA = (VOP + o for o in (0, 8, 0x24, 0x28, 0x2C))
VOP_BYPASS = 1 << 11
VOP_FIFO = 16               # FIFO entries, one DATA word each (assumed; the TRM's watermarks stop at 31)
SAR0, DAR0, CTL0, CTL0_HI, CFG0_HI = (0x60000000 + o for o in (0, 8, 0x18, 0x1C, 0x44))
VOP_CONTROL, VOP_REQUEST = 0x0210D924, 14
CHANNEL0 = 1
SDMMC, EMMC = 0x60020000, 0x60030000
CARD_DETECT = 11
JACK_SENSE = 13
GPIO2_DR, GPIO2_EXT_PORT = 0x50030000, 0x50030050
PWM0_PERIOD, PWM0_DUTY, PWM0_CTRL = 0x400F0004, 0x400F0008, 0x400F000C
I2C0 = 0x40040000
I2C_CON, I2C_MRXADDR, I2C_MTXCNT, I2C_MRXCNT, I2C_IPD = (I2C0 + o for o in (0, 8, 0x10, 0x14, 0x1C))
I2C_TXDATA, I2C_RXDATA = I2C0 + 0x100, I2C0 + 0x200
# UART1, to the Bluetooth module (ref/analysis/bluetooth.md).
UART1 = 0x400B0000
UART_RBR, UART_LCR, UART_LSR, UART_USR, UART_RFL, UART_SRR = (
    UART1 + o for o in (0, 0x0C, 0x14, 0x7C, 0x84, 0x88))
UART_FIFO = 64
BT_POWER = 7                # GPIO2.7
# The clock chip on I2C0, PCF8563-compatible (ref/analysis/bluetooth.md).
RTC_ADDRESS = 0xA2
I2C_NAK = 1 << 6
I2S1 = 0x40030000
I2S_TXCR, I2S_CKR, I2S_DMACR, I2S_XFER, I2S_CLR, I2S_TXDR = (I2S1 + o for o in (0, 8, 0x10, 0x1C, 0x20, 0x24))
DMAC = 0x60000000
SAR5, LLP5, CTL5, CFG5, CH_EN = (DMAC + o for o in (0x1B8, 0x1C8, 0x1D0, 0x1F8, 0x3A0))
STATUS_BLOCK, MASK_BLOCK, CLEAR_BLOCK, DMA_CFG = (DMAC + o for o in (0x2F0, 0x318, 0x340, 0x398))
INT_EN = 1
DMAC_IRQ = 6
NVIC_ISER, NVIC_ICER, NVIC_ISPR, NVIC_ICPR = 0xE000E100, 0xE000E180, 0xE000E200, 0xE000E280
NVIC_IPR = 0xE000E400
SCB_ICSR, SCB_AIRCR, SCB_SHPR3 = 0xE000ED04, 0xE000ED0C, 0xE000ED20
PENDSTSET, PENDSTCLR, PENDSVSET = 1 << 26, 1 << 25, 1 << 28
PENDSV, SYSTICK = 14, 15
EXCEPTION_EXIT = 8          # Unicorn's interrupt number for a branch to EXC_RETURN
HARD_FAULT = 3
WDT_CR, WDT_TORR, WDT_CRR = 0x40120000, 0x40120004, 0x4012000C
WDT_IRQ, WDT_RESTART = 24, 0x76
CRU_CLKGATE8, CRU_SOFTRST1, WDT_LINE = 0x401800A0, 0x401800C4, 1 << 15
FRAME_REGS = (UC_ARM_REG_R0, UC_ARM_REG_R1, UC_ARM_REG_R2, UC_ARM_REG_R3, UC_ARM_REG_R12, UC_ARM_REG_LR)
CHANNEL5 = 1 << 5
SARADC_DATA, SARADC_CTRL = 0x400D0000, 0x400D0008
GRF_STATUS = 0x500100E8
ADC_START, ADC_DONE = 1 << 4, 1 << 6
NO_KEY = 1023
MBOX = 0x40110000
A2B_INTEN, A2B_STATUS, A2B_CMD0, A2B_DAT0 = 0x00, 0x04, 0x08, 0x0C
# Core 1's NVIC line for A2B channel 0 (core1/include/ce_core1_abi.h).
CORE1_A2B_IRQ = 9
B2A_STATUS, B2A_CMD0, B2A_DAT0 = 0x2C, 0x30, 0x34
# The clock gates each block's registers need open, as stock numbers them:
# CRU_CLKGATE register `line >> 4`, bit `line & 15`, set for off.
CLKGATE0 = 0x40180080
GATES = {I2S1: (0x82,), I2C0: (0x83,), UART1: (0x1D, 0x89), SARADC_DATA: (0x0A, 0x93),
         WDT_CR: (0x8F,), 0x400F0000: (0x90,), MBOX: (0x92,), 0x40160000: (0x94,),
         GPIO2_DR: (0x54,), 0x50010000: (0x53,), SDMMC: (0x6B,), EMMC: (0x6C,),
         VOP: (0x7F,), DMAC: (0x7D,)}
USB_GATES = (0x07, 0x6A)
# What core 1 needs: its clock, HDRAM, HIRAM, its buses and the mailbox.
CORE1_GATES = (0x02, *range(0x30, 0x39), *range(0x40, 0x44), 0x48, 0x49, 0x4A, 0x4C, 0x92)
# What the I2S output needs to run: its source, its clocks and the codec PLL's.
I2S_GATES = (0x0E, 0x10, 0x12, 0x13, 0x96)
SOFTRST3, CORE1_HOLD, CORE1_RELEASE = 0x401800CC, 0x00040004, 0x00040000
POWER_HOLD, POWER_KEY, OK_KEY, WHEEL_A, WHEEL_B = 6, 5, 14, 12, 13
DAC_RESET = 1
DAC_RATE = bytes([0x01, 0x00, 0x0B])
# ASP_SPRATE codes (DS1156F2 7.1.7).
DAC_RATES = {0: 32000, 1: 44100, 2: 48000, 3: 88200, 4: 96000, 5: 176400, 6: 192000,
             7: 352800, 8: 384000}
DAC_SIGNAL = bytes([0x09, 0x00, 0x03])
DAC_SIGNAL_DEFAULT = 0xA8
DAC_MUTES = 0x03
ACODEC_PLL = 0x40090200
PLL_INPUT_HZ = 24_000_000
# PLLCFG4 bits 7:6 and 5:4: the PLL's two output dividers.
PLL_OUTDIV_HIGH = {0: 5, 2: 3, 1: 10, 3: 6}
PLL_OUTDIV_LOW = {0: 3, 2: 2, 1: 1, 3: 1}
DEVICE3 = 0x2000
EMMC_BLOCKS = 0x20000
CORE1_BUILD = FIRMWARE / 'target' / 'core1'


# One pair for each byte of each kind, shared: a long walk sends the panel
# tens of millions, and a pair each took gigabytes.
PANEL_BYTES = {kind: [(kind, b) for b in range(256)] for kind in 'cd'}


class NoWfi(AssertionError):
    """Core 0 ran its budget without reaching a wfi."""


# The count `_on_block` keeps for a branch to itself.
SPIN = object()


class ChipReset(AssertionError):
    """The watchdog reset the chip."""


def cru_clocks(word):
    """(system core, its stclk, calculation core) in Hz from the CRU's clock
    words, read through `word` (TRM chapter 3: each divider is
    source / (field + 1)), or a fault message."""
    mode, sel0 = word(CRU_MODE), word(CRU_CLKSEL0)
    if mode & 1:
        con0, con1 = word(CRU_PLL_CON0), word(CRU_PLL_CON1)
        if con1 & PLL_POWER_DOWN:
            return 'a core on the PLL while it is powered down'
        if not con1 & PLL_INTEGER:
            return 'the PLL in fractional mode, which is not modelled'
        dividers = (con1 & 0x3F) * (con0 >> 12 & 7) * (con1 >> 6 & 7)
        if not dividers:
            return 'a PLL divider of 0'
        source = CRYSTAL_HZ * (con0 & 0xFFF) // dividers
    else:
        source = CRYSTAL_HZ // ((mode >> 8 & 0x3F) + 1)
    system = (USB_PHY_HZ if sel0 >> 3 & 1 else source) // ((sel0 & 7) + 1)
    stclk = system // ((sel0 >> 4 & 7) + 1)
    calculation = (USB_PHY_HZ if sel0 >> 15 & 1 else source) // ((sel0 >> 12 & 7) + 1)
    return system, stclk, calculation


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

    def write(self, address, data):
        ctypes.memmove(self.at(address - HIGHRAM[0]), data, len(data))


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

    def __init__(self, highram, mailbox, build=None):
        # The programs' symbols: a test of a build with its own sets CORE1_BUILD.
        self.highram, self.mailbox, self.build = highram, mailbox, build or CORE1_BUILD
        self.running = False
        self.failure = None
        self.program = None
        self.instructions = 0
        self.eq = 0
        self.eq_code = ()
        self.lim = 0
        self.lim_code = ()
        self.cs = Cs(CS_ARCH_ARM, CS_MODE_THUMB | CS_MODE_MCLASS)
        self.block_sizes, self.block_cycles, self.block_end = {}, {}, 0
        self.wait = None
        self.slow_ram = 0           # 1 while its RAM takes the extra cycle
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
        if offset == A2B_INTEN and value == 1:
            self.wake_enabled = True
            return
        if offset == A2B_STATUS and value == 1:
            self.mailbox.write(offset, value)
            return
        if offset not in (B2A_CMD0, B2A_DAT0):
            self._fail(f'core 1 wrote the mailbox at +{offset:#x}')
        self.mailbox.write(offset, value)

    def _scb_write(self, uc, offset, size, value, _):
        # Its reset handler's VTOR, then what its sleep needs: SysTick,
        # the A2B line's enable and clear, and the clear of a pending tick.
        allowed = {VTOR & 0xFFF: (0,), SYST_CSR & 0xFFF: (0, 7), SYST_CVR & 0xFFF: (0,),
                   NVIC_ISER & 0xFFF: (1 << CORE1_A2B_IRQ,), NVIC_ICPR & 0xFFF: (1 << CORE1_A2B_IRQ,),
                   SCB_ICSR & 0xFFF: (PENDSTCLR,)}
        if offset == SYST_RVR & 0xFFF:
            self.wake_clocks = value + 1
        elif value not in allowed.get(offset, ()):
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
            code = list(self.cs.disasm(bytes(uc.mem_read(address, size)), address))
            count = self.block_sizes[key] = len(code)
            self.block_cycles[key] = m3_timing.cycles(code)
        self.used += self.block_cycles[key][self.slow_ram] + (address != self.block_end) * m3_timing.JUMP[self.slow_ram]
        self.block_end = address + size
        if any(lo <= address < hi for lo, hi in self.eq_code):
            self.eq += count
        elif any(lo <= address < hi for lo, hi in self.lim_code):
            self.lim += count

    def release(self):
        """Core 0 released the reset line: boot the image it copied in."""
        name = self.highram.read(HIGHRAM[0] + 0x60, 12).rstrip(b'\0').decode(errors='replace')
        elf = self.build / f'{name}.elf'
        self.program = name
        table = symbols(elf) if elf.exists() else {}
        # Where core 1 sleeps (ce_port_sleep), or before unit 4p, where it
        # spun (ce_port_wait).
        self.wait = table.get('ce_port_sleep', table.get('ce_port_wait'))
        self.wake_enabled, self.wake_clocks = False, None
        self.eq_code = tuple((a & ~1, (a & ~1) + n) for a, n, f in eq_functions(elf)) if elf.exists() else ()
        self.lim_code = tuple((a & ~1, (a & ~1) + n) for a, n, f in eq_functions(elf, LIM)) if elf.exists() else ()
        self.block_sizes, self.block_cycles, self.block_end = {}, {}, 0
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
        while True:
            try:
                self.u.emu_start(self.pc | 1, 0xFFFFFFFF)
            except UcError as err:
                self._fail(f'core 1: {err} at pc {self.u.reg_read(UC_ARM_REG_PC):#x}')
            if self.failure:
                raise AssertionError(self.failure)
            self.pc = self.u.reg_read(UC_ARM_REG_PC)
            # Unicorn ends a run after a wfi. Core 1 slept from the wait it
            # stopped at to this millisecond, which woke it: run on.
            if self.pc == self.wait or self.used >= self.budget or \
                    bytes(self.u.mem_read(self.pc - 2, 2)) != WFI:
                break
            self.skip_at = self.pc
        self.instructions += self.used


def symbols(elf):
    from emu import symbols as read_symbols
    table, _ = read_symbols(elf)
    return table


# The limiter's and dither's functions (core1/runtime/limit.c).
LIM = ('ce_lim_', 'lim_')


def eq_functions(elf, prefixes=('ce_eq_', 'eq_')):
    from emu import symbols as read_symbols
    _, funcs = read_symbols(elf)
    return [f for f in funcs if f[2].startswith(prefixes) and f[1] > 0]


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

    def __init__(self, raw, card=None, emmc=True, core1=False, overlay=None, emmc_blocks_total=None,
                 retained=None):
        """`retained` is TAIL_RAM as a reset left it (`tail_ram()`).
        `emmc` may be a block source in place of the image as fw1; with
        `emmc_blocks_total` the eMMC has that size and takes writes.
        `overlay` is a further (start, end) range of HIGH_RAM, above the
        overlay window, that may be written, read and run: stock module 8's
        code, for tests/test_update.py."""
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
        for start, end in (STACK, RAM, TAIL_RAM, HIGH_RAM):
            self.uc.mem_map(start, end - start, rw | (UC_PROT_EXEC if start == HIGH_RAM[0] else 0))
            self.uc.mem_write(start, bytes([STALE]) * (end - start))
        if retained is not None:
            self.uc.mem_write(TAIL_RAM[0], retained)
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
        # The card takes the time the SD specification gives it, the eMMC
        # none or NEO_EMMC_US (mmc_model.py, "Card timing").
        timing = mmc_model.Timing(self.now, self._spin, lambda: self.core0_hz)
        self.sd = mmc_model.Controller(SDMMC, mmc_model.SdCard(blocks, total, self.sd_events),
                                       self.sd_events, log_registers=False, timing=timing)
        self.card_in = card is not None
        self.jack_in = 1            # GPIO0.13, high while headphones are in
        self.emmc_events = []
        source = emmc if callable(emmc) else emmc_blocks(raw) if emmc else (lambda lba: bytes(512))
        internal = mmc_model.Emmc(source, emmc_blocks_total or EMMC_BLOCKS, self.emmc_events,
                                  writable=emmc_blocks_total is not None)
        access = mmc_model.EMMC_ACCESS_S
        self.emmc = mmc_model.Controller(EMMC, internal, self.emmc_events, log_registers=False,
                                         timing=timing if access else None, access_s=access,
                                         rate=mmc_model.CARD_HZ, lines=8)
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
        self.battery = 0            # the SARADC channel 0 reading
        self.usb_power = False      # GRF.STATUS bit 1
        # The USB controller, with a host behind it once a test plugs one in
        # (usb_model.py); its bus time is in core-0 cycles.
        self.usb = usb_model.Core(self.now, lambda: self.core0_hz)
        self.panel = []             # ('c' | 'd', byte) per byte the VOP puts on the bus
        self.regs.update(CLOCK_RESET)
        self._clock()
        self.vop_byte = 0.0         # core-0 cycles per bus byte, from VOP.TIMING
        self.vop_done = 0.0         # core-0 time the last queued byte is out
        self.vop_fed = 0.0          # core-0 time DMA channel 0 has its last word in the FIFO
        self.vop_runs = []          # (panel index, core-0 time started, time done, words) per DMA run
        self.gpio2_writes = []      # GPIO2.DR values, in order
        self.panel_at_hold = None   # panel bytes sent when the power hold first went high
        self.pwm_ctrl = []
        self.pwm_duty = []          # (ms, value) per PWM0.DUTY write
        self.pwm_lit = []           # (ms, share of the period lit, period) per PWM0.DUTY write
        self.vop_run_ms = []        # the millisecond each entry of `vop_runs` started in
        self.ipd = 0                # I2C0 pending events
        self.dac = {}               # CS43198 register file, map bytes -> value
        self.address_phase = None
        self.i2c = []               # 'i2c w 0x66 HEX' / 'i2c r 0x66 HEX 0xVV', as the fixtures
        self.uart_rx = collections.deque()  # bytes in UART1's receive FIFO
        self.uart_tx = []           # (ms, byte) per byte written to UART1's transmit register
        self.bt_module = None       # the Bluetooth module: .tick(board), .receive(board, byte)
        # The clock chip: None (absent, it does not answer) unless a test
        # sets a time with `rtc_set`; a datetime, or 'lost' for a chip that
        # lost it (all registers zero).
        self.rtc = None
        self.rtc_at = 0             # the millisecond `rtc` was set
        self.rtc_pointer = 0
        self.rtc_control = [0, 0]
        self.rtc_log = []           # (ms, 'w REG HEX' | 'r REG COUNT') per transfer to the chip
        self.ms = 0                 # emulated time
        self.dma = None             # [SAR, words left in the block, next item, control]
        self.cycles = 0             # core-0 instructions into the current millisecond
        self.elapsed = 0            # core-0 cycles in the milliseconds before it
        self.countflag = False      # SysTick wrapped since its CSR was last read
        self.systick_count = 0      # SysTick clocks since its last wrap
        self.enabled = 0            # NVIC lines enabled, bit n for IRQ n
        self.pending = 0            # NVIC lines pending
        self.systick_pending = False
        self.pendsv_pending = False
        self.prigroup = 0
        self.active = []            # (vector, EXC_RETURN, CONTROL) per exception being handled
        self.irq_due = None
        self.exception_exit = False
        self.resume_at = None       # where a wfi that an interrupt cut short resumes
        self.check_after = 0
        self.budget = 0
        self.out_of_budget = False
        self.status_block = 0
        self.mask_block = 0
        self.taken = {}             # exceptions taken, by vector
        self.total = 0              # core-0 instructions since power-on
        self.thread_total = 0       # of those, in thread mode
        self.slept = 0              # core-0 cycles spent asleep in a wfi since power-on
        self.core1_cycles = 0       # core-1 clock cycles since power-on, while it runs
        self.raised = {}            # vector -> `total` when it became pending
        self.waits = {}             # vector -> most instructions it waited, pending, to be taken
        self.i2c_ms = []            # the millisecond of each line of `i2c`
        self.played = []            # (word, ms) per word the DMA moved to the FIFO
        # (len(played), ms, 'tx on' | 'tx off' | 'mute' | 'unmute', LRCK, words a frame)
        self.audio_events = []
        self.dma_credit = 0.0
        self.core1_events = []
        self.wdt_gate = False       # the watchdog's clock gate is open
        self.wdt_held = False       # its reset line is held
        self.wdt_left = None        # pclk cycles to its next timeout, None until enabled
        self.wdt_stage = 0          # 1 once the first timeout pended IRQ 24
        self.wdt_feeds = 0          # restarts written to CRR while it counted
        self.chip_reset = None      # the millisecond the watchdog reset the chip
        self.fault_due = None       # the pc of an instruction taken as a fault
        self.traps = []             # (ms, vector, pc) per fault taken
        self.redirect = {}          # vector -> address its entry runs instead (a test's hang)
        self.cs = Cs(CS_ARCH_ARM, CS_MODE_THUMB | CS_MODE_MCLASS)
        self.block_sizes, self.block_cycles, self.block_end = {}, {}, 0
        self.slow_ram = 0           # as Core1's
        self.wfi_hooked, self.new_wfi = set(), None   # wfi addresses in the overlay window
        self.uc.hook_add(UC_HOOK_BLOCK, self._on_block)
        self.uc.hook_add(UC_HOOK_INTR, self._on_intr)
        for at in range(0, code_len - 1, 2):
            if code[at:at + 2] == WFI:
                self.uc.hook_add(UC_HOOK_CODE, self._on_wfi, begin=CODE_BASE + at, end=CODE_BASE + at)
        low = (OVERLAY_WINDOW[1], IMAGE_HIGH_RAM[0])
        high = [(low[0], overlay[0]), (overlay[1], low[1])] if overlay else [low]
        # Unicorn takes a hook whose end is below its start as one on all memory.
        high = [(begin, end) for begin, end in high if begin < end] + [(IMAGE_HIGH_RAM[1], HIGH_RAM[1])]
        forbidden_writes = [(ENTRY_VECTOR, self.bss[0]), (self.bss[1], RAM[1])] + high
        for begin, end in forbidden_writes:
            if begin < end:
                self.uc.hook_add(UC_HOOK_MEM_WRITE, self._on_forbidden, begin=begin, end=end - 1)
        for begin, end in high:
            self.uc.hook_add(UC_HOOK_MEM_READ, self._on_forbidden, begin=begin, end=end - 1)
        self.uc.hook_add(UC_HOOK_MEM_INVALID, self._on_invalid)

    # Core 0's execution.

    def _on_block(self, uc, address, size, _):
        if self.steps >= self.budget:
            self.out_of_budget = True
            uc.emu_stop()
            return
        if self.pending or self.systick_pending or self.pendsv_pending:
            if self.check_after > 0:
                self.check_after -= 1
            else:
                vector = self._deliverable()
                if vector is not None:
                    self.irq_due = vector
                    uc.emu_stop()
                    return
                # Masked: look again a few blocks on, not on every block.
                self.check_after = 16
        key = (address, size)
        if OVERLAY_WINDOW[0] <= address < OVERLAY_WINDOW[1]:
            # Another overlay may have replaced the code since.
            key += (bytes(uc.mem_read(address, size)),)
        count = self.block_sizes.get(key)
        if count is None:
            code = list(self.cs.disasm(bytes(uc.mem_read(address, size)), address))
            fresh = {i.address for i in code if i.mnemonic == 'wfi'} - self.wfi_hooked
            if fresh and len(key) == 3:
                # A wfi an overlay brought gets the hook module 0's have,
                # and the block is translated again with it before it runs.
                self.new_wfi = fresh
                uc.emu_stop()
                return
            count = len(code)
            self.block_cycles[key] = m3_timing.cycles(code)
            if len(code) == 1 and code[0].mnemonic == 'b' and code[0].op_str == f'#{address:#x}':
                count = SPIN   # a branch to itself
            self.block_sizes[key] = count
        if count is SPIN:
            # A `b .` does nothing until an interrupt: run it to the end
            # of this millisecond, or of the budget, in one go.
            count = cost = max(1, min(self.per_ms - self.cycles, self.budget - self.steps))
        else:
            cost = self.block_cycles[key][self.slow_ram] + (address != self.block_end) * m3_timing.JUMP[self.slow_ram]
        self.block_end = address + size
        self.steps += count
        self.total += count
        if not self.active:
            self.thread_total += count
        if self.watch[0] <= address < self.watch[1]:
            self.watched += count
        self.cycles += cost
        while self.cycles >= self.per_ms:
            self.cycles -= self.per_ms
            self._tick()

    def _on_wfi(self, uc, address, size, _):
        if OVERLAY_WINDOW[0] <= address < OVERLAY_WINDOW[1] and uc.mem_read(address, 2) != WFI:
            return   # another overlay's code is here now
        vector = self._deliverable()
        if vector is not None:
            # A pending interrupt does not let wfi sleep.
            self.irq_due, self.resume_at = vector, address + 2
        else:
            self.stop_at = address
        uc.emu_stop()

    def _on_intr(self, uc, intno, _):
        if intno == EXCEPTION_EXIT and self.active:
            self.exception_exit = True
        else:
            self.faults.append(f'exception {intno} at pc {uc.reg_read(UC_ARM_REG_PC):#010x}')
        uc.emu_stop()

    # Interrupts.

    def priority(self, vector):
        if vector == HARD_FAULT:
            return -1
        if vector == SYSTICK:
            return self.word(SCB_SHPR3) >> 24
        if vector == PENDSV:
            return self.word(SCB_SHPR3) >> 16 & 0xFF
        irq = vector - 16
        return self.word(NVIC_IPR + irq // 4 * 4) >> (irq % 4 * 8) & 0xFF

    def _group(self, priority):
        return priority >> (self.prigroup + 1)

    def _deliverable(self, primask=True):
        """The vector to take now, if any: pending, enabled, and more urgent
        than what runs (the active exceptions, BASEPRI and, unless told
        otherwise, PRIMASK)."""
        uc = self.uc
        if primask and uc.reg_read(UC_ARM_REG_PRIMASK) & 1:
            return None
        running = min((self._group(self.priority(v)) for v, _, _ in self.active), default=1 << 8)
        basepri = uc.reg_read(UC_ARM_REG_BASEPRI) & 0xFF
        if basepri:
            running = min(running, self._group(basepri))
        candidates = [SYSTICK] if self.systick_pending else []
        candidates += [PENDSV] if self.pendsv_pending else []
        ready = self.pending & self.enabled
        candidates += [16 + irq for irq in range(32) if ready >> irq & 1]
        best = min(candidates, key=lambda v: (self.priority(v), v), default=None)
        if best is not None and self._group(self.priority(best)) < running:
            return best
        return None

    def _enter(self, vector, pc):
        """Exception entry: stack the frame, switch to MSP, jump to the handler."""
        uc = self.uc
        control = uc.reg_read(UC_ARM_REG_CONTROL)
        on_psp = not self.active and control & 2
        sp_reg = UC_ARM_REG_PSP if on_psp else UC_ARM_REG_MSP
        sp = uc.reg_read(sp_reg)
        # The exception number of what runs, which Unicorn's xPSR does not
        # follow under this model's entries, as hardware stacks it.
        xpsr = uc.reg_read(UC_ARM_REG_XPSR) & ~0x1FF | (self.active[-1][0] if self.active else 0)
        frame = sp - 32
        if frame & 7:
            frame -= 4
            xpsr |= 1 << 9
        words = [uc.reg_read(r) for r in FRAME_REGS] + [pc, xpsr]
        uc.mem_write(frame, struct.pack('<8I', *words))
        uc.reg_write(sp_reg, frame)
        # The handler starts outside any IT block, as on hardware; the IT
        # state, stacked in xPSR, comes back on return.
        uc.reg_write(UC_ARM_REG_XPSR, 1 << 24)
        if on_psp:
            uc.reg_write(UC_ARM_REG_CONTROL, control & ~2)
        exc_return = 0xFFFFFFF1 if self.active else 0xFFFFFFFD if on_psp else 0xFFFFFFF9
        uc.reg_write(UC_ARM_REG_LR, exc_return)
        self.active.append((vector, exc_return, control))
        waited = self.total - self.raised.pop(vector, self.total)
        self.waits[vector] = max(self.waits.get(vector, 0), waited)
        if vector == SYSTICK:
            self.systick_pending = False
        elif vector == PENDSV:
            self.pendsv_pending = False
        elif vector >= 16:
            self.pending &= ~(1 << (vector - 16))
        self.taken[vector] = self.taken.get(vector, 0) + 1
        if vector in self.redirect:
            return self.redirect[vector]
        return self.word(self.word(VTOR) + 4 * vector) & ~1

    def _exit(self):
        """Exception return: unstack the frame onto the stack it came from."""
        uc = self.uc
        vector, exc_return, control = self.active.pop()
        on_psp = exc_return == 0xFFFFFFFD
        if on_psp:
            uc.reg_write(UC_ARM_REG_CONTROL, control)
        sp_reg = UC_ARM_REG_PSP if on_psp else UC_ARM_REG_MSP
        sp = uc.reg_read(sp_reg)
        words = struct.unpack('<8I', uc.mem_read(sp, 32))
        for reg, value in zip(FRAME_REGS, words):
            uc.reg_write(reg, value)
        xpsr = words[7]
        uc.reg_write(sp_reg, sp + 32 + (4 if xpsr & 1 << 9 else 0))
        uc.reg_write(UC_ARM_REG_XPSR, xpsr & ~(1 << 9) & ~0x1FF)
        if vector == 16 + DMAC_IRQ and self.status_block & self.mask_block:
            self.pending |= 1 << DMAC_IRQ   # the line is a level: still raised
        # What the handler held off may run now, before the next instruction
        # (tail-chaining), not a few blocks on.
        self.check_after = 0
        return words[6]

    def _on_forbidden(self, uc, access, address, size, value, _):
        kind = 'write' if access == UC_MEM_WRITE else 'read'
        self.faults.append(f'{kind} of {size} bytes at {address:#010x}')

    def _on_invalid(self, uc, access, address, size, value, _):
        self.faults.append(f'unmapped or protected access {access} of {size} bytes at {address:#010x}')
        return False

    def run_to_wfi(self, start, limit):
        """Execute from start until the next wfi in thread mode, taking
        interrupts on the way; return the instructions run before it. Stops
        only at the start of a block, so it can resume from where it stopped."""
        self.steps, self.stop_at, self.budget = 0, None, limit
        pc = start
        while True:
            self.irq_due, self.exception_exit, self.resume_at = None, False, None
            self.out_of_budget = False
            self._check_reset()
            try:
                self.uc.emu_start(pc | 1, 0)
            except UcError as err:
                if err.errno != UC_ERR_INSN_INVALID:
                    raise AssertionError(f'{err} at pc {self.uc.reg_read(UC_ARM_REG_PC):#010x}') from None
                self.fault_due = self.uc.reg_read(UC_ARM_REG_PC)
            if self.faults:
                raise AssertionError('; '.join(self.faults[:5]))
            self._check_reset()
            if self.fault_due is not None:
                at, self.fault_due = self.fault_due, None
                self.traps.append((self.ms, HARD_FAULT, at))
                pc = self._enter(HARD_FAULT, at)
            elif self.new_wfi:
                for at in self.new_wfi:
                    self.uc.hook_add(UC_HOOK_CODE, self._on_wfi, begin=at, end=at)
                    self.uc.ctl_remove_cache(at, at + 2)
                self.wfi_hooked |= self.new_wfi
                self.new_wfi = None
                pc = self.uc.reg_read(UC_ARM_REG_PC)
            elif self.irq_due is not None:
                at = self.resume_at if self.resume_at is not None else self.uc.reg_read(UC_ARM_REG_PC)
                pc = self._enter(self.irq_due, at)
            elif self.exception_exit:
                pc = self._exit()
            elif self.stop_at is not None and self.active:
                raise AssertionError(f'wfi at {self.stop_at:#x} inside exception {self.active[-1][0]}')
            else:
                break
        if self.stop_at is None:
            raise NoWfi(f'no wfi within {limit} instructions')
        return self.steps

    def run_for(self, ms):
        """Runs core 0 for `ms` of emulated time, whether or not the thread
        reaches its wfi (an overloaded core may never let it)."""
        end = self.ms + ms
        while self.ms < end:
            if self.stop_at is not None:
                self.sleep()
                pc = self.stop_at + 2
            else:
                pc = self.uc.reg_read(UC_ARM_REG_PC)
            try:
                self.run_to_wfi(pc, self.per_ms)
            except NoWfi:
                pass

    def lap(self, limit=400):
        """One wake from wfi: sleep until an interrupt is pending, take it,
        and run on to the next wfi."""
        self.sleep()
        return self.run_to_wfi(self.stop_at + 2, limit)

    def sleep(self):
        """Core 0 waits in wfi, a millisecond at a time, until an interrupt
        is pending that could preempt. PRIMASK does not keep wfi asleep, so
        the tick wakes it with interrupts off too."""
        self.wait(lambda: self._deliverable(primask=False) is not None, 'wfi', asleep=True)

    def _check_reset(self):
        if self.chip_reset is not None:
            raise ChipReset(f'the watchdog reset the chip at {self.chip_reset} ms')

    def wait(self, woken, what, asleep=False):
        for _ in range(SLEEP_LIMIT_MS):
            if woken() or self.chip_reset is not None:
                return
            if asleep:
                self.slept += max(self.per_ms - self.cycles, 0)
            self.tick()
        raise AssertionError(f'{what} with nothing to end it for {SLEEP_LIMIT_MS} ms')

    def tick(self):
        """Core 0 idles to the end of this millisecond, which then passes."""
        self.cycles = 0
        self._tick()

    def _tick(self):
        """One emulated millisecond for everything but core 0: core 1 runs
        its share, the DMA moves its words and SysTick counts."""
        self.ms += 1
        self.elapsed += self.per_ms
        if self.core1:
            if self.core1.running:
                self.core1_cycles += self.core1_hz // 1000
            self.core1.run(self.core1_hz // 1000)
        self.advance(1, self.ms)
        if self.bt_module:
            self.bt_module.tick(self)
        self._watchdog()
        csr = self.word(SYST_CSR)
        if csr & 1:
            self.systick_count += (self.core0_hz if csr & 4 else self.stclk_hz) // 1000
            period = (self.word(SYST_RVR) & 0xFFFFFF) + 1
            if self.systick_count >= period:
                self.systick_count %= period
                self.countflag = True
                if csr & 2:
                    if not self.systick_pending:
                        self.raised[SYSTICK] = self.total
                    self.systick_pending = True
        self.check_after = 0    # time moved: look at what is pending at once

    def _wdt_period(self):
        return 1 << (16 + (self.word(WDT_TORR) & 0xF))

    def _watchdog(self):
        """One millisecond of the watchdog's count."""
        if self.wdt_left is None or not self.wdt_gate or self.wdt_held or self.chip_reset is not None:
            return
        self.wdt_left -= (self.core0_hz >> (self.word(CRU_CLKSEL1) >> 8 & 3)) // 1000
        if self.wdt_left > 0:
            return
        if self.wdt_stage == 0 and self.word(WDT_CR) & 2:
            self.wdt_stage = 1
            self.wdt_left += self._wdt_period()
            if not self.pending >> WDT_IRQ & 1:
                self.raised[16 + WDT_IRQ] = self.total
            self.pending |= 1 << WDT_IRQ
        else:
            self.chip_reset = self.ms
            self.uc.emu_stop()

    def tail_ram(self):
        """TAIL_RAM as it stands: what a reset leaves for the next boot."""
        return bytes(self.uc.mem_read(TAIL_RAM[0], TAIL_RAM[1] - TAIL_RAM[0]))

    def _clock(self):
        """Takes the cores' clocks from the CRU words as they now stand."""
        clocks = cru_clocks(self.word)
        if isinstance(clocks, str):
            self.faults.append(clocks)
            return
        self.core0_hz, self.stclk_hz, self.core1_hz = clocks
        self.per_ms = self.core0_hz // 1000
        cycles = self.word(GRF_INTER_CON0)
        self.slow_ram = int(cycles & SYSTEM_RAM_CYCLE == SYSTEM_RAM_CYCLE)
        if self.core1:
            self.core1.slow_ram = int(cycles & HIGHRAM_CYCLE == HIGHRAM_CYCLE)
        for hz, need, bits, what in ((self.core0_hz, SYSTEM_RAM_HZ, SYSTEM_RAM_CYCLE, 'the system core'),
                                     (self.core1_hz, HIGHRAM_HZ, HIGHRAM_CYCLE, 'core 1')):
            if hz >= need and cycles & bits != bits:
                self.faults.append(f'{what} at {hz:,} Hz without its SRAMs\' extra response cycle')

    # Registers.

    def _register(self, address, size, kind):
        if size != 4 or address not in REGISTERS:
            self.faults.append(f'{kind} of {size} bytes at {address:#010x}, not a register')
        if self.first_register is None:
            self.first_register = (address, self.bss_is_cleared())
        usb = usb_model.USB <= address < usb_model.END
        self._need(USB_GATES if usb else GATES.get(address & ~0xFFF, ()), f'{kind} at {address:#010x}')

    def _card_clock(self, page):
        """A card's controller needs its clock's source running: the PLL,
        or the crystal once CLKSEL7 selects it."""
        if page in (SDMMC, EMMC) and self.word(CRU_PLL_CON1) & PLL_POWER_DOWN:
            if not self.word(CRU_CLKSEL7) >> (7 if page == SDMMC else 15) & 1:
                self.faults.append(f'a card at {page:#010x} is clocked from the PLL, which is off')

    def _need(self, lines, what):
        shut = [f'{n:#04x}' for n in lines if self.word(CLKGATE0 + (n >> 4) * 4) >> (n & 15) & 1]
        if shut:
            self.faults.append(f'{what} with clock gates {", ".join(shut)} off')

    def _read_register(self, uc, offset, size, page):
        address = page + offset
        self._register(address, size, 'read')
        self._card_clock(page)
        if page == SDMMC:
            return self.sd.read(offset)
        if page == EMMC:
            return self.emmc.read(offset)
        if page == MBOX:
            return self.mailbox.read(offset)
        if usb_model.USB <= address < usb_model.END:
            return self.usb.read(address - usb_model.USB)
        if address == SYST_CSR:
            if not self.countflag:
                # A delay poll: core 0 waits in it for SysTick to wrap.
                self.wait(lambda: self.countflag, 'a COUNTFLAG poll')
            self.countflag = False
            return self.word(SYST_CSR) | 1 << 16
        elif address in (NVIC_ISER, NVIC_ICER):
            return self.enabled
        elif address in (NVIC_ISPR, NVIC_ICPR):
            return self.pending
        elif address == SCB_ICSR:
            return (self.word(SCB_ICSR) | (PENDSTSET if self.systick_pending else 0)
                    | (PENDSVSET if self.pendsv_pending else 0))
        elif address == STATUS_BLOCK:
            return self.status_block & self.mask_block
        elif address == VOP_STATUS:
            return int(self.now() < self.vop_done)
        elif address == CH_EN and self.word(CH_EN) & CHANNEL0 and self.now() >= self.vop_fed:
            self.regs[CH_EN] &= ~CHANNEL0
            return self.word(CH_EN)
        elif address == I2C_IPD:
            return self.ipd
        elif address == CFG5 and self.word(CFG5) & 1 << 8:
            return self.word(CFG5) | 1 << 9
        elif address == GPIO2_EXT_PORT:
            return sum(level << pin for pin, level in self.pins.items())
        elif address == UART_USR:
            # Transmit FIFO not full and empty; receive FIFO not empty.
            return 0x6 | (8 if self.uart_rx else 0)
        elif address == UART_LSR:
            return 0x60 | (1 if self.uart_rx else 0)
        elif address == UART_RFL:
            return len(self.uart_rx)
        elif address == UART_RBR and not self.word(UART_LCR) & 0x80:
            return self.uart_rx.popleft() if self.uart_rx else 0
        elif address == GPIO0_EXT_PORT:
            return (0 if self.card_in else 1 << CARD_DETECT) | (self.jack_in << JACK_SENSE)
        elif address == SARADC_DATA:
            return self.battery if self.word(SARADC_CTRL) & 7 == 0 else self.ladder
        elif address == GRF_STATUS:
            return 2 if self.usb_power else 0
        elif address == CRU_PLL_CON1:
            con1 = self.word(address)
            return con1 if con1 & PLL_POWER_DOWN else con1 | PLL_LOCK
        return self.word(address)

    def _write_register(self, uc, offset, size, value, page):
        address = page + offset
        self._register(address, size, 'write')
        self._card_clock(page)
        if page == SDMMC:
            self.sd.write(offset, value)
            return
        if page == EMMC:
            self.emmc.write(offset, value)
            return
        if page == MBOX:
            self.mailbox.write(offset, value)
            return
        if usb_model.USB <= address < usb_model.END:
            self.usb.write(address - usb_model.USB, value)
            return
        self._on_register_write(address, value)
        if address == I2S_XFER and (value ^ self.word(I2S_XFER)) & 1:
            on = value & 1
            if on:
                self._need(I2S_GATES, 'the I2S output starts')
            self.audio_events.append((len(self.played), self.ms, 'tx on' if on else 'tx off',
                                      self.lrck() if on else None, self.words_per_frame() if on else None))
        if page == VOP:
            self._on_vop_write(address, value)
        if address == I2S_CLR:
            value = 0
        elif address == CH_EN:
            enable = value >> 8 & 0xFF
            if value & enable & CHANNEL0 and not self.word(CH_EN) & CHANNEL0:
                self._vop_dma()
            value = (self.word(CH_EN) & ~enable | value & enable) & 0xFF
            if value & CHANNEL5 and not self.word(CH_EN) & CHANNEL5:
                self.dma = self._item(self.word(LLP5))
                self.regs[SAR5] = self.dma[0]
            elif not value & CHANNEL5:
                self.dma = None
        elif address == SARADC_CTRL and value & ADC_START:
            value |= ADC_DONE
        elif address in (NVIC_ISER, NVIC_ICER, NVIC_ISPR, NVIC_ICPR):
            if address == NVIC_ISER:
                self.enabled |= value
            elif address == NVIC_ICER:
                self.enabled &= ~value
            elif address == NVIC_ISPR:
                for irq in range(32):
                    if value >> irq & 1 and not self.pending >> irq & 1:
                        self.raised[16 + irq] = self.total
                self.pending |= value
                self.check_after = 0
            else:
                self.pending &= ~value
            return
        elif address == SCB_ICSR:
            if value & PENDSTCLR:
                self.systick_pending = False
            if value & PENDSVSET:
                if not self.pendsv_pending:
                    self.raised[PENDSV] = self.total
                self.pendsv_pending = True
                self.check_after = 0
            return
        elif address == SCB_AIRCR and value >> 16 == 0x05FA:
            self.prigroup = value >> 8 & 7
        elif address == MASK_BLOCK:
            enable = value >> 8 & 0xFF
            self.mask_block = self.mask_block & ~enable | value & enable
        elif address == CLEAR_BLOCK:
            self.status_block &= ~value
            return
        elif address in CLOCK_MASKED:
            mask = value >> 16
            self.regs[address] = self.word(address) & ~mask | value & mask
            self._clock()
            return
        elif address == SYST_CVR:
            self.systick_count, self.countflag = 0, False
        elif CLKGATE0 <= address < CLKGATE0 + 40:
            mask = value >> 16
            self.regs[address] = self.word(address) & ~mask | value & mask
            if address == CRU_CLKGATE8 and mask & WDT_LINE:
                self.wdt_gate = not value & WDT_LINE
            return
        elif address == CRU_SOFTRST1 and value >> 16 & WDT_LINE:
            self.wdt_held = bool(value & WDT_LINE)
            if self.wdt_held:
                self.wdt_left, self.wdt_stage = None, 0
                self.regs[WDT_CR] = self.regs[WDT_TORR] = 0
                self.pending &= ~(1 << WDT_IRQ)
        elif address == WDT_CR and value & 1 and self.wdt_left is None and self.wdt_gate:
            self.wdt_left, self.wdt_stage = self._wdt_period(), 0
        elif address == WDT_CRR and value == WDT_RESTART and self.wdt_left is not None:
            self.wdt_left, self.wdt_stage = self._wdt_period(), 0
            self.pending &= ~(1 << WDT_IRQ)
            self.wdt_feeds += 1
        self.regs[address] = value

    # The VOP and its DMA channel, in core-0 time.

    def now(self):
        return self.elapsed + self.cycles

    def _hold(self, until):
        """Core 0 waits on the bus until `until`."""
        self.cycles += max(int(until - self.now()) + 1, 0)

    def _spin(self, until):
        """Core 0 polls a register until `until`, at most to the end of this
        millisecond: the tick, and any interrupt it lets in, come between
        two polls as they would on the chip."""
        self._hold(min(until, self.elapsed + self.per_ms))

    def _vop_bytes(self, value):
        split = self.word(VOP_CON) >> 1 & 3
        halves = (value & 0xFFFF, value >> 16 & 0xFFFF)
        if split == 0:
            return [value & 0xFF]
        if split == 1:
            return [halves[0] >> 8, halves[0] & 0xFF]
        assert split == 3, f'VOP split mode {split}'
        return [b for h in halves for b in (h >> 8, h & 0xFF)]

    def _queue(self, kind, data):
        start = max(self.now(), self.vop_done)
        self.vop_done = start + len(data) * self.vop_byte
        self.panel.extend(map(PANEL_BYTES[kind].__getitem__, data))

    def _on_vop_write(self, address, value):
        fifo = address == VOP_DATA and not self.word(VOP_CON) & VOP_BYPASS
        if not fifo:
            self._hold(self.vop_done)
        if address == VOP_TIMING:
            phases = (max(value >> 12 & 0xF, 1), max(value >> 5 & 0x3F, 1), max(value & 0x1F, 1))
            self.vop_byte = sum(phases)
        elif address == VOP_CMD:
            self._queue('c', [value & 0xFF])
        elif address == VOP_DATA:
            data = self._vop_bytes(value)
            if fifo:
                self._hold(self.vop_done - VOP_FIFO * len(data) * self.vop_byte)
            self._queue('d', data)

    def _vop_dma(self):
        """Channel 0 starts: its block goes to the VOP's FIFO."""
        assert self.word(DAR0) == VOP_DATA and self.word(CTL0) == VOP_CONTROL, 'channel 0 is not the VOP feed'
        assert self.word(CFG0_HI) >> 11 & 0xF == VOP_REQUEST, 'channel 0 not on the VOP request line'
        assert not self.word(VOP_CON) & VOP_BYPASS, 'VOP DMA with the FIFO bypassed'
        words, source = self.word(CTL0_HI) & 0xFFF, self.word(SAR0)
        at, start = len(self.panel), max(self.now(), self.vop_done)
        for word in struct.unpack(f'<{words}I', self.uc.mem_read(source, 4 * words)):
            self._queue('d', self._vop_bytes(word))
        per_word = (self.vop_done - start) / words
        self.vop_fed = self.vop_done - min(words, VOP_FIFO) * per_word
        self.vop_runs.append((at, self.now(), self.vop_done, words))
        self.vop_run_ms.append(self.ms)

    def _on_register_write(self, address, value):
        if address == GPIO2_DR:
            self.gpio2_writes.append(value)
            if value >> DAC_RESET & 1:
                muted = self.dac_muted()
                self.dac.clear()  # reset returns the CS43198's registers to their defaults
                self._log_mute(muted)
            if value >> POWER_HOLD & 1 and self.panel_at_hold is None:
                self.panel_at_hold = len(self.panel)
        elif address == PWM0_CTRL:
            self.pwm_ctrl.append(value)
        elif address == PWM0_DUTY:
            self.pwm_duty.append((self.ms, value))
            period = self.word(PWM0_PERIOD)
            self.pwm_lit.append((self.ms, 1 - value / period if period else 0.0, period))
        elif I2C0 <= address < I2C0 + 0x300:
            self._on_i2c_write(address, value)
        elif address == UART_RBR and not self.word(UART_LCR) & 0x80:
            self.uart_tx.append((self.ms, value & 0xFF))
            if self.bt_module and self.bt_powered():
                self.bt_module.receive(self, value & 0xFF)
        elif address == UART_SRR and value & 3:
            self.uart_rx.clear()
        elif address == SOFTRST3 and self.core1:
            if value == CORE1_HOLD:
                self.core1.hold()
                self.core1_events.append('hold')
            elif value == CORE1_RELEASE:
                self._need(CORE1_GATES, 'core 1 starts')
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
            if data[0] == RTC_ADDRESS:
                self._rtc_write(frame)
            elif len(frame) == 5:
                muted = self.dac_muted()
                self.dac[frame[:3]] = frame[4]
                self._log_mute(muted)
                self.i2c.append(f'i2c w {data[0]:#04x} {frame.hex()}')
                self.i2c_ms.append(self.ms)
            else:
                self.address_phase = frame
            self.ipd |= 1 << 2
        elif address == I2C_MRXCNT and self.word(I2C_MRXADDR) & 0xFE == RTC_ADDRESS:
            self._rtc_read(value)
        elif address == I2C_MRXCNT:
            frame, self.address_phase = self.address_phase, None
            byte = self.dac.get(frame[:3], 0)
            self.poke(I2C_RXDATA, byte)
            self.i2c.append(f'i2c r {self.word(I2C_MRXADDR) & 0xFE:#04x} {frame.hex()} {byte:#04x}')
            self.i2c_ms.append(self.ms)
            self.ipd |= 1 << 3

    # The Bluetooth module's power and the clock chip.

    def bt_powered(self):
        """GPIO2.7 is an output driven high."""
        return bool(self.word(GPIO2_DR) >> BT_POWER & 1 and self.word(GPIO2_DR + 4) >> BT_POWER & 1)

    def rtc_set(self, when):
        """Gives the chip a time (a datetime), or 'lost', from now."""
        self.rtc, self.rtc_at = when, self.ms

    def rtc_now(self):
        """The chip's time now: None if absent, 'lost' if it lost it."""
        if self.rtc is None or self.rtc == 'lost':
            return self.rtc
        return self.rtc + datetime.timedelta(seconds=(self.ms - self.rtc_at) // 1000)

    def _rtc_registers(self):
        now = self.rtc_now()
        regs = bytearray(16)
        regs[0:2] = bytes(self.rtc_control)
        if now != 'lost':
            bcd = lambda v: v // 10 << 4 | v % 10  # noqa: E731
            regs[2:9] = bytes([bcd(now.second), bcd(now.minute), bcd(now.hour), bcd(now.day),
                               (now.weekday() + 1) % 7, bcd(now.month), bcd(now.year % 100)])
        return regs

    def _rtc_write(self, frame):
        """A write to the chip: its register pointer, then the bytes."""
        self.ipd |= 1 << 2
        if self.rtc is None:
            self.ipd |= I2C_NAK
            return
        reg, data = frame[0], frame[1:]
        if data:
            self.rtc_log.append((self.ms, f'w {reg:#04x} {data.hex()}'))
        regs = self._rtc_registers()
        regs[reg:reg + len(data)] = data
        self.rtc_control = list(regs[0:2])
        if reg <= 2 < reg + len(data) and len(data) >= 7 + 2 - reg:
            raw = regs[2:9]
            bcd = lambda v: (v >> 4) * 10 + (v & 0xF)  # noqa: E731
            try:
                self.rtc_set(datetime.datetime(2000 + bcd(raw[6]), bcd(raw[5] & 0x1F), bcd(raw[3] & 0x3F),
                                               bcd(raw[2] & 0x3F), bcd(raw[1] & 0x7F), bcd(raw[0] & 0x7F)))
            except ValueError:
                self.rtc_set('lost')
            self.rtc_weekday = raw[4]
        self.rtc_pointer = reg + len(data)

    def _rtc_read(self, count):
        self.ipd |= 1 << 3
        regs = self._rtc_registers()
        data = bytes(regs[(self.rtc_pointer + i) % 16] for i in range(count)) + bytes(3)
        for i in range((count + 3) // 4):
            self.poke(I2C_RXDATA + 4 * i, int.from_bytes(data[4 * i:4 * i + 4], 'little'))
        self.rtc_log.append((self.ms, f'r {self.rtc_pointer:#04x} {count}'))

    # The DMA and I2S, in emulated time.

    def _item(self, address):
        source, _, following, control, words = struct.unpack('<5I', self.uc.mem_read(address, 20))
        return [source, words, following, control]

    def transmitting(self):
        return bool(self.dma) and self.word(I2S_XFER) & 1 and self.word(CH_EN) & CHANNEL5

    def dac_muted(self):
        return self.dac.get(DAC_SIGNAL, DAC_SIGNAL_DEFAULT) & DAC_MUTES == DAC_MUTES

    def _log_mute(self, was):
        if self.dac_muted() != was:
            self.audio_events.append((len(self.played), self.ms, 'mute' if not was else 'unmute', None, None))

    def lrck(self):
        """LRCK in Hz, exact, from the ACODEC PLL, I2S1's divider and CKR."""
        cfg = [self.word(ACODEC_PLL + 4 * i) & 0xFF for i in range(6)]
        if cfg[3] == 0:
            return Fraction(0)
        vco = Fraction(PLL_INPUT_HZ, cfg[3]) * (cfg[2] * 8 + cfg[1])
        pll = vco / (PLL_OUTDIV_HIGH[cfg[4] >> 6 & 3] * PLL_OUTDIV_LOW[cfg[4] >> 4 & 3])
        mclk = pll / ((self.word(CRU_CLKSEL3) & 0x7F) + 1)
        ckr = self.word(I2S_CKR)
        return mclk / ((ckr >> 16 & 0xFF) + 1) / ((ckr & 0xFF) + 1)

    def output_rate(self):
        """Words per second the I2S link takes: LRCK, which must be the
        DAC's rate, by the width. With the DAC held in reset (GPIO2.1
        high) the Bluetooth module takes the stream at LRCK."""
        assert self.word(CRU_CLKSEL3) & I2S1_FROM_ACODEC, 'I2S1 is not clocked from the ACODEC PLL'
        lrck = self.lrck()
        if self.word(GPIO2_DR) >> DAC_RESET & 1 and self.word(GPIO2_DR + 4) >> DAC_RESET & 1:
            return lrck * self.words_per_frame()
        rate = DAC_RATES.get(self.dac.get(DAC_RATE, 0))
        assert lrck == rate, f'LRCK at {float(lrck):.1f} Hz with the DAC set to {rate} Hz'
        return rate * self.words_per_frame()

    def words_per_frame(self):
        return 2 if self.word(I2S_TXCR) == 0x401F else 1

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
            if dma[1] == 0 and dma[3] & INT_EN:
                self.status_block |= CHANNEL5
                if self.mask_block & CHANNEL5 and self.word(DMA_CFG) & 1:
                    if not self.pending >> DMAC_IRQ & 1:
                        self.raised[16 + DMAC_IRQ] = self.total
                    self.pending |= 1 << DMAC_IRQ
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

    def painted_used(self, base, size, paint=0x5AA55AA5):
        """Bytes of a stack the image painted with `paint` that were ever
        written: below them the paint is intact."""
        words = struct.unpack(f'<{size // 4}I', self.uc.mem_read(base, size))
        return size - 4 * next((i for i, w in enumerate(words) if w != paint), len(words))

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
