#!/usr/bin/env python3
"""Write tests/files/ (tagged audio) and tests/expected.txt (what mutagen reads).

Files come three ways: tagged by ffmpeg (-metadata, attached pictures),
tagged by mutagen, and ID3 tags built here byte by byte for what neither
writes: ID3v2.2, tag- and frame-level unsynchronisation, extended headers,
UTF-16BE and ID3v1.1. The expected values are mutagen's reading of each
file, one tag type at a time (native, ID3v2, APEv2, ID3v1), merged field by
field in that order with the first value winning, as neo-tags does. A
cover is the first front cover (type 3), else the first picture; the
fixture records its MIME type, length and CRC-32.

Needs ffmpeg and mutagen. --check exits nonzero if a committed file differs.
"""
import argparse
import base64
import struct
import subprocess
import sys
import tempfile
import zlib
from pathlib import Path

import mutagen
from mutagen.apev2 import APEv2, APENoHeaderError
from mutagen.flac import FLAC, Picture, VCFLACDict
from mutagen.id3 import (APIC, ID3, TALB, TCON, TIT2, TPE1, TPE2, TPOS, TRCK, TXXX, ID3NoHeaderError)
from mutagen.id3._id3v1 import ParseID3v1
from mutagen.mp4 import MP4, MP4Cover, MP4FreeForm
from mutagen.oggflac import OggFLAC
from mutagen.oggopus import OggOpus
from mutagen.oggvorbis import OggVorbis
from mutagen.wavpack import WavPack

CRATE = Path(__file__).resolve().parents[1]
FILES = CRATE / 'tests' / 'files'
EXPECTED = CRATE / 'tests' / 'expected.txt'
FIELDS = ['title', 'artist', 'album', 'album_artist', 'genre', 'track', 'track_total', 'disc',
          'disc_total', 'track_gain', 'track_peak', 'album_gain', 'album_peak']
RG = {'REPLAYGAIN_TRACK_GAIN': 'track_gain', 'REPLAYGAIN_TRACK_PEAK': 'track_peak',
      'REPLAYGAIN_ALBUM_GAIN': 'album_gain', 'REPLAYGAIN_ALBUM_PEAK': 'album_peak'}
LONG = 'Ünïcødé ' * 80   # 800+ bytes: cut at a character boundary
ENC = ['-fflags', '+bitexact', '-flags:a', '+bitexact']


def ff(*args):
    subprocess.run(['ffmpeg', '-hide_banner', '-loglevel', 'error', '-y', *args], check=True)


# ------------------------------------------------------------ expected values

def number_pair(v):
    parts = v.split('/', 1)
    lead = lambda s: int(s.strip()[:len(s.strip()) - len(s.strip().lstrip('0123456789'))] or 'x') \
        if s.strip()[:1].isdigit() else None  # noqa: E731
    return lead(parts[0]), lead(parts[1]) if len(parts) > 1 else None


def decimal(v, places):
    s = v.strip()
    neg = s.startswith('-')
    s = s[1:] if s[:1] in '+-' else s
    i = len(s) - len(s.lstrip('0123456789'))
    frac = s[i + 1:] if s[i:i + 1] == '.' else ''
    f = len(frac) - len(frac.lstrip('0123456789'))
    if (i == 0 and f == 0) or i > 9:
        return None
    digits = (frac[:f] + '0' * places)[:places]
    n = int(s[:i] or '0') * 10 ** places + int(digits)
    return -n if neg else n


def clean(v):
    return v.strip('\0').strip().strip('\0')


class Merge:
    def __init__(self):
        self.v = {}
        self.pictures = []

    def text(self, field, value):
        value = clean(str(value)) if value is not None else ''
        if not value:
            return
        if field in ('track', 'disc'):
            n, total = number_pair(value)
            if field not in self.v and n is not None:
                self.v[field] = n
                if total is not None:
                    self.v.setdefault(field + '_total', total)
            return
        if field in ('track_total', 'disc_total'):
            n = number_pair(value)[0]
            if n is not None:
                self.v.setdefault(field, n)
            return
        if field in ('track_gain', 'album_gain', 'track_peak', 'album_peak'):
            n = decimal(value, 3 if field.endswith('gain') else 6)
            if n is not None:
                self.v.setdefault(field, n)
            return
        b = value.encode()[:128 if field == 'genre' else 512]
        self.v.setdefault(field, b.decode(errors='ignore'))

    def picture(self, kind, mime, data):
        self.pictures.append((kind, mime, data))

    def lines(self):
        out = []
        for f in FIELDS:
            v = self.v.get(f)
            out.append(f'{f} {v.encode().hex() if isinstance(v, str) else v if v is not None else "-"}'
                       if f in ('title', 'artist', 'album', 'album_artist', 'genre') and v != '' else f'{f} {v if v is not None else "-"}')
        front = [p for p in self.pictures if p[0] == 3]
        pick = (front or self.pictures or [None])[0]
        if pick is None:
            out.append('cover -')
        else:
            out.append(f'cover {int(pick[0])} {pick[1].encode().hex() or "-"} {len(pick[2])} {zlib.crc32(pick[2]):08x}')
        return out


