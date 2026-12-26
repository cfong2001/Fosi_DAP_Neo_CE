#!/usr/bin/env python3
"""The Bluetooth module and the clock chip in emulation, against a scripted
fake module and ui-sim's goldens.

The fake module (`FakeModule`) answers on UART1 as stock's module does
(ref/analysis/bluetooth.md): the banner "CV15" 1.5 s after its power pin goes
high, then replies to the query (CQ00), connect (CL06 + address), scan
(CS00), stop (CP00) and disconnect (CT00) frames, and it records the
stream frames (CY0). It knows three devices, the names ui-sim's demo
finds in a scan. The clock chip (tests/machine.py) holds 2026-12-04
15:42:00 at power-on.

1. A card whose /NEOCE.CFG has Bluetooth on and "Headphones" saved, with
   test_ui's tracks repeating: the boot reads the clock chip and shows
   15:42 in the status bar, powers the module and, 3 s after its banner,
   connects to the saved device. With the link up, GPIO2.1 holds the DAC
   in reset and the module gets the stream (CY0 0x1E).
2. Settings, Bluetooth: a scan lists the module's three devices; pairing
   with "Living room speaker" disconnects the headphones (CT00) and
   connects the speaker, which /NEOCE.CFG then names.
3. Bluetooth off: the module's power pin goes low, the DAC comes out of
   reset and powers up again (its I2C writes), and "bluetooth off" is
   saved.
4. Settings, Clock: 12-hour time, then the hour set to 16: the chip gets
   2026-12-04 16:42:00 (weekday 5, a Friday), and "clock 12h" is saved.
   Settings, Self-check, with Bluetooth off: it powers the module, counts
   its banner and powers it off again, reads the DAC's power register and
   the clock chip twice, and fails the battery, which the emulator leaves
   at 0 V.
5. A chip that lost its time gets stock's default, 2026-06-26 12:00, and
   its oscillator started, as stock's boot check does.

Each shot is the emulated panel against a golden of
crates/ui-sim/scenarios/11_device_bt.txt, pixel for pixel. That script is
test_ui's card with these settings and the steps below (`--write`
rewrites it; then run cargo run -p neo-ui-sim).

Needs: ./build.sh (target/core1) and the core-1 vectors.

Usage: python3 firmware/tests/test_bt.py [--write] [image]
"""
import datetime
import sys
import time
from pathlib import Path

FIRMWARE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(FIRMWARE / 'tests'))
import machine  # noqa: E402
import panel  # noqa: E402
import test_boot  # noqa: E402
import test_play as tp  # noqa: E402
import test_ui  # noqa: E402
from machine import DAC_RESET, GPIO2_DR  # noqa: E402

SIM = FIRMWARE / 'crates' / 'ui-sim'
SCRIPT = SIM / 'scenarios' / '11_device_bt.txt'
START = datetime.datetime(2026, 12, 4, 15, 42, 0)
# The devices the module finds, in ui-sim's demo order.
DEVICES = [
    (bytes.fromhex('112233aabb01'), b'Headphones'),
    (bytes.fromhex('112233aabb02'), b'Living room speaker'),
    (bytes.fromhex('112233aabb03'), b'Earbuds'),
]
CFG = (b'neo-settings 1\ntaught on\nfocus off\nrepeat all\nlast /Horizons/01 Ember.flac\n'
       b'bluetooth on\nbt-device 11:22:33:AA:BB:01 Headphones\n').ljust(1024, b'\n')
# ui-sim's settings for the card: test_ui's, with the clock, Bluetooth
# starting with the saved device, and the queue repeating.
HEADER = {'clock off': 'clock 15:42\ndate 2026-12-04', 'bluetooth off': 'bluetooth on',
          'mode once': 'mode all'}
