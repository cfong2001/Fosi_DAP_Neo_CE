#!/usr/bin/env python3
"""Record stock DP3_V137's own hardware routines under Unicorn.

Runs the stock code that milestone 1 replaces, one routine at a time, and
writes every MMIO read and write it makes (and every millisecond delay it
asks for) to fixtures in crates/hal/tests/stock/. The Rust drivers' host
tests replay the same scenarios against the recording fake bus and must
produce the same sequence; see crates/hal/tests/stock_oracle.rs.

Only leaf services are stubbed: the millisecond delay (0x03064944, recorded
as `d MS`), a cycle-count busy wait (0x03056bcc), debug logging, timer
registration in key init, and the two ADC calls in the key scan. Every
register access is the stock Thumb code executing.

Every routine runs with stock's clock record (0x030064e0) as its own clock
solver leaves it for lossless playback, the profile this firmware applies
at boot: clock_apply records that solver run and the record.

Routines:
  board_init     module 0 0x0305328c  power hold and board pin states
  key_init       module 1 0x0307d1cc  key and wheel inputs
  lcd_init       module 4 0x0307cd22  panel reset and init (Neo panel driver),
                                      with its panel ID probe 0x0307c98a stubbed
  backlight_on   module 0 0x03064972  PWM backlight start and level
  backlight_off  module 0 0x0306499e  PWM backlight stop
  key_scan       module 0 0x030617a0  power and OK key mask
  wheel          module 0 0x03061936  wheel quadrature decoder counters
  adc            module 0 0x0305fdbc  SARADC init, then a conversion start on the
                 0x0305fdf4           key ladder's channel 1 and the register part
                 0x0305fe92           of the conversion interrupt (critical-section
                                      enter and exit 0x03066576/0x0306655c stubbed)
  dac_*, i2c_select, i2s, dma         the audio output path; see stock_audio.py
  sd_*, emmc_init                     the DW-MMC storage driver; see stock_storage.py
  core1_start, core1_mailbox          core 1's reset, start and mailbox; see stock_core1.py
  vop_timing, lcd_*, vop_dma          the panel through the VOP; see stock_display.py
  nvic                                interrupt priorities and lines; see stock_nvic.py
  clock_apply                         the lossless clock switch; see stock_clock.py
  bt_*, rtc                           Bluetooth UART, power, commands and the clock
                                      chip; see stock_bt.py
  usb_*                               the USB controller's power-up, power-down,
                                      endpoints and endpoint 0; see stock_usb.py

Usage: stock_oracle.py [--check]   (--check fails if a fixture is stale)
"""
import struct
import sys
from pathlib import Path

from unicorn import (UC_ARCH_ARM, UC_HOOK_BLOCK, UC_HOOK_MEM_READ, UC_HOOK_MEM_WRITE,
                     UC_MEM_WRITE, UC_MODE_MCLASS, UC_MODE_THUMB, Uc)
from unicorn.arm_const import (UC_ARM_REG_LR, UC_ARM_REG_PC, UC_ARM_REG_R0, UC_ARM_REG_R1,
                               UC_ARM_REG_R2, UC_ARM_REG_R3, UC_ARM_REG_SP, UC_CPU_ARM_CORTEX_M3)

FIRMWARE = Path(__file__).resolve().parents[1]
REPO = FIRMWARE / 'ref'
sys.path.insert(0, str(REPO / 'tools'))
from rknano_image import Image  # noqa: E402

sys.path.insert(0, str(Path(__file__).resolve().parent))
import stock_audio  # noqa: E402
import stock_bt  # noqa: E402
import stock_clock  # noqa: E402
import stock_core1  # noqa: E402
import stock_display  # noqa: E402
import stock_nvic  # noqa: E402
import stock_storage  # noqa: E402
import stock_usb  # noqa: E402

