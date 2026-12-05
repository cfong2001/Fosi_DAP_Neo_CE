"""Stock DP3_V137's USB controller bring-up, recorded under Unicorn for
stock_oracle.py.

The controller is a Synopsys DesignWare HS OTG core at 0x60080000 used as a
device (ref/analysis/usb_msc.md, "The controller"). Module 0 powers it up and
down; module 10, stock's USB device core, configures endpoints and moves
packets for the class modules 11 (audio) and 12 (mass storage).

Routines:
  usb_open       module 0 0x030669d8: clock gates 7 and 0x6A on, resets 1, 2
                 and 0 released, a 5 us wait, the PHY on (0x03052950 with 0:
                 GRF.UOC_CON2, UOC_CON1, USBPHY_CON6, UOC_CON1), 200 us, the
                 interrupt handler 0x03066919 set at vector 21 (IRQ 5),
                 10 ms, the PHY's settings (0x0305298e: USBPHY_CON2, CON1,
                 CON3, CON0), then the core's init 0x03067de0 with 0 (high
                 speed): soft disconnect, core reset, PHY clock gating off
                 after 10 ms, FIFO flushes, endpoint 0, the interrupt masks,
                 and connect
  usb_close      module 0 0x03066a4e: soft disconnect, the PHY off
                 (0x03052950 with 1), the vector cleared, resets 1, 2 and 0
                 held, gates 7 and 0x6A off
  usb_endpoints  module 10 0x0307d3d8, as module 12's SET_CONFIGURATION runs
                 it (0x0307f8a4, 0x0307f8b2): the bulk OUT endpoint from the
                 configuration descriptor at +0x1A, then the bulk IN one at
                 +0x12, for the full-speed (0x030373f4) and the high-speed
                 (0x03037418) configuration
  usb_ep0        module 10 0x0307d44a: a packet on endpoint 0 through the
                 shared transmit FIFO, for the zero-length status stage
                 (0x0307d78c) and an 18-byte device descriptor; and the
                 endpoint 0 stall 0x0307d71a for IN (1) and OUT (0)

Stubbed beyond stock_oracle.py's own stubs (the millisecond delay, logging):
  0x03064920  the microsecond busy wait, recorded as `u US`
  0x030664e8  sets a vector in stock's RAM vector table, recorded as
  0x03066538  `vector N handler` and `vector N cleared`
  0x0306672e  reads stock's millisecond count, which open keeps

The core is a model: every register reads back what was written, but
GRSTCTL reads its AHB-idle bit set and its reset and flush bits clear (the
operation done), and GNPTXSTS reads 8 free request slots and 128 free words,
the reset FIFO's. The system control space is stock_nvic.Scs, so the
interrupt line's enable and disable show (NVIC ISER0 and ICER0 bit 5).
"""
from unicorn.arm_const import UC_ARM_REG_R0, UC_ARM_REG_R1

import stock_nvic

USB = 0x60080000
GRSTCTL, GNPTXSTS = 0x10, 0x2C
AHB_IDLE, DONE_BITS = 1 << 31, 0x39
NPTX_FREE = 8 << 16 | 128
OPEN, CLOSE = 0x030669d8, 0x03066a4e
STATE = 0x03023cd0               # +1: 1 while the controller is up
# How many times the USB line is disabled (0x03066586 adds one, the enable
# 0x030665e0 takes one and sets the line's ISER bit at 0). Stock's
# 0x030665aa leaves it at 1; at 0 the enable stops in its trap at 0x03066608.
LINE_HOLDS = 0x03023962
DELAY_US, SET_VECTOR, CLEAR_VECTOR, NOW = 0x03064920, 0x030664e8, 0x03066538, 0x0306672e
ENDPOINT, EP0_WRITE, EP0_STALL = 0x0307d3d8, 0x0307d44a, 0x0307d71a
CONFIGS = (('full', 0x030373f4), ('high', 0x03037418))
DEVICE_DESCRIPTOR = 0x030374d4   # module 12's, 18 bytes
SCRATCH = 0x03030000             # an aligned copy of it, for the FIFO writes