STEPS = '''\
bt starting Headphones
shot btdev_home
wait 6000
bt connected
wheel 5
press ok
wheel 6
press ok
shot btdev_connected
wheel 2
press ok
wait 1000
btscan off
shot btdev_found
wheel 1
press ok
wait 2500
bt connected
shot btdev_paired
wheel -2
press ok
bt off
wait 1600
shot btdev_off
hold ok 800
wheel 1
press ok
shot btdev_clock
wheel 2
press ok
shot btdev_clock_12h
wheel -1
press ok
wheel 1
press ok
press ok
shot btdev_clock_set
hold ok 800
wheel 9
selfcheck 55AD 0000 74A6 0000 0000
press ok
wait 2500
shot btdev_self_check
'''.replace('shot ', f'wait {test_ui.SETTLE_MS}\nshot ')
# Home, where nothing moves, is compared at once (test_ui.py STEPS).
STEPS = STEPS.replace(f'wait {test_ui.SETTLE_MS}\n', '', 1)


class FakeModule:
    """The Bluetooth module on UART1, as ref/analysis/bluetooth.md describes
    stock's: replies 20 ms after a frame, the banner 1.5 s after power."""

    BANNER_MS = 1500
    REPLY_MS = 20

    def __init__(self, devices):
        self.devices = devices
        self.powered = False
        self.rx = bytearray()
        self.out = []           # (due ms, bytes)
        self.linked = None      # (address, name)
        self.frames = []        # (ms, frame) per frame the player sent
        self.power = []         # (ms, on)
        self.stream = []        # (ms, level) per CY0 frame

    def say(self, board, data, delay=REPLY_MS):
        self.out.append((board.ms + delay, data))
        self.out.sort(key=lambda o: o[0])

    def tick(self, board):
        on = board.bt_powered()
        if on != self.powered:
            self.powered = on
            self.power.append((board.ms, on))
            self.rx.clear()
            self.out.clear()
            self.linked = None
            if on:
                self.say(board, b'CV15', self.BANNER_MS)
        while self.out and self.out[0][0] <= board.ms:
            _, data = self.out.pop(0)
            for b in data:
                if len(board.uart_rx) < machine.UART_FIFO:
                    board.uart_rx.append(b)

    def receive(self, board, byte):
        self.rx.append(byte)
        while len(self.rx) >= 4:
            if self.rx[0] != ord('C'):
                del self.rx[0]
                continue
            letter = chr(self.rx[1])
            n = 5 if letter == 'Y' else 4 + (int(self.rx[2:4]) or 1)
            if len(self.rx) < n:
                return
            frame = bytes(self.rx[:n])
            del self.rx[:n]
            self.frames.append((board.ms, frame))
            self.answer(board, letter, frame)

    def answer(self, board, letter, frame):
        if letter == 'Q':
            if self.linked:
                address, name = self.linked
                self.say(board, b'CQO%02d' % (6 + len(name)) + address + name)
            else:
                self.say(board, b'CQS')
        elif letter == 'L':
            known = [d for d in self.devices if d[0] == frame[4:10]]
            self.say(board, b'CLOK' if known else b'CLER')
            if known:
                self.linked = known[0]
        elif letter == 'S':
            for i, (address, name) in enumerate(self.devices):
                self.say(board, b'CS%02d' % (6 + len(name)) + address + name, 100 * (i + 1))
            self.say(board, b'CSEN', 100 * (len(self.devices) + 1))
        elif letter == 'T':
            self.linked = None
            self.say(board, b'CT')
        elif letter == 'Y':
            self.stream.append((board.ms, frame[3]))


def script():
    """ui-sim's script for the card and STEPS, and the card."""
    test_ui.CFG = CFG
    volume, sim = test_ui.card()
    lines = sim.split('\n')
    end = lines.index('elapsed 0') + 1
    head = [HEADER.get(line, line) for line in lines[:end]]
    head[0:2] = ['# Written by tests/test_bt.py --write: test_ui\'s card with Bluetooth',
                 '# on and a saved device, the clock chip at 15:42, then the steps.']
    return volume, '\n'.join(head) + '\n' + STEPS


def fitted(make):
    """test_boot's Board with the fake module and the clock chip."""
    def board(*a, **k):
        b = make(*a, **k)
        b.rtc_set(START)
        b.bt_module = FakeModule(DEVICES)
        return b
    return board


def sent(module, letter):
    return [(ms, f) for ms, f in module.frames if f[1] == ord(letter)]


