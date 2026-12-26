#!/usr/bin/env python3
"""The guard on the emulated player: a hang or a panic resets it, a normal
minute does not.

Each case boots the player with core 1 on a card of long WAV tones, lets
the first track play, then:

- `thread`: the thread spins at a `b .`, interrupts still on;
- `engine`: the engine's handler spins at a `b .` the next time it runs;
- `core1`: core 1 stops running, for good, reloads included;
- `panic`: the thread reaches a `udf #254`, what a panic compiles to.

The watchdog (machine.py) must reset the chip: after its timeout of 2^29
pclk cycles for a hang (10.44 s at 51.4 MHz; core 1 first takes the
link's stall and READY timeouts), within a few milliseconds for the panic.
Before the reset the panel gets display off and sleep in, as its last
commands; nothing is written to the eMMC. The note in TAIL_RAM names
the case, its context and pc. A second boot from that TAIL_RAM shows the
note once (the first frame comes the message's 3 s later than the first
boot's), clears it, and runs on with the watchdog fed.

`run60`: a minute of playback while the library comes up and the wheel
moves through it, with the watchdog fed and no reset.

Needs: ./build.sh (out/neo.img, target/core1).

Usage: python3 firmware/tests/test_watchdog.py [image] [case ...]
"""
import struct
import sys
import time
from pathlib import Path

FIRMWARE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(FIRMWARE / 'tests'))
sys.path.insert(0, str(FIRMWARE / 'core1' / 'harness'))
import test_boot  # noqa: E402
import test_output as to  # noqa: E402
import test_play as tp  # noqa: E402
from machine import (CODE_BASE, TAIL_RAM, WHEEL_A, WHEEL_B, ChipReset,  # noqa: E402
                     page_up)
from unicorn.arm_const import UC_ARM_REG_PC  # noqa: E402

PCLK_HZ = 51_428_571
TIMEOUT_MS = (1 << 29) * 1000 // PCLK_HZ
# The note's tag: "NG", the kind, the context (device/src/guard.rs).
MAGIC = 0x4E47
STUCK, ENGINE, CORE1, FAULT, PANIC = 1, 2, 3, 4, 5
ENGINE_VECTOR = 16 + 9
MESSAGE_MS = 3000
SPIN, UDF = b'\xfe\xe7', b'\xfe\xde'
TRACK_S = 25
DISPLAY_OFF, SLEEP_IN = 0x28, 0x10


def card(tracks):
    to.TONE_MS = TRACK_S * 1000
    pcm = to.tone(44100, 16, 2)
    data = to.wav(pcm, 44100, 16, 2)
    return tp.fat32([(f'{i:02d}TONE  WAV', data) for i in range(tracks)])


def notes(tail):
    """Valid notes in TAIL_RAM: (kind, context, pc)."""
    found = []
    for at in range(0, len(tail) - 12, 4):
        tag, pc, check = struct.unpack_from('<3I', tail, at)
        if tag >> 16 == MAGIC and check == ~(tag ^ pc) & 0xFFFFFFFF:
            found.append((tag >> 8 & 0xFF, tag & 0xFF, pc))
    return found


def free_code(board):
    """Two halfwords in the code mapping past the image's code."""
    at = (board.code[1] + 3) & ~3
    assert at + 4 <= CODE_BASE + page_up(board.code[1] - CODE_BASE), 'no room past the code'
    return at, at + 2


def play(raw, volume, retained=None):
    board, _, _ = test_boot.boot(raw, card=volume, core1=True, retained=retained)
    clock = tp.Clock(board)
    clock.until(lambda: tp.report(board)[0] == 1 and len(board.played) > 0, 4000, 'playback')
    return board, clock


def hang(board, case):
    """Starts the case; returns the kind, context and pc the note must hold."""
    spin, udf = free_code(board)
    board.uc.mem_write(spin, SPIN)
    board.uc.mem_write(udf, UDF)
    if case == 'thread':
        board.stop_at = None
        board.uc.reg_write(UC_ARM_REG_PC, spin | 1)
        return STUCK, 0, spin
    if case == 'engine':
        board.redirect[ENGINE_VECTOR] = spin
        return STUCK, ENGINE_VECTOR, spin
    if case == 'core1':
        board.core1.run = lambda budget: None
        return CORE1, None, None
    if case == 'panic':
        board.stop_at = None
        board.uc.reg_write(UC_ARM_REG_PC, udf | 1)
        return PANIC, 0, udf
    raise ValueError(case)