VORBIS = {'TITLE': 'title', 'ARTIST': 'artist', 'ALBUM': 'album', 'ALBUMARTIST': 'album_artist',
          'ALBUM ARTIST': 'album_artist', 'GENRE': 'genre', 'TRACKNUMBER': 'track', 'TRACK': 'track',
          'TRACKTOTAL': 'track_total', 'TOTALTRACKS': 'track_total', 'DISCNUMBER': 'disc', 'DISC': 'disc',
          'DISCTOTAL': 'disc_total', 'TOTALDISCS': 'disc_total', **RG}


def from_vorbis(m, comments):
    for key, value in comments:
        k = key.upper()
        if k == 'METADATA_BLOCK_PICTURE':
            p = Picture(base64.b64decode(value))
            m.picture(p.type, p.mime, p.data)
        elif k in VORBIS:
            m.text(VORBIS[k], value)


def from_id3(m, frames, order):
    for key, field in (('TIT2', 'title'), ('TPE1', 'artist'), ('TALB', 'album'), ('TPE2', 'album_artist'),
                       ('TRCK', 'track'), ('TPOS', 'disc')):
        if key in frames:
            m.text(field, frames[key].text[0])
    if 'TCON' in frames and frames['TCON'].genres:
        m.text('genre', frames['TCON'].genres[0])
    for frame in order:
        if frame.FrameID == 'TXXX' and frame.desc.upper() in RG:
            m.text(RG[frame.desc.upper()], frame.text[0])
        if frame.FrameID == 'APIC':
            mime = {'JPG': 'image/jpeg', 'PNG': 'image/png'}.get(frame.mime, frame.mime)
            m.picture(frame.type, mime, frame.data)


def expected(path):
    m = Merge()
    data = path.read_bytes()
    native = mutagen.File(path)
    if isinstance(native, FLAC):
        for block in native.metadata_blocks:
            if isinstance(block, VCFLACDict):
                from_vorbis(m, list(block))
            elif isinstance(block, Picture):
                m.picture(block.type, block.mime, block.data)
    elif isinstance(native, (OggVorbis, OggOpus, OggFLAC)):
        from_vorbis(m, list(native.tags))
    elif isinstance(native, MP4):
        t = native.tags or {}
        for key, field in (('\xa9nam', 'title'), ('\xa9ART', 'artist'), ('\xa9alb', 'album'),
                           ('aART', 'album_artist'), ('\xa9gen', 'genre')):
            if key in t:
                m.text(field, t[key][0])
        for key, field in (('trkn', 'track'), ('disk', 'disc')):
            if key in t and t[key][0][0]:
                m.v.setdefault(field, t[key][0][0])
                if t[key][0][1]:
                    m.v.setdefault(field + '_total', t[key][0][1])
        for key, value in t.items():
            if key.startswith('----:') and key.split(':', 2)[2].upper() in RG:
                m.text(RG[key.split(':', 2)[2].upper()], bytes(value[0]).decode())
        for c in t.get('covr', []):
            mime = {MP4Cover.FORMAT_JPEG: 'image/jpeg', MP4Cover.FORMAT_PNG: 'image/png'}[c.imageformat]
            m.picture(3, mime, bytes(c))
    try:
        id3 = ID3(path, load_v1=False)
        from_id3(m, id3, list(id3.values()))
    except ID3NoHeaderError:
        pass
    has_v1 = data[-128:-125] == b'TAG'
    try:
        ape = APEv2(path)
        for key, value in ape.items():
            k = key.upper()
            if value.kind == 0 and k in VORBIS:
                m.text(VORBIS[k], list(value)[0])
            elif value.kind == 1 and k.startswith('COVER ART '):
                raw = value.value
                m.picture(3 if k == 'COVER ART (FRONT)' else 0, sniff(raw.split(b'\0', 1)[1]), raw.split(b'\0', 1)[1])
    except APENoHeaderError:
        pass
    if has_v1:
        frames = ParseID3v1(data[-128:])
        from_id3(m, frames, [])
    return m.lines()


