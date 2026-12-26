"""A DesignWare MMC host controller with a scripted card behind it.

Used by stock_storage.py to run stock's storage driver under Unicorn and by
test_boot.py to boot the image with a card in the slot. The controller
answers the registers stock and the Rust driver use; the card answers the
SD or eMMC command set and serves 512-byte blocks from a block source.

Without a `Timing`, timing is not modelled: a command completes as soon
as CMD is written, the card is never busy, and clock changes take effect at
once. With one (machine.py gives the microSD slot one; the eMMC and
stock_storage.py run untimed), each command, data word and busy period
takes the time `CardTiming` gives it, in the host's core-0 cycles: a
register read that would find nothing new holds the host until the next
change, as a poll loop would spin until it. Either way the FIFO is 32
words deep and refills from the card as the host drains it, so the receive
watermark and data-over interrupts arrive in the order hardware raises them.

Events go to a list shared with the caller: `cmd N ARG` for each command
the card sees and `block r LBA` / `block w LBA` for each block moved.
"""
import os
import struct

# Register offsets.
CTRL, PWREN, CLKDIV, CLKSRC, CLKENA, TMOUT, CTYPE, BLKSIZ = range(0, 0x20, 4)
BYTCNT, INTMASK, CMDARG, CMD, RESP0 = 0x20, 0x24, 0x28, 0x2C, 0x30
MINTSTS, RINTSTS, STATUS, FIFOTH, CDETECT, WRTPRT = 0x40, 0x44, 0x48, 0x4C, 0x50, 0x54
TCBCNT, TBBCNT, DEBNCE, FIFO = 0x5C, 0x60, 0x64, 0x200

# CMD bits.
START, UPDATE_CLOCK, INIT, STOP = 1 << 31, 1 << 21, 1 << 15, 1 << 14
WRITE, DATA, CRC, LONG, RESPONSE = 1 << 10, 1 << 9, 1 << 8, 1 << 7, 1 << 6
# RINTSTS bits.
CD, DTO, TXDR, RXDR, RTO = 1 << 2, 1 << 3, 1 << 4, 1 << 5, 1 << 8
DEPTH = 32


# Card timing (only with a Timing). Every figure is the SD Physical Layer
# Specification's (Simplified Specification, Part 1, versions 3.01 and
# 6.00) for a high-capacity card, or follows from the bus the firmware
# runs: 4 data lines at 48 MHz (crates/hal/src/mmc.rs, `dividers`: the
# 1,440 MHz PLL / 30), the DW-MMC moved by the core in PIO, no DMA.
CARD_HZ = 48_000_000        # mmc.rs card_khz(1_440_000, (30, 0)) == 48_000
INIT_HZ = 400_000           # identification clock, spec 4.2 (at most 400 kHz)
# A command: 48 bits on CMD, then the response after NCR, at most 64
# clocks (spec 4.12, Timings, NCR), and its own 48 bits (R1, R1b, R3, R6,
# R7; R2's 136 bits come only at identification).
COMMAND_CLOCKS = 48 + 64 + 48
# NAC, the read access time to a block's first data bit. A CSD 2.0 card
# fixes TAAC at 0Eh, 1 ms, and NSAC at 0 (spec 5.3.3), but as a nominal
# value: the host is told not to derive timing from it, and uses a fixed
# 100 ms read timeout instead (4.6.2.1). The figure a card is held to is
# the A1 class's (Application Performance Class 1, spec 4.16 in 6.00):
# at least 1,500 random 4 KiB reads a second. One such read takes NAC
# and 8 blocks at the sequential rate below, so NAC is what is left of
# 1/1,500 s: 257 us, the slowest an A1 card may answer.
ACCESS_S = 1 / 1500 - 4096 / 10_000_000
# A block on 4 lines: start bit, 1,024 clocks of data (8 a 32-bit word),
# 16 of CRC, end bit (spec 3.6, data packet format, wide bus).
WORD_CLOCKS = 8
BLOCK_EXTRA_CLOCKS = 1 + 16 + 1
# Within one multiple-block transfer, blocks follow at no more than the
# sustained sequential rate an A1 card must keep, 10 MB/s (the same
# class): 51.2 us a block where the bus alone would take 21.7 us. Only
# the first block of a command waits NAC.
SEQUENTIAL_BYTES_S = 10_000_000
# After a write command's last block the card is busy programming. An A1
# card must take 500 random 4 KiB writes a second (the same class), 2 ms a
# command; a multiple-block write's further blocks go at the sequential
# rate above.
PROGRAM_S = 2e-3
# The internal eMMC, whose reads take time only with NEO_EMMC_US: that many
# microseconds to the first block of a command, which no document gives for
# this part, then blocks as fast as its 8 lines at 48 MHz bring them.
EMMC_ACCESS_S = float(os.environ.get('NEO_EMMC_US', 0)) / 1e6


