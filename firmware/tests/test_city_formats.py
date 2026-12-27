#!/usr/bin/env python3
"""Every format played while the city is on show, `./build.sh --city`.

A decoder's core draws tiles of the city where it would sleep, in the RAM its
program leaves (core1/hand, device/src/hand.rs). Ten songs of SECONDS s, one
for each program, and one in HE-AAC follow each other, and the city stays on the panel through
them all. No song has an underrun, core 1 draws under the programs in HELPED
and under no other. A frame takes under FRAME_MS, or under START_MS as a song
starts: its program is loaded and its sound buffered first. HE-AAC needs the
room that AAC lent, so its song has the same program loaded again.

Needs: ./build.sh --city, ffmpeg, and the core-1 vectors.

Usage: python3 firmware/tests/test_city_formats.py [PROGRAM ...]
With some of the programs' names, two or more, it plays theirs alone: halves
of it can run side by side.
"""
import struct
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import test_city as tc
import test_play as tp
import test_ui as tu
import test_settings_write as tw

SECONDS = 2
ENOUGH = 40
# Vorbis has the longest start: 44 to 90 ms, as it makes its tables first.
FRAME_MS, START_MS = 45, 100
START = 150                         # ms from a change of song that count as its start
CHANGE = 60                         # ms before one that a frame of the new song may end
ASK = 0x0102_0300                    # neo_plate::hand::Ask: its entry first
ASK_STACK = ASK + 11 * 4             # and the top of the stack core 1 draws on
STACK, PAINT = 2048, 512             # its bytes, and how many of the lowest are watched
TOLD_DONE = 0x0102_1060 + 6 * 4      # neo_plate::hand::Told::done
NOISE = ['-f', 'lavfi', '-i', f'anoisesrc=r=44100:d={SECONDS}:c=pink:a=0.3:s=7', '-ac', '2']
#          8.3 name       program   how ffmpeg makes it, or a vector
SONGS = [('01WAV   WAV', 'wav', ['-c:a', 'pcm_s16le', '-f', 'wav']),
         ('02FLAC  FLA', 'flac', ['-c:a', 'flac', '-f', 'flac']),
         ('03ALAC  M4A', 'alac', ['-c:a', 'alac', '-f', 'ipod']),
         ('04APE   APE', 'ape', 'ape_sine_44k1_s16_2ch_c1000'),
         ('05DSD   DSF', 'dsd', None),
         ('06MP3   MP3', 'mp3', ['-c:a', 'libmp3lame', '-b:a', '320k', '-f', 'mp3']),
         ('07AAC   M4A', 'mp4', ['-c:a', 'aac', '-b:a', '256k', '-f', 'ipod']),
         ('07HE    M4A', 'he-aac', 'he_aac_48k_2ch'),
         ('08OGG   OGG', 'vorbis', ['-c:a', 'libvorbis', '-q:a', '8', '-f', 'ogg']),
         ('09OPUS  OPU', 'opus', ['-ar', '48000', '-c:a', 'libopus', '-b:a', '256k', '-f', 'opus']),
         ('10WMA   WMA', 'wma', ['-c:a', 'wmav2', '-b:a', '192k', '-f', 'asf'])]
HELPED = {'wav', 'flac', 'alac', 'ape', 'dsd', 'mp3', 'mp4', 'vorbis', 'opus'}


