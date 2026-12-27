#!/usr/bin/env python3
"""Card writes in emulation: the default image creates, grows and rewrites
/NEOCE.IDX and /NEOCE.CFG in the card's root, and a power cut after any one
of its block writes leaves a volume fsck.fat accepts.

Each card is a FAT32 volume (test_play's writer) with a valid FSInfo
sector. fsck.fat -n checks every state: the card as written, and the card
as a power cut after each write would leave it. A cut state may show
only lost clusters, the first FAT copy ahead of the second, and FSInfo's
free count marked unknown (firmware/DESIGN.md, "Card writes"); a finished
write leaves a volume fsck.fat passes clean. Blocks outside the FATs,
FSInfo, the root directory and the two files' clusters never change.

1. A card without either file: the boot builds the index and creates
   /NEOCE.IDX; a tap of Vol+ creates /NEOCE.CFG 3 s later, with the new
   volume. Booted again, it loads the index (fewer block reads than the
   build), resumes the last track, and writes nothing.
2. A card whose /NEOCE.IDX is too small and whose 1 KiB /NEOCE.CFG lies on
   two clusters that are not adjacent: the index file is written anew and
   its old cluster freed; the settings are rewritten in place, exactly
   their two sectors.
3. The low-battery switch-off writes a changed setting before the power
   goes.
4. The read-only build (`--features read-only`) has no card write in its
   code, builds the index in RAM and writes nothing.

Needs: ./build.sh (target/core1), the core-1 vectors and fsck.fat.

Usage: python3 firmware/tests/test_settings_write.py
"""
import os
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

FIRMWARE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(FIRMWARE / 'tests'))
import test_boot  # noqa: E402
import test_play  # noqa: E402
import machine  # noqa: E402
from machine import CORE1_BUILD, GPIO2_DR, POWER_HOLD  # noqa: E402

READ_ONLY = FIRMWARE / 'target' / 'read-only'
SETTINGS = (b'neo-settings 1\nvolume 40\neq on\nreplaygain album\nrepeat all\n'
            b'last /MUSIC/A.FLA\n')
FSINFO = 1
# What fsck.fat may say of a state a power cut leaves.
CUT_OK = ('Reclaimed ', 'FATs differ but appear to be intact.', 'Using first FAT.',
          'Free cluster summary uninitialized', 'Leaving filesystem unchanged.')


def build_read_only():
    env = dict(os.environ, CARGO_TARGET_DIR=str(READ_ONLY))
    # Built as build.sh builds module 0, which only fits with its flags.
    subprocess.run(['tools/build-device.sh', '-q', '--features', 'read-only'], cwd=FIRMWARE, env=env,
                   check=True)
    elf = READ_ONLY / 'thumbv7m-none-eabi' / 'release' / 'neo-device'
    out = READ_ONLY / 'neo-read-only.img'
    subprocess.run([sys.executable, 'tools/pack.py', '--elf', str(elf), '--core1', str(CORE1_BUILD),
                    '--out', str(out)], cwd=FIRMWARE, check=True, capture_output=True)
    return out.read_bytes(), elf


def fat_entries(blocks, copy=0):
    base = test_play.RESERVED + copy * test_play.FAT_SECTORS
    table = b''.join(blocks.get(base + i, bytes(512)) for i in range(test_play.FAT_SECTORS))
    return struct.unpack(f'<{len(table) // 4}I', table)


def with_fsinfo(blocks):
    """Puts a valid FSInfo sector with the true free count at block 1, and
    makes the rest of test_play's volume what fsck.fat expects: a backup
    boot sector at block 6 and no label it cannot find in the root."""
    boot = bytearray(blocks[0])
    boot[71:82] = b'NO NAME    '
    blocks[0] = blocks[6] = bytes(boot)
    fat = fat_entries(blocks)
    free = sum(1 for c in range(2, test_play.CLUSTERS + 2) if fat[c] & 0x0FFFFFFF == 0)
    info = bytearray(512)
    struct.pack_into('<I', info, 0, 0x41615252)
    struct.pack_into('<III', info, 484, 0x61417272, free, 3)
    struct.pack_into('<I', info, 508, 0xAA550000)
    blocks[FSINFO] = bytes(info)
    return blocks


