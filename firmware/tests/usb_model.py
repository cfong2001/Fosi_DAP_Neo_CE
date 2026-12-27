"""The USB controller as a device, with a USB host behind it, for machine.py.

The controller is a DesignWare HS OTG core (ref/analysis/usb_msc.md, "The
controller") without DMA, as crates/usb drives it. The model keeps:

- the receive FIFO as a queue of status entries (GRXSTSP's layout) with
  their data words; popping a "setup done" entry sets DOEPINT0's setup bit
  and popping an "OUT done" entry ends the endpoint's transfer, as the
  databook describes the core in slave mode;
- each IN endpoint's transmit data as bytes, written through its FIFO
  window, with GNPTXSTS reading the shared 128-word FIFO's free words;
- the endpoint interrupt bits, which GINTSTS and DAINT summarise.

A setup packet clears endpoint 0's stall, as the core does.

The host is a generator (`Host` builds them) that yields transactions and
receives each one's result:

  ('attach', 'high' | 'full')  waits for the device to connect (DCTL's soft
                               disconnect clear), then resets the bus:
                               GINTSTS bus reset and enumeration done
  ('setup', 8 bytes)           True
  ('out', ep, bytes)           True once the endpoint takes the packet
  ('in', ep)                   the packet's bytes once the endpoint sends one
  ('wait', ms)                 True after that much emulated time

An OUT or IN endpoint that is stalled answers 'stall'; a device that
disconnected answers 'gone'; a transaction still waiting after
`TIMEOUT_MS` answers 'timeout'. The model advances the host on every
register access, so the device's own polling drives it.

Each data packet takes bus time: its bytes at the bus's raw rate plus a
fixed cost per transaction. Until that time has passed (core 0's cycles,
`now()`), the next packet waits. The device's FIFO accesses and the card's
own timing (mmc_model.py) take the rest.
"""
from collections import deque
import struct

USB = 0x60080000
END = USB + 0x5000
FIFO = 0x1000
GOTGINT, GRSTCTL, GINTSTS, GRXSTSR, GRXSTSP, GNPTXSTS = 0x04, 0x10, 0x14, 0x1C, 0x20, 0x2C
DCTL, DSTS, DAINT = 0x804, 0x808, 0x818
DIEPCTL, DIEPINT, DIEPTSIZ = 0x900, 0x908, 0x910
DOEPCTL, DOEPINT, DOEPTSIZ = 0xB00, 0xB08, 0xB10
ENDPOINTS = 4

ENABLE, DISABLE, STALL = 1 << 31, 1 << 30, 1 << 21
WRITE_ONLY = 0x1F << 26          # disable, set DATA0/odd, set and clear NAK
SOFT_DISCONNECT = 1 << 1
BUS_RESET, ENUM_DONE = 1 << 12, 1 << 13
RX_SETUP_DATA, RX_SETUP_DONE, RX_OUT_DATA, RX_OUT_DONE = 6, 4, 2, 3
TX_WORDS = 128
TIMEOUT_MS = 5000

# Bus time per packet, in seconds: raw bits plus a transaction's
# handshakes and gaps.
RATE = {'high': 480e6, 'full': 12e6}
OVERHEAD = {'high': 2e-6, 'full': 20e-6}


def words(data):
    data = bytes(data) + bytes(-len(data) % 4)
    return list(struct.unpack(f'<{len(data) // 4}I', data))


