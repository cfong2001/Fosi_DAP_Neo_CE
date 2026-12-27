"""Stock DP3_V137's display path through the VOP, recorded under Unicorn for
stock_oracle.py. ref/analysis/vop_display.md reads these fixtures.

The Neo's panel driver is module 4, reached through the LCD driver table in
the firmware header (file offset 0xdf4: WriteRAM_Prepare, Init, SendData,
SetWindow, Clear, DMATranfer, Standby, WakeUp, ...). Its routines drive the
VOP through module 0's register helpers (0x0306d108..0x0306d2fc). Module 3,
which loads at the same address and which the Neo's table never points at,
is stock's only VOP DMA path; it is recorded as evidence of the channel,
request line and control word stock pairs with the VOP. No stubs beyond
stock_oracle.py's, except module 3's completion wait (0x03055b70), which
sets the done flag the DMA callback would.

Fixtures:
  vop_timing      0x03053e50(core Hz), which stock's clock switch 0x03051c4c
                  calls after every frequency change, at five core clocks
                  and the lossless profile's 205,714,285 Hz
  lcd_window      module 4 SetWindow 0x0307c832(x0, y0, x1, y1)
  lcd_draw        module 4 DMATranfer 0x0307c8e8(x0, y0, x1, y1, pixels): a
                  4 x 3 rectangle from RAM, the CPU writing each pixel
  lcd_standby     module 4 Standby 0x0307c7b8 and WakeUp 0x0307c7e0
  vop_dma         DmaStart 0x0305ff74(0, pixels, VOP.DATA, words, 0x0306e1a4, 0),
                  stock's VOP channel config in its no-callback form
  lcd_dma_module3 module 3 DMATranfer 0x0307c7b8(x0, y0, x1, y1, pixels), with
                  module 0's ST7735 SetWindow 0x0306d77e and the callback form
"""
CLOCK_HZ = (24_000_000, 48_000_000, 96_000_000, 150_000_000, 200_000_000, 205_714_285)
VOP_TIMING = 0x03053e50
SET_WINDOW, DRAW, STANDBY, WAKE = 0x0307c832, 0x0307c8e8, 0x0307c7b8, 0x0307c7e0
DMA_START, VOP_DMA_CONFIG, VOP_DATA = 0x0305ff74, 0x0306e1a4, 0x6007002c
MODULE3_DRAW, MODULE3_WAIT, DONE_FLAG = 0x0307c7b8, 0x03055b70, 0x030247c0
PIXELS = 0x03010000
RECT = (2, 5, 5, 7)              # x0, y0, x1, y1: 4 x 3


def pixels(stock, count):
    stock.uc.mem_write(PIXELS, b''.join((0xF800 + 0x0841 * i & 0xFFFF).to_bytes(2, 'little')
                                        for i in range(count)))


def vop_timing(stock):
    lines = []
    for hz in CLOCK_HZ:
        stock.take()
        stock.call(VOP_TIMING, hz)
        lines += [f'case {hz}'] + stock.take()
    return lines


def lcd_window(stock):
    lines = []
    for rect in ((0, 0, 239, 319), (16, 40, 223, 63)):
        stock.take()
        stock.call(SET_WINDOW, *rect)
        lines += ['case ' + ' '.join(map(str, rect))] + stock.take()
    return lines


def lcd_draw(stock):
    x0, y0, x1, y1 = RECT
    pixels(stock, (x1 - x0 + 1) * (y1 - y0 + 1))
    stock.take()
    stock.call(DRAW, *RECT, stack=(PIXELS,))
    return [f'case {x0} {y0} {x1} {y1} {PIXELS:#010x}'] + stock.take()


def lcd_standby(stock):
    lines = []
    for name, function in (('standby', STANDBY), ('wake', WAKE)):
        stock.take()
        stock.call(function)
        lines += [f'case {name}'] + stock.take()
    return lines


def vop_dma(stock_class, image):
    lines = []
    for words in (1920, 120):
        stock = stock_class(image, modules=(0,))
        stock.take()
        stock.call(DMA_START, 0, PIXELS, VOP_DATA, words, stack=(VOP_DMA_CONFIG, 0))
        lines += [f'case start 0 {PIXELS:#010x} {words}'] + stock.take()
    return lines


def lcd_dma_module3(stock_class, image):
    stock = stock_class(image, modules=(0, 3))
    stock.stubs[MODULE3_WAIT] = lambda: stock.uc.mem_write(DONE_FLAG, b'\x01\x00')
    x0, y0, x1, y1 = RECT
    pixels(stock, (x1 - x0 + 1) * (y1 - y0 + 1))
    stock.take()
    stock.call(MODULE3_DRAW, *RECT, stack=(PIXELS,))
    return [f'case {x0} {y0} {x1} {y1} {PIXELS:#010x}'] + stock.take()


def record(stock_class, image):
    return {
        'vop_timing': vop_timing(stock_class(image, modules=(0,))),
        'lcd_window': lcd_window(stock_class(image)),
        'lcd_draw': lcd_draw(stock_class(image)),
        'lcd_standby': lcd_standby(stock_class(image)),
        'vop_dma': vop_dma(stock_class, image),
        'lcd_dma_module3': lcd_dma_module3(stock_class, image),
    }
