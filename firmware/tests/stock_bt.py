"""Stock DP3_V137's Bluetooth module and real-time clock paths, recorded under
Unicorn for stock_oracle.py (ref/analysis/bluetooth.md has the reading).

Every routine is stock Thumb code. UART1 (0x400B0000) is a model: its
transmit FIFO always has room, its receive FIFO holds what a scenario
scripts, and a byte written to THR is recorded as `tx XX`. The GPIO helpers
(mux 0x030526f8, direction 0x03056098, level 0x030560d2) are recorded as
`pin mux|dir|level PORT.PIN VALUE` and not run, so a sequence reads as the
board steps neo-hal writes (`board::Step`). Event flags run as stock code
on stock's bitmap (0x03023cf8); `flag N` lines report the ones a step
posted. The 10 ms system tick (0x03023298) is set by the scenario.

Stubbed besides stock_oracle.py's leaf services: the watchdog kick
0x030611e0; interrupt registration 0x030664e8, 0x03056d8e and 0x03056c88,
recorded as `irq ...`; the playback-driver check 0x030570e8 (0, nothing
plays); and, for the clock, the I2C layer as stock_audio.py stubs it
(`i2c select ADDR KHZ`, `i2c w ADDR REG BYTES`, `i2c r ADDR REG BYTES`),
with a register file for the PCF8563-type chip at 0xA2.

Fixtures:
  bt_uart       0x03053242: UART1 group A at 115200 8N1, enable, receive IRQ
  bt_power      module 21's power-on 0x0307d1b6: a module that answers its
                banner "CV15" on the third poll, then one that never answers
  bt_poll       module 0's poll 0x030657ac over a power cycle, its queries,
                and each reply the parser takes
  bt_supervisor 0x03065fd4: the stream commands on flags 0x1C3 and 0x1C2,
                and the 5-minute auto-off
  bt_route      module 33 0x0308a1ca..0x0308a230: the DAC reset pin while a
                link is up and after it drops
  rtc           read 0x0306153a, start 0x030614d4(1), set 0x030614d4(0), and
                boot's check 0x03062024..0x030621e8 on a stopped chip
"""
import struct

from unicorn.arm_const import UC_ARM_REG_PC, UC_ARM_REG_R0, UC_ARM_REG_R1, UC_ARM_REG_R2, UC_ARM_REG_R3, \
    UC_ARM_REG_SP

UART1 = 0x400B0000
SAVEINFO = 0x030232A0
TICK = 0x03023298
FLAGS = 0x03023CF8
RX_BUFFER = 0x0300642C
POLL_STATE = 0x03004168
GATE = 0x03023124
PIN_MUX, PIN_DIR, PIN_LEVEL = 0x030526F8, 0x03056098, 0x030560D2
WATCHDOG = 0x030611E0
DELAY_US = 0x03064920
IRQ_SETUP = {0x030664E8: 'irq vector', 0x03056D8E: 'irq clear', 0x03056C88: 'irq enable'}
PLAYING = 0x030570E8
I2C_SELECT, I2C_WRITE, I2C_READ, I2C_RELEASE = 0x0306021C, 0x03060622, 0x030608D0, 0x0306043A
RTC_ADDRESS = 0xA2
# A link as the parser stores it: the module's address for the device and its name.
ADDRESS = bytes([0x11, 0x22, 0x33, 0x44, 0x55, 0x66])
NAME = b'Headphones'
UI_STATE = 0x030057E0
LATCH = 0x0302314C


class Uart:
    """UART1 as stock's driver sees it: room to send, scripted bytes to read."""

    def __init__(self):
        self.regs = {}
        self.rx = bytearray()
        self.events = None

    def _dlab(self):
        return self.regs.get(0x0C, 0) & 0x80

    def read(self, offset):
        if offset == 0x00 and not self._dlab():
            return self.rx.pop(0) if self.rx else 0
        if offset == 0x08:      # IIR: received data available, else none pending
            return 0x04 if self.rx else 0x01
        if offset == 0x14:      # LSR: THR empty, data ready
            return 0x60 | (1 if self.rx else 0)
        if offset == 0x7C:      # USR: TX FIFO not full and empty, RX FIFO not empty
            return 0x06 | (8 if self.rx else 0)
        if offset == 0x84:      # RFL
            return len(self.rx)
        return self.regs.get(offset, 0)

    def write(self, offset, value):
        if offset == 0x00 and not self._dlab():
            self.events.append(f'tx {value & 0xFF:#04x}')
            return
        self.regs[offset] = value
        self.events.append(f'w {UART1 + offset:#010x} {value:#010x}')


