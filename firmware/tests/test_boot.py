"""Boot a packed image under Unicorn the way stock module 1 starts module 0.

tests/machine.py is the emulated player: core 0 loaded as module 1 loads
it, every access checked against the declared regions and the rows of
crates/hal-regs/registers.txt, and the devices modelled as far as the image
needs. tests/test_play.py adds core 1 and checks playback; this test runs
core 0 alone, with the packed image on the eMMC.

The run checks, in order: .bss is cleared before the first register access,
the power hold goes high before any panel byte, the panel receives stock's
init bytes (crates/hal/tests/stock/lcd_init.txt) and then a full screen,
the backlight PWM starts, and the thread idles at one wfi without
drawing, interrupts on, on its own stack (PSP, the 16 KiB below the data
segment) while the handlers run on theirs (MSP, in .bss). The image finds its core-1 programs in the package on the eMMC
(the title row) and holds core 1 in reset. Then it turns the wheel and
expects the volume redrawn every second edge, and not on a bounce.

A microSD card sits in the slot: tests/mmc_model.py's DW-MMC controller and
SD card, serving a crates/fs/tests/images volume. The image must list its
root directory into the RAM buffer tagged NEOLIST1 exactly as the volume's
manifest from the host tools has it; taken out, the card is powered off
and the listing cleared; put back, it is listed again. A run with an empty
slot must reach the main loop without sending the card a command.

It keeps the power key down from power-on without switching off, and
finally holds it for the long press and expects the backlight off, the
panel asleep and, once the key is up, the power hold low.

Before booting, it re-records stock's routines with tests/stock_oracle.py
and fails if the fixtures the Rust oracle tests read have drifted.

A second run starts from a hostile SP inside HIGH_RAM, where module 1 runs,
to show the reset path takes its own stack instead of trusting the loader's.

NEO_PANEL_C6=0x00 in the environment expects that byte in place of stock's
0x11 after command C6, here and in every test that boots through boot():
the one thing release/test-119hz's image sends that stock does not.

Usage: python3 firmware/tests/test_boot.py [image]  (default firmware/out/neo.img)
"""
import os
import struct
import sys
from pathlib import Path

from unicorn.arm_const import (UC_ARM_REG_BASEPRI, UC_ARM_REG_CONTROL, UC_ARM_REG_MSP,
                               UC_ARM_REG_PRIMASK, UC_ARM_REG_SP)

FIRMWARE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(FIRMWARE / 'tests'))
from machine import (CORE1_HOLD, ENTRY_VECTOR, GPIO2_DR, HIGH_RAM, OVERLAY_WINDOW, POWER_HOLD,  # noqa: E402
                     POWER_KEY, OK_KEY, REGISTERS, SOFTRST3, STACK, SYST_CSR, VTOR, WHEEL_A, WHEEL_B, CODE_BASE, Board)
from stock_oracle import FIXTURES, stale_fixtures  # noqa: E402
import machine  # noqa: E402
import mmc_model  # noqa: E402

PANEL_C6 = int(os.environ.get('NEO_PANEL_C6', '0x11'), 16)
VOLUME = 'fat32_mbr'
IMAGES = FIRMWARE / 'crates' / 'fs' / 'tests' / 'images'
LISTING_MAGIC = b'NEOLIST1'
INSERTION_LAPS = 300
PIXELS = 240 * 320
BOOT_LIMIT = 40_000_000
REDRAW_LIMIT = 20_000_000
CARD_LIMIT = 20_000_000
SETTLE_LAPS = 50
POWER_OFF_HOLD_MS = 2000
UP_LIMIT_MS = 20_000
UP_SETTLE_MS = 150
SCREEN_OFF_MS = 30_000      # the settings' default (neo_playback::settings)
GLIDE_MS, FRAME_MS = 90, 16  # neo_ui::ui
FADE_MS = 150               # neo_hal::backlight::FADE_MS
# A pass while the library comes up may hold the EQ design of the first
# track (test_play's 31 bands take tens of millions of instructions in one
# pass), which the card's timing can move out of the boot's budget.
UP_LAP_LIMIT = 400_000_000