FIXTURES = FIRMWARE / 'crates' / 'hal' / 'tests' / 'stock'
REGISTERS = FIRMWARE / 'crates' / 'hal-regs' / 'registers.txt'
SENTINEL = 0x0309F000            # return address that ends a run
MMIO = [(0x40000000, 0x40200000), (0x50000000, 0x50040000), (0x60000000, 0x60100000)]
DELAY_MS, BUSY_WAIT, LOG = 0x03064944, 0x03056bcc, 0x0306d8f0
KEY_INIT_TIMERS = (0x03066754, 0x030664e8, 0x03056d8e, 0x03056c88, 0x030510a2)
ADC_READY, ADC_READ = 0x0305ff12, 0x0305ff28
PANEL_ID_PROBE = 0x0307c98a      # reads the panel ID by bit-banging; init only stores it
SAVEINFO = 0x030232a0            # +0x14 brightness setting
BRIGHTNESS = 2                   # stock setting index; table 0x03005762 gives 70
GPIO = {0: 0x40160000, 1: 0x40170000, 2: 0x50030000}
CANARY = 0x80000001              # DR and DDR start values, so read-modify-writes show
WHEEL_COUNTERS = (0x03023178, 0x03023179, 0x0302317c)


def register_names():
    names = {}
    for line in REGISTERS.read_text().splitlines():
        cols = line.split()
        if len(cols) < 4 or cols[0].startswith('#') or cols[2] != '-':
            continue
        address, name = int(cols[0], 16), cols[1]
        if '[' in name:
            base, count = name[:-1].split('[')
            for i in range(int(count)):
                names[address + 4 * i] = f'{base}[{i}]'
        else:
            names[address] = name
    return names


class Jump(int):
    """A stub's result that continues at this address, with LR left as the
    stubbed call's return, instead of returning at once."""


def plain_ranges(devices):
    """MMIO less the 4 KiB pages that device models answer."""
    out = []
    for start, end in MMIO:
        for page in sorted(base for base in devices if start <= base < end):
            if start < page:
                out.append((start, page))
            start = page + 0x1000
        if start < end:
            out.append((start, end))
    return out