def card(entries):
    source, total = test_play.fat32(entries)
    blocks = {lba: source(lba) for lba in range(total) if any(source(lba))}
    return with_fsinfo(blocks), total


def fsck(blocks, total):
    """fsck.fat -n on the card: its exit code and its complaints."""
    with tempfile.NamedTemporaryFile(suffix='.img') as f:
        f.truncate(total * 512)
        for lba, block in blocks.items():
            if any(block):
                f.seek(lba * 512)
                f.write(block)
        f.flush()
        r = subprocess.run(['fsck.fat', '-n', f.name], capture_output=True, text=True)
    lines = [line.strip() for line in r.stdout.splitlines()[1:] if line.strip()]
    return r.returncode, [line for line in lines if not line.startswith(f.name)]


def check_clean(blocks, total, what):
    code, said = fsck(blocks, total)
    assert code == 0 and not said, f'{what}: fsck.fat says {said} (exit {code})'


def check_cuts(before, log, total, what):
    """fsck.fat on the card a power cut after each of `log`'s writes leaves."""
    state = dict(before)
    lost = 0
    for k, (lba, block) in enumerate(log, 1):
        state[lba] = block
        code, said = fsck(state, total)
        bad = [line for line in said if not line.startswith(CUT_OK)]
        assert not bad, f'{what}: cut after write {k} of {len(log)} (block {lba}): {bad}'
        lost += any(line.startswith('Reclaimed') for line in said)
    return len(log), lost


def root_files(blocks):
    """The root's live 8.3 entries: name -> (first cluster, size)."""
    files = {}
    fat = fat_entries(blocks)
    cluster = 2
    while 2 <= cluster < 0x0FFFFFF8:
        sector = blocks.get(test_play.DATA + cluster - 2, bytes(512))
        for at in range(0, 512, 32):
            e = sector[at:at + 32]
            if e[0] == 0:
                return files
            if e[0] != 0xE5 and e[11] & 0x3F != 0x0F:
                first = struct.unpack_from('<H', e, 20)[0] << 16 | struct.unpack_from('<H', e, 26)[0]
                files[e[:11].decode('latin-1')] = (first, struct.unpack_from('<I', e, 28)[0])
        cluster = fat[cluster] & 0x0FFFFFFF
    return files


def chain(blocks, first):
    fat = fat_entries(blocks)
    out = []
    while 2 <= first < 0x0FFFFFF8 and len(out) < test_play.CLUSTERS:
        out.append(first)
        first = fat[first] & 0x0FFFFFFF
    return out


def read_file(blocks, name):
    first, size = root_files(blocks)[name]
    data = b''.join(blocks.get(test_play.DATA + c - 2, bytes(512)) for c in chain(blocks, first))
    return data[:size]


def check_reach(before, after, what):
    """Only the FATs, FSInfo, the root and the two files' clusters changed."""
    root = set(chain(after, 2))
    files = root_files(after)
    own = {c for name in ('NEOCE   IDX', 'NEOCE   CFG') if name in files
           for c in chain(after, files[name][0])}
    meta = set(range(test_play.RESERVED, test_play.DATA)) | {FSINFO}
    old_own = {c for name in ('NEOCE   IDX', 'NEOCE   CFG') if name in root_files(before)
               for c in chain(before, root_files(before)[name][0])}
    allowed = meta | {test_play.DATA + c - 2 for c in root | own | old_own}
    changed = {lba for lba in set(before) | set(after) if before.get(lba) != after.get(lba)}
    assert changed <= allowed, f'{what}: blocks {sorted(changed - allowed)[:8]} changed'


def writes(board, since=0):
    return board.sd.card.log[since:]


def tap_volume(board):
    """A tap of Vol+, then 3.1 s for the settings to be written."""
    board.ladder = 20
    for _ in range(60):
        board.tick()
        board.lap(test_boot.REDRAW_LIMIT)
    board.ladder = machine.NO_KEY
    for _ in range(3100):
        board.tick()
        board.lap(test_play.LAP_LIMIT)