def stock_panel_bytes():
    """The bytes stock's panel init sends through its VOP, in order, with
    PANEL_C6 for its refresh."""
    out = []
    for line in (FIXTURES / 'lcd_init.txt').read_text().splitlines():
        cols = line.split()
        if cols[:1] == ['w'] and int(cols[1], 16) in (0x60070028, 0x6007002C):
            out.append(('c' if int(cols[1], 16) == 0x60070028 else 'd', int(cols[2], 16) & 0xFF))
    refresh = out.index(('c', 0xC6)) + 1
    assert out[refresh] == ('d', 0x11), "stock's own refresh"
    out[refresh] = ('d', PANEL_C6)
    return out


def stock_i2c_lines(name, case=None):
    """The I2C transfers of a stock fixture, or of one of its cases."""
    lines, current = [], None
    for line in (FIXTURES / f'{name}.txt').read_text().splitlines():
        if line.startswith('case '):
            current = line[5:]
        elif line.startswith('i2c ') and (case is None or current == case):
            lines.append(line)
    return lines


def volume_card(volume):
    return mmc_model.sparse((IMAGES / f'{volume}.sparse').read_bytes()) if volume else None


def boot(raw, initial_sp=None, volume=VOLUME, card=None, core1=False, watch=(0, 0), retained=None):
    board = Board(raw, card=card or volume_card(volume), core1=core1, retained=retained)
    board.watch = watch
    # Power key down (it was pressed to switch on), OK up, wheel at rest.
    board.pins = {POWER_KEY: 1, OK_KEY: 1, WHEEL_A: 0, WHEEL_B: 0}
    # With core 1, playback (and its EQ, in the handlers) starts before the
    # thread's first wfi, and its instructions count.
    steps = board.start(initial_sp, BOOT_LIMIT * (4 if core1 else 1))

    address, cleared = board.first_register
    assert cleared, f'.bss still holds stale bytes at the first register access ({address:#x})'
    assert bytes(board.uc.mem_read(ENTRY_VECTOR, 8)) == board.entry, 'entry vector was overwritten'
    regs = board.uc.reg_read
    assert regs(UC_ARM_REG_PRIMASK) == 0 and regs(UC_ARM_REG_BASEPRI) == 0, \
        'interrupts are masked at idle'
    assert regs(UC_ARM_REG_CONTROL) & 2, 'the thread is not on PSP'
    assert STACK[0] <= regs(UC_ARM_REG_SP) <= STACK[1], 'the thread\'s SP is outside the stack region'
    assert board.bss[0] <= regs(UC_ARM_REG_MSP) <= board.bss[1], 'the handlers\' stack is outside .bss'
    assert board.word(VTOR) == CODE_BASE, f'VTOR is {board.word(VTOR):#x}, not {CODE_BASE:#x}'
    assert board.word(SYST_CSR) & 0x7 == 0x7, 'SysTick is not ticking with its wake-up enabled'
    assert board.gpio2_writes[0] >> POWER_HOLD & 1 and board.panel_at_hold == 0, \
        'the first GPIO2 write must raise the power hold, before any panel byte'

    init = stock_panel_bytes()
    assert len(init) > 60 and board.panel[:len(init)] == init, 'panel init bytes differ from stock'
    pixel_bytes = sum(1 for kind, _ in board.panel[len(init):] if kind == 'd')
    assert pixel_bytes >= 2 * PIXELS, f'the screen got {pixel_bytes} data bytes, under one frame'
    assert board.pwm_ctrl[-1] == 0x00010003, 'backlight PWM did not start'
    board.up_ms = wait_up(board)
    return board, steps, len(init)


