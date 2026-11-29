#!/usr/bin/env python3
"""Rewrite /NEOCE.CFG and /NEOCE.IDX in place, in emulation, with the
sd-write build.

Builds module 0 with `--features sd-write` into its own target directory,
packs it, and boots it on a FAT32 card (test_play's writer) whose root holds
a 1 KiB settings file split over two clusters that are not adjacent, a text
file, a 4 KiB index file and a folder with a FLAC track. At boot the image
indexes the card and writes the index image into the first sectors of
/NEOCE.IDX. A tap of Vol+ changes the volume; 3 s later it must have
written exactly the settings file's two sectors, with the new volume and
every other key as it read them. The FAT, the directories and every other
block stay untouched. Booted again on the card as written, it must load the
index (the same tracks, fewer block reads than building it) and write
nothing. The pinned image (without the feature) never writes; test_boot.py
checks that.

Needs: ./build.sh (target/core1) and the core-1 vectors.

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
import machine  # noqa: E402
from machine import CORE1_BUILD  # noqa: E402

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
    flac = (test_play.VECTORS / 'flac_44k1_s16_2ch_left.flac').read_bytes()
    source, total = test_play.fat32([
        ('NEOCE   CFG', SETTINGS.ljust(1024, b'\n')),
        ('README  TXT', b'x' * 600),
        ('NEOCE   IDX', bytes(4096)),
        ('MUSIC      ', [('A       FLA', flac)]),
    ])
    blocks = {lba: source(lba) for lba in range(total) if any(source(lba))}
    # Clusters: NEOCE.CFG 3 and 4, README 5 and 6, NEOCE.IDX 7 to 14,
    # MUSIC 15, A.FLA from 16. Chain the settings 3 -> free instead of
    # 3 -> 4, so its second sector is far from its first.
    free = 16 + (len(flac) + 511) // 512
    for copy in range(test_play.FATS):
        lba = test_play.RESERVED + copy * test_play.FAT_SECTORS
        table = bytearray(blocks[lba])
        table[3 * 4:3 * 4 + 4] = free.to_bytes(4, 'little')
        table[4 * 4:4 * 4 + 4] = (0).to_bytes(4, 'little')
        table[free * 4:free * 4 + 4] = test_play.EOC.to_bytes(4, 'little')
        blocks[lba] = bytes(table)
    blocks[test_play.DATA + free - 2] = blocks.pop(test_play.DATA + 4 - 2)
    return blocks, total, [test_play.DATA + 3 - 2, test_play.DATA + free - 2]


def library_counts(board):
    """Folders, tracks, playlists, dropped, words: after the listing."""
    import struct
    bss = bytes(board.uc.mem_read(board.bss[0], board.bss[1] - board.bss[0]))
    at = bss.find(test_boot.LISTING_MAGIC)
    return struct.unpack_from('<5I', bss, at + 24 + 4096)


def writes(board):
    return sorted({int(e.split()[2]) for e in board.sd_events if e.startswith('block w')})


def main():
    raw = build()
    before, total, sectors = card()
    board, _, _ = test_boot.boot(raw, card=(lambda lba: before.get(lba, bytes(512)), total))
    counts = library_counts(board)
    assert counts[1] == 1, f'indexed {counts}'
    built_reads = sum(1 for e in board.sd_events if e.startswith('block r'))
    image = 4 * (16 + counts[4])
    index_at = test_play.DATA + 7 - 2
    index_sectors = list(range(index_at, index_at + (image + 511) // 512))
    assert writes(board) == index_sectors, f'boot wrote {writes(board)}, not the index {index_sectors}'
    assert board.sd.card.block(index_at)[:4] == b'NIX1'
    # A tap of Vol+ (the wheel scrolls Home's list) steps the volume.
    board.ladder = 20
    for _ in range(60):
        board.tick()
        board.lap(test_boot.REDRAW_LIMIT)
    board.ladder = machine.NO_KEY
    for _ in range(3100):
        board.tick()
        board.lap(test_play.LAP_LIMIT)
    written = writes(board)
    assert written == sorted(index_sectors + sectors), \
        f'wrote blocks {written}, not the index and the settings file at {sectors}'
    text = b''.join(board.sd.card.block(lba) for lba in sectors)
    lines = text.rstrip(b'\n').decode().splitlines()
    keys = dict(line.split(' ', 1) for line in lines[1:])
    assert lines[0] == 'neo-settings 1', lines[0]
    assert keys['volume'] in ('39', '41'), f'volume {keys["volume"]}'
    assert (keys['eq'], keys['replaygain'], keys['repeat']) == ('on', 'album', 'all'), keys
    assert len(text) == 1024 and text.endswith(b'\n')
    for lba, block in before.items():
        if lba not in written:
            assert board.sd.card.block(lba) == block, f'block {lba} changed'

    after = {**before, **board.sd.card.written}
    again, _, _ = test_boot.boot(raw, card=(lambda lba: after.get(lba, bytes(512)), total))
    assert library_counts(again) == counts, f'{library_counts(again)} loaded, {counts} built'
    reads = [int(e.split()[2]) for e in again.sd_events if e.startswith('block r')]
    # The interface reads the playing track's tags for its cover, but the
    # walk, which probes and reads every file, does not run.
    assert len(reads) < built_reads, f'{len(reads)} block reads, {built_reads} building: the index ' \
        'did not load'
    assert not writes(again), f'the second boot wrote {writes(again)}'
    print(f'test_settings_write: the sd-write build wrote its index image into /NEOCE.IDX '
          f'({len(index_sectors)} sectors) and rewrote /NEOCE.CFG in place (blocks {sectors}, a '
          f'fragmented chain) with volume {keys["volume"]} and every other key kept; nothing else '
          f'changed. Booted again, it loaded the index ({len(reads)} block reads, {built_reads} '
          f'building it) and wrote nothing')


if __name__ == '__main__':
    main()
