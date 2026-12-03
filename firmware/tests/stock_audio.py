"""Stock DP3_V137's audio output path, recorded under Unicorn for stock_oracle.py.

Each routine is stock Thumb code from module 0, or a slice of the playback
overlay (module 33) that calls into module 0. Besides the leaf services
stock_oracle.py already stubs (the millisecond delay, debug logging), only
these are stubbed:

- the I2C bus layer under dac_write/dac_read: bus select 0x0306021c,
  transfer 0x03060622, read phase 0x030608d0 and release 0x0306043a. Each
  transfer is recorded as its I2C bytes (`i2c w ADDR BYTES`, or for a read
  `i2c r ADDR BYTES VALUE`), so dac_write's own framing, balance trim and
  channel substitutions run as stock code. A register file stands in for
  the CS43198: a read returns the value last written to that map, else 0.
- the microsecond busy wait 0x03064920, recorded as `u US`.
- interrupt registration in the I2C bus select (0x030664e8, 0x03056d8e,
  0x03056c88), which only touches the scheduler's tables.

The bus select itself is recorded once, unstubbed, as i2c_select. The I2S
FIFO clear bit (I2S1 CLR) reads back 0 after a write, as the hardware
clears it; every other register reads back what was written.

Fixtures:
  dac_power_up    mod33 0x03089e5c..0x03089ef4: DAC reset, amp and enable
                  pins, the watchdog kick 0x030611e0, then DAC start
                  0x03051a46 (which runs the init 0x0305175e)
  dac_power_down  mod33 0x0308a94e..0x0308a9ce: mute and amp pins, DAC
                  shutdown 0x03051736, reset and enable pins
  dac_controls    volume 0x03060efa per level and balance, filter
                  0x03060e92 per mode, sample rate 0x03060d9c per rate
  i2c_select      0x0306021c(0, 0x66, 400): I2C0 pins, clock, reset, divider
  i2s             0x03055dcc(1, 2, 1, rate, 0, bits - 1, 0) then TX start
                  0x0305094e(1, 4), per rate and width; TX stop 0x03050a00(1, 4)
  dma             0x0305ff74(5, ring, I2S1 TXDR, words, 0x03005784, 0), stock's
                  no-callback form; suspend 0x030600f2(5); resume 0x03060130(5)
"""
from unicorn import UC_HOOK_CODE, UC_HOOK_MEM_WRITE
from unicorn.arm_const import (UC_ARM_REG_PC, UC_ARM_REG_R0, UC_ARM_REG_R2, UC_ARM_REG_R3,
                               UC_ARM_REG_R4, UC_ARM_REG_R8, UC_ARM_REG_SP)

DAC_ADDRESS = 0x66
I2C_SELECT, I2C_TRANSFER, I2C_READ, I2C_RELEASE = 0x0306021c, 0x03060622, 0x030608d0, 0x0306043a
DELAY_US = 0x03064920
I2C_IRQ_SETUP = (0x030664e8, 0x03056d8e, 0x03056c88)
SAVEINFO = 0x030232a0            # +0x2e3 filter, +0x2e4 gain, +0x2e8 balance
DRIVERS, PLAYBACK_DRIVER = 0x03023d38, 0x03036988   # registered-driver list, mod33's entry
I2S1_CLR = 0x40030020
I2S1_TXDR = 0x40030024
DMAC = 0x60000000
DMA_CONFIG = 0x03005784          # stock's channel-5 control word for I2S TX
RING = 0x03030000                # any RAM address: the routine only stores it
RATES = (32000, 44100, 48000, 88200, 96000, 176400, 192000)
VOLUMES = (0, 1, 2, 3, 4, 5, 50, 119, 120)
BALANCES = ((1, 0), (50, 6), (120, 18), (2, 24), (0, 0))