def library_how(board):
    """How the library came up: 0 not yet, 1 loaded from /NEOCE.IDX, 2
    built and written there, 3 built in RAM (library.rs, Listing)."""
    bss = bytes(board.uc.mem_read(board.bss[0], board.bss[1] - board.bss[0]))
    at = bss.find(LISTING_MAGIC)
    state = struct.unpack_from('<I', bss, at + 8)[0]
    return state, struct.unpack_from('<I', bss, at + 24 + 4096 + 20)[0]


def library_check(board):
    """The census's verdict on a loaded index (0 not yet or not loaded, 1
    it agreed, 2 it disagreed and the index was rebuilt) and the
    milliseconds the volume mounted, the library came up and the census
    ended (library.rs, Listing)."""
    bss = bytes(board.uc.mem_read(board.bss[0], board.bss[1] - board.bss[0]))
    at = bss.find(LISTING_MAGIC)
    return struct.unpack_from('<4I', bss, at + 24 + 4096 + 24)


def wait_up(board, limit_ms=UP_LIMIT_MS):
    """Runs the machine a millisecond at a time until a listed card's
    library is up (it comes up in slices after the first pass): the
    milliseconds it took, 0 without a listed card."""
    start = board.ms
    while True:
        state, how = library_how(board)
        if state != 1 or how:
            break
        assert board.ms - start < limit_ms, f'the library is not up within {limit_ms} ms'
        board.tick()
        board.lap(UP_LAP_LIMIT)
    took = board.ms - start
    # The play order takes over from a resumed track once its decoder has
    # opened it, and the interface then decodes the track's cover in one
    # go: as the old image did in its first pass.
    for _ in range(UP_SETTLE_MS if state == 1 else 0):
        board.tick()
        board.lap(UP_LAP_LIMIT)
    return took


def settle(board):
    """Laps until a pass of the main loop draws nothing."""
    for laps in range(SETTLE_LAPS):
        sent = len(board.panel)
        board.lap(REDRAW_LIMIT)
        if len(board.panel) == sent:
            return laps
    raise AssertionError(f'the screen still changes after {SETTLE_LAPS} passes')


def idle_laps(board, count):
    idle, sent = board.stop_at, len(board.panel)
    for _ in range(count):
        board.lap(REDRAW_LIMIT)
        assert board.stop_at == idle, f'idle loop left wfi {idle:#x} for {board.stop_at:#x}'
    assert len(board.panel) == sent, 'the idle loop drew without any input'


def drawn_after(board, limit=REDRAW_LIMIT, **pins):
    """Sets pad levels, runs one pass of the main loop and returns the bytes it drew."""
    names = {'WHEEL_A': WHEEL_A, 'WHEEL_B': WHEEL_B, 'OK_KEY': OK_KEY, 'POWER_KEY': POWER_KEY}
    board.pins.update({names[name]: level for name, level in pins.items()})
    sent = len(board.panel)
    board.lap(limit)
    return len(board.panel) - sent


def check_inputs(board):
    # From rest (A, B) = (0, 0), a rising quadrature cycle: every second
    # phase change completes a detent (crates/hal keys::Detents), and a
    # bounce back across the edge just counted gives nothing.
    phases = ((0, 1), (1, 1), (1, 0), (0, 0), (1, 0), (0, 0))
    drawn = [drawn_after(board, WHEEL_A=a, WHEEL_B=b) for a, b in phases]
    assert drawn[0] == 0 and drawn[1] > 0 and drawn[2] == 0 and drawn[3] > 0 \
        and drawn[4:] == [0, 0], f'wheel steps did not redraw the count where expected: {drawn}'
    # The selection glides to its row; then nothing moves.
    end = board.ms + GLIDE_MS + 2 * FRAME_MS
    while board.ms < end:
        board.lap(REDRAW_LIMIT)
    idle_laps(board, 3 * FRAME_MS)