class Core:
    """The DesignWare core's registers, recorded."""

    def __init__(self, events):
        self.regs = {}
        self.events = events

    def read(self, offset):
        value = self.regs.get(offset, 0)
        if offset == GRSTCTL:
            value = value & ~DONE_BITS | AHB_IDLE
        elif offset == GNPTXSTS:
            value = NPTX_FREE
        self.events.append(f'r {USB + offset:#010x} {value:#010x}')
        return value

    def write(self, offset, value):
        self.regs[offset] = value
        self.events.append(f'w {USB + offset:#010x} {value:#010x}')


class Fifo:
    """Endpoint 0's FIFO window: writes recorded, reads zero."""

    def __init__(self, events, base):
        self.events, self.base = events, base

    def read(self, offset):
        self.events.append(f'r {self.base + offset:#010x} 0x00000000')
        return 0

    def write(self, offset, value):
        self.events.append(f'w {self.base + offset:#010x} {value:#010x}')


def usb_stock(stock_class, image):
    scs = stock_nvic.Scs()
    events = []
    devices = {USB: Core(events), USB + 0x1000: Fifo(events, USB + 0x1000), stock_nvic.SCS: scs}
    stock = stock_class(image, modules=(0, 10, 12), devices=devices)
    stock.events = events
    scs.events = events
    stock.uc.mem_write(LINE_HOLDS, bytes([1]))

    def arg(reg):
        return stock.uc.reg_read(reg)

    stock.stubs.update({
        DELAY_US: lambda: events.append(f'u {arg(UC_ARM_REG_R0)}'),
        SET_VECTOR: lambda: events.append(f'vector {arg(UC_ARM_REG_R0)} {arg(UC_ARM_REG_R1):#010x}'),
        CLEAR_VECTOR: lambda: events.append(f'vector {arg(UC_ARM_REG_R0)} cleared'),
        NOW: lambda: 0,
    })
    return stock


def usb_open(stock_class, image):
    stock = usb_stock(stock_class, image)
    stock.take()
    stock.call(OPEN)
    lines = stock.take()
    assert stock.uc.mem_read(STATE + 1, 1)[0] == 1, 'open left the controller down'
    return lines


def usb_close(stock_class, image):
    stock = usb_stock(stock_class, image)
    stock.uc.mem_write(STATE + 1, bytes([1]))
    stock.take()
    stock.call(CLOSE)
    return stock.take()


def usb_endpoints(stock_class, image):
    lines = []
    for speed, config in CONFIGS:
        stock = usb_stock(stock_class, image)
        out_ep, in_ep = (stock.uc.mem_read(config + at + 2, 1)[0] for at in (0x1A, 0x12))
        lines.append(f'case {speed}')
        stock.take()
        stock.call(ENDPOINT, out_ep, config + 0x1A)
        stock.call(ENDPOINT, in_ep, config + 0x12)
        lines += stock.take()
    return lines


def usb_ep0(stock_class, image):
    stock = usb_stock(stock_class, image)
    descriptor = bytes(stock.uc.mem_read(DEVICE_DESCRIPTOR, 18))
    assert descriptor[:2] == b'\x12\x01', 'module 12 device descriptor'
    stock.uc.mem_write(SCRATCH, descriptor)
    lines = ['case status']
    stock.take()
    stock.call(EP0_WRITE, 0, 0)
    lines += stock.take()
    lines.append('case device ' + descriptor.hex())
    stock.call(EP0_WRITE, len(descriptor), SCRATCH)
    lines += stock.take()
    for direction, name in ((1, 'in'), (0, 'out')):
        lines.append(f'case stall {name}')
        stock.call(EP0_STALL, direction)
        lines += stock.take()
    return lines


def record(stock_class, image):
    return {
        'usb_open': usb_open(stock_class, image),
        'usb_close': usb_close(stock_class, image),
        'usb_endpoints': usb_endpoints(stock_class, image),
        'usb_ep0': usb_ep0(stock_class, image),
    }