class Bt:
    """A stock_oracle.Stock with UART1 modelled and the pins recorded."""

    def __init__(self, stock_class, image, modules=(0,), pins=True):
        self.uart = Uart()
        self.stock = stock_class(image, modules=modules, devices={UART1: self.uart})
        self.uart.events = self.stock.events
        s = self.stock
        s.stubs.update({WATCHDOG: None, PLAYING: lambda: 0, DELAY_US: self._delay_us})
        if pins:
            s.stubs.update({PIN_MUX: self._pin('mux'), PIN_DIR: self._pin('dir'),
                            PIN_LEVEL: self._pin('level')})
        for address, name in IRQ_SETUP.items():
            s.stubs[address] = self._irq(name)

    def _pin(self, kind):
        def record():
            uc = self.stock.uc
            port, pin, value = (uc.reg_read(r) for r in (UC_ARM_REG_R0, UC_ARM_REG_R1, UC_ARM_REG_R2))
            self.stock.events.append(f'pin {kind} {port}.{pin} {value}')
        return record

    def _delay_us(self):
        self.stock.events.append(f'u {self.stock.uc.reg_read(UC_ARM_REG_R0)}')

    def _irq(self, name):
        def record():
            self.stock.events.append(f'{name} {self.stock.uc.reg_read(UC_ARM_REG_R0):#x}')
        return record

    def byte(self, address, value=None):
        if value is None:
            return self.stock.uc.mem_read(address, 1)[0]
        self.stock.uc.mem_write(address, bytes([value]))

    def flag(self, n, value=None):
        word = FLAGS + (n >> 5) * 4
        if value is None:
            return self.stock.word(word) >> (n & 31) & 1
        bits = self.stock.word(word)
        self.stock.word(word, bits | 1 << (n & 31) if value else bits & ~(1 << (n & 31)))

    def flags(self):
        out = set()
        for i in range(32):
            bits = self.stock.word(FLAGS + 4 * i)
            out |= {32 * i + b for b in range(32) if bits >> b & 1}
        return out

    def run(self, function, *args):
        before = self.flags()
        self.stock.take()
        self.stock.call(function, *args)
        lines = compress(self.stock.take())
        lines += [f'flag {n:#x}' for n in sorted(self.flags() - before)]
        return lines

    def slice(self, begin, end):
        uc = self.stock.uc
        uc.reg_write(UC_ARM_REG_SP, 0x03003F00)
        self.stock.take()
        uc.emu_start(begin | 1, end, count=2_000_000)
        assert uc.reg_read(UC_ARM_REG_PC) == end, f'slice {begin:#x} stopped at {uc.reg_read(UC_ARM_REG_PC):#x}'
        return compress(self.stock.take())

    def receive(self, data):
        """The module sends `data`: stock's UART1 receive handler (channel 3's
        stub 0x03051344, vector 0x29) moves it into the buffer and posts flag 0x1B2."""
        self.uart.rx += data
        self.stock.events.append(f'rx {data.hex()}')
        self.stock.call(0x03051344)

    def saveinfo(self, offset, length=1):
        return bytes(self.stock.uc.mem_read(SAVEINFO + offset, length))


def compress(lines):
    """Runs of one line (the 1 ms delays of a poll) as `LINE xN`."""
    out = []
    for line in lines:
        if line.startswith('tx '):
            out.append(line)
        elif out and (out[-1] == line or out[-1].startswith(line + ' x')):
            n = int(out[-1].rsplit(' x', 1)[1]) + 1 if out[-1] != line else 2
            out[-1] = f'{line} x{n}'
        else:
            out.append(line)
    return out


def tx_lines(lines):
    """Transmitted bytes joined into one `tx` line per run, the rest kept."""
    out, run = [], bytearray()
    for line in lines:
        if line.startswith('tx '):
            run.append(int(line[3:], 16))
            continue
        if run:
            out.append(f'tx {bytes(run).hex()} {printable(run)}')
            run = bytearray()
        out.append(line)
    if run:
        out.append(f'tx {bytes(run).hex()} {printable(run)}')
    return out


def printable(data):
    return "'" + ''.join(chr(b) if 32 <= b < 127 else '.' for b in data) + "'"


def bt_uart(bt):
    bt.stock.take()
    bt.stock.call(0x03053242)
    return bt.stock.take()


def bt_power(stock_class, image):
    lines = []
    for answer in (3, None):
        bt = Bt(stock_class, image, modules=(0, 21))
        polls = [0]
        real = bt.stock.stubs.get(0x03067258)

        def test_and_clear(bt=bt, polls=polls, answer=answer):
            uc = bt.stock.uc
            n = uc.reg_read(UC_ARM_REG_R0)
            if n != 0x1B2:
                was = bt.flag(n)
                bt.flag(n, 0)
                return was
            polls[0] += 1
            if polls[0] == answer:
                uc.mem_write(RX_BUFFER, b'CV15')
                bt.stock.events.append("rx 43563135 'CV15'")
                return 1
            return 0
        assert real is None
        bt.stock.stubs[0x03067258] = test_and_clear
        lines.append(f'case banner on poll {answer}' if answer else 'case no banner')
        result = bt.run(0x0307D1B6)
        lines += result
        lines.append(f'return {bt.stock.uc.reg_read(UC_ARM_REG_R0)} saveinfo+0x2d4 {bt.saveinfo(0x2D4)[0]} '
                     f'gate {bt.byte(GATE)} polls {polls[0]}')
    return lines