def settings_keys(text):
    lines = text.rstrip(b'\n').decode().splitlines()
    assert lines[0] == 'neo-settings 1', lines[0]
    return dict(line.split(' ', 1) for line in lines[1:])


def boot_on(raw, blocks, total, core1=False):
    board, _, _ = test_boot.boot(raw, card=(lambda lba: blocks.get(lba, bytes(512)), total), core1=core1)
    return board


def reads(board):
    return sum(1 for e in board.sd_events if e.startswith('block r'))


def flac():
    return (test_play.VECTORS / 'flac_44k1_s16_2ch_left.flac').read_bytes()


def creation(raw):
    before, total = card([('README  TXT', b'x' * 600), ('MUSIC      ', [('A       FLA', flac())])])
    check_clean(before, total, 'the fresh card')
    board = boot_on(raw, before, total)
    assert test_boot.library_how(board) == (1, 2), f'library {test_boot.library_how(board)}'
    built_reads = reads(board)
    log = writes(board)
    after = {**before, **dict(log)}
    check_clean(after, total, 'index created')
    check_reach(before, after, 'index created')
    idx_cuts = check_cuts(before, log, total, 'creating /NEOCE.IDX')
    assert read_file(after, 'NEOCE   IDX')[:4] == b'NIX2'
    n = len(log)
    tap_volume(board)
    log2 = writes(board, n)
    final = {**after, **dict(log2)}
    check_clean(final, total, 'settings created')
    check_reach(before, final, 'settings created')
    cfg_cuts = check_cuts(after, log2, total, 'creating /NEOCE.CFG')
    text = read_file(final, 'NEOCE   CFG')
    keys = settings_keys(text)
    assert keys['volume'] in ('49', '51') and keys['last'] == '/MUSIC/A.FLA', keys
    assert len(text) == 4096
    again = boot_on(raw, final, total)
    assert test_boot.library_how(again) == (1, 1), f'second boot: {test_boot.library_how(again)}'
    loaded = reads(again)
    assert loaded < built_reads, f'{loaded} reads loading, {built_reads} building'
    for _ in range(400):
        again.tick()
        again.lap(test_play.LAP_LIMIT)
    assert not writes(again), f'the second boot wrote {len(writes(again))} blocks'
    print(f'creation: /NEOCE.IDX made in {idx_cuts[0]} block writes and /NEOCE.CFG in {cfg_cuts[0]} '
          f'(volume {keys["volume"]}); fsck.fat passes both clean and every state a cut leaves '
          f'({idx_cuts[1] + cfg_cuts[1]} with lost clusters, nothing worse); booted again, the '
          f'index loaded in {loaded} block reads ({built_reads} building) and nothing was '
          f'written')
    return final, total


