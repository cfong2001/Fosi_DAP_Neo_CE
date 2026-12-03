"""Stock DP3_V137's clock switch for lossless playback, recorded under Unicorn
for stock_oracle.py.

clock_apply runs stock's clock solver 0x03066efc with only the FLAC
decoder's bit set (1 << 19, analysis/clock_table.md row 19), from the
reset clocks and an empty clock record, as at power-on. The solver sums
the rows asked for, raises the result to row 1's floor and caps it at
row 35, then its apply 0x03066c36 finds dividers and calls the PLL switch
0x03051bb4. The CRU is a model with write-enable halves and a PLL that
reports lock once powered; the GRF is plain memory.

Stubbed beyond stock_oracle.py's own stubs, because none of them is the
clock switch and boot has nothing for them to act on:
  0x03066b80  takes the scheduler lock, holds core 1 through the mailbox
              and pauses the DMA first
  0x03053e50  retimes the VOP for the new clock (the panel's; see
              stock_display.py)
  0x03060130  resumes each DMA channel afterwards
  0x03066662  releases the scheduler lock
  0x03060c18  sets stock's 10 ms SysTick period from the new clock

The fixture ends with `record` and the clock record the solver leaves at
0x030064e0, which stock_oracle.py seeds into every other recording.
"""

CRU = 0x40180000
PLL_CON1, PLL_CON2, MODE, CLKSEL0, CLKSEL1 = 0x04, 0x08, 0x10, 0x14, 0x18
LOCK, POWER_DOWN = 1 << 10, 1 << 14
# The TRM's reset words for what the switch reads and masks.
RESET = {0x00: 0x4064, PLL_CON1: 0x1042, PLL_CON2: 0x1, MODE: 0, CLKSEL0: 0x331, CLKSEL1: 0x100}
SOLVER, FLAC = 0x03066efc, 1 << 19
STUBS = (0x03066b80, 0x03053e50, 0x03060130, 0x03066662, 0x03060c18)
CLOCKS = 0x030064e0
# What the solver leaves in its clock record, in Hz: the PLL (+0x00, and
# again at +0x08 and +0x10, which the card clock takes as its source), the
# system core's stclk, hclk and fclk (+0x14 to +0x1c), core 1's
# (+0x20 to +0x28), pclk (+0x2c), and three copies of hclk.
RECORD = (1_440_000_000, 0, 1_440_000_000, 0, 1_440_000_000,
          205_714_285, 205_714_285, 205_714_285,
          480_000_000, 480_000_000, 480_000_000,
          51_428_571, 205_714_285, 205_714_285, 205_714_285)
SYSTEM_HZ, PCLK_HZ = RECORD[6], RECORD[11]


class Cru:
    """The CRU's clock registers: every word but PLL_CON2 takes its write
    enable from the high half, and PLL_CON1 shows lock unless powered down."""

    def __init__(self, events):
        self.regs = dict(RESET)
        self.events = events

    def read(self, offset):
        value = self.regs.get(offset, 0)
        if offset == PLL_CON1 and not value & POWER_DOWN:
            value |= LOCK
        self.events.append(f'r {CRU + offset:#010x} {value:#010x}')
        return value

    def write(self, offset, value):
        self.events.append(f'w {CRU + offset:#010x} {value:#010x}')
        if offset == PLL_CON2:
            self.regs[offset] = value
        else:
            mask = value >> 16
            self.regs[offset] = self.regs.get(offset, 0) & ~mask | value & mask


def seed(stock):
    """Puts the lossless clock record in place, as stock holds it while it
    plays a lossless file."""
    for index, hz in enumerate(RECORD):
        stock.word(CLOCKS + 4 * index, hz)


def clock_apply(stock_class, image):
    events = []
    stock = stock_class(image, modules=(0,), devices={CRU: Cru(events)}, clocks=False)
    stock.events = events
    stock.stubs.update({address: None for address in STUBS})
    stock.take()
    stock.call(SOLVER, FLAC, 0)
    lines = stock.take()
    record = tuple(stock.word(CLOCKS + 4 * index) for index in range(len(RECORD)))
    assert record == RECORD, f'stock left the clock record {record}'
    return lines + ['record ' + ' '.join(str(hz) for hz in record)]


def record(stock_class, image):
    return {'clock_apply': clock_apply(stock_class, image)}
