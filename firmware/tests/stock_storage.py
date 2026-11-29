"""Stock DP3_V137's storage driver, recorded under Unicorn for stock_oracle.py.

Stock's DW-MMC driver is interrupt driven: its command engine (0x0305e390)
waits on a flag word that the controller's interrupt routine (0x0305e128,
entered per channel at 0x0305e214 and 0x0305e218) sets, and that routine
also moves receive FIFO data. Here the microsecond delay 0x03064920 is the
only stub besides stock_oracle.py's: it records `u US` and, when the
controller model has an enabled interrupt pending, runs stock's interrupt
routine in its place, returning to the delay's caller as the hardware
interrupt would. Everything else is stock code: card init, clock setup,
pin mux, the command engine and the transfer methods.

The controller and card are tests/mmc_model.py. Register accesses to the
controller are recorded like any other MMIO access except FIFO data, which
the card's `block r LBA` lines stand for; `cmd N ARG` lines show each
command as the card sees it. A zeroed page at address 0 stands in for the
boot ROM, which stock reads through an unregistered drive's null object.

Fixtures:
  sd_init   drive 0 registration 0x03054274 (config init 0x0305f96e: clock
            gates, reset, CRU divider, SD pin mux, controller reset, FIFO
            and interrupt setup) then its probe 0x030542e0 (card init
            0x0305e9fa: SD identification, 4-bit bus, high speed)
  sd_read   the drive read 0x0305dd32(0, lba, count, buffer): one block,
            then eight from a multi-block read
  sd_remove the drive's remove method 0x030542a2: power off
  emmc_init device 3 init 0x0305ebe4: drive 1 registration with the 8-bit
            bus (eMMC pin mux), card init through stock's MMC branch
            (0x0305ed20: high speed, bus test, 8-bit bus), then the scan
            for the Rockchip ID block over two-block reads; the device here
            holds no ID block, so the scan reads all five places
"""
from unicorn.arm_const import UC_ARM_REG_R0

import mmc_model

DELAY_US = 0x03064920
ISR = {0x60020000: 0x0305e214, 0x60030000: 0x0305e218}
SD, EMMC = 0x60020000, 0x60030000
SD_REGISTER, SD_PROBE, SD_REMOVE = 0x03054274, 0x030542e0, 0x030542a2
DRIVE_READ = 0x0305dd32
SD_OBJECT = 0x03022874           # drive 0: +0x04 card type, +0x10 sector count
BUFFER = 0x03030000
SD_BLOCKS = 0x10000              # a 32 MiB card
CLOCKS = 0x030064e0              # stock clock record: +0x08 the system clock (syshclk)
SYSTEM_HZ = 96_000_000           # clock table row 3, boot and init (analysis/clock_table.md)
READS = ((0x1234, 1), (0x0800, 8))


def pattern(lba):
    """Block contents a test can recognise: the LBA, then a counter."""
    return lba.to_bytes(4, 'little') + bytes((lba + i) & 0xFF for i in range(508))


class Storage:
    """A stock_oracle.Stock with a DW-MMC model and a card on one channel."""

    def __init__(self, stock_class, image, base, card_class, blocks, total):
        self.events = []
        self.card = card_class(blocks, total, self.events)
        self.controller = mmc_model.Controller(base, self.card, self.events)
        self.stock = stock_class(image, modules=(0,), devices={base: self.controller})
        self.jump = stock_class.jump
        # An unregistered drive's table entry is 0, and stock's RCA check
        # (0x0305f36e) reads through it: address 0 is boot ROM on hardware.
        self.stock.uc.mem_map(0, 0x1000)
        # The card clock comes from the system clock once stock's +0x18
        # clock (24 MHz in stock_oracle.py) is 24 MHz or more (0x0305e8e4).
        self.stock.word(CLOCKS + 8, SYSTEM_HZ)
        self.stock.events = self.events
        self.isr = ISR[base]
        self.stock.stubs[DELAY_US] = self._delay_us

    def _delay_us(self):
        self.events.append(f'u {self.stock.uc.reg_read(UC_ARM_REG_R0)}')
        return self.jump(self.isr) if self.controller.interrupt_pending() else None

    def run(self, function, *args):
        self.stock.take()
        result = self.stock.call(function, *args)
        return result, self.stock.take()


def sd(stock_class, image):
    return Storage(stock_class, image, SD, mmc_model.SdCard, pattern, SD_BLOCKS)


DEVICE3_INIT = 0x0305ebe4
EMMC_OBJECT = 0x0302304c
EMMC_BLOCKS = 0x200000           # a 1 GiB device


def emmc(stock_class, image):
    return Storage(stock_class, image, EMMC, mmc_model.Emmc, lambda lba: bytes(512), EMMC_BLOCKS)


def record(stock_class, image):
    storage = sd(stock_class, image)
    _, init = storage.run(SD_REGISTER)
    result, probe = storage.run(SD_PROBE)
    assert result == 0, f'stock SD probe failed: {result:#x}'
    sectors = storage.stock.word(SD_OBJECT + 0x10)
    assert sectors == SD_BLOCKS, f'stock sized the card at {sectors} sectors'
    reads = []
    for lba, count in READS:
        reads.append(f'case {lba:#x} {count}')
        result, lines = storage.run(DRIVE_READ, 0, lba, count, BUFFER)
        assert result == 0, f'stock read of {count} at {lba:#x} failed: {result:#x}'
        data = bytes(storage.stock.uc.mem_read(BUFFER, 512 * count))
        assert data == b''.join(pattern(lba + i) for i in range(count)), 'stock read the wrong data'
        reads += lines
    _, remove = storage.run(SD_REMOVE)

    internal = emmc(stock_class, image)
    result, emmc_init = internal.run(DEVICE3_INIT)
    assert result == 0, f'stock device 3 init failed: {result:#x}'
    sectors = internal.stock.word(EMMC_OBJECT + 0x10)
    assert sectors == EMMC_BLOCKS, f'stock sized the eMMC at {sectors} sectors'
    return {'sd_init': init + probe, 'sd_read': reads, 'sd_remove': remove, 'emmc_init': emmc_init}