def check_reset(raw, volume, case):
    board, _ = play(raw, volume)
    feeds = board.wdt_feeds
    assert feeds > 0, 'the watchdog was never fed'
    want = hang(board, case)
    start = board.ms
    try:
        board.run_for(3 * TIMEOUT_MS)
        raise AssertionError(f'{case}: no reset within {3 * TIMEOUT_MS} ms')
    except ChipReset:
        pass
    took = board.chip_reset - start
    if case == 'panic':
        assert took < 50, f'panic: reset {took} ms after it'
    elif case == 'core1':
        assert TIMEOUT_MS < took < TIMEOUT_MS + 3000, f'core1: reset {took} ms after it'
    else:
        assert TIMEOUT_MS - 10 < took < TIMEOUT_MS + 100, f'{case}: reset {took} ms after it'
    commands = [b for kind, b in board.panel if kind == 'c']
    assert commands[-2:] == [DISPLAY_OFF, SLEEP_IN], f'{case}: panel left awake: {commands[-4:]}'
    writes = [e for e in board.emmc_events if e.startswith('block w')]
    assert not writes, f'{case}: eMMC written: {writes[:3]}'
    tail = board.tail_ram()
    [(kind, context, pc)] = notes(tail)
    assert kind == want[0], f'{case}: note kind {kind} in {context} at {pc:#x}, want {want}; traps {board.traps}'
    if want[1] is not None:
        assert (context, pc) == want[1:], f'{case}: note at {pc:#x} in {context}, want {want[2]:#x} in {want[1]}'
    print(f'  {case}: reset {took} ms after the hang, note kind {kind} in context {context} at {pc:#010x}')

    first = board.vop_run_ms[0]
    again, _ = play(raw, volume, retained=tail)
    late = again.vop_run_ms[0] - first
    assert late >= MESSAGE_MS, f'{case}: the second boot drew {late} ms after the first, not after the note'
    assert not notes(again.tail_ram()), f'{case}: the note is still there after it was shown'
    fed = again.wdt_feeds
    for _ in range(200):
        tp.Clock(again).lap()
    assert again.wdt_feeds > fed, f'{case}: not fed after the second boot'
    print(f'  {case}: second boot showed it, first frame {late} ms later, then played and fed the watchdog')


def check_minute(raw, volume):
    board, clock = play(raw, volume)
    start, feeds = board.ms, board.wdt_feeds
    phases = ((0, 1), (1, 1), (1, 0), (0, 0))
    turns = 0
    while board.ms - start < 60_000:
        if (board.ms - start) // 5000 > turns:
            turns += 1
            for a, b in phases:
                board.pins.update({WHEEL_A: a, WHEEL_B: b})
                for _ in range(5):
                    clock.lap()
        clock.lap()
    assert board.chip_reset is None and not board.traps
    transport, _, underruns, failed = tp.report(board)[:4]
    assert transport == 1 and failed == 0, f'transport {transport}, tracks failed {failed}'
    print(f'  run60: {board.ms - start} ms of playback, {turns} wheel turns, {board.wdt_feeds - feeds} feeds, '
          f'{underruns} underruns, no reset')


def main():
    args = sys.argv[1:]
    path = Path(args.pop(0)) if args and args[0].endswith('.img') else FIRMWARE / 'out' / 'neo.img'
    cases = args or ['thread', 'engine', 'core1', 'panic', 'run60']
    raw = path.read_bytes()
    volume = card(3)
    for case in cases:
        started = time.monotonic()
        if case == 'run60':
            check_minute(raw, volume)
        else:
            check_reset(raw, volume, case)
        print(f'  {case}: {time.monotonic() - started:.0f} s')
    print('test_watchdog: passed')


if __name__ == '__main__':
    main()
