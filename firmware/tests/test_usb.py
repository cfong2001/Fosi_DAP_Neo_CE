#!/usr/bin/env python3
"""USB mass storage in emulation: the player as a USB device on
tests/usb_model.py's controller, with a host that enumerates it and reads
and writes the card.

The image boots under tests/machine.py with core 1, on a FAT32 card
(test_settings_write's) with one FLAC track and settings that repeat it,
and plays it.

1. A charger: VBUS without a host. The player connects, sees no bus
   reset within 2 s, disconnects, and plays on throughout.
2. A computer at high speed: VBUS and a host. The host enumerates the
   device (the descriptors and strings must be stock's identity), reads
   the capacity, INQUIRY and the volume's first blocks (equal to the
   card), and times a 1 MiB read. It then writes two files through a FAT
   image: mtools copies a FLAC track into /MUSIC and a 1 MiB file into
   the root of a copy of the card, and the host writes every block that
   changed, in runs, timing them. It reads the runs back. Meanwhile
   playback is stopped (the output plays only silence), every card block moved
   is one the host asked for, and the panel shows ui-sim's USB screen
   pixel for pixel. The cable comes out: the card must then equal the
   mtools image and pass fsck.fat clean, and the player opens the card
   again and rebuilds its index, now with two tracks; the volume passes
   fsck.fat again after the index is written.
3. A computer at full speed that ejects the card (START STOP UNIT): the
   session ends with the cable still in, the player opens the card again,
   and charges until the cable comes out.

Prints the transfer speeds in emulated time. Needs ./build.sh, mtools,
fsck.fat and cargo (for ui-sim).

Usage: python3 firmware/tests/test_usb.py [image]
"""
import os
import random
import struct
import subprocess
import sys
import tempfile
import time
from pathlib import Path

FIRMWARE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(FIRMWARE / 'tests'))
import machine  # noqa: E402
import panel  # noqa: E402
import test_boot  # noqa: E402
import test_play  # noqa: E402
import test_settings_write as tsw  # noqa: E402
import usb_model  # noqa: E402

DEVICE = bytes.fromhex('12010002000000401b070332000201020301')
NAME = 'Fosi Audio DAP Neo DAC'
INQUIRY = b'\x00\x80\x00\x00\x1f\x00\x00\x00Fosi    Audio DSP Neo   1.00'
LISTEN_MS = 2000
SESSION_LIMIT_MS = 120_000
UP_LIMIT_MS = 30_000
MIB = 1024 * 1024
RUN_BLOCKS = 128            # blocks a WRITE (10) carries at most, as Linux's 64 KiB
SIM = FIRMWARE / 'crates' / 'ui-sim'


def report(board):
    return test_play.report(board)


def tracks(board):
    """The library's track count (library.rs, Listing)."""
    bss = bytes(board.uc.mem_read(board.bss[0], board.bss[1] - board.bss[0]))
    at = bss.find(test_boot.LISTING_MAGIC)
    return struct.unpack_from('<5I', bss, at + 24 + 4096)[1]


def card_now(board, before):
    return {**before, **dict(board.sd.card.log)}


def image_file(blocks, total, path):
    with open(path, 'wb') as f:
        f.truncate(total * 512)
        for lba, block in blocks.items():
            if any(block):
                f.seek(lba * 512)
                f.write(block)