def sniff(data):
    return 'image/jpeg' if data[:2] == b'\xff\xd8' else 'image/png' if data[:4] == b'\x89PNG' else ''


# ------------------------------------------------------------ hand-made ID3

def syncsafe(n):
    return bytes([(n >> 21) & 0x7F, (n >> 14) & 0x7F, (n >> 7) & 0x7F, n & 0x7F])


def unsync(b):
    out = bytearray()
    for i, x in enumerate(b):
        out.append(x)
        if x == 0xFF and (i + 1 == len(b) or b[i + 1] == 0 or b[i + 1] >= 0xE0):
            out.append(0)
    return bytes(out)


def text(enc, s):
    codec = {0: 'latin-1', 1: 'utf-16', 2: 'utf-16-be', 3: 'utf-8'}[enc]
    return bytes([enc]) + s.encode(codec)


def v22(jpeg):
    frames = b''
    for fid, body in ((b'TT2', text(1, 'Zwei Punkt Zwei ✓')), (b'TP1', text(0, 'Artïst 2.2')),
                      (b'TAL', text(0, 'Album 2.2')), (b'TCO', text(0, '(13)')), (b'TRK', text(0, '04/11')),
                      (b'TPA', text(0, '1')),
                      (b'PIC', b'\x00JPG\x03desc\x00' + jpeg)):
        frames += fid + struct.pack('>I', len(body))[1:] + body
    return b'ID3\x02\x00\x00' + syncsafe(len(frames) + 64) + frames + bytes(64)


def v23_unsync(jpeg):
    frames = b''
    for fid, body in ((b'TIT2', text(1, 'Unsynchronised ÿ title')), (b'TPE1', text(0, 'Artist ÿÿ')),
                      (b'TCON', text(0, '(17)Rock')), (b'TRCK', text(0, '9')),
                      (b'TXXX', text(0, 'replaygain_track_gain\0-7.89 dB')),
                      (b'APIC', b'\x00image/jpeg\x00\x03\x00' + jpeg)):
        frames += fid + struct.pack('>IH', len(body), 0) + body
    ext = struct.pack('>IHI', 6, 0, 0)
    body = unsync(ext + frames)
    return b'ID3\x03\x00\xc0' + syncsafe(len(body) + 32) + body + bytes(32)


def v24_frames(jpeg, tag_flag):
    frames = b''
    for fid, body, flags in ((b'TIT2', text(2, 'Big-endian UTF-16 ☃'), 0x0003),
                             (b'TPE1', text(3, 'One\0Two'), 0),
                             (b'TALB', text(3, 'Frame unsync ÿÿ album'), 0x0002),
                             (b'TCON', text(3, 'Synthpop'), 0),
                             (b'TPOS', text(3, '2/2'), 0),
                             (b'TXXX', text(3, 'REPLAYGAIN_ALBUM_PEAK\0 0.9876543 '), 0),
                             (b'APIC', b'\x03image/jpeg\x00\x03d\xc3\xa9sc\x00' + jpeg, 0x0003)):
        if tag_flag:
            flags |= 0x0002
        data = body
        if flags & 0x0002:
            data = unsync(data)
        if flags & 0x0001:
            data = syncsafe(len(body)) + data
        frames += fid + syncsafe(len(data)) + struct.pack('>H', flags) + data
    ext = syncsafe(6) + b'\x01\x00'
    flags = 0x40 | (0x80 if tag_flag else 0)
    return b'ID3\x04\x00' + bytes([flags]) + syncsafe(len(ext + frames) + 20) + ext + frames + bytes(20)


def id3v1(title, artist, album, track, genre):
    pad = lambda s, n: s.encode('latin-1')[:n].ljust(n, b'\0')  # noqa: E731
    return b'TAG' + pad(title, 30) + pad(artist, 30) + pad(album, 30) + b'1999' + pad('comment', 28) + \
        bytes([0, track, genre])


# ------------------------------------------------------------ the files

META = {'title': 'Tïtle ✓ ffmpeg', 'artist': 'Ärtist', 'album': 'Albüm 日本', 'album_artist': 'Various Ärtists',
        'genre': 'Electronic', 'track': '3/12', 'disc': '1/2'}