def bt_poll(bt):
    s = bt.stock
    lines = []
    tick = 1000
    s.word(TICK, tick)
    s.uc.mem_write(SAVEINFO + 0x1C7, ADDRESS)
    bt.byte(SAVEINFO + 0x2D4, 1)
    # Module 21's power cycle leaves: the one-shot armed, flag 0x123, the stamp.
    bt.byte(POLL_STATE + 4, 1)
    bt.flag(0x123, 1)
    s.word(POLL_STATE + 0xC, tick)
    lines.append('case after a power cycle: SAVEINFO+0x1c7 holds the last device '
                 + ADDRESS.hex())
    for step in range(5):
        tick += 100
        s.word(TICK, tick)
        lines.append(f'tick +{100 * (step + 1)}')
        lines += tx_lines(bt.run(0x030657AC))
    lines.append(f'saveinfo+0x2d2 {bt.saveinfo(0x2D2)[0]} status {bt.byte(0x0300411C)}')
    replies = [
        ('connected', b'CQO16' + ADDRESS + NAME),
        ('connected, lowercase', b'CQo16' + ADDRESS + NAME),
        ('disconnected T', b'CT'),
        ('connected again', b'CQO16' + ADDRESS + NAME),
        ('status S', b'CQS'),
        ('status L', b'CQL'),
        ('status I', b'CQI'),
        ('next A', b'CA'),
        ('previous B', b'CB'),
        ('play P', b'CP'),
        ('C', b'CC'),
    ]
    for name, data in replies:
        lines.append(f'case reply {name}')
        bt.receive(data)
        tick += 100
        s.word(TICK, tick)
        lines += tx_lines(bt.run(0x030657AC))
        connected = bt.saveinfo(0x2D3)[0]
        lines.append(f'saveinfo+0x2d3 {connected} +0x1c7 {bt.saveinfo(0x1C7, 6).hex()} '
                     f'+0x2b1 {bt.saveinfo(0x2B1, 12).split(b"\0")[0].decode()!r}')
    lines.append('case connected: queries every 500 ticks')
    bt.receive(b'CQO16' + ADDRESS + NAME)
    for step in range(12):
        tick += 100
        s.word(TICK, tick)
        lines.append(f'tick +{100 * (step + 1)}')
        lines += tx_lines(bt.run(0x030657AC))
    return lines


def bt_supervisor(bt):
    s = bt.stock
    for address in (0x030656EE, 0x030531F6, 0x030649D4, 0x03067452):
        s.stubs[address] = None
    lines = []
    tick = 50_000
    s.word(TICK, tick)
    bt.byte(UI_STATE, 0)
    bt.byte(SAVEINFO + 0x2D4, 1)
    bt.byte(SAVEINFO + 0x2D3, 1)
    s.word(POLL_STATE + 0x18, 0x03004000)   # harmless
    for flag, name in ((0x1C3, 'stream on'), (0x1C2, 'stream off')):
        lines.append(f'case flag {flag:#x} ({name})')
        bt.flag(flag, 1)
        s.word(POLL_STATE + 0xC, tick)      # no query due
        s.word(0x03004118, tick)
        lines += [x for x in tx_lines(bt.run(0x03065FD4)) if x.startswith(('tx', 'pin', 'flag'))]
    lines.append('case no link for 30,000 ticks (auto-off)')
    bt.byte(SAVEINFO + 0x2D3, 0)
    s.word(POLL_STATE + 0x10, tick)
    for extra in (29_999, 30_001):
        s.word(TICK, tick + extra)
        s.word(POLL_STATE + 0xC, tick + extra)
        s.word(0x03004118, tick + extra)
        lines.append(f'tick +{extra}')
        lines += [x for x in tx_lines(bt.run(0x03065FD4)) if x.startswith(('tx', 'pin'))]
        lines.append(f'saveinfo+0x2d4 {bt.saveinfo(0x2D4)[0]}')
    return lines


def bt_route(stock_class, image):
    lines = []
    for powered, connected, latch in ((1, 1, 1), (1, 1, 0), (1, 0, 0), (0, 0, 1)):
        bt = Bt(stock_class, image, modules=(0, 33))
        bt.byte(SAVEINFO + 0x2D4, powered)
        bt.byte(SAVEINFO + 0x2D3, connected)
        bt.byte(0x030238DC, 1)
        bt.byte(LATCH, latch)
        lines.append(f'case saveinfo+0x2d4 {powered} +0x2d3 {connected} latch {latch}')
        lines += bt.slice(0x0308A1CA, 0x0308A230)
        lines.append(f'latch {bt.byte(LATCH)}')
    return lines


