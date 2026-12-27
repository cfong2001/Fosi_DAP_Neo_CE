#!/usr/bin/env python3
"""What each core does, and how long it sleeps, in each state of the player.

Unit 4p: the player picks the slowest of stock's clock profiles
that gives core 1 its stream's worst case with headroom, and the top one
while the screen is in use (DESIGN.md, "Power"). tests/machine.py runs the
image on core 0 and the decoders on core 1, each at one instruction a
cycle of the clock the CRU words describe (an assumption), and counts the
cycles core 0 sleeps in a wfi (`slept`) and the cycles core 1's clock
runs (`core1_cycles`), of which core 1 uses `instructions` and sleeps the
rest (in a wfi since unit 4p; before it, core 1 spun in its wait).

Each state runs `WINDOW_MS` of emulated time once it has settled, and the
test prints, per state: both cores' clocks, core 0's instructions a second
and its share asleep, the thread's share, core 1's instructions a second
and its share asleep, the SysTick, keys and engine runs a second, and the
underruns. The states:

- playing a 44.1 kHz FLAC, screen off;
- playing a 320 kbit/s MP3, screen off;
- paused, screen off, on the crystal with the PLL off;
- browsing: the screen lit, a FLAC playing and the wheel moving the focus
  every 150 ms;
- the screen lit and paused, with no input for longer than the clock
  keeps the top profile after one;
- playing at 192 kHz, an AAC at 48 kHz and 31 bands at 96 kHz, screen off:
  the profiles between the floor and the top.

At each clock the player runs at, the test holds test_latency.py's
targets: the keys within 20 ms and no underrun. Screen off, a key only
wakes the screen, so there it pulls the headphones (which pauses, in the
keys' own context) and checks the silence comes within 20 ms; then OK
wakes the screen, whose light must come on within 50 ms. With the
screen lit and paused at the floor, Vol+ and a wheel detent reach the DAC
and OK resumes, each within 20 ms.

Needs: ./build.sh (out/neo.img, target/core1), the core-1 vectors.

Usage: python3 firmware/tests/test_power.py [image]
"""
import sys
import time
from pathlib import Path

FIRMWARE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(FIRMWARE / 'tests'))
sys.path.insert(0, str(FIRMWARE / 'core1' / 'harness'))
import machine  # noqa: E402
import test_latency as tl  # noqa: E402
import test_play as tp  # noqa: E402
import test_ui  # noqa: E402
from machine import OK_KEY, WHEEL_A, WHEEL_B  # noqa: E402

WINDOW_MS = 3000
KEY_MS = tl.KEY_MS
WAKE_MS = 50
SCREEN_OFF_S = 1
# The lit states' screen-off time: longer than they run.
LIT_S = 60
# The jack's windows (neo_hal::jack): a pull counts after 150 ms.
REMOVAL_MS, INSERTION_MS = 150, 1200
DMAC, ENGINE, PENDSV, SYSTICK = tl.DMAC, tl.ENGINE, tl.PENDSV, tl.SYSTICK


def card(vector, eq=False, jack_pause='off', screen_off=SCREEN_OFF_S):
    """One track, repeated, with the screen going off after a second (or
    `screen_off` seconds)."""
    keys = dict(eq='on', eq_gains=' '.join(map(str, tp.EQ_GAINS)), eq_preamp='auto') if eq else {}
    cfg = tp.settings(jack_pause=jack_pause, focus='off', repeat='one', screen_off=screen_off, **keys)
    return tl.card(cfg, [(vector, None)])


def dark(board):
    """The backlight is off: its duty is the whole period."""
    return bool(board.pwm_duty) and board.pwm_duty[-1][1] == board.word(machine.PWM0_PERIOD)


def sleeps(board):
    """Whether core 1's program sleeps in a wfi when it waits (unit 4p),
    rather than spinning."""
    core1 = board.core1
    elf = core1.build / f'{core1.program}.elf'
    return 'ce_port_sleep' in machine.symbols(elf)


def run_for(b, ms):
    """Runs `ms`, then on to the thread's next wfi, where a lap starts."""
    from unicorn.arm_const import UC_ARM_REG_PC
    b.run_for(ms)
    while b.stop_at is None:
        try:
            b.run_to_wfi(b.uc.reg_read(UC_ARM_REG_PC), b.per_ms)
        except machine.NoWfi:
            pass


def counters(b):
    return dict(ms=b.ms, cycles=b.elapsed + b.cycles, total=b.total, thread=b.thread_total,
                slept=b.slept, c1=b.core1.instructions, c1_cycles=b.core1_cycles,
                ticks=b.taken.get(SYSTICK, 0), keys=b.taken.get(PENDSV, 0),
                engine=b.taken.get(ENGINE, 0), under=tl.report(b)[2])