class Core:
    """The controller's registers, with the host's side of the bus."""

    def __init__(self, now=lambda: 0, hz=lambda: 1):
        self.now, self.hz = now, hz
        self.regs = {}
        self.events = 0                 # GINTSTS bits the core raised
        self.rx = deque()               # (status, data words)
        self.popped = deque()
        self.tx = [bytearray() for _ in range(ENDPOINTS)]
        self.host = None
        self.waiting = None             # the transaction the host waits on
        self.since = None               # core-0 cycle the transaction began
        self.result = None
        self.free_at = 0                # core-0 cycle the bus is free again
        self.speed = 'high'
        self.log = []                   # ('in' | 'out' | 'setup', ep, bytes)
        self.ended = None               # what the host generator returned
        self.errors = []

    # The host.

    def plug(self, host):
        """Starts the host: a generator of transactions."""
        self.host, self.waiting, self.result, self.ended = host, None, None, None

    def unplug(self):
        self.host = self.waiting = None

    def connected(self):
        return self.regs.get(DCTL, SOFT_DISCONNECT) & SOFT_DISCONNECT == 0 and self.regs.get(0x08, 0) & 1

    def _advance(self):
        for _ in range(8):
            if self.host is None:
                return
            if self.waiting is None:
                try:
                    self.waiting = self.host.send(self.result)
                except StopIteration as stop:
                    self.host, self.ended = None, stop.value
                    return
                self.result, self.since = None, self.now()
            done, result = self._try(self.waiting)
            if not done:
                if (self.now() - self.since) * 1000 > TIMEOUT_MS * self.hz():
                    done, result = True, 'timeout'
                else:
                    return
            self.waiting, self.result = None, result

    def _bus(self, length):
        seconds = length * 8 / RATE[self.speed] + OVERHEAD[self.speed]
        self.free_at = self.now() + seconds * self.hz()

    def _try(self, t):
        kind = t[0]
        if kind == 'wait':
            return (self.now() - self.since) * 1000 >= t[1] * self.hz(), True
        if kind == 'attach':
            if not self.connected():
                return False, None
            self.speed = t[1]
            self.events |= BUS_RESET | ENUM_DONE
            self.regs[DSTS] = 0 if t[1] == 'high' else 1 << 1
            self.tx = [bytearray() for _ in range(ENDPOINTS)]
            return True, True
        if not self.connected():
            return True, 'gone'
        if self.now() < self.free_at:
            return False, None
        if kind == 'setup':
            for base in (DIEPCTL, DOEPCTL):
                self.regs[base] = self.regs.get(base, 0) & ~STALL
            self.rx.append((RX_SETUP_DATA << 17 | 8 << 4, words(t[1])))
            self.rx.append((RX_SETUP_DONE << 17, []))
            self._bus(8)
            self.log.append(('setup', 0, bytes(t[1])))
            return True, True
        if kind == 'out':
            return self._out(t[1], bytes(t[2]))
        if kind == 'in':
            return self._in(t[1])
        raise ValueError(f'unknown transaction {t!r}')

    def _size(self, ctl, n):
        return 64 if n == 0 else ctl & 0x7FF

    def _out(self, n, data):
        ctl = self.regs.get(DOEPCTL + 0x20 * n, 0)
        if ctl & STALL:
            return True, 'stall'
        size = self.tsiz_out(n)
        if not ctl & ENABLE or size[0] == 0:
            return False, None
        mps = self._size(ctl, n)
        assert len(data) <= mps, f'OUT packet of {len(data)} bytes on endpoint {n} ({mps})'
        packets, left = size
        packets -= 1
        left = max(0, left - len(data))
        self.rx.append((RX_OUT_DATA << 17 | len(data) << 4 | n, words(data)))
        if packets == 0 or len(data) < mps:
            self.rx.append((RX_OUT_DONE << 17 | n, []))
            packets = 0
        reg = DOEPTSIZ + 0x20 * n
        self.regs[reg] = self.regs.get(reg, 0) & ~(0x3FF << 19 | 0x7FFFF) | packets << 19 | left
        self._bus(len(data))
        self.log.append(('out', n, data))
        return True, True

    def tsiz_out(self, n):
        v = self.regs.get(DOEPTSIZ + 0x20 * n, 0)
        return (v >> 19 & (1 if n == 0 else 0x3FF), v & (0x7F if n == 0 else 0x7FFFF))

    def _in(self, n):
        reg = DIEPCTL + 0x20 * n
        ctl = self.regs.get(reg, 0)
        if ctl & STALL:
            return True, 'stall'
        tsiz = self.regs.get(DIEPTSIZ + 0x20 * n, 0)
        packets, left = tsiz >> 19 & 0x3FF, tsiz & 0x7FFFF
        if not ctl & ENABLE or packets == 0:
            return False, None
        length = min(self._size(ctl, n), left)
        padded = (length + 3) & ~3
        if len(self.tx[n]) < padded:
            return False, None
        packet = bytes(self.tx[n][:length])
        del self.tx[n][:padded]
        packets -= 1
        self.regs[DIEPTSIZ + 0x20 * n] = packets << 19 | (left - length)
        if packets == 0:
            self.regs[reg] = ctl & ~ENABLE
            self.regs[DIEPINT + 0x20 * n] = self.regs.get(DIEPINT + 0x20 * n, 0) | 1
        self._bus(length)
        self.log.append(('in', n, packet))
        return True, packet

    # The device's registers.

    def _daint(self):
        bits = 0
        for n in range(ENDPOINTS):
            if self.regs.get(DIEPINT + 0x20 * n, 0):
                bits |= 1 << n
            if self.regs.get(DOEPINT + 0x20 * n, 0):
                bits |= 1 << (16 + n)
        return bits

    def read(self, offset):
        self._advance()
        if offset >= FIFO:
            if not self.popped:
                self.errors.append(f'FIFO read at {USB + offset:#x} past the packet')
                return 0
            return self.popped.popleft()
        if offset == GINTSTS:
            daint = self._daint()
            return (self.events | (1 << 4 if self.rx else 0)
                    | (1 << 18 if daint & 0xFFFF else 0) | (1 << 19 if daint >> 16 else 0))
        if offset == DAINT:
            return self._daint()
        if offset == GRSTCTL:
            value = self.regs.get(offset, 0)
            if value & 1 << 5:
                self.tx = [bytearray() for _ in range(ENDPOINTS)]
            if value & 1 << 4:
                self.rx.clear()
            return value & ~0x39 | 1 << 31
        if offset == GNPTXSTS:
            used = sum(len(q) // 4 for q in self.tx)
            return 8 << 16 | max(0, TX_WORDS - used)
        if offset in (GRXSTSR, GRXSTSP):
            if not self.rx:
                self.errors.append('GRXSTSP read with the receive FIFO empty')
                return 0
            if offset == GRXSTSR:
                return self.rx[0][0]
            status, data = self.rx.popleft()
            self.popped = deque(data)
            n = status & 0xF
            kind = status >> 17 & 0xF
            if kind == RX_SETUP_DONE:
                self.regs[DOEPINT] = self.regs.get(DOEPINT, 0) | 1 << 3
            elif kind == RX_OUT_DONE:
                self.regs[DOEPINT + 0x20 * n] = self.regs.get(DOEPINT + 0x20 * n, 0) | 1
                self.regs[DOEPCTL + 0x20 * n] = self.regs.get(DOEPCTL + 0x20 * n, 0) & ~ENABLE
            return status
        return self.regs.get(offset, 0)

    def write(self, offset, value):
        if offset >= FIFO:
            n = (offset - FIFO) // 0x1000
            self.tx[n] += struct.pack('<I', value)
            if len(self.tx[n]) > 4 * TX_WORDS:
                self.errors.append(f'endpoint {n} wrote past the transmit FIFO')
            return
        ctl = [base + 0x20 * n for base in (DIEPCTL, DOEPCTL) for n in range(ENDPOINTS)]
        ints = [base + 0x20 * n for base in (DIEPINT, DOEPINT) for n in range(ENDPOINTS)]
        if offset == GINTSTS:
            self.events &= ~value
        elif offset in (GOTGINT, DAINT):
            pass
        elif offset in ints:
            self.regs[offset] = self.regs.get(offset, 0) & ~value
        elif offset in ctl:
            kept = value & ~WRITE_ONLY
            if value & DISABLE:
                kept &= ~ENABLE
            self.regs[offset] = kept
        else:
            self.regs[offset] = value
        self._advance()


class Host:
    """A USB host's requests as transaction generators, for `yield from`."""

    def __init__(self, speed='high'):
        self.speed = speed
        self.bulk = 512 if speed == 'high' else 64
        self.tag = 0

    def attach(self):
        """Waits for the device, resets the bus, and gives it the reset's
        10 ms and the 10 ms of recovery after it before the first setup."""
        r = yield ('attach', self.speed)
        if r is True:
            yield ('wait', 20)
        return r

    def control(self, setup, data=b''):
        """A control transfer: the reply's bytes (b'' for none) or what
        refused it."""
        r = yield ('setup', setup)
        if r is not True:
            return r
        length = int.from_bytes(setup[6:8], 'little')
        if setup[0] & 0x80:
            got = b''
            while True:
                packet = yield ('in', 0)
                if not isinstance(packet, bytes):
                    return packet
                got += packet
                if len(packet) < 64 or len(got) >= length:
                    break
            r = yield ('out', 0, b'')
            return got if r is True else r
        for at in range(0, len(data), 64):
            r = yield ('out', 0, data[at:at + 64])
            if r is not True:
                return r
        status = yield ('in', 0)
        return b'' if status == b'' else status

    def get_descriptor(self, kind, index, length):
        return (yield from self.control(bytes([0x80, 6, index, kind, 0, 0]) + struct.pack('<H', length)))

    def enumerate(self, address=9):
        """What Linux does on attach: the device descriptor's first 64
        bytes, an address, the descriptors, configuration 1. The
        descriptors: device, configuration, strings 1 to 3."""
        r = yield from self.attach()
        assert r is True, r
        device = yield from self.get_descriptor(1, 0, 64)
        assert isinstance(device, bytes) and len(device) == 18, device
        r = yield from self.control(bytes([0, 5, address, 0, 0, 0, 0, 0]))
        assert r == b'', r
        device = yield from self.get_descriptor(1, 0, 18)
        head = yield from self.get_descriptor(2, 0, 9)
        total = struct.unpack_from('<H', head, 2)[0]
        config = yield from self.get_descriptor(2, 0, total)
        strings = []
        for index in (1, 2, 3):
            s = yield from self.get_descriptor(3, index, 255)
            strings.append(s[2:].decode('utf-16-le'))
        r = yield from self.control(bytes([0, 9, 1, 0, 0, 0, 0, 0]))
        assert r == b'', r
        luns = yield from self.control(bytes([0xA1, 0xFE, 0, 0, 0, 0, 1, 0]))
        return {'device': device, 'config': config, 'strings': strings, 'max_lun': luns}

    def clear_halt(self, endpoint):
        r = yield from self.control(bytes([0x02, 1, 0, 0, endpoint, 0, 0, 0]))
        assert r == b'', r

    def bulk_out(self, data):
        for at in range(0, len(data), self.bulk):
            r = yield ('out', 1, data[at:at + self.bulk])
            if r is not True:
                return r
        return True

    def bulk_in(self, length):
        got = bytearray()
        while len(got) < length:
            packet = yield ('in', 1)
            if not isinstance(packet, bytes):
                return packet
            got += packet
            if len(packet) < self.bulk:
                break
        return bytes(got)

    def command(self, cb, length=0, to_host=True, data=b''):
        """A SCSI command through Bulk-Only Transport: (data, residue,
        status), clearing a stalled pipe as a host does."""
        self.tag += 1
        cbw = struct.pack('<4sIIBBB', b'USBC', self.tag, length, 0x80 if to_host else 0, 0, len(cb))
        r = yield from self.bulk_out(cbw + bytes(cb).ljust(16, b'\0'))
        assert r is True, f'command block: {r}'
        got = b''
        if length and to_host:
            got = yield from self.bulk_in(length)
            if got == 'stall':
                yield from self.clear_halt(0x81)
                got = b''
            assert isinstance(got, bytes), got
        elif length:
            r = yield from self.bulk_out(data)
            if r == 'stall':
                yield from self.clear_halt(0x01)
            else:
                assert r is True, r
        csw = yield from self.bulk_in(13)
        if csw == 'stall':
            yield from self.clear_halt(0x81)
            csw = yield from self.bulk_in(13)
        assert isinstance(csw, bytes) and len(csw) == 13, csw
        signature, tag, residue, status = struct.unpack('<4sIIB', csw)
        assert signature == b'USBS' and tag == self.tag, csw
        return got, residue, status

    def read10(self, lba, count):
        cb = struct.pack('>BBIBHB', 0x28, 0, lba, 0, count, 0)
        data, residue, status = yield from self.command(cb, count * 512)
        assert status == 0 and residue == 0, (lba, count, residue, status)
        return data

    def write10(self, lba, data):
        cb = struct.pack('>BBIBHB', 0x2A, 0, lba, 0, len(data) // 512, 0)
        _, residue, status = yield from self.command(cb, len(data), to_host=False, data=data)
        return residue, status

    def capacity(self):
        data, _, status = yield from self.command(bytes([0x25] + [0] * 9), 8)
        assert status == 0, status
        last, size = struct.unpack('>II', data)
        return last + 1, size