class Stock:
    """Stock modules (0, 1 and 4 by default) loaded at their execution addresses.

    `devices` maps a register page to a model with read(offset) and
    write(offset, value); its accesses reach the model, not RAM. `clocks`
    seeds stock's clock record with the lossless profile's; without it the
    record is empty, as at power-on.
    """

    def __init__(self, image, modules=(0, 1, 4), devices=None, clocks=True):
        self.uc = Uc(UC_ARCH_ARM, UC_MODE_THUMB | UC_MODE_MCLASS)
        self.uc.ctl_set_cpu_model(UC_CPU_ARM_CORTEX_M3)
        self.uc.mem_map(0x03000000, 0x000A0000)
        devices = devices or {}
        ranges = plain_ranges(devices)
        for start, end in ranges:
            self.uc.mem_map(start, end - start)
        for page, model in devices.items():
            self.uc.mmio_map(page, 0x1000, lambda uc, offset, size, model: model.read(offset), model,
                             lambda uc, offset, size, value, model: model.write(offset, value), model)
        for index in modules:
            record = image.modules[index]
            for kind in ('code', 'data'):
                off, length = image.module_region(index, kind)
                self.uc.mem_write(record[f'{kind}_exec'], image.raw[off:off + length])
        if clocks:
            stock_clock.seed(self)
        self.uc.mem_write(SAVEINFO + 0x14, bytes([BRIGHTNESS]))
        for base in GPIO.values():
            self.word(base, CANARY)
            self.word(base + 4, CANARY)
        self.events = []
        self.adc = 1023
        stubs = {DELAY_MS: self._delay, BUSY_WAIT: None, LOG: None,
                 ADC_READY: lambda: 1, ADC_READ: lambda: self.adc}
        stubs.update({address: None for address in KEY_INIT_TIMERS})
        self.stubs = stubs
        self.uc.hook_add(UC_HOOK_BLOCK, self._on_block)
        for start, end in ranges:
            self.uc.hook_add(UC_HOOK_MEM_READ | UC_HOOK_MEM_WRITE, self._on_mmio, begin=start, end=end - 1)

    jump = Jump

    def word(self, address, value=None):
        if value is None:
            return struct.unpack('<I', self.uc.mem_read(address, 4))[0]
        self.uc.mem_write(address, struct.pack('<I', value))

    def _delay(self):
        self.events.append(f'd {self.uc.reg_read(UC_ARM_REG_R0)}')

    def _on_block(self, uc, address, size, _):
        if address == SENTINEL:
            uc.emu_stop()
        elif address in self.stubs:
            action = self.stubs[address]
            result = action() if action else None
            if isinstance(result, Jump):
                uc.reg_write(UC_ARM_REG_PC, result | 1)
                return
            if result is not None:
                uc.reg_write(UC_ARM_REG_R0, result)
            uc.reg_write(UC_ARM_REG_PC, uc.reg_read(UC_ARM_REG_LR))

    def _on_mmio(self, uc, access, address, size, value, _):
        assert size == 4, f'{size}-byte MMIO access at {address:#x}'
        if access == UC_MEM_WRITE:
            self.events.append(f'w {address:#010x} {value & 0xFFFFFFFF:#010x}')
        else:
            self.events.append(f'r {address:#010x} {self.word(address):#010x}')

    def call(self, function, *args, stack=()):
        for reg, arg in zip((UC_ARM_REG_R0, UC_ARM_REG_R1, UC_ARM_REG_R2, UC_ARM_REG_R3), args):
            self.uc.reg_write(reg, arg)
        sp = 0x03004000 - 4 * len(stack)
        for index, arg in enumerate(stack):
            self.word(sp + 4 * index, arg)
        self.uc.reg_write(UC_ARM_REG_SP, sp)
        self.uc.reg_write(UC_ARM_REG_LR, SENTINEL | 1)
        self.uc.emu_start(function | 1, SENTINEL, count=2_000_000)
        assert self.uc.reg_read(UC_ARM_REG_PC) == SENTINEL, f'{function:#x} did not return'
        return self.uc.reg_read(UC_ARM_REG_R0)

    def take(self):
        events = self.events[:]
        self.events.clear()  # in place: device models append to the same list
        return events

    def set_inputs(self, port, value):
        self.word(GPIO[port] + 0x50, value)


def initial_state():
    lines = [f'set {base:#010x} {CANARY:#010x}' for base in GPIO.values()]
    lines += [f'set {base + 4:#010x} {CANARY:#010x}' for base in GPIO.values()]
    return lines


def sequence(stock, function, *args):
    if function == 0x0307cd22:
        stock.stubs[PANEL_ID_PROBE] = lambda: 0
    stock.take()
    stock.call(function, *args)
    return initial_state() + stock.take()


def key_scan(stock):
    lines = []
    out = 0x03021000
    for power in (0, 1):
        for ok in (0, 1):
            pins = power << 5 | ok << 14
            stock.set_inputs(2, pins)
            stock.word(out, 0xFFFFFFFF)
            stock.take()
            stock.call(0x030617a0, out)
            lines.append(f'case {pins:#010x}')
            lines += stock.take()
            lines.append(f'mask {stock.word(out):#06x}')
    return lines


def wheel_script():
    """Pin levels (A = GPIO2.12, B = GPIO2.13) for the decoder, one per poll:
    turns both ways, pauses, a bounce and a reversal mid-detent."""
    falling = [(1, 0), (1, 1), (0, 1), (0, 0)]   # stock decoder phases 2, 1, 0, 3
    states = [(0, 0)] * 3
    for _ in range(3):
        for state in falling:
            states += [state, state]
    states += [(0, 0)] * 4
    for _ in range(3):
        for state in reversed(falling):
            states.append(state)
    states += [(1, 0), (0, 0), (1, 0), (1, 1), (1, 0), (1, 1), (0, 1), (1, 1), (1, 0)]
    states += [(1, 1), (0, 1), (0, 0), (1, 0), (0, 0), (0, 1), (1, 1)]
    return states