def read_image(path):
    data = Path(path).read_bytes()
    return {i // 512: data[i:i + 512] for i in range(0, len(data), 512) if any(data[i:i + 512])}


def runs(lbas):
    """Contiguous runs of the sorted block numbers, each at most RUN_BLOCKS."""
    out = []
    for lba in sorted(lbas):
        if out and out[-1][0] + out[-1][1] == lba and out[-1][1] < RUN_BLOCKS:
            out[-1][1] += 1
        else:
            out.append([lba, 1])
    return out


def run_until(board, done, limit_ms, what, step=5):
    start = board.ms
    while not done():
        assert board.ms - start < limit_ms, f'{what} not within {limit_ms} ms'
        board.run_for(step)
    return board.ms - start


def sd_blocks(board, since):
    events = board.sd_events[since:]
    return (sum(1 for e in events if e.startswith('block r')),
            sum(1 for e in events if e.startswith('block w')))


def usb_screen(read_kib, written_kib):
    """ui-sim's USB screen with the emulated player's state around it."""
    script = '\n'.join(['clock off', 'battery off', 'bluetooth off', 'headphones on', 'theme dark',
                        'theater on', f'usb connected {read_kib} {written_kib}', 'shot usb', ''])
    with tempfile.TemporaryDirectory() as out:
        path = Path(out) / 'usb.txt'
        path.write_text(script)
        subprocess.run(['cargo', 'run', '-q', '-p', 'neo-ui-sim', '--', '--out', out, str(path)],
                       cwd=FIRMWARE, check=True)
        return panel.png_pixels((Path(out) / 'usb.png').read_bytes())


def charger(board):
    played = len(board.played)
    board.usb_power = True
    run_until(board, lambda: board.usb.connected(), 500, 'the controller connecting')
    board.run_for(LISTEN_MS + 200)
    assert not board.usb.connected(), 'still connected 2.2 s after VBUS with no bus reset'
    assert report(board)[0] == 1, 'playback stopped for a charger'
    assert len(board.played) > played + 44100, 'the output stalled for a charger'
    board.usb_power = False
    board.run_for(50)
    print('charger: connected, no bus reset within 2 s, disconnected; playback went on')


def choose_disk(host):
    """The first bus reset opens the mode chooser. Leave it alone: after
    its countdown the player takes the USB disk and connects again."""
    yield from host.attach()
    yield ('wait', 5500)


def computer(board, before, total):
    host = usb_model.Host('high')
    hz = board.core0_hz
    seen = {}
    with tempfile.TemporaryDirectory() as tmp:
        target = Path(tmp) / 'card.img'

        def script():
            yield from choose_disk(host)
            seen['enumerated'] = yield from host.enumerate()
            seen['start_ms'] = board.ms
            seen['start_sd'] = len(board.sd_events)
            seen['card'] = card = card_now(board, before)
            seen['capacity'] = yield from host.capacity()
            data, _, status = yield from host.command(bytes([0x12, 0, 0, 0, 36, 0]), 36)
            seen['inquiry'] = (data, status)
            data, _, status = yield from host.command(bytes(6))
            seen['ready'] = status
            data, _, status = yield from host.command(bytes([0x1A, 0, 0x3F, 0, 4, 0]), 4)
            seen['mode'] = data
            asked = [0, 0]
            head = yield from host.read10(0, 64)
            asked[0] += 64
            assert all(head[i * 512:i * 512 + 512] == card.get(i, bytes(512)) for i in range(64)), \
                'the first blocks read differ from the card'
            start = board.now()
            first = test_play.DATA + 1000
            for at in range(0, MIB // 512, RUN_BLOCKS):
                got = yield from host.read10(first + at, RUN_BLOCKS)
                assert got == b''.join(card.get(first + at + i, bytes(512)) for i in range(RUN_BLOCKS))
            asked[0] += MIB // 512
            seen['read_s'] = (board.now() - start) / hz
            # Two files written through a FAT image of the card.
            image_file(card, total, target)
            new = Path(tmp) / 'NEW.FLA'
            new.write_bytes(test_play.VECTORS.joinpath('flac_44k1_s16_2ch.flac').read_bytes())
            big = Path(tmp) / 'BIG.BIN'
            big.write_bytes(random.Random(5).randbytes(MIB))
            for src, dst in ((new, '::/MUSIC/NEW.FLA'), (big, '::/BIG.BIN')):
                subprocess.run(['mcopy', '-i', str(target), str(src), dst], check=True,
                               env=dict(os.environ, MTOOLS_SKIP_CHECK='1'))
            want = read_image(target)
            changed = {lba for lba in set(want) | set(card) if want.get(lba, bytes(512)) != card.get(lba, bytes(512))}
            seen['want'], seen['runs'] = want, runs(changed)
            start = board.now()
            for lba, count in seen['runs']:
                data = b''.join(want.get(lba + i, bytes(512)) for i in range(count))
                residue, status = yield from host.write10(lba, data)
                assert (residue, status) == (0, 0), (lba, count, residue, status)
                asked[1] += count
            seen['write_s'] = (board.now() - start) / hz
            seen['written'] = len(changed)
            for lba, count in seen['runs']:
                got = yield from host.read10(lba, count)
                assert got == b''.join(want.get(lba + i, bytes(512)) for i in range(count)), lba
                asked[0] += count
            seen['asked'] = asked
            # What the output played once the ring it held had drained.
            seen['sound'] = sum(1 for w, ms in board.played if ms >= seen['start_ms'] + 300 and w)
            # The screen's last change, then its next repaint.
            yield ('wait', 300)
            seen['frame'] = panel.Frame().feed(board.panel).pixels
            seen['sd'] = sd_blocks(board, seen['start_sd'])
            return True

        board.usb.plug(script())
        board.usb_power = True
        took = run_until(board, lambda: board.usb.host is None, SESSION_LIMIT_MS, 'the host\'s session')
        assert board.usb.ended is True, f'the host ended with {board.usb.ended}'
        assert not board.usb.errors, board.usb.errors
    e = seen['enumerated']
    assert e['device'] == DEVICE, e['device'].hex()
    assert e['strings'] == [NAME, NAME, 'USBV1.00'], e['strings']
    assert e['config'][2] == 32 and e['config'][9:18] == bytes([9, 4, 0, 0, 2, 8, 6, 0x50, 0])
    assert struct.unpack_from('<H', e['config'], 22)[0] == 512, 'high-speed bulk packets'
    assert e['max_lun'] == b'\x00'
    # The card's CSD counts whole 512 KiB units (mmc_model.py).
    blocks = ((total + 1023) // 1024) * 1024
    assert seen['capacity'] == (blocks, 512), (seen['capacity'], blocks)
    assert seen['inquiry'] == (INQUIRY, 0), seen['inquiry']
    assert seen['ready'] == 0 and seen['mode'] == bytes([3, 0, 0, 0]), (seen['ready'], seen['mode'])
    assert seen['sound'] == 0, f'{seen["sound"]} words of sound played during the session'
    assert seen['sd'] == tuple(seen['asked']), \
        f'card blocks moved {seen["sd"]}, the host asked for {seen["asked"]}'
    read_kib, written_kib = seen['asked'][0] // 2, seen['asked'][1] // 2
    want_frame = usb_screen(read_kib, written_kib)
    diff = sum(1 for a, b in zip(seen['frame'], want_frame) if a != b)
    assert diff == 0, f'the USB screen differs from ui-sim in {diff} pixels'
    unplug_log = len(board.sd.card.log)
    after = card_now(board, before)
    want = seen['want']
    differs = [lba for lba in set(after) | set(want) if after.get(lba, bytes(512)) != want.get(lba, bytes(512))]
    assert not differs, f'the card differs from the mtools image at blocks {sorted(differs)[:8]}'
    tsw.check_clean(after, total, 'the card as the computer left it')
    board.usb.unplug()
    board.usb_power = False
    up = run_until(board, lambda: tracks(board) == 2 and test_boot.library_how(board)[1] == 2,
                   UP_LIMIT_MS, 'the library rebuilt with two tracks')
    board.run_for(500)
    final = card_now(board, before)
    tsw.check_clean(final, total, 'the card once the index was rebuilt')
    idx_writes = len(board.sd.card.log) - unplug_log
    assert idx_writes > 0, 'the rebuilt index was not written'
    read_mb = MIB / seen['read_s'] / 1e6
    write_mb = seen['written'] * 512 / seen['write_s'] / 1e6
    print(f'computer: enumerated at high speed as {NAME!r} (0x071b:0x3203), {blocks} blocks; '
          f'read 1 MiB at {read_mb:.2f} MB/s, wrote {seen["written"]} blocks in '
          f'{len(seen["runs"])} runs at {write_mb:.2f} MB/s (emulated time); session '
          f'{took} ms; the card equals the mtools image and fsck.fat passes; the USB screen equals '
          f'ui-sim; unplugged, the index was rebuilt with 2 tracks in {up} ms and written in '
          f'{idx_writes} blocks, fsck.fat clean')
    return read_mb, write_mb


def eject(board, before):
    host = usb_model.Host('full')
    seen = {}

    def script():
        yield from choose_disk(host)
        e = yield from host.enumerate()
        seen['packet'] = struct.unpack_from('<H', e['config'], 22)[0]
        _, _, seen['ready'] = yield from host.command(bytes(6))
        _, _, seen['allow'] = yield from host.command(bytes([0x1E, 0, 0, 0, 0, 0]))
        _, _, seen['eject'] = yield from host.command(bytes([0x1B, 0, 0, 0, 2, 0]))
        return True

    board.usb.plug(script())
    board.usb_power = True
    run_until(board, lambda: board.usb.host is None, SESSION_LIMIT_MS, 'the ejecting session')
    assert (seen['packet'], seen['ready'], seen['allow'], seen['eject']) == (64, 0, 0, 0), seen
    run_until(board, lambda: not board.usb.connected(), 1000, 'the disconnect after the eject')
    run_until(board, lambda: test_boot.library_how(board)[0] == 1 and tracks(board) == 2,
              UP_LIMIT_MS, 'the card opened again after the eject')
    board.run_for(LISTEN_MS + 500)
    assert not board.usb.connected(), 'connected again with the cable still in after an eject'
    board.usb_power = False
    board.run_for(100)
    tsw.check_clean(card_now(board, before), board.sd.card.total, 'the card after the eject')
    print('eject: full speed, 64-byte bulk packets; START STOP UNIT ended the session with the '
          'cable in, the card opened again, and the player charged until it came out')


def main():
    path = Path(sys.argv[1]) if len(sys.argv) > 1 else FIRMWARE / 'out' / 'neo.img'
    raw = path.read_bytes()
    started = time.monotonic()
    # Repeat all, so the one-second track plays throughout.
    before, total = tsw.card([('NEOCE   CFG', tsw.SETTINGS.ljust(1024, b'\n')), ('README  TXT', b'x' * 600),
                              ('MUSIC      ', [('A       FLA', tsw.flac())])])
    tsw.check_clean(before, total, 'the fresh card')
    board = tsw.boot_on(raw, before, total, core1=True)
    board.pins[machine.POWER_KEY] = 0
    assert tracks(board) == 1, tracks(board)
    run_until(board, lambda: report(board)[0] == 1, 5000, 'playback')
    charger(board)
    read_mb, write_mb = computer(board, before, total)
    eject(board, before)
    print(f'test_usb: passed in {time.monotonic() - started:.0f} s (read {read_mb:.2f} MB/s, '
          f'write {write_mb:.2f} MB/s emulated)')


if __name__ == '__main__':
    main()