def measure(p, what, drive=run_for):
    """Runs `WINDOW_MS` through `drive` and returns what each core did in it."""
    b = p.board
    before = counters(b)
    hz = (b.core0_hz, b.core1_hz)
    drive(b, WINDOW_MS)
    after = counters(b)
    d = {k: after[k] - before[k] for k in before}
    seconds = d['ms'] / 1000
    row = dict(
        what=what, core0_mhz=hz[0] / 1e6, core1_mhz=hz[1] / 1e6,
        core0_mips=d['total'] / seconds / 1e6,
        core0_wfi=d['slept'] / d['cycles'],
        thread=d['thread'] / d['cycles'],
        core1_mips=d['c1'] / seconds / 1e6,
        core1_idle=1 - d['c1'] / d['c1_cycles'] if d['c1_cycles'] else 1.0,
        core1_sleeps=sleeps(b),
        ticks=d['ticks'] / seconds, keys=d['keys'] / seconds, engine=d['engine'] / seconds,
        under=d['under'])
    assert (b.core0_hz, b.core1_hz) == hz, f'{what}: the clocks changed while measured'
    print(f'  {what}: core 0 at {row["core0_mhz"]:.1f} MHz, {row["core0_mips"]:.2f} M instructions '
          f'a second, {100 * row["core0_wfi"]:.1f}% asleep in wfi, the thread {100 * row["thread"]:.2f}%; '
          f'core 1 at {row["core1_mhz"]:.0f} MHz, {row["core1_mips"]:.2f} M instructions a second, '
          f'{100 * row["core1_idle"]:.1f}% '
          f'{"asleep in wfi" if row["core1_sleeps"] else "spinning in its wait"}; '
          f'{row["ticks"]:.0f} ticks, {row["keys"]:.0f} key reads and {row["engine"]:.0f} engine runs '
          f'a second; {row["under"]} underruns', flush=True)
    return row


def boot(raw, vector, what, eq=False, jack_pause='off', screen_off=SCREEN_OFF_S):
    p = tl.Player(raw, card(vector, eq, jack_pause, screen_off), what)
    p.until(lambda: any(w for w, _ in p.board.played), 4000, 'the first sound')
    return p


def until_dark(p):
    p.until(lambda: dark(p.board), SCREEN_OFF_S * 1000 + 6000, 'the screen going off')
    # The clock follows a few passes later.
    p.run(500)


def screen_off_checks(p, rows):
    """Headphones out pause within KEY_MS of the jack's window at this
    clock, after the fade; OK then wakes the screen, the light coming on within WAKE_MS.
    Returns (silence, wake)."""
    b = p.board
    mark = len(b.played)
    b.jack_in = 0
    out = b.ms
    p.run(REMOVAL_MS + tp.FADE_MS + 60)
    silence = p.silence_after(mark)
    assert silence is not None and tl.report(b)[0] == 2, f'{p.what}: the jack did not pause'
    b.jack_in = 1
    p.run(INSERTION_MS + 100)
    return silence - out - REMOVAL_MS - tp.FADE_MS, woken(p)


def woken(p):
    """OK wakes the screen: the milliseconds until its light is on."""
    b = p.board
    writes = len(b.pwm_duty)
    b.pins[OK_KEY] = 0
    down = b.ms
    p.until(lambda: lit_since(b, writes) is not None, 400, 'the light after a wake')
    b.pins[OK_KEY] = 1
    p.run(100)
    return lit_since(b, writes) - down


def lit_since(board, writes):
    """The millisecond the backlight's first lit duty after `writes` was
    written, if any."""
    period = board.word(machine.PWM0_PERIOD)
    return next((ms for ms, duty in board.pwm_duty[writes:] if duty < period), None)


def lit_floor_checks(p):
    """Lit, paused and idle: Vol+, a wheel detent and OK (resume)."""
    b = p.board
    up = p.tap(tl.VOL_UP)
    vol = p.volume_write_after(up) - up
    p.run(2500)
    wheel = p.wheel_turn()
    p.run(2500)
    hz = b.core0_hz
    mark = len(b.played)
    up = p.tap(OK_KEY)
    p.run(40)
    sound = p.sound_after(mark)
    assert sound is not None, f'{p.what}: OK did not resume'
    return hz, vol, wheel, sound - up


WHEEL = {'step': 0, 'net': 0}


def detent(b, turn):
    """One wheel detent, two edges 5 ms apart."""
    for _ in range(2):
        a, bb = b.pins[WHEEL_A], b.pins[WHEEL_B]
        phase = {(1, 0): 0, (1, 1): 1, (0, 1): 2, (0, 0): 3}[(bb, a)]
        a, bb = test_ui.LEVELS[(phase + turn) % 4]
        b.pins.update({WHEEL_A: a, WHEEL_B: bb})
        run_for(b, 5)
    WHEEL['net'] += turn