def manifest_root(volume):
    """The root entries tools/gen_images.py put on a volume, as the listing
    writes them: `D name` or `F name size`."""
    lines = []
    for line in (IMAGES / f'{volume}.txt').read_text().splitlines():
        cols = line.split()
        if cols[0] not in ('D', 'F'):
            continue
        path = bytes.fromhex(cols[1]).decode()
        if path.count('/') == 1:
            lines.append(f'D {path[1:]}' if cols[0] == 'D' else f'F {path[1:]} {cols[2]}')
    return sorted(lines)


def listing(board):
    """The listing buffer: (state, code, entry lines)."""
    bss = bytes(board.uc.mem_read(board.bss[0], board.bss[1] - board.bss[0]))
    at = bss.find(LISTING_MAGIC)
    assert at >= 0 and at % 4 == 0, 'no listing buffer in .bss'
    state, code, length, entries = struct.unpack_from('<4I', bss, at + 8)
    text = bss[at + 24:at + 24 + length].decode()
    lines = text.splitlines()
    assert len(lines) == entries, f'listing has {len(lines)} lines for {entries} entries'
    return state, code, lines


def check_storage(board):
    state, code, lines = listing(board)
    assert (state, code) == (1, 0), f'card not listed: state {state}, code {code:#x}'
    want = manifest_root(VOLUME)
    assert sorted(lines) == want, f'root listing differs from the manifest:\n{lines}\n{want}'
    commands = [e for e in board.sd_events if e.startswith('cmd ')]
    assert board.sd.card.width == 4 and board.sd.card.high_speed, 'card left at 1 bit or default speed'
    blocks = sum(1 for e in board.sd_events if e.startswith('block r'))

    board.card_in = False
    board.lap(CARD_LIMIT)
    assert listing(board)[:2] == (0, 0) and board.sd.regs.get(mmc_model.PWREN) == 0, \
        'removed card not powered off and cleared'
    sent = len(board.sd_events)
    board.card_in = True
    for laps in range(1, INSERTION_LAPS + 1):
        board.lap(CARD_LIMIT)
        if listing(board)[0] == 1:
            break
    again = listing(board)
    # The image wrote /NEOCE.IDX into the root meanwhile.
    index = [line for line in again[2] if line.startswith('F NEOCE.IDX ')]
    assert len(index) == 1, f'no /NEOCE.IDX after the build: {again[2]}'
    assert again[:2] == (1, 0) and [line for line in again[2] if line not in index] == lines, \
        'reinserted card not listed again'
    assert any(e == 'cmd 0 0x00000000' for e in board.sd_events[sent:]), 'reinserted card not reset'
    writes = sorted({int(e.split()[2]) for e in board.sd_events if e.startswith('block w')})
    assert writes and library_how(board)[1] != 3, 'the library was not built into /NEOCE.IDX'
    return len(lines), len(commands), blocks, laps


def check_power_off(board):
    # The power key has been down since power-on: holding it on must not switch off.
    for _ in range(POWER_OFF_HOLD_MS + 500):
        board.lap(REDRAW_LIMIT)
    assert board.pwm_ctrl[-1] & 1, 'switched off on the power-on press'
    # Let go long enough to count (keys::DEBOUNCE_SAMPLES, 3 ms).
    for _ in range(5):
        drawn_after(board, POWER_KEY=0)
    pressed = board.ms
    drawn_after(board, POWER_KEY=1)
    sent = len(board.panel)
    while board.ms - pressed < POWER_OFF_HOLD_MS + 50:
        board.lap(REDRAW_LIMIT)
        if board.pwm_ctrl[-1] & 1 == 0:
            break
    held = board.ms - pressed
    assert board.pwm_ctrl[-1] & 1 == 0, 'backlight still on after the long press'
    assert held >= POWER_OFF_HOLD_MS, f'switched off after a {held} ms hold, not {POWER_OFF_HOLD_MS}'
    assert ('c', 0x28) in board.panel[sent:] and ('c', 0x10) in board.panel[sent:], 'panel not put to sleep'
    for _ in range(100):
        board.lap(REDRAW_LIMIT)
    assert board.word(GPIO2_DR) >> POWER_HOLD & 1, 'power hold dropped while the key is still down'
    board.pins[POWER_KEY] = 0
    for _ in range(100):
        board.lap(REDRAW_LIMIT)
    assert not board.word(GPIO2_DR) >> POWER_HOLD & 1, 'power hold still high after release'
    return held