class Audio:
    """A stock_oracle.Stock with module 33 loaded and the I2C layer recorded."""

    def __init__(self, stock_class, image):
        self.stock = stock_class(image, modules=(0, 33))
        stock = self.stock
        self.dac = {}
        self.address_phase = None
        stock.stubs.update({I2C_SELECT: None, I2C_RELEASE: None, I2C_TRANSFER: self._transfer,
                            I2C_READ: self._read, DELAY_US: self._delay_us})
        stock.stubs.update({address: None for address in I2C_IRQ_SETUP})
        stock.uc.mem_write(SAVEINFO + 0x2e3, bytes([0, 0]))
        stock.uc.mem_write(SAVEINFO + 0x2e8, bytes([12]))
        stock.word(DRIVERS, PLAYBACK_DRIVER)
        self.clear_pending = False
        stock.uc.hook_add(UC_HOOK_MEM_WRITE, self._cleared, begin=I2S1_CLR, end=I2S1_CLR + 3)
        stock.uc.hook_add(UC_HOOK_CODE, self._clear)

    def _cleared(self, uc, access, address, size, value, _):
        self.clear_pending = True  # the write lands after this hook returns

    def _clear(self, uc, address, size, _):
        if self.clear_pending:
            self.stock.word(I2S1_CLR, 0)
            self.clear_pending = False

    def _arg(self, reg):
        return self.stock.uc.reg_read(reg)

    def _transfer(self):
        frame = bytes(self.stock.uc.mem_read(self._arg(UC_ARM_REG_R2), self._arg(UC_ARM_REG_R3)))
        if len(frame) == 5:
            self.dac[frame[:3]] = frame[4]
            self.stock.events.append(f'i2c w {DAC_ADDRESS:#04x} {frame.hex()}')
        else:
            self.address_phase = frame
        return 0

    def _read(self):
        frame, self.address_phase = self.address_phase, None
        value = self.dac.get(frame[:3], 0)
        self.stock.uc.mem_write(self._arg(UC_ARM_REG_R2), bytes([value]))
        self.stock.events.append(f'i2c r {DAC_ADDRESS:#04x} {frame.hex()} {value:#04x}')
        return 0

    def _delay_us(self):
        self.stock.events.append(f'u {self._arg(UC_ARM_REG_R0)}')

    def slice(self, begin, end, **regs):
        """Runs stock code from begin until it reaches end."""
        uc = self.stock.uc
        for name, value in regs.items():
            uc.reg_write({'r4': UC_ARM_REG_R4, 'r8': UC_ARM_REG_R8}[name], value)
        uc.reg_write(UC_ARM_REG_SP, 0x03003F00)
        uc.emu_start(begin | 1, end, count=2_000_000)
        assert uc.reg_read(UC_ARM_REG_PC) == end, f'slice {begin:#x} stopped at {uc.reg_read(UC_ARM_REG_PC):#x}'

    def run(self, function, *args, stack=()):
        self.stock.take()
        self.stock.call(function, *args, stack=stack)
        return self.stock.take()


def power_up(audio):
    audio.stock.take()
    audio.slice(0x03089e5c, 0x03089ef4, r8=1)
    return audio.stock.take()


def power_down(audio):
    audio.stock.take()
    audio.slice(0x0308a94e, 0x0308a9ce, r4=0)
    return audio.stock.take()


def controls(audio):
    lines = []
    for level in VOLUMES:
        lines.append(f'case volume {level} 12')
        lines += audio.run(0x03060efa, level)
    for level, balance in BALANCES:
        audio.stock.uc.mem_write(SAVEINFO + 0x2e8, bytes([balance]))
        lines.append(f'case volume {level} {balance}')
        lines += audio.run(0x03060efa, level)
    audio.stock.uc.mem_write(SAVEINFO + 0x2e8, bytes([12]))
    for mode in range(5):
        lines.append(f'case filter {mode}')
        lines += audio.run(0x03060e92, mode)
    for rate in RATES:
        lines.append(f'case rate {rate}')
        lines += audio.run(0x03060d9c, rate)
    return lines


def i2c_select(audio):
    for address in (I2C_SELECT, I2C_RELEASE, I2C_TRANSFER, I2C_READ):
        del audio.stock.stubs[address]
    return audio.run(I2C_SELECT, 0, DAC_ADDRESS, 400)


def i2s(audio_class):
    lines = []
    for rate in RATES:
        for bits in (16, 24):
            audio = audio_class()
            lines.append(f'case start {rate} {bits}')
            lines += audio.run(0x03055dcc, 1, 2, 1, rate, stack=(0, bits - 1, 0))
            lines += audio.run(0x0305094e, 1, 4)
    lines.append('case stop')
    lines += audio.run(0x03050a00, 1, 4)
    return lines


def dma(audio_class):
    lines = []
    for words in (2400, 4000):
        audio = audio_class()
        lines.append(f'case start {RING:#010x} {words}')
        lines += audio.run(0x0305ff74, 5, RING, I2S1_TXDR, words, stack=(DMA_CONFIG, 0))
    # The channel running with its FIFO drained, as the suspend poll expects.
    audio.stock.word(DMAC + 0x3a0, 1 << 5)
    audio.stock.word(DMAC + 0x1f8, audio.stock.word(DMAC + 0x1f8) | 1 << 9)
    lines.append('set 0x600003a0 0x00000020')
    lines.append(f'set 0x600001f8 {audio.stock.word(DMAC + 0x1f8):#010x}')
    lines.append('case suspend')
    lines += audio.run(0x030600f2, 5)
    lines.append('case resume')
    lines += audio.run(0x03060130, 5)
    return lines


def record(stock_class, image):
    def audio():
        return Audio(stock_class, image)
    return {
        'dac_power_up': power_up(audio()),
        'dac_power_down': power_down(audio()),
        'dac_controls': controls(audio()),
        'i2c_select': i2c_select(audio()),
        'i2s': i2s(audio),
        'dma': dma(audio),
    }