class Timing:
    """The host side of card timing: `now()` is the host's time in core-0
    cycles, `hold(t)` stalls the host until cycle t, `hz()` is core 0's
    clock."""

    def __init__(self, now, hold, hz):
        self.now, self.hold, self.hz = now, hold, hz

APP_CMD = 1 << 5
IDLE, READY, IDENT, STBY, TRAN, DATA_STATE, RCV = range(7)


class Card:
    """What every card shares: an R1 status and a block store."""

    rca = 0
    state = IDLE

    def __init__(self, blocks, total, events):
        self.blocks = blocks          # lba -> 512 bytes
        self.total = total            # block count
        self.events = events
        self.written = {}
        self.log = []                 # (lba, bytes) of every block written, in order
        self.app = False
        self.ready_after = 3          # busy answers to the operating-condition query

    def block(self, lba):
        if lba in self.written:
            return self.written[lba]
        return self.blocks(lba) if lba < self.total else bytes(512)

    def r1(self, extra=0):
        return self.state << 9 | 1 << 8 | (APP_CMD if self.app else 0) | extra

    def receive(self, kind, lba, data):
        self.write_blocks(lba, data)

    def read_blocks(self, lba, count):
        for i in range(count):
            self.events.append(f'block r {lba + i}')
        return b''.join(self.block(lba + i) for i in range(count))

    def write_blocks(self, lba, data):
        for i in range(len(data) // 512):
            self.events.append(f'block w {lba + i}')
            self.written[lba + i] = data[512 * i:512 * i + 512]
            self.log.append((lba + i, self.written[lba + i]))


def long_response(value):
    """A 128-bit register as RESP0..RESP3, RESP3 holding bits 127:96."""
    return [value >> 32 * i & 0xFFFFFFFF for i in range(4)]


class SdCard(Card):
    """A high-capacity SD card (SDHC) with a 4-bit bus and high speed."""

    CID = 0x1D41445344434152_44100000_0123A456 << 8 | 0x01
    RCA = 0x1234

    def __init__(self, blocks, total, events):
        super().__init__(blocks, total, events)
        self.high_speed = False
        self.width = 1

    def csd(self):
        c_size = (self.total + 1023) // 1024 - 1
        csd = 1 << 126 | 0x0E << 112 | 0x32 << 96 | 0x5B5 << 84 | 9 << 80
        return csd | c_size << 48 | 0x7F << 39 | 0x0A << 22 | 1 << 1

    @staticmethod
    def scr():
        return bytes([0x02, 0x35, 0x80, 0, 0, 0, 0, 0])

    def switch_status(self, argument):
        """CMD6's 64-byte status: groups 2 to 6 offer only their default
        function, group 1 also high speed; no function is busy."""
        status = bytearray(64)
        status[1] = 100                                   # max current, mA
        status[2:14] = b'\x80\x01' * 5 + b'\x80\x03'      # support, group 6 down to 1
        group1 = argument & 0xF
        status[16] = group1 if group1 in (0, 1) else 0xF  # group 1 result, bits 379:376
        status[17] = 1                                    # data structure version
        if argument >> 31 and group1 == 1:
            self.high_speed = True
        return bytes(status)

    def command(self, index, argument):
        """Returns (response words or None, read data, write length)."""
        app, self.app = self.app, False
        if index == 0:
            self.state, self.rca = IDLE, 0
            return None, None, 0
        if self.state == IDLE and index not in (8, 55) and not (app and index == 41):
            return None, None, 0
        if index == 55:
            self.app = True
            return [self.r1()], None, 0
        if app:
            return self.app_command(index, argument)
        if index == 8:
            return [argument & 0xFFF], None, 0
        if index == 2 and self.state == READY:
            self.state = IDENT
            return long_response(self.CID), None, 0
        if index == 3 and self.state in (IDENT, STBY):
            self.state, self.rca = STBY, self.RCA
            return [self.rca << 16 | 0x0500], None, 0
        if argument >> 16 != self.rca and index in (7, 9, 13):
            return None, None, 0
        if index == 9 and self.state == STBY:
            return long_response(self.csd()), None, 0
        if index == 7:
            status = self.r1()
            self.state = TRAN
            return [status], None, 0
        if index == 13:
            return [self.r1()], None, 0
        if self.state != TRAN and index not in (12,):
            return None, None, 0
        if index == 16:
            return [self.r1()], None, 0
        if index == 6:
            return [self.r1()], self.switch_status(argument), 0
        if index in (17, 18):
            if argument >= self.total:
                return [self.r1(1 << 31)], None, 0
            return [self.r1()], ('blocks', argument), 0
        if index == 12:
            return [self.r1()], None, 0
        if index in (24, 25):
            return [self.r1()], None, ('blocks', argument)
        return None, None, 0

    def app_command(self, index, argument):
        if index == 41:
            if self.ready_after:
                self.ready_after -= 1
                return [0x00FF8000], None, 0
            self.state = READY
            return [0xC0FF8000 if argument & 1 << 30 else 0x80FF8000], None, 0
        if index == 42:
            return [self.r1(APP_CMD)], None, 0
        if index == 6:
            self.width = 4 if argument & 3 == 2 else 1
            return [self.r1(APP_CMD)], None, 0
        if index == 51:
            return [self.r1(APP_CMD)], self.scr(), 0
        if index == 13:
            return [self.r1(APP_CMD)], bytes(64), 0
        return None, None, 0


class Emmc(Card):
    """An eMMC 4.41 device in sector mode with an 8-bit bus. A write is an
    assertion failure unless the device is made `writable`."""

    CID = 0x150100_4D4D433136_10_12345678_A1 << 8 | 0x01

    def __init__(self, blocks, total, events, writable=False):
        super().__init__(blocks, total, events)
        self.writable = writable
        self.ext_csd = bytearray(512)
        self.ext_csd[192] = 5                         # EXT_CSD_REV 1.5, eMMC 4.41
        self.ext_csd[196] = 0x03                      # CARD_TYPE: high speed at 26 and 52 MHz
        self.ext_csd[212:216] = total.to_bytes(4, 'little')
        self.bus_test = b''

    @staticmethod
    def csd():
        # CSD_STRUCTURE 3, SPEC_VERS 4, TRAN_SPEED 26 MHz, C_SIZE 0xFFF (sector mode).
        return 3 << 126 | 4 << 122 | 0x0E << 112 | 0x32 << 96 | 0x0F5 << 84 | 9 << 80 \
            | 0xFFF << 62 | 7 << 47 | 1 << 1

    def command(self, index, argument):
        if index == 0:
            self.state, self.rca = IDLE, 0
            return None, None, 0
        if index == 1 and self.state == IDLE:
            if self.ready_after:
                self.ready_after -= 1
                return [0x00FF8080], None, 0
            self.state = READY
            return [0xC0FF8080], None, 0
        if self.state == IDLE:
            return None, None, 0
        if index == 2 and self.state == READY:
            self.state = IDENT
            return long_response(self.CID), None, 0
        if index == 3 and self.state == IDENT:
            self.state, self.rca = STBY, argument >> 16
            return [self.r1()], None, 0
        if argument >> 16 != self.rca and index in (7, 9, 13):
            return None, None, 0
        if index == 9:
            return long_response(self.csd()), None, 0
        if index == 7:
            status = self.r1()
            self.state = TRAN
            return [status], None, 0
        if index == 13:
            return [self.r1()], None, 0
        if self.state != TRAN and index != 12:
            return None, None, 0
        if index == 16:
            return [self.r1()], None, 0
        if index == 8:
            return [self.r1()], bytes(self.ext_csd), 0
        if index == 6 and argument >> 24 == 3:
            self.ext_csd[argument >> 16 & 0xFF] = argument >> 8 & 0xFF
            return [self.r1()], None, 0
        if index == 19:
            return [self.r1()], None, ('test', 0)
        if index == 14:
            return [self.r1()], bytes(~b & 0xFF for b in self.bus_test), 0
        if index in (17, 18):
            return [self.r1()], ('blocks', argument), 0
        if index == 12:
            return [self.r1()], None, 0
        if index in (24, 25):
            return [self.r1()], None, ('blocks', argument)
        return None, None, 0

    def write_blocks(self, lba, data):
        if not self.writable:
            raise AssertionError(f'a write reached the internal storage at block {lba}')
        super().write_blocks(lba, data)

    def receive(self, kind, lba, data):
        if kind == 'test':
            self.bus_test = data
        else:
            self.write_blocks(lba, data)


class Controller:
    """One DW-MMC instance. read() and write() take register offsets. With
    `timing`, the card takes the time the figures above give it."""

    def __init__(self, base, card, events, log_registers=True, timing=None,
                 access_s=ACCESS_S, rate=SEQUENTIAL_BYTES_S, lines=4):
        self.base = base
        self.card = card
        self.events = events
        self.log_registers = log_registers
        self.timing = timing
        self.access_s, self.rate, self.lines = access_s, rate, lines
        self.regs = {FIFOTH: 0x00FF0000, STATUS: 0}
        self.fifo = []                # words the host can read now
        self.pending = []             # words the card has still to send
        self.reading = False          # the card has data still to send
        self.incoming = None          # [kind, lba, bytes left] of a write in progress
        self.written = bytearray()
        self.present = True
        # With timing, in core-0 cycles: when the response is in and the
        # bits it raises then, when a write's data is over, and until when
        # the card is busy programming.
        self.due = None               # (time, RINTSTS bits)
        self.dto_at = None
        self.busy_until = 0
        self.arrival = None           # (first word, block period, word, words a block) of a read
        self.sent = 0                 # words of the read moved into the FIFO
        self.stall = 0                # cycles the card clock stopped on a full FIFO
        self.drains = []              # when each written word in the FIFO leaves it
        self.take_at = 0              # when the card has taken the last written word
        self.taken = 0                # words of the write the card took

    # Time, in core-0 cycles.

    def _clocks(self, n):
        hz = CARD_HZ if getattr(self.card, 'width', self.lines) == self.lines else INIT_HZ
        return n * self.timing.hz() / hz

    def _seconds(self, s):
        return s * self.timing.hz()

    def _arrives(self, i):
        """When word `i` of the read reaches the FIFO."""
        first, period, word, per_block = self.arrival
        return first + self.stall + i // per_block * period + (i % per_block + 1) * word

    def _advance(self):
        """What the card did up to now: the response, read words into the
        FIFO (the card clock stops while it is full), a write's end."""
        now = self.timing.now()
        if self.due and now >= self.due[0]:
            self._raise(self.due[1])
            self.due = None
        if self.reading and not self.due:
            while self.pending and len(self.fifo) < DEPTH and self._arrives(self.sent) <= now:
                self.fifo.append(self.pending.pop(0))
                self.sent += 1
            if self.pending and len(self.fifo) == DEPTH and self._arrives(self.sent) < now:
                self.stall += now - self._arrives(self.sent)
            if not self.pending:
                self.reading = False
                self._raise(DTO)
        self.drains = [t for t in self.drains if t > now]
        if self.dto_at is not None and now >= self.dto_at:
            self.dto_at = None
            self._raise(DTO)
        self._levels()

    def _wait(self):
        """The host polls a register: hold it until what it waits on
        changes, as its loop would spin until then."""
        now, hold = self.timing.now(), None
        if self.due:
            hold = self.due[0]
        elif self.reading and not self.fifo and self.pending:
            hold = self._arrives(self.sent)
        elif len(self.drains) >= DEPTH:
            hold = self.drains[0]
        elif self.dto_at is not None and not self.incoming:
            hold = self.dto_at
        elif self.busy_until > now and not self.reading and not self.incoming:
            hold = self.busy_until
        if hold is not None and hold > now:
            self.timing.hold(hold)
        self._advance()

    # The host's view.

    def read(self, offset):
        timed = self.timing is not None
        if offset >= FIFO:
            if timed:
                self._advance()
            word = self.fifo.pop(0) if self.fifo else 0
            if timed:
                self._advance()
            else:
                self._refill()
            return word
        if timed and offset in (RINTSTS, MINTSTS, STATUS):
            self._wait()
        if offset == MINTSTS:
            value = self.regs.get(RINTSTS, 0) & self.regs.get(INTMASK, 0)
        elif offset == STATUS:
            count = len(self.drains) if timed and self.incoming is not None else len(self.fifo)
            busy = timed and self.busy_until > self.timing.now()
            value = count << 17 | (1 << 2 if count == 0 else 0) | (1 << 3 if count >= DEPTH else 0) \
                | (1 << 9 if busy else 0)
        elif offset == CDETECT:
            value = 0 if self.present else 1
        else:
            value = self.regs.get(offset, 0)
        if self.log_registers:
            self.events.append(f'r {self.base + offset:#010x} {value:#010x}')
        return value

    def write(self, offset, value):
        if offset >= FIFO:
            self._receive(value)
            return
        if self.log_registers:
            self.events.append(f'w {self.base + offset:#010x} {value:#010x}')
        if offset == RINTSTS:
            self.regs[RINTSTS] = self.regs.get(RINTSTS, 0) & ~value
            self._levels()
            return
        if offset == CTRL:
            if value & 2:
                self.fifo, self.pending, self.reading, self.written = [], [], False, bytearray()
                self.drains = []
            value &= ~7               # the reset bits clear themselves
        if offset == CMD and value & START:
            value &= ~START
            if not value & UPDATE_CLOCK:
                self._command(value)
        self.regs[offset] = value

    def interrupt_pending(self):
        enabled = self.regs.get(CTRL, 0) & 1 << 4
        return bool(enabled and self.regs.get(RINTSTS, 0) & self.regs.get(INTMASK, 0))

    # The card's side.

    def _raise(self, bits):
        self.regs[RINTSTS] = self.regs.get(RINTSTS, 0) | bits

    def _command(self, cmd):
        index, argument = cmd & 0x3F, self.regs.get(CMDARG, 0)
        self.events.append(f'cmd {index} {argument:#010x}')
        self.fifo, self.pending, self.incoming, self.reading = [], [], None, False
        self.due, self.dto_at, self.drains = None, None, []
        timed = self.timing is not None
        now = self.timing.now() if timed else 0
        response, data, write = self.card.command(index, argument)
        if cmd & RESPONSE and response is None:
            if timed:
                self.due = (now + self._clocks(COMMAND_CLOCKS), RTO | CD)
            else:
                self._raise(RTO | CD)
            return
        words = (response or []) + [0] * 4
        for i in range(4):
            self.regs[RESP0 + 4 * i] = words[i] if cmd & LONG or i == 0 else self.regs.get(RESP0 + 4 * i, 0)
        if timed:
            self.due = (now + self._clocks(COMMAND_CLOCKS), CD)
        else:
            self._raise(CD)
        if not cmd & DATA:
            return
        length = self.regs.get(BYTCNT, 0)
        block = self.regs.get(BLKSIZ, 0) or 512
        if cmd & WRITE:
            kind, lba = write or ('blocks', 0)
            self.incoming = [kind, lba, length]
            if timed:
                # Data goes out two clocks (NWR) after the response; words
                # the host loaded before the command go first.
                self.take_at, self.taken = self.due[0] + self._clocks(2), 0
                for _ in range(len(self.written) // 4):
                    self._take_word(block)
            self._take_written()
            return
        if isinstance(data, tuple):
            data = self.card.read_blocks(data[1], length // 512)
        data = (data or bytes(length))[:length].ljust(length, b'\0')
        self.pending = list(struct.unpack(f'<{len(data) // 4}I', data))
        self.reading = True
        if timed:
            period = max(self._clocks(block * 8 // self.lines + BLOCK_EXTRA_CLOCKS),
                         self._seconds(block / self.rate))
            first = now + self._clocks(48) + self._seconds(self.access_s)
            self.arrival = (first, period, self._clocks(32 // self.lines), max(block // 4, 1))
            self.sent, self.stall = 0, 0
            self._advance()
        else:
            self._refill()

    def _take_word(self, block):
        """The card takes one written word off the FIFO."""
        self.take_at = max(self.take_at, self.timing.now()) + self._clocks(WORD_CLOCKS)
        self.taken += 1
        if self.taken % max(block // 4, 1) == 0:
            # The block's CRC and end bit, and no faster than the card
            # programs a sequential stream.
            bus = self._clocks(block * 2 + BLOCK_EXTRA_CLOCKS)
            self.take_at += self._clocks(BLOCK_EXTRA_CLOCKS) + max(
                0, self._seconds(block / SEQUENTIAL_BYTES_S) - bus)
        self.drains.append(self.take_at)

    def _refill(self):
        while self.pending and len(self.fifo) < DEPTH:
            self.fifo.append(self.pending.pop(0))
        if self.reading and not self.pending:
            self.reading = False
            self._raise(DTO)
        self._levels()

    def _receive(self, word):
        """Data the host writes; it may arrive before the command, as stock
        fills the FIFO first (0x0305e4b8)."""
        self.written += struct.pack('<I', word)
        if self.timing is not None and self.incoming:
            self._take_word(self.regs.get(BLKSIZ, 0) or 512)
        self._take_written()

    def _take_written(self):
        if self.incoming and len(self.written) >= self.incoming[2]:
            kind, lba, length = self.incoming
            self.card.receive(kind, lba, bytes(self.written[:length]))
            self.written, self.incoming = bytearray(), None
            if self.timing is not None:
                # The card's CRC status token, then it programs the data.
                self.dto_at = self.take_at + self._clocks(8)
                self.busy_until = self.dto_at + self._seconds(PROGRAM_S)
            else:
                self._raise(DTO)
        self._levels()

    def _levels(self):
        rx = self.regs.get(FIFOTH, 0) >> 16 & 0xFFF
        tx = self.regs.get(FIFOTH, 0) & 0xFFF
        status = self.regs.get(RINTSTS, 0) & ~(RXDR | TXDR)
        if len(self.fifo) > rx:
            status |= RXDR
        if self.incoming and len(self.fifo) <= tx:
            status |= TXDR
        self.regs[RINTSTS] = status


def _splitmix(state):
    state = (state + 0x9E3779B97F4A7C15) & (1 << 64) - 1
    z = state
    z = (z ^ z >> 30) * 0xBF58476D1CE4E5B9 & (1 << 64) - 1
    z = (z ^ z >> 27) * 0x94D049BB133111EB & (1 << 64) - 1
    return state, z ^ z >> 31


def _pattern(seed, index):
    """Block `index` of a file with `seed`; mirrors pattern() in gen_images.py."""
    state = (seed * 0x100000001B3 + index) & (1 << 64) - 1
    out = bytearray()
    for _ in range(64):
        state, word = _splitmix(state)
        out += word.to_bytes(8, 'little')
    return bytes(out)


def sparse(data):
    """A crates/fs/tests/images volume: (block source, block count)."""
    assert data[:8] == b'NEOIMG01'
    total = int.from_bytes(data[8:16], 'little')
    blocks, at = {}, 16
    while at < len(data):
        kind, lba = data[at], int.from_bytes(data[at + 1:at + 9], 'little')
        at += 9
        if kind == 0:
            blocks[lba] = data[at:at + 512]
            at += 512
        else:
            seed, index = (int.from_bytes(data[at + o:at + o + 8], 'little') for o in (0, 8))
            count = int.from_bytes(data[at + 16:at + 20], 'little')
            for i in range(count):
                blocks[lba + i] = (seed, index + i)
            at += 20

    def block(lba):
        found = blocks.get(lba, bytes(512))
        return _pattern(*found) if isinstance(found, tuple) else found
    return block, total