def battery_reading(mv):
    """The SARADC channel 0 reading for a cell at `mv` (crates/hal/src/battery.rs)."""
    return -(-(mv << 10) // 5000)


def laps_until_off(board, limit_ms):
    start = board.ms
    while board.ms - start < limit_ms and board.word(GPIO2_DR) >> POWER_HOLD & 1:
        board.lap(REDRAW_LIMIT)
    return board.ms - start


def check_battery(raw):
    """A plausible cell draws the gauge; a low one on USB stays on; off USB
    it saves and switches off within the gauge's window."""
    board, _, _ = boot(raw)
    settle(board)
    board.pins[POWER_KEY] = 0
    sent = len(board.panel)
    board.battery = battery_reading(3900)
    for _ in range(300):
        board.lap(REDRAW_LIMIT)
    assert len(board.panel) > sent, 'a plausible cell did not draw the battery'
    board.usb_power = True
    board.battery = battery_reading(3200)
    on_usb = laps_until_off(board, 15_000)
    assert board.word(GPIO2_DR) >> POWER_HOLD & 1, f'switched off on USB after {on_usb} ms'
    board.usb_power = False
    off_usb = laps_until_off(board, 15_000)
    assert not board.word(GPIO2_DR) >> POWER_HOLD & 1, 'a low cell off USB did not switch off'
    assert board.pwm_ctrl[-1] & 1 == 0, 'backlight on after the low-battery switch-off'
    return off_usb


def check_update_overlay(board, raw):
    """At boot the update path runs as an overlay, and others follow it (the
    boot overlay, the card's, the screens'): the window holds one of
    them, byte for byte as module 39 stores it."""
    sys.path.insert(0, str(FIRMWARE / 'tools'))
    from rknano_image import Image
    import overlays
    start, _ = overlays.region(Image(raw))
    count = struct.unpack_from('<I', raw, start + 20)[0]
    held, sizes = None, {}
    for k in range(count):
        entry = raw[start + overlays.HEADER + overlays.ENTRY * k:][:overlays.ENTRY]
        name = entry[:overlays.NAME].rstrip(b'\0').decode()
        offset, size, _ = struct.unpack_from('<III', entry, overlays.NAME)
        sizes[name] = size
        if bytes(board.uc.mem_read(OVERLAY_WINDOW[0], size)) == raw[start + offset:start + offset + size]:
            held = name
    assert 'update' in sizes, 'the image has no update overlay'
    assert held in sizes, 'the window holds no overlay of the directory'
    return held, sizes[held]


def boot_times(board):
    """Emulated ms from reset to the first full frame the interface sent
    (the DMA runs after the init's black fill, a screen's worth of words),
    and to the backlight's fade-in starting and reaching its level."""
    words, frame_ms = 0, None
    for (_, _, _, run), ms in zip(board.vop_runs, board.vop_run_ms):
        words += run
        if 2 * words >= PIXELS:
            frame_ms = ms + 1   # the run's own transfer ends within the next ms
            break
    duties = board.pwm_duty
    dark = duties[0][1]
    fade = [(ms, duty) for ms, duty in duties[1:]]
    assert fade and fade[0][1] < dark, 'the backlight never faded in'
    lit = next(ms for ms, duty in fade if duty == fade[-1][1])
    return frame_ms, fade[0][0], lit


def changes(lit):
    """The (ms, share lit) of the writes that change the light: a change of
    clock profile writes the duty again for the new PWM period (unit 4p),
    and those writes are left out."""
    out, period = [], None
    for ms, share, now in lit:
        if not (out and now != period and abs(share - out[-1][1]) < 1e-3):
            out.append((ms, share))
        period = now
    return out


def check_screen_off(raw):
    """Idle for the default 30 s screen-off: 5 s before it the light fades
    to 30 % of its level, then to dark; OK brings the set level back. Each
    fade lasts about 150 ms and writes PWM0.DUTY alone."""
    board, _, _ = boot(raw)
    settle(board)
    board.pins[POWER_KEY] = 0
    for _ in range(300):
        board.lap(REDRAW_LIMIT)
    ctrl, writes = len(board.pwm_ctrl), len(board.pwm_lit)
    level = board.pwm_lit[-1][1]
    start = board.ms
    while board.ms - start < SCREEN_OFF_MS + 1000:
        board.lap(REDRAW_LIMIT)
    idle = changes(board.pwm_lit[writes - 1:])[1:]
    assert idle and idle[-1][1] == 0, f'the screen did not go dark: {idle[-3:]}'
    dim_from = idle[0][0]
    dim = [share for ms, share in idle if ms <= dim_from + FADE_MS + 5][-1]
    dark_from = next(ms for ms, share in idle if share < dim - 0.001)
    dark_at = next(ms for ms, share in idle if share == 0)
    share = dim / level
    assert abs(share - 0.30) < 0.01, f'the dim stage is {share:.3f} of the level'
    assert 4990 <= dark_from - dim_from <= 5010, f'dimmed {dark_from - dim_from} ms before dark'
    assert FADE_MS - 5 <= dark_at - dark_from <= FADE_MS + 5, f'faded out in {dark_at - dark_from} ms'
    writes = len(board.pwm_lit)
    board.pins[OK_KEY] = 0
    for _ in range(20):
        board.lap(REDRAW_LIMIT)
    board.pins[OK_KEY] = 1
    for _ in range(300):
        board.lap(REDRAW_LIMIT)
    wake = changes(board.pwm_lit[writes - 1:])[1:]
    assert wake and abs(wake[-1][1] - level) < 0.002, f'OK did not bring the level back: {wake[-3:]}'
    back = next(ms for ms, share in wake if abs(share - level) < 0.002) - wake[0][0]
    assert len(board.pwm_ctrl) == ctrl, 'the PWM was restarted, not only its duty written'
    return share, dark_from - dim_from, dark_at - dark_from, back


def stock_gates():
    """The ten clock gate words stock writes at boot: module 1 sets r0 to
    CRU_CLKGATE0 and from 0x0307d442 loads r1 and stores it, ten times."""
    from capstone import CS_ARCH_ARM, CS_MODE_MCLASS, CS_MODE_THUMB, Cs
    from rknano_image import Image

    raw = (FIRMWARE / 'ref/DP3_V137.img').read_bytes()
    start, size = (image := Image(raw)).module_region(1, 'code')
    base = image.modules[1]['code_exec']
    code, words, r1 = raw[start:start + size], [], None
    for op in Cs(CS_ARCH_ARM, CS_MODE_THUMB + CS_MODE_MCLASS).disasm(code[0x0307d442 - base:], 0x0307d442):
        if op.mnemonic == 'str':
            words.append(r1)
        elif '[pc' in op.op_str:
            at = (op.address + 4 & ~3) + int(op.op_str.split('#')[1].rstrip(']'), 0) - base
            r1 = int.from_bytes(code[at:at + 4], 'little')
        else:
            value = int(op.op_str.split('#')[1], 0)
            r1 = ~value & 0xFFFFFFFF if op.mnemonic.startswith('mvn') else value
        if len(words) == 10:
            return words


def check_gates(board):
    """The clocks stock stops at boot are off, but for core 1's group and
    what a driver of ours has started. (The board fails any access to a
    block whose clock is off.)"""
    def off(words):
        return {16 * n + bit for n, word in enumerate(words) for bit in range(16) if word >> bit & 1}

    stock = off(word & word >> 16 for word in stock_gates())
    ours = off(board.word(machine.CLKGATE0 + 4 * n) for n in range(10))
    running = {line for lines in machine.GATES.values() for line in lines} | {0x18, 0x19}
    running |= {*machine.CORE1_GATES, *machine.USB_GATES, *machine.I2S_GATES}
    assert ours <= stock, f'clocks off that stock leaves on: {sorted(map(hex, ours - stock))}'
    left = stock - ours - running
    assert not left, f'clocks left on that nothing uses: {sorted(map(hex, left))}'
    return len(ours)


def check_core1_held(board):
    assert board.word(SOFTRST3) == CORE1_HOLD, 'core 1 is not held in reset at idle'


def main():
    path = Path(sys.argv[1]) if len(sys.argv) > 1 else FIRMWARE / 'out' / 'neo.img'
    raw = path.read_bytes()
    stale = stale_fixtures()
    assert not stale, f'stock fixtures differ from stock_oracle.py\'s recording: {stale}'
    print('stock fixtures: re-recorded from DP3_V137.img and unchanged')
    board, steps, _ = boot(raw, HIGH_RAM[1])
    print(f'hostile SP in HIGH_RAM: main loop wfi at {board.stop_at:#010x} after {steps} instructions')

    board, steps, _ = boot(raw, volume=None)
    state, _, lines = listing(board)
    assert (state, lines) == (0, []) and not board.sd_events, 'an empty slot was listed or sent a command'
    print(f'empty slot: main loop wfi at {board.stop_at:#010x} after {steps} instructions, no card command')

    board, steps, init = boot(raw)
    print(f'entry-vector SP: main loop wfi at {board.stop_at:#010x} after {steps} instructions '
          f'(bound {BOOT_LIMIT}); .bss cleared first; power hold high before the first panel byte')
    print(f'panel: stock init ({init} bytes) then {len(board.panel) - init} screen bytes; '
          f'backlight PWM CTRL {board.pwm_ctrl[-1]:#x}')
    frame_ms, fade_ms, lit_ms = boot_times(board)
    print(f'boot: the first frame drawn {frame_ms} ms after reset; the backlight fades in from '
          f'{fade_ms} ms and is at its level at {lit_ms} ms')
    reads = sum(1 for e in board.emmc_events if e.startswith('block r'))
    settle(board)
    idle_laps(board, 3)
    check_core1_held(board)
    print(f'clocks: {check_gates(board)} gates off, all of them off in stock too')
    print(f'eMMC: the package and its core-1 programs found in {reads} block reads; core 1 held in reset')
    held, size = check_update_overlay(board, raw)
    print(f'overlays: the window holds the {held} overlay, its {size} bytes as module 39 has them')
    check_inputs(board)
    print('inputs: wheel steps redraw the volume every second edge, a bounce draws nothing; idle passes draw nothing')
    entries, commands, blocks, laps = check_storage(board)
    print(f'storage: {VOLUME} listed {entries} root entries as its manifest has them, after {commands} '
          f'commands and {blocks} block reads (4-bit, high speed); removal powers the card off; '
          f'reinserted, it is listed again after {laps} ms')
    held = check_power_off(board)
    print(f'power: the power-on press never switches off; a {held} ms hold darkens the backlight '
          f'and sleeps the panel; the hold drops only after the key is up')
    share, before, out, back = check_screen_off(raw)
    print(f'screen off: after 30 s idle the light dims to {share:.0%} of its level {before} ms '
          f'before it fades dark in {out} ms; OK brings it back in {back} ms; only PWM0.DUTY written')
    off_ms = check_battery(raw)
    print(f'battery: a 3.9 V cell draws the gauge; at 3.2 V it stays on over USB for 15 s '
          f'and switches off {off_ms} ms after USB goes')
    print(f'accesses checked: fetch code {board.code[0]:#010x}..{board.code[1]:#010x}; write stack, '
          f'.bss, HIGHRAM and {len(REGISTERS)} registers from registers.txt; HIGH_RAM untouched '
          f'but for the overlay window')
    print('test_boot: passed')


if __name__ == '__main__':
    main()