def saved(board):
    """The settings file as last written: its blocks, from the one that
    starts it, in order (a later save rewrites only the blocks that changed,
    and the text goes over several)."""
    written = board.sd.card.written
    starts = [lba for lba, b in written.items() if b.startswith(b'neo-settings')]
    assert starts, 'no settings written'
    lba, text = starts[-1], b''
    while b'\n\n' not in text:
        text += board.sd.card.block(lba)
        lba += 1
    return text.split(b'\n\n')[0].decode()


def check_lost_clock(raw):
    """A chip that lost its time: stock's default, its oscillator started."""
    make = test_boot.Board

    def lost(*a, **k):
        b = make(*a, **k)
        b.rtc_set('lost')
        return b
    test_boot.Board = lost
    try:
        board, _, _ = test_boot.boot(raw)
    finally:
        test_boot.Board = make
    log = [entry for _, entry in board.rtc_log]
    assert log[:3] == ['r 0x02 9', 'w 0x00 00', 'w 0x02 0000122605' + '0626'], log
    assert board.rtc_now().replace(second=0) == datetime.datetime(2026, 6, 26, 12, 0), board.rtc_now()


def check_dark_link(raw):
    """The screen goes off with the link up: the thread dozes and the clock
    profile drops, and the module's frames and replies still get through (the
    UART runs from the crystal, so no profile changes its divisor; the keys'
    handler empties its 64-byte FIFO every 4 ms while the thread dozes, and
    the module's longest reply is 40 bytes). A headphone key (CP) pauses. Before that,
    Vol- makes the stream quieter."""
    test_ui.CFG = CFG.rstrip(b'\n') + b'\nscreen-off 5\n'
    volume, _ = test_ui.card()
    make = test_boot.Board
    test_boot.Board = fitted(make)
    try:
        dev = test_ui.Device(raw, volume)
    finally:
        test_boot.Board = make
    board, module = dev.board, dev.board.bt_module
    dev.laps(7000)
    assert module.linked == DEVICES[0] and module.stream and module.stream[-1][1] == 0x1E, \
        (module.linked, module.stream)
    # The DAC is in reset, so the volume keys scale the samples themselves.
    def loudest():
        start = board.ms
        dev.laps(1200)
        words = [w for w, ms in board.played if ms > start]
        return max(abs((w ^ 1 << 31) - (1 << 31)) for w in words)
    full, writes = loudest(), len(board.i2c)
    for _ in range(8):
        dev.step('press voldown')
    dev.laps(300)
    quieter = loudest()
    assert 0.2 * full < quieter < 0.9 * full, f'eight steps down: {full} to {quieter}'
    assert len(board.i2c) == writes, 'the volume went to a DAC in reset'
    dev.laps(9000)
    queries = len(sent(module, 'Q'))
    dev.laps(12000)
    more = len(sent(module, 'Q')) - queries
    assert more >= 2, f'{more} queries in 12 s with the screen off'
    assert module.linked == DEVICES[0] and module.stream[-1][1] == 0x1E
    assert any(w for w, ms in board.played if ms > board.ms - 100), 'no sound reached the module'
    module.say(board, b'CP')
    sent_at = board.ms
    dev.laps(400)
    last = max((ms for w, ms in board.played if w), default=0)
    # The pause fades out first (test_play.FADE_MS).
    assert last < sent_at + 100 + tp.FADE_MS, f'sound went on {last - sent_at} ms after the headphone key'
    print(f'dark link: {more} queries answered in 12 s with the screen off, the stream stayed on, '
          f'CP paused within {max(0, last - sent_at)} ms')


