#!/usr/bin/env python3
"""How fast the controls answer, under the worst load, on both emulated cores.

Unit 3f's targets: a key changes what is heard within 20 ms, a
skip plays the next track's first sample within 50 ms, and nothing runs
dry while the interface and the card are busy. tests/machine.py runs the
image on core 0 and the decoders on core 1, each at one instruction a
cycle of the clock the CRU words describe (an assumption), and the
DMA takes words at each stream's rate as that time passes, so a long pass
of the thread takes its time while the output keeps reading.

Each card's /NEOCE.CFG repeats the current track (so a track plays until
a skip), with the EQ on all 31 bands or off, and the track a skip lands on
carries a large baseline JPEG cover, decoded in one go in the thread when
the track starts. On the 44.1 kHz card lyrics are on and every track has
a 23 KiB sidecar .lrc of 400 lines, a line every 100 ms: each track start
loads the lyrics overlay and parses it, and a rate change designs the EQ
first, so the two overlays reload each other (each load is reported). While the cards play, the test opens and leaves Now Playing (full
redraws of the cover and the theater ground) and presses keys:

- a Vol+ tap and a wheel detent: from the key's release (or the phase
  change that completes the detent) to the DAC's volume write on I2C;
- OK on Now Playing: from the release to the start of the 40 ms fade-out
  (silence comes where it ends, and is found there), and again from the release to the first sound;
- holding Vol+ for the interface's long press: from the moment the hold
  counts as long to the next track's first frame played, found by its
  words after the fade-in (emu.py's PCM, through test_play's EQ model when
  the EQ is on): to a track the same program decodes, to one at the same
  rate that needs another program, and to one at another rate, where the
  DAC's 80 ms settle and, with the EQ on, the new rate's design come
  first. Only the first is held to the target: loading another program
  from the eMMC takes longer (reported);
- a re-index: the card out and back in without its index file, the
  rebuild running in the thread's slices while the last track plays on,
  with Vol+ tapped through it; then out and back in with the index it
  wrote, which is usable at once while the census checks it in the
  background, Vol+ tapped through that too;
- a gapless join at 192 kHz, 24 bits, from FLAC to ALAC: core 1 loads
  another program between them while the output plays what it staged,
  which sizes the staging queue (DESIGN.md, "RAM"): no underrun.

Times are emulated milliseconds, to the millisecond. It also reports the
longest wait of each interrupt (pending to taken), the thread's longest
pass, the DSP's share of core 0, and both stacks' peaks. On every card
and through the re-index it checks the image's clock: the SysTick
entries must count every emulated millisecond (drift 0 ms, so under the
1 ms the clock may lose), with the card timed and the cover decoding.

Needs: ./build.sh (out/neo.img, target/core1), the core-1 vectors and PIL.

Usage: python3 firmware/tests/test_latency.py [image [elf]]
"""
import io
import random
import struct
import sys
import time
from pathlib import Path

FIRMWARE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(FIRMWARE / 'tests'))
sys.path.insert(0, str(FIRMWARE / 'core1' / 'harness'))
import machine  # noqa: E402
import test_boot  # noqa: E402
import test_play as tp  # noqa: E402
import test_ui  # noqa: E402
from machine import NO_KEY, OK_KEY, WHEEL_A, WHEEL_B  # noqa: E402

KEY_MS, SKIP_MS = 20, 50
# Bytes the handlers' stack must keep unused at its peak.
HANDLER_RESERVE = 1024
# A sidecar .lrc: 400 lines, one every 100 ms, 23 KiB.
LRC = ''.join(f'[{i // 600:02d}:{i % 600 / 10:04.1f}0]Line {i}, the words of a song that go on a while\n'
              for i in range(400)).encode()
LONG_PRESS_MS = tp.LONG_PRESS_MS
VOL_UP = 20                         # the ladder's reading for Vol+
# A pass of the thread that decodes a large cover runs long; the handlers
# run inside it and count too.
LAP_LIMIT = 2_000_000_000
DMAC, ENGINE, PENDSV, SYSTICK = 16 + 6, 16 + 9, 14, 15