def growth(raw):
    entries = [
        ('NEOCE   CFG', SETTINGS.ljust(1024, b'\n')),
        ('README  TXT', b'x' * 600),
        ('NEOCE   IDX', bytes(512)),
        ('MUSIC      ', [('A       FLA', flac())]),
    ]
    source, total = test_play.fat32(entries)
    blocks = {lba: source(lba) for lba in range(total) if any(source(lba))}
    # Clusters: NEOCE.CFG 3 and 4, README 5 and 6, NEOCE.IDX 7, MUSIC 8,
    # A.FLA from 9. Chain the settings 3 -> free instead of 3 -> 4, so its
    # second sector is far from its first.
    free = 9 + (len(flac()) + 511) // 512
    for copy in range(test_play.FATS):
        lba = test_play.RESERVED + copy * test_play.FAT_SECTORS
        table = bytearray(blocks[lba])
        table[3 * 4:3 * 4 + 4] = free.to_bytes(4, 'little')
        table[4 * 4:4 * 4 + 4] = (0).to_bytes(4, 'little')
        table[free * 4:free * 4 + 4] = test_play.EOC.to_bytes(4, 'little')
        blocks[lba] = bytes(table)
    blocks[test_play.DATA + free - 2] = blocks.pop(test_play.DATA + 4 - 2)
    sectors = [test_play.DATA + 3 - 2, test_play.DATA + free - 2]
    before = with_fsinfo(blocks)
    check_clean(before, total, 'the grown card')
    board = boot_on(raw, before, total)
    assert test_boot.library_how(board) == (1, 2)
    log = writes(board)
    after = {**before, **dict(log)}
    check_clean(after, total, 'index grown')
    check_reach(before, after, 'index grown')
    files = root_files(after)
    assert chain(after, files['NEOCE   IDX'][0]) != [7] and fat_entries(after)[7] == 0, \
        'the old index cluster was not freed'
    cuts = check_cuts(before, log, total, 'growing /NEOCE.IDX')
    n = len(log)
    tap_volume(board)
    log2 = writes(board, n)
    # Only the blocks that changed are written (a volume tap: the first).
    wrote = [lba for lba, _ in log2]
    assert wrote and set(wrote) <= set(sectors) and len(set(wrote)) == len(wrote), \
        f'wrote {wrote}, not the settings file in place at {sectors}'
    final = {**after, **dict(log2)}
    check_clean(final, total, 'settings rewritten')
    keys = settings_keys(b''.join(final[lba] for lba in sectors))
    assert keys['volume'] in ('39', '41'), keys
    assert (keys['eq'], keys['replaygain'], keys['repeat']) == ('on', 'album', 'all'), keys
    print(f'growth: a 512-byte /NEOCE.IDX written anew in {cuts[0]} block writes, its old cluster '
          f'freed, every cut state accepted; /NEOCE.CFG changed in place (block {wrote} of {sectors}, a '
          f'fragmented chain) with volume {keys["volume"]} and every other key kept')


def battery(raw, blocks, total):
    # With core 1: this case runs past the watchdog's 10.44 s, and the card's
    # last track resumes, so a core 1 that never answers would have the
    # guard reset the player (device/src/guard.rs).
    board = boot_on(raw, blocks, total, core1=True)
    board.pins[machine.POWER_KEY] = 0
    board.battery = test_boot.battery_reading(3900)
    for _ in range(300):
        board.lap(test_boot.REDRAW_LIMIT)
    n = len(writes(board))
    board.ladder = 20
    for _ in range(60):
        board.tick()
        board.lap(test_boot.REDRAW_LIMIT)
    board.ladder = machine.NO_KEY
    board.battery = test_boot.battery_reading(3200)
    off = test_boot.laps_until_off(board, 15_000)
    assert not board.word(GPIO2_DR) >> POWER_HOLD & 1, 'a low cell did not switch off'
    final = {**blocks, **dict(writes(board, n))}
    check_clean(final, total, 'saved at the low-battery switch-off')
    keys = settings_keys(read_file(final, 'NEOCE   CFG'))
    was = settings_keys(read_file(blocks, 'NEOCE   CFG'))['volume']
    assert keys['volume'] != was, f'volume {keys["volume"]} not saved before switching off'
    print(f'battery: the low-battery switch-off ({off} ms after the cell went low) wrote the new '
          f'volume {keys["volume"]} first')


def read_only():
    raw, elf = build_read_only()
    symbols = subprocess.run(['arm-none-eabi-nm', '-C', str(elf)], capture_output=True,
                             text=True, check=True).stdout
    for name in ('BlockWrite', 'write_at', '::commit', '::rewrite', 'SdCard>::write'):
        assert name not in symbols, f'the read-only build holds {name}'
    blocks, total = card([('MUSIC      ', [('A       FLA', flac())])])
    board = boot_on(raw, blocks, total)
    assert test_boot.library_how(board) == (1, 3), f'library {test_boot.library_how(board)}'
    tap_volume(board)
    assert not writes(board), 'the read-only build wrote to the card'
    print('read-only: no card write in its code; the index came up in RAM and nothing was written')


def main():
    raw = (FIRMWARE / 'out' / 'neo.img').read_bytes()
    final, total = creation(raw)
    growth(raw)
    battery(raw, final, total)
    read_only()
    print('test_settings_write: passed')


if __name__ == '__main__':
    main()