def main():
    args = [a for a in sys.argv[1:] if a != '--write']
    volume, sim = script()
    if '--write' in sys.argv:
        SCRIPT.write_text(sim)
        print(f'wrote {SCRIPT.relative_to(FIRMWARE)}; now run cargo run -p neo-ui-sim')
        return
    assert SCRIPT.read_text() == sim, \
        f'{SCRIPT.name} is stale: run tests/test_bt.py --write, then cargo run -p neo-ui-sim'
    path = Path(args[0]) if args else FIRMWARE / 'out' / 'neo.img'
    raw = path.read_bytes()
    started = time.monotonic()

    check_lost_clock(raw)
    print('lost clock: set to stock\'s default 2026-06-26 12:00, oscillator started')

    make = test_boot.Board
    test_boot.Board = fitted(make)
    try:
        dev = test_ui.Device(raw, volume)
    finally:
        test_boot.Board = make
    board, module = dev.board, dev.board.bt_module
    assert [e for _, e in board.rtc_log][:1] == ['r 0x02 9'], board.rtc_log
    # Home shows the track the player went back to, once the library is up
    # and its cover decoded; the module is still starting then.
    dev.laps(600)
    out = Path('/tmp/neo-bt-shots')
    failures, shots = [], []
    for line in STEPS.splitlines():
        cmd, *rest = line.split()
        dev.step(line)
        if cmd != 'shot':
            continue
        name = rest[0]
        got = dev.frame()
        want = panel.png_pixels((SIM / 'goldens' / f'{name}.png').read_bytes())
        bad = sum(1 for a, b in zip(got, want) if a != b)
        shots.append(name)
        if bad:
            out.mkdir(exist_ok=True)
            (out / f'{name}.png').write_bytes(panel.to_png(got))
            failures.append(f'{name}: {bad} pixels differ (device frame in {out})')
        else:
            print(f'  {name}: equal to the golden')
        if name == 'btdev_connected':
            # The saved device, 3 s after the banner; the DAC in reset and
            # the stream on while the link is up.
            on = module.power[0][0]
            connects = sent(module, 'L')
            assert connects and connects[0][1] == b'CL06' + DEVICES[0][0], connects
            after = connects[0][0] - on - FakeModule.BANNER_MS
            assert 3000 <= after < 3100, f'CL06 {after} ms after the banner, not 3 s'
            assert board.word(GPIO2_DR) >> DAC_RESET & 1, 'the DAC is not held in reset'
            assert module.stream and module.stream[-1][1] == 0x1E, module.stream
            linked_i2c = len(board.i2c)
        elif name == 'btdev_paired':
            # The scan ended (CSEN) before the choice, so no CP00 stops it.
            assert sent(module, 'S') and sent(module, 'T') and not sent(module, 'P'), module.frames
            assert sent(module, 'L')[-1][1] == b'CL06' + DEVICES[1][0], sent(module, 'L')
            assert module.linked == DEVICES[1], module.linked
            assert board.word(GPIO2_DR) >> DAC_RESET & 1, 'the DAC is not held in reset'
        elif name == 'btdev_off':
            assert module.power[-1][1] is False, module.power
            assert not board.word(GPIO2_DR) >> machine.BT_POWER & 1
            assert module.stream[-1][1] == 0 or not module.powered, module.stream
            assert len(board.i2c) > linked_i2c, 'the DAC did not power up again'
            powered_off = len(module.power)
        elif name == 'btdev_self_check':
            # Code 55AD 0000 74A6 0000 0000: the card, the clock chip
            # (replied, valid, counting), the DAC (power register 0xA6, as
            # POWER_UP leaves it) and the module (the 4 bytes of CV15) pass;
            # the battery fails at 0 mV; headphones in, no USB; no restart.
            probe = module.power[powered_off:]
            assert [on for _, on in probe] == [True, False], module.power
            assert not module.powered, 'the module stayed on after the check'
    # The short test tracks repeat and each start saves the settings again,
    # so pull the headphones (jack-pause is on): playback pauses, and the
    # settings are quiet for the 3 s the save waits.
    board.jack_in = 0
    dev.laps(3600)
    cfg = saved(board)
    for want in ('bluetooth off', 'bt-device 11:22:33:AA:BB:02 Living room speaker', 'clock 12h'):
        assert f'\n{want}\n' in f'\n{cfg}\n', f'"{want}" not in the settings written:\n{cfg}'
    writes = [e for _, e in board.rtc_log if e.startswith('w 0x02')]
    assert writes == ['w 0x02 0042160405' + '1226'], writes
    now = board.rtc_now()
    assert now.replace(second=0) == datetime.datetime(2026, 12, 4, 16, 42), now
    assert not failures, '; '.join(failures)
    queries = len(sent(module, 'Q'))
    check_dark_link(raw)
    print(f'test_bt: {len(shots)} screens equal ui-sim\'s goldens; {len(module.frames)} frames to the '
          f'module ({queries} queries); clock chip at {now:%Y-%m-%d %H:%M:%S}; '
          f'{time.monotonic() - started:.0f} s')


if __name__ == '__main__':
    main()
