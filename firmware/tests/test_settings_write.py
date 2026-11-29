#!/usr/bin/env python3
"""Rewrite /NEOCE.CFG in place, in emulation, with the sd-write build.

Builds module 0 with `--features sd-write` into its own target directory,
packs it, and boots it on a FAT32 card (test_play's writer) whose root holds
a 1 KiB settings file split over two clusters that are not adjacent, a
directory and a text file. A turn of the wheel changes the volume; 3 s
later the image must have written exactly the settings file's two sectors,
with the new volume and every other key as it read them, and the FAT, the
directories and every other block untouched. The pinned image (without
the feature) never writes; test_boot.py checks that.

Needs: ./build.sh (target/core1).

Usage: python3 firmware/tests/test_settings_write.py
"""
import os
import subprocess
import sys
from pathlib import Path

FIRMWARE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(FIRMWARE / 'tests'))
import test_boot  # noqa: E402
import test_play  # noqa: E402
from machine import CORE1_BUILD, WHEEL_A, WHEEL_B  # noqa: E402

TARGET = FIRMWARE / 'target' / 'sd-write'
SETTINGS = (b'neo-settings 1\nvolume 40\neq on\nreplaygain album\nrepeat all\n'
            b'last /MUSIC/A.FLAC\n')


def build():
    env = dict(os.environ, CARGO_TARGET_DIR=str(TARGET))
    subprocess.run(['cargo', 'build', '-q', '--release', '--locked', '-p', 'neo-device', '--target',
                    'thumbv7m-none-eabi', '--features', 'sd-write'], cwd=FIRMWARE, env=env, check=True)
    out = TARGET / 'neo-sd-write.img'
    subprocess.run([sys.executable, 'tools/pack.py', '--elf',
                    str(TARGET / 'thumbv7m-none-eabi' / 'release' / 'neo-device'), '--core1',
                    str(CORE1_BUILD), '--out', str(out)], cwd=FIRMWARE, check=True,
                   capture_output=True)
    return out.read_bytes()


def card():
    # The settings file's two sectors sit in clusters split by the text
    # file's: write README first, then move the second half by hand.
    source, total = test_play.fat32([
        ('NEOCE   CFG', SETTINGS.ljust(1024, b'\n')),
        ('MUSIC      ', None),
        ('README  TXT', b'x' * 600),
    ])
    blocks = {lba: source(lba) for lba in range(total) if any(source(lba))}
    data = test_play.DATA
    # NEOCE.CFG has clusters 3 and 4, MUSIC 5, README 6 and 7. Chain the
    # settings 3 -> 8 instead of 3 -> 4, its second sector at cluster 8.
    fat_lba = test_play.RESERVED
    for copy in range(test_play.FATS):
        lba = fat_lba + copy * test_play.FAT_SECTORS
        table = bytearray(blocks[lba])
        table[3 * 4:3 * 4 + 4] = (8).to_bytes(4, 'little')
        table[4 * 4:4 * 4 + 4] = (0).to_bytes(4, 'little')
        table[8 * 4:8 * 4 + 4] = test_play.EOC.to_bytes(4, 'little')
        blocks[lba] = bytes(table)
    blocks[data + 8 - 2] = blocks.pop(data + 4 - 2)
    return (lambda lba: blocks.get(lba, bytes(512))), total, blocks


def main():
    raw = build()
    source, total, before = card()
    board, _, _ = test_boot.boot(raw, card=(source, total))
    assert not any(e.startswith('block w') for e in board.sd_events), 'wrote at boot'
    for a, b in ((0, 1), (1, 1), (1, 0), (0, 0)):
        board.pins.update({WHEEL_A: a, WHEEL_B: b})
        board.lap(test_boot.REDRAW_LIMIT)
    for _ in range(3100):
        board.tick()
        board.lap(test_play.LAP_LIMIT)
    written = sorted({int(e.split()[2]) for e in board.sd_events if e.startswith('block w')})
    sectors = [test_play.DATA + 3 - 2, test_play.DATA + 8 - 2]
    assert written == sectors, f'wrote blocks {written}, not the settings file at {sectors}'
    text = b''.join(board.sd.card.block(lba) for lba in sectors)
    lines = text.rstrip(b'\n').decode().splitlines()
    keys = dict(line.split(' ', 1) for line in lines[1:])
    assert lines[0] == 'neo-settings 1', lines[0]
    assert keys['volume'] in ('39', '41'), f'volume {keys["volume"]}'
    assert (keys['eq'], keys['replaygain'], keys['repeat']) == ('on', 'album', 'all'), keys
    assert len(text) == 1024 and text.endswith(b'\n')
    for lba, block in before.items():
        if lba not in sectors:
            assert board.sd.card.block(lba) == block, f'block {lba} changed'
    print(f'test_settings_write: the sd-write build rewrote /NEOCE.CFG in place (blocks {written}, '
          f'two clusters apart) with volume {keys["volume"]} and every other key kept; nothing else '
          f'on the card changed')


if __name__ == '__main__':
    main()
