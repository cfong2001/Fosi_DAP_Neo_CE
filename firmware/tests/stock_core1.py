"""Stock DP3_V137's core-1 start and mailbox, recorded under Unicorn for
stock_oracle.py.

core1_start runs stock's reset-and-start routine 0x0306cb2c for the FLAC
decoder, module 76 (ref/analysis/core1_loader_protocol.md section 3). Its
segment loader 0x03067870 is stubbed and recorded as `load MODULE FLAGS`:
the storage reads behind it are crates/hal's storage driver, checked by
stock_storage.py. The watchdog kick 0x030611e0 and the service poll
0x030531f6 in its wait loop are stubbed too; this firmware never starts the
watchdog. Core 1 is modelled only by its READY doorbell: once the routine
releases reset line 0x32, the next microsecond delay runs stock's mailbox
channel-0 receiver 0x0306cb8e in its place, as the mailbox interrupt would,
with B2A channel 0 holding command 1. The receiver acks and reads the
command, sets stock's ready word 0x03004138, and the routine returns.

core1_mailbox calls stock's unit-0 mailbox primitives directly: send a
command and a data word on A2B channel 0 (0x0306d0d8, 0x0306d0ac), ack B2A
channel 0 (0x0306cf90) and read its command and data (0x0306cfa0,
0x0306cfcc).
"""
from unicorn.arm_const import UC_ARM_REG_R0, UC_ARM_REG_R1

START = 0x0306cb2c
LOADER = 0x03067870
DELAY_US = 0x03064920
WATCHDOG_KICK, SERVICE_POLL = 0x030611e0, 0x030531f6
RECEIVER = 0x0306cb8e
READY_WORD = 0x03004138
FLAC_MODULE = 76
SOFTRST3, RELEASE = 0x401800cc, 0x00040000
MBOX = 0x40110000
B2A_CMD0, B2A_DAT0, B2A_STATUS = MBOX + 0x30, MBOX + 0x34, MBOX + 0x2c
SEND_CMD, SEND_DATA, ACK, READ_CMD, READ_DATA = 0x0306d0d8, 0x0306d0ac, 0x0306cf90, 0x0306cfa0, 0x0306cfcc
HIGHRAM = (0x01000000, 0x00060000)


def core1_start(stock):
    stock.uc.mem_map(*HIGHRAM)
    state = {'rung': False}
    released = f'w {SOFTRST3:#010x} {RELEASE:#010x}'

    def load():
        regs = stock.uc.reg_read
        stock.events.append(f'load {regs(UC_ARM_REG_R0)} {regs(UC_ARM_REG_R1)}')

    def delay_us():
        stock.events.append(f'u {stock.uc.reg_read(UC_ARM_REG_R0)}')
        if released in stock.events and not state['rung']:
            state['rung'] = True
            stock.word(B2A_CMD0, 1)
            stock.word(B2A_DAT0, 0)
            stock.word(B2A_STATUS, 1)
            return stock.jump(RECEIVER)
        return None

    stock.stubs.update({LOADER: load, DELAY_US: delay_us, WATCHDOG_KICK: None, SERVICE_POLL: None})
    stock.word(READY_WORD, 0xFFFFFFFF)
    stock.take()
    stock.call(START, FLAC_MODULE)
    assert state['rung'] and stock.word(READY_WORD) == 1, 'stock did not see the READY doorbell'
    return stock.take() + [f'ready {stock.word(READY_WORD)}']


def core1_mailbox(stock):
    lines = []
    for name, function, args in (('send 1 7', SEND_CMD, (1, 0, 0)), (None, SEND_DATA, (7, 0, 0)),
                                 ('ack', ACK, (0, 1)), ('read', READ_CMD, (0, 0)),
                                 (None, READ_DATA, (0, 0))):
        if name:
            lines.append(f'case {name}')
        stock.word(B2A_CMD0, 2)
        stock.word(B2A_DAT0, 0x01021000)
        stock.take()
        stock.call(function, *args)
        lines += stock.take()
    return lines


def record(stock_class, image):
    return {'core1_start': core1_start(stock_class(image)),
            'core1_mailbox': core1_mailbox(stock_class(image))}
