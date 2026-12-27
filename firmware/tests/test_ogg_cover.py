#!/usr/bin/env python3
"""Covers kept as base64 text, on the emulated player: in the comments of
Ogg Vorbis and Opus files, and of a FLAC file (METADATA_BLOCK_PICTURE;
crates/tags/src/cover.rs Stream).

A card holds the same JPEGs, each as a FLAC's PICTURE block, a FLAC's
comment, an Opus file's on pages of 4 KB, as taggers write them, and a
Vorbis file's on full pages of 64 KB, as libogg does: a 500 x 500 baseline
one, test_latency's 977 KiB 1200 x 1200 one, and a progressive one of
1000 x 1000. A last Opus file has a large back cover before its front one.
The Ogg files are long enough not to start over while their cover decodes.
Holding Vol+ skips to each in turn, focus mode and animations off. Each
must:

- show its cover, every pixel of the art box (but for the codec's name in
  its corner) and of the ground around it the same as from the PICTURE
  block;
- never hold a pass of the main loop longer than test_cover allows, nor,
  once the track sounds, the frames. Before that core 1 reads all of an Ogg
  file's comments to open it, cover included, and the reads for it come
  first;
- let nothing underrun: each read of the card is its own engine lock, and
  one over the text of a cover reads page headers only.

It reports each cover's time, and the first sound's, from the long press.

Needs: ./build.sh (out/neo.img, target/core1), the core-1 vectors, PIL.

Usage: python3 firmware/tests/test_ogg_cover.py [image [elf]]
"""
import sys
import time
from pathlib import Path

FIRMWARE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(FIRMWARE / 'tests'))
sys.path.insert(0, str(FIRMWARE / 'core1' / 'harness'))
import ogg_tags  # noqa: E402
import panel  # noqa: E402
import test_cover as tc  # noqa: E402
import test_latency as tl  # noqa: E402
import test_play as tp  # noqa: E402
import test_ui as tu  # noqa: E402
from machine import OK_KEY  # noqa: E402

FLAC, OPUS, VORBIS = 'flac_44k1_s16_2ch', 'opus_noise_320k_2ch', 'vorbis_noise_q10_44k1_2ch'
BLOCK, COMMENT, SMALL, FULL = 'FLAC picture block', 'FLAC comment', 'Opus, 4 KB pages', 'Vorbis, full pages'


LABEL = 60, 26                      # over the widest codec name (screens.rs, np.format)
SPENT_MS = 40                       # a hold to the last word of the track before
LIMIT_MS = 6000                     # the longest wait for a cover


def shown(art):
    """The art box without its corner of LABEL, where the codec's name is."""
    w, h = LABEL
    return tuple(row if y < tc.ART[3] - h else row[:-w] for y, row in enumerate(art))


def vector(name):
    return (tp.VECTORS / tu.vector_info(name)['file']).read_bytes()


def flac_comment(jpeg):
    """A FLAC with the cover in its comments: tu.flac's, whose comments are
    text."""
    return tu.flac(FLAC, [ogg_tags.picture(jpeg).decode()])


def tracks():
    """(name, how it is kept, file, extension) in the card's order."""
    opus, vorbis = ogg_tags.longer(vector(OPUS), 5), ogg_tags.longer(vector(VORBIS), 5)
    out = [('none', None, tl.flac(FLAC, 'First', None), 'FLA')]
    for name, jpeg in (('500 x 500', tl.jpeg(500, 500)), ('1200 x 1200', tl.jpeg(1200, 1200)),
                       ('progressive 1000 x 1000', tc.progressive(1000, 1000))):
        cover = ['TITLE=Song', ogg_tags.picture(jpeg), 'ARTIST=After']
        out += [(name, BLOCK, tl.flac(FLAC, 'Song', jpeg), 'FLA'),
                (name, COMMENT, flac_comment(jpeg), 'FLA'),
                (name, SMALL, ogg_tags.tagged(opus, cover, ogg_tags.SMALL), 'OPU'),
                (name, FULL, ogg_tags.tagged(vorbis, cover, ogg_tags.FULL), 'OGG')]
    both = [ogg_tags.picture(tl.jpeg(1200, 3), 4), ogg_tags.picture(tl.jpeg(500, 500))]
    out.append(('500 x 500', 'Opus, after a back cover', ogg_tags.tagged(opus, both), 'OPU'))
    return out


def main():
    path = Path(sys.argv[1]) if len(sys.argv) > 1 else FIRMWARE / 'out' / 'neo.img'
    elf = Path(sys.argv[2]) if len(sys.argv) > 2 else FIRMWARE / 'target' / 'thumbv7m-none-eabi' / 'release' / 'neo-device'
    started = time.monotonic()
    card = tracks()
    cfg = tp.settings(jack_pause='off', focus='off', motion='off', repeat='one')
    files = [(f'{n:02}TRACK {ext}', data) for n, (_, _, data, ext) in enumerate(card)]
    p = tc.Player(path.read_bytes(), tp.fat32([('NEOCE   CFG', cfg)] + files), elf)
    b = p.board
    p.until(lambda: any(w for w, _ in b.played), 4000, 'the first sound')
    p.tap(OK_KEY)                       # Home: Now Playing
    p.settle()
    want, blocks, failures = {}, {}, []
    for name, how, data, _ in card[1:]:
        done, passes_from, under = p.counts()[1], len(p.passes), p.underruns()
        words = len(b.played)
        long_at = p.hold_vol_up()
        end = b.ms + LIMIT_MS
        while p.counts()[1] == done and b.ms < end:
            p.lap()
        if p.counts()[1] == done:
            failures.append(f'{name}, {how}: no cover')
            continue
        # Fitted to its box and drawn.
        p.run(100)
        ms = p.arts[-1][0] - long_at
        x, y, w, h = tc.ART
        art = shown(p.arts[-1][1])
        # All around the art, above the title: the ground and the shadow.
        ground = tuple(tuple(p.screen.pixels[r * panel.WIDTH:r * panel.WIDTH + x]) for r in range(y, y + h))
        quiet = max(t for t, _, framed in p.passes[passes_from:] if not framed) * 1000 / b.core0_hz
        entered = [at / b.per_ms for at, _ in p.entries if at / b.per_ms >= long_at]
        # The old track's last words are over 20 ms after its fade.
        sound = next((at for w, at in b.played[words:] if w and at > long_at + SPENT_MS), b.ms)
        gap = max((v - u for u, v in zip(entered, entered[1:]) if u >= sound), default=0)
        print(f'  {name}, {how} ({len(data) // 1024} KiB): shown {ms} ms after the hold, '
              f'sound at {sound - long_at} ms; longest pass without a frame {quiet:.2f} ms, then '
              f'frames at most {gap:.1f} ms apart', flush=True)
        if how == BLOCK:
            want[name], blocks[name] = (art, ground), ms
            assert len({v for row in art for v in row}) > 100, f'{name}: no picture'
        elif (art, ground) != want[name]:
            failures.append(f'{name}, {how}: not the pixels of the picture block')
        if quiet > tc.PASS_MS:
            failures.append(f'{name}, {how}: a pass took {quiet:.2f} ms')
        if gap > tc.GAP_MS:
            failures.append(f'{name}, {how}: frames {gap:.1f} ms apart')
        if p.underruns() != under:
            failures.append(f'{name}, {how}: {p.underruns() - under} underruns')
        p.run(300)
    assert not failures, '; '.join(failures)
    print(f'test_ogg_cover: {len(card) - 1} covers, those kept as text pixel for pixel as from a '
          f'picture block, no underrun; {time.monotonic() - started:.0f} s')


if __name__ == '__main__':
    main()