def build(out):
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        ff('-f', 'lavfi', '-i', 'testsrc=size=160x160:rate=1', '-frames:v', '1', '-q:v', '4', *ENC, str(tmp / 'c.jpg'))
        ff('-f', 'lavfi', '-i', 'testsrc=size=24x24:rate=1', '-frames:v', '1', *ENC, str(tmp / 'c.png'))
        jpeg, png = (tmp / 'c.jpg').read_bytes(), (tmp / 'c.png').read_bytes()
        src = ['-f', 'lavfi', '-i', 'sine=frequency=440:duration=0.2:sample_rate=8000']
        base = {}
        for ext, codec in (('mp3', ['-c:a', 'libmp3lame', '-b:a', '16k']), ('flac', ['-c:a', 'flac']),
                           ('ogg', ['-c:a', 'libvorbis', '-q:a', '0']), ('opus', ['-c:a', 'libopus', '-b:a', '8k']),
                           ('m4a', ['-c:a', 'aac', '-b:a', '16k']), ('wv', ['-c:a', 'wavpack']),
                           ('oga', ['-c:a', 'flac'])):
            p = tmp / f'base.{ext}'
            ff(*src, *codec, '-map_metadata', '-1', *ENC, *(['-id3v2_version', '0', '-write_xing', '0'] if ext == 'mp3' else []),
               str(p))
            base[ext] = p.read_bytes()
        meta = [x for k, v in META.items() for x in ('-metadata', f'{k}={v}')]
        rg = ['-metadata', 'REPLAYGAIN_TRACK_GAIN=-6.50 dB', '-metadata', 'REPLAYGAIN_TRACK_PEAK=0.988123']
        pic = ['-i', str(tmp / 'c.jpg'), '-map', '0', '-map', '1', '-c:v', 'copy', '-disposition:v', 'attached_pic']
        for name, ext, extra in (('ff_v24.mp3', 'mp3', pic + ['-write_id3v1', '1', *rg]),
                                 ('ff_v23.mp3', 'mp3', pic + ['-id3v2_version', '3', *rg]),
                                 ('ff.flac', 'flac', pic + rg), ('ff.ogg', 'ogg', rg), ('ff.opus', 'opus', rg),
                                 ('ff.m4a', 'm4a', pic), ('ff.wv', 'wv', rg)):
            ff('-i', str(tmp / f'base.{ext}'), *extra, *meta, '-c:a', 'copy', *ENC, str(out / name))

        def write(name, data):
            (out / name).write_bytes(data)
            return out / name

        p = write('mg_v23.mp3', base['mp3'])
        t = ID3()
        t.add(TIT2(encoding=1, text='Mutagen ✓ v2.3'))
        t.add(TPE1(encoding=1, text='Ärtist'))
        t.add(TALB(encoding=0, text='Latin album'))
        t.add(TCON(encoding=0, text='(17)'))
        t.add(TRCK(encoding=0, text='5/9'))
        t.add(TPOS(encoding=0, text='2/3'))
        t.add(TXXX(encoding=1, desc='REPLAYGAIN_TRACK_GAIN', text='+1.25 dB'))
        t.add(TXXX(encoding=1, desc='replaygain_album_gain', text='-3.333333 dB'))
        t.add(APIC(encoding=1, mime='image/png', type=4, desc='back', data=png))
        t.add(APIC(encoding=1, mime='image/jpeg', type=3, desc='front ✓', data=jpeg))
        t.save(p, v2_version=3)

        p = write('mg_v24.mp3', base['mp3'])
        t = ID3()
        t.add(TIT2(encoding=3, text=LONG))
        t.add(TPE1(encoding=3, text=['First', 'Second']))
        t.add(TPE2(encoding=2, text='UTF-16BE album artist'))
        t.add(TCON(encoding=3, text='17'))
        t.add(TRCK(encoding=3, text='5'))
        t.add(APIC(encoding=3, mime='image/png', type=0, desc='other', data=png))
        t.save(p, v2_version=4)

        p = write('mg_ape_v1.mp3', base['mp3'])
        a = APEv2()
        a['Title'] = 'APE title'
        a['Track'] = '7/8'
        a['REPLAYGAIN_TRACK_PEAK'] = '1.000000'
        a['Cover Art (Front)'] = mutagen.apev2.APEValue(b'front.jpg\0' + jpeg, mutagen.apev2.BINARY)
        a.save(p)
        with open(p, 'ab') as f:
            f.write(id3v1('v1 title loses', 'v1 artist', 'v1 album', 2, 17))
        write('v1_only.mp3', base['mp3'] + id3v1('Only ID3v1 ÿ', 'Old artist', 'Old album', 12, 80))

        p = write('mg.flac', base['flac'])
        f = FLAC(p)
        f['TITLE'] = 'FLAC title'
        f['ARTIST'] = ['First artist', 'Second artist']
        f['ALBUMARTIST'] = 'Album artist'
        f['TRACKNUMBER'] = '4'
        f['TRACKTOTAL'] = '10'
        f['DISCNUMBER'] = '1'
        f['TOTALDISCS'] = '3'
        f['GENRE'] = 'Jazz'
        f['REPLAYGAIN_ALBUM_GAIN'] = '-8.1 dB'
        for kind, mime, data in ((4, 'image/png', png), (3, 'image/jpeg', jpeg)):
            pic_ = Picture()
            pic_.type, pic_.mime, pic_.data, pic_.desc = kind, mime, data, 'p'
            f.add_picture(pic_)
        f.save()
        t = ID3()
        t.add(TIT2(encoding=3, text='ID3 title loses'))
        t.add(TPE2(encoding=3, text='only in ID3'))
        tmpmp3 = tmp / 'prefix.mp3'
        tmpmp3.write_bytes(b'')
        t.save(tmpmp3, v2_version=4, padding=lambda info: 0)
        write('id3_prefix.flac', tmpmp3.read_bytes() + (out / 'mg.flac').read_bytes())

        big = Picture()
        big.type, big.mime, big.desc, big.data = 3, 'image/jpeg', 'front', jpeg
        block = base64.b64encode(big.write()).decode()
        for name, cls, ext in (('mg.ogg', OggVorbis, 'ogg'), ('mg.opus', OggOpus, 'opus'), ('mg.oga', OggFLAC, 'oga')):
            p = write(name, base[ext])
            o = cls(p)
            o['TITLE'] = f'{ext} title'
            o['ARTIST'] = 'Ogg artist'
            o['TRACKNUMBER'] = '7/9'
            o['album artist'] = 'spaced key'
            o['REPLAYGAIN_TRACK_GAIN'] = '-0.04 dB'
            o['METADATA_BLOCK_PICTURE'] = [block]
            o.save()

        p = write('mg.m4a', base['m4a'])
        m4 = MP4(p)
        m4['\xa9nam'] = 'MP4 title ✓'
        m4['\xa9ART'] = 'MP4 artist'
        m4['aART'] = 'MP4 album artist'
        m4['\xa9gen'] = 'Ambient'
        m4['trkn'] = [(2, 14)]
        m4['disk'] = [(1, 1)]
        m4['covr'] = [MP4Cover(png, MP4Cover.FORMAT_PNG), MP4Cover(jpeg, MP4Cover.FORMAT_JPEG)]
        m4['----:com.apple.iTunes:replaygain_track_gain'] = [MP4FreeForm(b'-2.50 dB')]
        m4.save()

        p = write('mg.wv', base['wv'])
        w = WavPack(p)
        w['Title'] = 'WavPack title'
        w['Album Artist'] = 'APE album artist'
        w['Genre'] = 'Folk'
        w['Disc'] = '2/2'
        w['Cover Art (Back)'] = mutagen.apev2.APEValue(b'back.png\0' + png, mutagen.apev2.BINARY)
        w['Cover Art (Front)'] = mutagen.apev2.APEValue(b'front.jpg\0' + jpeg, mutagen.apev2.BINARY)
        w.save()

        write('v22.mp3', v22(jpeg) + base['mp3'])
        write('v23_unsync.mp3', v23_unsync(jpeg) + base['mp3'])
        write('v24_frame_unsync.mp3', v24_frames(jpeg, False) + base['mp3'])
        write('v24_tag_unsync.mp3', v24_frames(jpeg, True) + base['mp3'])
    lines = ['# Generated by tools/gen_fixtures.py from mutagen; do not edit.',
             '# file NAME, then each field: text as UTF-8 hex, numbers as they are, - when absent;',
             '# cover TYPE MIME_HEX LENGTH CRC32 or -']
    for p in sorted(out.iterdir()):
        lines.append(f'file {p.name}')
        lines += expected(p)
    return '\n'.join(lines) + '\n'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--check', action='store_true')
    args = parser.parse_args()
    if args.check:
        with tempfile.TemporaryDirectory() as tmp:
            text = build(Path(tmp))
            stale = [p.name for p in sorted(Path(tmp).iterdir()) if (FILES / p.name).read_bytes() != p.read_bytes()]
            if EXPECTED.read_text() != text:
                stale.append(EXPECTED.name)
        print(f'stale: {", ".join(stale)}' if stale else 'tag fixtures are current')
        return 1 if stale else 0
    FILES.mkdir(exist_ok=True)
    for p in FILES.iterdir():
        p.unlink()
    EXPECTED.write_text(build(FILES))
    print(f'wrote {len(list(FILES.iterdir()))} files and {EXPECTED.name}')
    return 0


if __name__ == '__main__':
    sys.exit(main())