def dsf(seconds):
    """DSD64 silence, 0x69, of two channels, as a DSF file."""
    rate, block = 2_822_400, 4096
    blocks = -(-rate * seconds // 8 // block)
    data = b'\x69' * (2 * blocks * block)
    fmt = struct.pack('<4sQIIIIIIQII', b'fmt ', 52, 1, 0, 2, 2, rate, 1, rate * seconds, block, 0)
    body = fmt + struct.pack('<4sQ', b'data', 12 + len(data)) + data
    return struct.pack('<4sQQQ', b'DSD ', 28, 28 + len(body), 0) + body


def song(how):
    if how is None:
        return dsf(SECONDS)
    if isinstance(how, str):
        return (tp.VECTORS / tu.vector_info(how)['file']).read_bytes()
    # Some of these forms are written with seeks, so not to a pipe.
    with tempfile.NamedTemporaryFile() as out:
        subprocess.run(['ffmpeg', '-v', 'error', '-y', *NOISE, *how, out.name], check=True)
        return Path(out.name).read_bytes()


def main():
    started, painted, deep = time.monotonic(), 0, 0
    songs = [s for s in SONGS if s[1] in (sys.argv[1:] or [s[1]])]
    names = [name for _, name, _ in songs]
    first = songs[0][0]
    config = tc.CONFIG.replace(b'/M00/S000.FLA', f'/{first[:8].strip()}.{first[8:].strip()}'.encode())
    blocks, total = tw.card([(tc.CFG, config.ljust(4096, b'\n'))] + [(n, song(how)) for n, _, how in songs])
    p = tc.Player(tc.IMAGE.read_bytes(), blocks, total)
    p.home()
    p.until(lambda: tc.IDX in tw.root_files(p.card()) and p.report()[0] == 1, 9_000, 100)
    p.do('press ok\nhold ok 800\nwheel 1\npress ok')
    p.until(lambda: p.frames(), 6_000, 10)
    # The songs follow each other, round and round, until each has been on
    # show for ENOUGH frames.
    seen = {name: [[], 0, 0, []] for _, name, _ in songs}
    last, since, late = None, p.board.ms, []
    while any(len(got[0]) < ENOUGH for got in seen.values()):
        assert p.board.ms < 90_000, f'too few frames: { {n: len(v[0]) for n, v in seen.items()} }'
        under = p.underruns()
        p.laps(10)
        name = p.board.core1.program
        if name == 'mp4' and names[p.report()[1]] == 'he-aac':
            name = 'he-aac'
        got = seen[name]
        if name != last:
            # The frame under way as the change came is of the new song's start.
            for ms, at in late:
                if p.board.ms - at < CHANGE:
                    seen[last][0].remove(ms)
                    got[3].append(ms)
            last, since, painted, late = name, p.board.ms, 0, []
        new = p.frames()
        got[3 if p.board.ms - since < START else 0] += new
        if p.board.ms - since >= START:
            late = [(ms, at) for ms, at in late if p.board.ms - at < CHANGE] + [(ms, p.board.ms) for ms in new]
        # Tiles core 1 has done of the frame under way.
        got[1] = max(got[1], struct.unpack('<I', p.board.highram.read(TOLD_DONE, 4))[0])
        got[2] += p.underruns() - under
        # How much of its stack the drawing leaves as it was.
        [entry], [top] = (struct.unpack('<I', p.board.highram.read(at, 4)) for at in (ASK, ASK_STACK))
        if entry and painted:
            left = p.board.highram.read(top - STACK, PAINT)
            deep = max(deep, STACK - PAINT + len(left.lstrip(b'\xa5')))
        elif entry:
            p.board.highram.write(top - STACK, b'\xa5' * PAINT)
        painted = entry
    for name, (ms, tiles, under, starts) in seen.items():
        print(f'  {name:<7} {len(ms):>3} frames, {sum(ms) / len(ms):.1f} ms each, longest {max(ms):.1f}, '
              f'{max(starts, default=0):.1f} at a start; core 1 '
              f'drew up to {tiles} of {tc.STRIPS} tiles; {under} underruns', flush=True)
    print(f'  the drawing takes {deep} bytes of its stack of {STACK} at most')
    assert deep < STACK - 256, 'the stack core 1 draws on is short'
    for name, (ms, tiles, under, starts) in seen.items():
        assert under == 0, f'{name}: {under} underruns'
        assert (tiles > 0) == (name in HELPED), f'{name}: core 1 drew {tiles} tiles'
        assert max(ms) < FRAME_MS, f'{name}: a frame of {max(ms):.1f} ms'
        assert max(starts, default=0) < START_MS, f'{name}: a frame of {max(starts):.1f} ms at a start'
    print(f'test_city_formats: passed; {time.monotonic() - started:.0f} s')


if __name__ == '__main__':
    main()