def wheel(stock):
    stock.set_inputs(2, 0)
    stock.call(0x0307d1cc)   # key init seeds the decoder from the pins
    lines = ['# a b rising falling total (stock counters 0x03023178, 0x03023179, 0x0302317c)']
    for a, b in wheel_script():
        stock.set_inputs(2, a << 12 | b << 13)
        stock.call(0x03061936)
        rising, falling = (stock.uc.mem_read(address, 1)[0] for address in WHEEL_COUNTERS[:2])
        lines.append(f'{a} {b} {rising} {falling} {stock.word(WHEEL_COUNTERS[2])}')
    return lines


ADC_STATE, ADC_DATA, ADC_CTRL = 0x030040e4, 0x400d0000, 0x400d0008
ADC_INIT, ADC_START, ADC_ISR = 0x0305fdbc, 0x0305fdf4, 0x0305fe92
CRITICAL = (0x03066576, 0x0306655c)
ADC_READING = 37


def adc(stock):
    stock.stubs.update({address: None for address in CRITICAL})
    lines = []
    for name, function, args in (('init', ADC_INIT, ()), ('start 1', ADC_START, (1,))):
        stock.take()
        stock.call(function, *args)
        lines += [f'case {name}'] + stock.take()
    stock.word(ADC_DATA, ADC_READING)
    stock.word(ADC_CTRL, stock.word(ADC_CTRL) | 0x40)
    stock.uc.mem_write(ADC_STATE + 4, bytes([1]))
    stock.take()
    stock.call(ADC_ISR)
    lines += [f'case isr {ADC_READING}'] + stock.take()
    return lines


def record():
    image = Image((REPO / 'DP3_V137.img').read_bytes())
    fixtures = {}
    for name, function in (('board_init', 0x0305328c), ('key_init', 0x0307d1cc),
                           ('lcd_init', 0x0307cd22), ('backlight_on', 0x03064972),
                           ('backlight_off', 0x0306499e)):
        fixtures[name] = sequence(Stock(image), function)
    fixtures['key_scan'] = key_scan(Stock(image))
    fixtures['wheel'] = wheel(Stock(image))
    fixtures['adc'] = adc(Stock(image))
    for recorder in (stock_audio, stock_storage, stock_core1, stock_nvic, stock_display,
                     stock_clock, stock_bt, stock_usb):
        fixtures.update({name: initial_state() + lines
                         for name, lines in recorder.record(Stock, image).items()})
    names = register_names()
    out = {}
    for name, lines in fixtures.items():
        header = [f'# Stock DP3_V137 {name}, recorded by firmware/tests/stock_oracle.py.',
                  f'# Lossless clocks: system core {stock_clock.SYSTEM_HZ} Hz, '
                  f'pclk {stock_clock.PCLK_HZ} Hz; brightness setting {BRIGHTNESS}. Do not edit.']
        body = []
        for line in lines:
            cols = line.split()
            if cols[0] in ('r', 'w', 'set') and len(cols) == 3:
                line = f'{line}  {names.get(int(cols[1], 16), "?")}'
            body.append(line)
        out[name] = '\n'.join(header + body) + '\n'
    return out


def stale_fixtures():
    """The fixtures that differ from a fresh recording of the stock image."""
    return [name for name, text in record().items()
            if not (FIXTURES / f'{name}.txt').exists() or (FIXTURES / f'{name}.txt').read_text() != text]


def main():
    check = sys.argv[1:] == ['--check']
    if check:
        stale = stale_fixtures()
    else:
        stale = []
        for name, text in record().items():
            FIXTURES.mkdir(parents=True, exist_ok=True)
            (FIXTURES / f'{name}.txt').write_text(text)
            print(f'{name}: {text.count(chr(10))} lines')
    if stale:
        sys.exit(f'stale stock fixtures: {", ".join(stale)}; rerun tests/stock_oracle.py')
    print('stock_oracle: ' + ('fixtures current' if check else 'fixtures written'))


if __name__ == '__main__':
    main()