def jpeg(side, seed):
    """A baseline JPEG, 4:2:0, of a gradient under noise: large and busy."""
    from PIL import Image
    rng = random.Random(seed)
    img = Image.new('RGB', (side, side))
    img.putdata([((x * 255 // side + rng.randrange(64)) & 255,
                  (y * 255 // side + rng.randrange(64)) & 255,
                  rng.randrange(256)) for y in range(side) for x in range(side)])
    out = io.BytesIO()
    img.save(out, 'JPEG', quality=90, progressive=False, subsampling=2)
    return out.getvalue()


def flac(vector, title, cover):
    """The vector's FLAC, tagged with `title`, and a PICTURE block holding
    `cover` if there is one."""
    data = (tp.VECTORS / test_ui.vector_info(vector)['file']).read_bytes()
    at, info = 4, None
    while True:
        head, length = data[at], int.from_bytes(data[at + 1:at + 4], 'big')
        if head & 0x7F == 0:
            info = data[at + 4:at + 4 + length]
        at += 4 + length
        if head & 0x80:
            break
    comment = f'TITLE={title}'.encode()
    body = struct.pack('<II', 0, 1) + struct.pack('<I', len(comment)) + comment
    mime = b'image/jpeg'
    pic = struct.pack('>II', 3, len(mime)) + mime
    pic += struct.pack('>IIIIII', 0, 0, 0, 0, 0, len(cover or b''))
    blocks = [(0, info), (4, body)] + ([(6, pic + cover)] if cover else [])
    out = bytearray(b'fLaC')
    for i, (kind, payload) in enumerate(blocks):
        out.append(kind | (0x80 if i == len(blocks) - 1 else 0))
        out += len(payload).to_bytes(3, 'big') + payload
    return bytes(out + data[at:])


def card(cfg, tracks, filler=0, lyrics=None):
    """A FAT32 card: /NEOCE.CFG, then `tracks` (vector, cover) as 0N*.FLA
    (MP3 and AAC vectors as .MP3 and .M4A), each with `lyrics` as its
    0NTRACK.LRC if given, and `filler` short FLACs in a folder."""
    entries = [('NEOCE   CFG', cfg)]
    for n, (vector, cover) in enumerate(tracks):
        if not vector.startswith('flac'):
            data = (tp.VECTORS / test_ui.vector_info(vector)['file']).read_bytes()
            ext = 'MP3' if vector.startswith('l3_') else 'M4A'
            entries.append((f'0{n}TRACK {ext}', data))
        else:
            entries.append((f'0{n}TRACK FLA', flac(vector, f'Track {n}', cover)))
        if lyrics:
            entries.append((f'0{n}TRACK LRC', lyrics))
    if filler:
        short = (tp.VECTORS / test_ui.vector_info('flac_44k1_s16_2ch_left')['file']).read_bytes()
        entries.append(('MORE       ', [(f'F{n:03d}    FLA', short) for n in range(filler)]))
    return tp.fat32(entries)


def start_words(vector, cfg, eq, frames=1500):
    """The I2S words a track starts with after a skip, from a fresh DSP
    state: emu.py's PCM, through test_play's model of the EQ chain when
    `eq`, with the bands and gain the host build designs for `cfg`."""
    info, _, pcm = tp.reference(vector)
    head = pcm[:frames * info['bits'] // 8 * info['channels']]
    if eq:
        gain, bands = tp.dsp_params(cfg, info['rate'])
        head = tp.dsp(head, info['bits'], info['channels'], bands, gain, {}, info['rate'], end=False)
    return info, tp.i2s_words(head, info['bits'], info['channels'])


def report(board):
    bss = bytes(board.uc.mem_read(board.bss[0], board.bss[1] - board.bss[0]))
    at = bss.find(b'NEOPLAY1')
    return struct.unpack_from('<13I', bss, at + 8)


class Player:
    """The emulated player on a card, driven a millisecond at a time."""

    def __init__(self, raw, volume, what, watch=(0, 0), elf=None):
        """With `elf`, records each call of the overlay loader from power-on
        (`loads`, `watch_loader`)."""
        self.what = what
        test_boot.BOOT_LIMIT = test_ui.BOOT_LIMIT
        self.loads = []
        board = test_boot.Board
        if elf:
            loads = self.loads

            class Watched(board):
                def start(self, *args):
                    watch_loader(self, elf, loads)
                    return board.start(self, *args)
            test_boot.Board = Watched
        try:
            self.board, _, _ = test_boot.boot(raw, card=volume, core1=True, watch=watch)
        finally:
            test_boot.Board = board
        self.board.pins[machine.POWER_KEY] = 0     # let go of the key that switched it on
        self.thread_pass = 0
        self.lap()
        # From here on: the boot (the walk, with interrupts masked at first) is not counted.
        self.board.waits.clear()
        self.thread_pass = 0
        self.since = (self.board.ms, self.ticks())

    def lap(self):
        before = self.board.thread_total
        self.board.tick()
        self.board.lap(LAP_LIMIT)
        self.thread_pass = max(self.thread_pass, self.board.thread_total - before)

    def settle(self, ms=3000):
        """Runs until a pass of the thread is short: it has caught up."""
        end = self.board.ms + ms
        while self.board.ms < end:
            before = self.board.thread_total
            self.lap()
            if self.board.thread_total - before < 200_000:
                return
        raise AssertionError(f'{self.what}: the thread is still busy after {ms} ms')

    def run(self, ms):
        end = self.board.ms + ms
        while self.board.ms < end:
            self.lap()

    def until(self, done, ms, what):
        end = self.board.ms + ms
        while not done():
            assert self.board.ms < end, f'{self.what}: {what} not within {ms} ms'
            self.lap()

    def sound_after(self, word):
        """The millisecond of the first nonzero word from index `word`."""
        return next((ms for w, ms in self.board.played[word:] if w), None)

    def silence_after(self, word):
        """The millisecond from which the words from `word` stay zero."""
        played = self.board.played[word:]
        last = max((i for i, (w, _) in enumerate(played) if w), default=-1)
        return played[last + 1][1] if last + 1 < len(played) else None

    def tap(self, key):
        """Presses OK or Vol+ for 60 ms; returns the millisecond it came up."""
        b = self.board
        if key == OK_KEY:
            b.pins[OK_KEY] = 0
        else:
            b.ladder = VOL_UP
        self.run(60)
        if key == OK_KEY:
            b.pins[OK_KEY] = 1
        else:
            b.ladder = NO_KEY
        # A lap that waits on the card model's timing can span more than a
        # millisecond: the key came up as it began.
        up = b.ms
        self.lap()
        return up

    def ticks(self):
        """SysTick handler entries: the image's own milliseconds, one each."""
        return self.board.taken.get(SYSTICK, 0)

    def drift(self):
        """Emulated milliseconds since the first lap that the image's clock
        (`board::now_ms`, a SysTick entry each) did not count. A lap ends
        at the thread's wfi, after every tick that came."""
        return (self.board.ms - self.since[0]) - (self.ticks() - self.since[1])

    def hold_vol_up(self):
        """Holds Vol+ into a long press, 20 ms past it; returns the
        millisecond it became long."""
        b = self.board
        b.ladder = VOL_UP
        long_at = b.ms + LONG_PRESS_MS
        self.run(LONG_PRESS_MS + 20)
        b.ladder = NO_KEY
        self.lap()
        return long_at

    def first_sample(self, mark, info, words, after_gap=False):
        """The millisecond the DMA played the track that starts with `words`
        from its first frame, found from index `mark` by the frames after
        its fade-in, which play as given. With `after_gap`, the search
        starts at the flush's silent frame, for a track that follows itself."""
        wpf = 2
        if after_gap:
            played = self.board.played
            mark = next(i for i in range(mark - mark % wpf, len(played) - wpf, wpf)
                        if not any(w for w, _ in played[i:i + wpf]))
        ramp_frames, _ = tp.ramp(info['rate'])
        lead = next(i for i, w in enumerate(words) if w) // wpf
        probe = words[(lead + ramp_frames) * wpf:(lead + ramp_frames + 300) * wpf]
        played = [w for w, _ in self.board.played[mark:]]
        for i in range(len(played) - len(probe) + 1):
            if played[i] == probe[0] and played[i:i + len(probe)] == probe:
                first = i - (lead + ramp_frames) * wpf
                return self.board.played[mark + max(first, 0)][1]
        raise AssertionError(f'{self.what}: the next track never played as given')

    def volume_write_after(self, ms):
        b = self.board
        return next((at for line, at in zip(b.i2c, b.i2c_ms)
                     if at >= ms and line.startswith('i2c w 0x66 09000')), None)

    def wheel_turn(self):
        """Turns the wheel phase by phase until the DAC's volume changes;
        returns the ms from the phase change that made the detent to the
        DAC write."""
        b = self.board
        sent, changes = len(b.i2c), []
        for _ in range(16):
            a, bb = b.pins[WHEEL_A], b.pins[WHEEL_B]
            phase = {(1, 0): 0, (1, 1): 1, (0, 1): 2, (0, 0): 3}[(bb, a)]
            a, bb = test_ui.LEVELS[(phase + 1) % 4]
            b.pins.update({WHEEL_A: a, WHEEL_B: bb})
            changes.append(b.ms)
            self.lap()
            self.run(2)
            writes = [at for line, at in zip(b.i2c[sent:], b.i2c_ms[sent:])
                      if line.startswith('i2c w 0x66 09000')]
            if writes:
                return writes[0] - max(c for c in changes if c <= writes[0])
        raise AssertionError(f'{self.what}: the wheel did not change the volume')

    def redraws(self):
        """Leaves Now Playing (holding OK) and opens it again (OK): two full
        frames, the cover and its theater ground included."""
        b = self.board
        b.pins[OK_KEY] = 0
        self.run(tp.OK_PRESS_MS + 20)
        b.pins[OK_KEY] = 1
        self.run(40)
        self.tap(OK_KEY)

    def words(self):
        """Find on Now Playing (a tap of Power), which reads the track's
        words, for half a second; OK leaves it."""
        b = self.board
        b.pins[machine.POWER_KEY] = 1
        self.run(60)
        b.pins[machine.POWER_KEY] = 0
        self.run(500)
        self.tap(OK_KEY)

    def underruns(self):
        return report(self.board)[2]

    def stacks(self):
        r = report(self.board)
        return self.board.stack_used(), self.board.painted_used(r[11], r[12]), r[12]


def watch_loader(board, elf, loads):
    """Records each call of the overlay loader (device/src/overlay.rs
    `load`) in `loads`: the overlay, the thread's instructions from its
    entry to its return (the handlers that run inside are left out), the
    millisecond, and whether it loaded."""
    from unicorn import UC_HOOK_CODE
    from unicorn.arm_const import UC_ARM_REG_R0, UC_ARM_REG_R1
    import capstone
    from emu import symbols as read_symbols
    start, size = next((a & ~1, n) for a, n, name in read_symbols(elf)[1]
                       if name.endswith('7overlay4load'))
    code = bytes(board.uc.mem_read(start, size))
    cs = capstone.Cs(capstone.CS_ARCH_ARM, capstone.CS_MODE_THUMB)
    returns = {i.address for i in cs.disasm(code, start)
               if (i.mnemonic.startswith('pop') and 'pc' in i.op_str) or i.mnemonic == 'bx'}
    entered = []

    def hook(uc, address, _size, _):
        if address == start:
            n, at = uc.reg_read(UC_ARM_REG_R1), uc.reg_read(UC_ARM_REG_R0)
            entered[:] = [bytes(uc.mem_read(at, n)).decode(), board.thread_total]
        elif address in returns and entered:
            name, at = entered
            entered.clear()
            ok = uc.reg_read(UC_ARM_REG_R0) & 0xFF
            loads.append((name, board.thread_total - at, board.ms, ok))
    board.uc.hook_add(UC_HOOK_CODE, hook, begin=start, end=start + size - 1)


def us(board, instructions):
    return instructions * 1_000_000 // board.core0_hz


def summary(p):
    b, w = p.board, p.board.waits
    assert p.drift() == 0, f'{p.what}: the image\'s clock lost {p.drift()} ms'
    return (f'longest waits: DMAC {us(b, w.get(DMAC, 0))} us, engine {us(b, w.get(ENGINE, 0))} us, '
            f'SysTick {us(b, w.get(SYSTICK, 0))} us, keys (PendSV) {us(b, w.get(PENDSV, 0))} us; '
            f'longest thread pass {p.thread_pass} instructions '
            f'({p.thread_pass * 1000 // b.core0_hz} ms at {b.core0_hz / 1e6:.1f} MHz); the clock '
            f'counted {p.ticks() - p.since[1]} of {b.ms - p.since[0]} ms')


def eq_cfg(on, lyrics=False):
    keys = dict(eq='on', eq_gains=' '.join(map(str, tp.EQ_GAINS)), eq_preamp='auto') if on else {}
    if lyrics:
        keys['lyrics'] = 'on'
    return tp.settings(jack_pause='off', focus='off', repeat='one', **keys)


def heavy_96k(raw, cover):
    """31 bands at 96 kHz, 24 bits: what it costs core 1, and whether the
    output and the interface keep up."""
    tracks = [('flac_96k_s24_2ch_noise', None), ('flac_96k_s24_2ch_noise', cover)]
    p = Player(raw, card(eq_cfg(True), tracks), '31 bands at 96 kHz')
    p.until(lambda: any(w for w, _ in p.board.played), 4000, 'the first sound')
    b = p.board
    played_from = len(b.played)
    # Once core 1 has filled its PCM ring, it runs at the stream's pace.
    b.run_for(500)
    start_ms, thread_from = b.ms, b.thread_total
    eq_from, core1_from, head_from = b.core1.eq, b.core1.instructions, out_head(b)
    b.run_for(1500)
    ms = b.ms - start_ms
    budget, budget1 = ms * b.core0_hz / 1000, ms * b.core1_hz / 1000
    zeros = sum(1 for w, _ in b.played[played_from:] if not w)
    sample_bands = 31 * ((out_head(b) - head_from) & 0xFFFFFFFF) // 3
    print(f'31 bands at 96 kHz, 24 bits, {ms} ms: the EQ took '
          f'{100 * (b.core1.eq - eq_from) / budget1:.0f}% of core 1 '
          f'({(b.core1.eq - eq_from) / sample_bands:.2f} instructions per sample and band), core 1 '
          f'was busy {100 * (b.core1.instructions - core1_from) / budget1:.0f}% of its '
          f'{b.core1_hz // 1_000_000} MHz, and the thread got '
          f'{100 * (b.thread_total - thread_from) / budget:.1f}% of core 0; the DMA played '
          f'{zeros} silent words of {len(b.played) - played_from}; {summary(p)}')
    return zeros


def out_head(board):
    """The PCM bytes core 1 has written: its block's out_head."""
    return struct.unpack('<I', board.highram.read(0x01021000 + 0x34, 4))[0]


def worst_44k(raw, cover, elf):
    """31 bands at 44.1 kHz with covers, lyrics, redraws and every key;
    the keys again while the thread decodes a cover, parses lyrics and
    draws a new track."""
    tracks = [('flac_44k1_s16_2ch', None), ('flac_44k1_s16_2ch_left', cover),
              ('aac_square_44k1_2ch', None), ('l3_gap_1', None)]
    cfg = eq_cfg(True, lyrics=True)
    p = Player(raw, card(cfg, tracks, lyrics=LRC), '31 bands at 44.1 kHz', elf=elf)
    results = {}

    def pause_resume(when):
        mark = len(p.board.played)
        up = p.tap(OK_KEY)
        p.run(120)
        results[f'OK (pause) to the fade, {when}'] = p.silence_after(mark) - tp.FADE_MS - up
        mark = len(p.board.played)
        up = p.tap(OK_KEY)
        p.run(30)
        results[f'OK (resume) to sound, {when}'] = p.sound_after(mark) - up
        assert report(p.board)[0] == 1 or when != 'idle', 'OK did not resume'

    def vol_up(when):
        up = p.tap(VOL_UP)
        results[f'Vol+ tap to the DAC, {when}'] = p.volume_write_after(up) - up

    def skip(what, vector):
        """Holds Vol+ into a skip to `vector`: from the long press to its
        first frame played."""
        mark = len(p.board.played)
        long_at = p.hold_vol_up()
        p.run(600)
        info, words = start_words(vector, cfg, True)
        results[f'long Vol+ to the first sample of {what}'] = p.first_sample(mark, info, words) - long_at

    p.until(lambda: any(w for w, _ in p.board.played), 4000, 'the first sound')
    p.tap(OK_KEY)                       # Home: Now Playing, a full frame
    p.settle()
    vol_up('idle')
    results['wheel detent to the DAC, idle'] = p.wheel_turn()
    pause_resume('idle')
    # The next FLAC is already open: the same program; its cover decodes,
    # and the new track is drawn, in the thread, while the keys go on.
    track = report(p.board)[1]
    skip('the next FLAC (its cover decoding)', tracks[1][0])
    busy = p.board.thread_total
    vol_up('during the cover decode')
    pause_resume('during the cover decode')
    assert p.board.thread_total - busy > 2_000_000, 'the thread was not busy meanwhile'
    p.settle()
    # The report is the thread's: it shows the skip once the decode is done.
    assert report(p.board)[1] == track + 1, 'the hold did not skip'
    p.words()
    p.redraws()
    p.settle()
    skip('the AAC (another program, loaded first)', tracks[2][0])
    p.settle()
    skip('the MP3 (another program and rate: the DAC restarts, the EQ is designed for 48 kHz)',
         tracks[3][0])
    p.settle()
    assert report(p.board)[1] == track + 3, 'the holds did not skip to the MP3'
    p.words()
    p.run(500)
    under = p.underruns()
    print(f'31 bands at 44.1 kHz, covers {len(cover) // 1024} KiB, lyrics {len(LRC) // 1024} KiB, '
          f'redraws, keys: {under} underruns; {summary(p)}')
    copies = [(name, n) for name, n, _, ok in p.loads if n > 10_000]
    assert all(ok for *_, ok in p.loads), f'an overlay did not load: {p.loads}'
    assert [n for n, _ in copies].count('lyrics') >= 2 and 'eq' in [n for n, _ in copies], copies
    print('  overlay loader calls from power-on, in order: ' + ', '.join(
        f'{name} at {ms} ms, {n:,} instructions ({n * 1000 / p.board.core0_hz:.2f} ms)'
        f'{"" if ok else ", failed"}' for name, n, ms, ok in p.loads))
    for name, ms in results.items():
        print(f'  {name}: {ms} ms')
    thread_stack, handler_stack, handler_size = p.stacks()
    print(f'  stacks: thread {thread_stack} of 16384 bytes, handlers {handler_stack} of '
          f'{handler_size}')
    # The handlers' stack is sized from this peak (device/src/main.rs).
    assert handler_size - handler_stack >= HANDLER_RESERVE, \
        f'the handlers\' stack has {handler_size - handler_stack} bytes left, under {HANDLER_RESERVE}'
    return p, results, under


def plain_96k(raw, cover):
    """96 kHz, 24 bits, EQ off, a cover and redraws."""
    tracks = [('flac_96k_s24_2ch_noise', None), ('flac_96k_s24_2ch_noise', cover)]
    p = Player(raw, card(eq_cfg(False), tracks), '96 kHz, EQ off')
    p.until(lambda: any(w for w, _ in p.board.played), 4000, 'the first sound')
    p.tap(OK_KEY)
    p.settle()
    p.redraws()
    p.settle()
    mark = len(p.board.played)
    long_at = p.hold_vol_up()
    p.run(1000)
    info, words = start_words(tracks[1][0], None, False)
    # The same file follows itself (repeat one): search past the flush.
    after = next(i for i in range(mark, len(p.board.played)) if p.board.played[i][1] >= long_at)
    first = p.first_sample(after, info, words, True)
    under = p.underruns()
    print(f'96 kHz, 24 bits, EQ off, a cover, redraws: {under} underruns; long Vol+ to the next '
          f'track\'s first sample {first - long_at} ms; {summary(p)}')
    return under, first - long_at


def reload_192k(raw, elf):
    """A gapless join at 192 kHz, 24 bits, from FLAC to ALAC: core 1 loads
    another program between them, and the output plays on from what it
    staged (output::STAGED, 64 KiB: 42.7 ms at this rate). Returns the
    milliseconds from the last word of the FLAC staged to core 1's first
    word of the ALAC, and what was left staged then."""
    sys.path.insert(0, str(FIRMWARE / 'tools'))
    import ram_map
    staged, size = next((a, n) for a, n, name in ram_map.symbols(elf) if name == 'neo_device::output::STAGED')
    count = (size - 16) // 4                    # the words, then head and tail
    second = 'alac_sweep_192k_s24_2ch'
    volume = tp.fat32([('NEOCE   CFG', tp.settings(jack_pause='off', focus='off')),
                       ('00TRACK FLA', flac('flac_192k_s24_2ch', 'Track 0', None)),
                       ('01TRACK M4A', (tp.VECTORS / test_ui.vector_info(second)['file']).read_bytes())])
    p = Player(raw, volume, 'reload at 192 kHz')
    p.until(lambda: any(w for w, _ in p.board.played), 4000, 'the first sound')
    out_head = lambda: struct.unpack('<I', bytes(p.board.uc.mem_read(0x01021034, 4)))[0]  # noqa: E731
    moved, last, before, reset, came = None, None, out_head(), False, None
    while came is None:
        assert p.board.ms < 6000, 'the ALAC never decoded'
        p.lap()
        head, tail = struct.unpack('<II', bytes(p.board.uc.mem_read(staged + 4 * count, 8)))
        produced = out_head()
        # The new program counts its PCM from 0.
        reset |= produced < before
        before = produced
        if reset and produced:
            # Before `moved` takes this lap: the ALAC may be staged in it.
            came = (p.board.ms - moved, (head - tail) & 0xFFFFFFFF)
        if head != last:
            moved, last = p.board.ms, head
    p.run(300)
    under = p.underruns()
    ms, left = came
    print(f'192 kHz, 24 bits, FLAC to ALAC with no gap: core 1 sent the ALAC\'s first word {ms} ms '
          f'after the FLAC\'s last was staged, {left / 384:.1f} ms still staged; '
          f'{under} underruns')
    return under, ms


def reindex(raw, cover):
    """Vol+ through a rebuild of the index: the card goes back in without
    its index file, and its last track plays on while the library comes
    up in the thread's slices."""
    cfg = tp.settings(jack_pause='off', focus='off', repeat='one', last='/00TRACK.FLA')
    p = Player(raw, card(cfg, [('flac_44k1_s16_2ch', None)], filler=120), 're-index')
    p.until(lambda: any(w for w, _ in p.board.played), 4000, 'the first sound')
    p.board.card_in = False
    p.run(400)
    # Back in as it was before the image wrote it: no /NEOCE.IDX.
    p.board.sd.card.written.clear()
    p.board.card_in = True
    inserted = p.board.ms
    played_from, under = len(p.board.played), p.underruns()
    p.thread_pass = 0
    taps, up = [], None
    while p.board.ms - inserted < 8000:
        tap = p.tap(VOL_UP)
        p.run(20)
        taps.append((tap, p.volume_write_after(tap)))
        if test_boot.library_how(p.board)[1]:
            up = p.board.ms
            break
    during = [(at - tap) for tap, at in taps if at is not None]
    assert up and during, 're-index did not end or no tap was answered'
    assert test_boot.library_how(p.board) == (1, 2), 'the rebuild did not write /NEOCE.IDX'
    sound = [ms for w, ms in p.board.played[played_from:] if w]
    assert sound and sound[0] < up, 'the last track did not play during the rebuild'
    assert p.underruns() == under, f'{p.underruns() - under} underruns during the rebuild'
    print(f're-index: the rebuild ended {up - inserted} ms after the card went in, the last track '
          f'playing from {sound[0] - inserted} ms with no underrun; {len(during)} Vol+ taps '
          f'meanwhile reached the DAC in at most {max(during)} ms; longest thread pass '
          f'{p.thread_pass} instructions ({p.thread_pass * 1000 // p.board.core0_hz} ms)')
    # Out and back in with the index it wrote: the index is usable at
    # once, and the census checks it while the track plays and Vol+ taps.
    p.board.card_in = False
    p.run(400)
    p.board.card_in = True
    inserted, under = p.board.ms, p.underruns()
    p.thread_pass = 0
    checks = []
    while not test_boot.library_check(p.board)[0] or len(checks) < 4:
        assert p.board.ms - inserted < 8000, 'the census did not end'
        tap = p.tap(VOL_UP)
        p.run(20)
        checks.append(p.volume_write_after(tap))
        checks[-1] = None if checks[-1] is None else checks[-1] - tap
    check, mounted, up, ended = test_boot.library_check(p.board)
    assert check == 1 and test_boot.library_how(p.board) == (1, 1), \
        f'the census did not agree with the index: {check}'
    assert p.underruns() == under, f'{p.underruns() - under} underruns during the census'
    answered = [ms for ms in checks if ms is not None]
    assert answered, 'no tap was answered during the census'
    walked = p.board.ms - p.since[0]
    assert p.drift() == 0, f're-index: the image\'s clock lost {p.drift()} of {walked} ms'
    print(f're-index and recheck: the image\'s clock counted all {walked} ms (drift 0 ms); longest '
          f'waits: SysTick {us(p.board, p.board.waits.get(SYSTICK, 0))} us, keys (PendSV) '
          f'{us(p.board, p.board.waits.get(PENDSV, 0))} us')
    print(f'recheck: the index was usable {up - mounted} ms after the mount and the census agreed '
          f'{ended - mounted} ms after it, with no underrun; {len(answered)} Vol+ taps reached the '
          f'DAC in at most {max(answered)} ms; longest thread pass {p.thread_pass} instructions '
          f'({p.thread_pass * 1000 // p.board.core0_hz} ms)')
    return max(max(during), max(answered))


def main():
    path = Path(sys.argv[1]) if len(sys.argv) > 1 else FIRMWARE / 'out' / 'neo.img'
    elf = Path(sys.argv[2]) if len(sys.argv) > 2 else FIRMWARE / 'target' / 'thumbv7m-none-eabi' / 'release' / 'neo-device'
    raw = path.read_bytes()
    started = time.monotonic()
    cover = jpeg(1200, 3)
    print(f'one instruction per cycle (assumed); cover a {len(cover) // 1024} KiB 1200 x 1200 '
          f'baseline JPEG')
    _, results, under = worst_44k(raw, cover, elf)
    plain_under, plain_skip = plain_96k(raw, cover)
    walk_key = reindex(raw, cover)
    reload_under, _ = reload_192k(raw, elf)
    heavy = heavy_96k(raw, cover)
    keys = {k: v for k, v in results.items() if 'long Vol+' not in k}
    skips = {k: v for k, v in results.items() if 'long Vol+' in k and 'program' not in k}
    reloads = {k: v for k, v in results.items() if 'program' in k}
    assert under == 0 and plain_under == 0, 'underruns under the interface and card load'
    assert reload_under == 0, 'a program reload at 192 kHz ran the output dry'
    assert heavy == 0, f'31 bands at 96 kHz: {heavy} silent words'
    assert max(keys.values()) < KEY_MS and walk_key < KEY_MS, f'a key took {keys}, {walk_key}'
    assert max(skips.values()) < SKIP_MS and plain_skip < SKIP_MS, f'a skip took {skips}'
    print(f'test_latency: keys within {max(max(keys.values()), walk_key)} ms (target {KEY_MS}), '
          f'skips within {max(max(skips.values()), plain_skip)} ms (target {SKIP_MS}) when the '
          f'program stays, {", ".join(f"{v} ms" for v in reloads.values())} when it is reloaded '
          f'(not held to the target), no underrun; '
          f'a reload at 192 kHz joins with no underrun; 31 bands at 96 kHz play with no silent word; '
          f'{time.monotonic() - started:.0f} s')


if __name__ == '__main__':
    main()
