"""Stock DP3_V137's interrupt controller setup, recorded under Unicorn for
stock_oracle.py.

Module 1's 0x0307dad8 sets the priority grouping (AIRCR 0x05FA0500: two
bits of preemption) and every vector's priority from its table at
0x0307e51c, a read-modify-write of the byte in its SHPR or IPR word.
Module 0's line helpers clear a pending line (0x03056d8e), enable it
(0x03056c88) and disable it (0x03056ce4), each from its vector number. The
audio refill (0x0306510a..0x03065144) uses them on vector 0x16, IRQ 6, the
DMAC's line (`dmac_int`, int6 in the TRM), which the table gives priority
0x00, the highest; the core-1 mailbox receiver 0x0306cb8e is vector 0x19,
IRQ 9 (0x0306cdbe), priority 0xC0.

Fixtures:
  nvic   case priorities: 0x0307dad8
         case clear N, enable N, disable N: the line helpers for vectors
         0x16 and 0x19
"""

PRIORITIES = 0x0307dad8
CLEAR, ENABLE, DISABLE = 0x03056d8e, 0x03056c88, 0x03056ce4
SCS = 0xE000E000
VECTORS = (0x16, 0x19)


class Scs:
    """The system control space: registers read back what was written, and
    every access is recorded."""

    def __init__(self):
        self.regs = {}
        self.events = None

    def read(self, offset):
        value = self.regs.get(offset, 0)
        self.events.append(f'r {SCS + offset:#010x} {value:#010x}')
        return value

    def write(self, offset, value):
        self.regs[offset] = value
        self.events.append(f'w {SCS + offset:#010x} {value:#010x}')


def nvic(stock_class, image):
    scs = Scs()
    stock = stock_class(image, modules=(0, 1), devices={SCS: scs})
    scs.events = stock.events
    for function in (CLEAR, ENABLE):
        del stock.stubs[function]  # stock_oracle stubs them for key init
    lines = ['case priorities']
    stock.take()
    stock.call(PRIORITIES)
    lines += stock.take()
    for vector in VECTORS:
        for name, function in (('clear', CLEAR), ('enable', ENABLE), ('disable', DISABLE)):
            lines.append(f'case {name} {vector}')
            stock.call(function, vector)
            lines += stock.take()
    return lines


def record(stock_class, image):
    return {'nvic': nvic(stock_class, image)}