class Rtc:
    """The I2C layer as the clock code calls it, with a PCF8563 register file."""

    def __init__(self, bt, registers):
        self.bt = bt
        self.regs = bytearray(registers)
        s = bt.stock
        s.stubs.update({I2C_SELECT: self._select, I2C_RELEASE: None,
                        I2C_WRITE: self._write, I2C_READ: self._read})

    def _args(self):
        uc = self.bt.stock.uc
        return [uc.reg_read(r) for r in (UC_ARM_REG_R0, UC_ARM_REG_R1, UC_ARM_REG_R2, UC_ARM_REG_R3)]

    def _select(self):
        _, address, khz, _ = self._args()
        self.bt.stock.events.append(f'i2c select {address:#04x} {khz}')

    def _write(self):
        _, reg, buf, n = self._args()
        data = bytes(self.bt.stock.uc.mem_read(buf, n))
        self.regs[reg:reg + n] = data
        self.bt.stock.events.append(f'i2c w {RTC_ADDRESS:#04x} {reg:#04x} {data.hex()}')
        return n         # stock's write returns the bytes sent; 0 is a failure

    def _read(self):
        _, reg, buf, n = self._args()
        data = bytes(self.regs[reg:reg + n])
        self.bt.stock.uc.mem_write(buf, data)
        self.bt.stock.events.append(f'i2c r {RTC_ADDRESS:#04x} {reg:#04x} {data.hex()}')
        return 0         # stock's read returns 0, or a negative error


def time_of(bt):
    hour, minute, second = bytes(bt.stock.uc.mem_read(0x030230A8, 3))
    year, month, day = struct.unpack('<HBB', bytes(bt.stock.uc.mem_read(0x030230AC, 4)))
    return f'{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}'


def rtc(stock_class, image):
    lines = []
    # 2026-12-04 (a Friday, weekday 5) 15:42:07, BCD from register 2.
    running = bytes([0x00, 0x00, 0x07, 0x42, 0x15, 0x04, 0x05, 0x12, 0x26, 0x80, 0x80, 0x80, 0x80, 0x00,
                     0x00, 0x00])
    bt = Bt(stock_class, image)
    Rtc(bt, running)
    lines.append('case read: 2026-12-04 15:42:07 in the chip')
    lines += bt.run(0x0306153A)
    lines.append(f'time {time_of(bt)}')
    # Bits the read masks: VL (seconds bit 7), the century bit, unused bits.
    bt = Bt(stock_class, image)
    Rtc(bt, bytes([0x00, 0x00, 0x87, 0xC2, 0xD5, 0xC4, 0xFD, 0x92, 0x26]) + bytes(7))
    lines.append('case read with the high bits set')
    lines += bt.run(0x0306153A)
    lines.append(f'time {time_of(bt)}')
    bt = Bt(stock_class, image)
    Rtc(bt, running)
    lines.append('case start (control 1 = 0)')
    lines += bt.run(0x030614D4, 1)
    lines.append('case set: the BCD record at 0x030230fc, 2027-01-31 23:59:58, a Sunday')
    bt.stock.uc.mem_write(0x030230FE, bytes([0x58, 0x59, 0x23, 0x31, 0x00, 0x01, 0x27]))
    lines += bt.run(0x030614D4, 0)
    # Boot on a chip whose time is invalid (month 0): stock sets its default.
    bt = Bt(stock_class, image)
    Rtc(bt, bytes(16))
    lines.append('case boot check on a cleared chip')
    lines += bt.slice(0x03062024, 0x030621E8)
    lines.append(f'time {time_of(bt)} record {bytes(bt.stock.uc.mem_read(0x030230FE, 7)).hex()}')
    return lines


def record(stock_class, image):
    return {
        'bt_uart': bt_uart(Bt(stock_class, image, pins=False)),
        'bt_power': bt_power(stock_class, image),
        'bt_poll': bt_poll(Bt(stock_class, image)),
        'bt_supervisor': bt_supervisor(Bt(stock_class, image)),
        'bt_route': bt_route(stock_class, image),
        'rtc': rtc(stock_class, image),
    }


if __name__ == '__main__':
    import sys
    from pathlib import Path
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    import stock_oracle
    from rknano_image import Image
    img = Image((stock_oracle.REPO / 'DP3_V137.img').read_bytes())
    which = sys.argv[1:]
    for name, lines in record(stock_oracle.Stock, img).items():
        if not which or name in which:
            print(f'== {name}')
            print('\n'.join(lines))