def browse(b, ms):
    """Turns the wheel a detent every 150 ms, three down and three up."""
    end = b.ms + ms
    while b.ms < end:
        detent(b, 1 if WHEEL['step'] % 6 < 3 else -1)
        WHEEL['step'] += 1
        run_for(b, 140)


def main():
    path = Path(sys.argv[1]) if len(sys.argv) > 1 else FIRMWARE / 'out' / 'neo.img'
    raw = path.read_bytes()
    started = time.monotonic()
    rows, checks = [], []
    print('one instruction per cycle (assumed); each state measured over '
          f'{WINDOW_MS} emulated ms once settled')

    # Screen off, at the clock each stream asks for.
    for vector, what, eq in (('flac_44k1_s16_2ch', 'playing FLAC 44.1 kHz, screen off', False),
                             ('l3_cbr320_44k1_st', 'playing MP3 320 kbit/s, screen off', False),
                             ('flac_192k_s24_2ch', 'playing FLAC 192 kHz, screen off', False),
                             ('aac_square_44k1_2ch', 'playing AAC 44.1 kHz, screen off', False),
                             ('flac_96k_s24_2ch_noise', 'playing FLAC 96 kHz, 31 bands, screen off', True)):
        p = boot(raw, vector, what, eq, jack_pause='on')
        until_dark(p)
        rows.append(measure(p, what))
        hz = p.board.core0_hz
        silence, wake = screen_off_checks(p, rows)
        checks.append((what, hz, {'headphones out to silence': silence, 'OK to the light': wake}))
        if vector == 'flac_44k1_s16_2ch':
            # Paused, then dark again. The headphones stay out: plugged in
            # again they would resume the track.
            p.board.jack_in = 0
            p.run(REMOVAL_MS + tp.FADE_MS + 60)
            until_dark(p)
            assert tl.report(p.board)[0] == 2, 'the headphones coming out did not pause'
            rows.append(measure(p, 'paused, screen off'))
            b = p.board
            assert b.core0_hz == b.core1_hz == machine.CRYSTAL_HZ, 'the paused player left the crystal'
            assert b.word(machine.CRU_PLL_CON1) & machine.PLL_POWER_DOWN, 'the PLL runs while the player rests'
            hz, wake = b.core0_hz, woken(p)
            p.run(300)
            assert not b.word(machine.CRU_PLL_CON1) & machine.PLL_POWER_DOWN, 'the PLL is off with the screen lit'
            checks.append(('paused, screen off', hz, {'OK to the light': wake}))

    # Paused with the screen lit and no input, then browsing.
    p = boot(raw, 'flac_44k1_s16_2ch', 'paused, screen lit', screen_off=LIT_S)
    p.tap(OK_KEY)                   # Home: Now Playing
    p.run(50)
    p.settle()
    p.tap(OK_KEY)                   # pause
    p.run(50)
    assert tl.report(p.board)[0] == 2, 'OK on Now Playing did not pause'
    p.run(3000)
    rows.append(measure(p, 'paused, screen lit, no input'))
    hz, vol, wheel, resume = lit_floor_checks(p)
    checks.append(('paused, screen lit', hz, {'Vol+ tap to the DAC': vol, 'wheel detent to the DAC': wheel,
                                              'OK (resume) to sound': resume}))
    p.settle()
    p.board.pins[OK_KEY] = 0        # held: back to Home's list
    p.run(tl.tp.OK_PRESS_MS + 20)
    p.board.pins[OK_KEY] = 1
    p.run(200)
    browse(p.board, 600)
    rows.append(measure(p, 'browsing, playing FLAC 44.1 kHz', browse))

    print('latency at each clock:')
    for what, hz, results in checks:
        print(f'  {what}, core 0 at {hz / 1e6:.1f} MHz: ' +
              ', '.join(f'{k} {v} ms' for k, v in results.items()))
    for row in rows:
        assert row['under'] == 0, f'{row["what"]}: {row["under"]} underruns'
    for what, hz, results in checks:
        for k, v in results.items():
            bound = WAKE_MS if 'light' in k else KEY_MS
            assert v < bound, f'{what} at {hz / 1e6:.1f} MHz: {k} took {v} ms (target {bound})'
    print(f'test_power: {len(rows)} states, no underrun; keys within '
          f'{max(v for _, _, r in checks for k, v in r.items() if "light" not in k)} ms (target {KEY_MS}) '
          f'and wakes within {max(r.get("OK to the light", 0) for _, _, r in checks)} ms '
          f'(target {WAKE_MS}) at every clock; {time.monotonic() - started:.0f} s')


if __name__ == '__main__':
    main()
