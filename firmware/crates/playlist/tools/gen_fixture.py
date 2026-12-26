#!/usr/bin/env python3
"""Write tests/differential.txt by running CE's own m3u.c on random playlists.

The playlists mix every form CE's README describes: folder-relative,
root-relative, absolute, D:\\ backslash paths, `..` past the root, letter
case changes, accent-folded names for the suffix stage, ties, URLs,
directories, comments, #EXTINF variants, BOMs, CR/LF/CRLF and Unicode line
breaks, Unicode spaces, Windows-1252 bytes and invalid UTF-8. They stay
inside CE's own caps (paths under 512 bytes, 16 components, text under 128
bytes, no NUL), where the port must agree with CE exactly.

--check exits nonzero if the committed fixture differs. Needs a C compiler.
"""
import argparse
import random
import subprocess
import sys
import tempfile
from pathlib import Path

CRATE = Path(__file__).resolve().parents[1]
CE = CRATE.parents[2]
M3U = CE / 'patches' / 'm3u' / 'src'
FIXTURE = CRATE / 'tests' / 'differential.txt'
SEED = 20261128
PLAYLISTS = 250

DIRS = ['/Music', '/Music/Rock', '/Music/Pop', '/Music/Classical', '/Music/Dup', '/Music/Other',
        '/Music/Deep', '/Music/Deep/Nest', '/Playlists', '/Playlists/Sub', '/Ünïcode', '/Ünïcode/Ærø']
FILES = ['/Music/Rock/Highway Star.mp3', '/Music/Rock/Child in Time.mp3',
         '/Music/Pop/Björk - Hyperballad.flac', '/Music/Classical/Café del Mar.wav',
         '/Music/Dup/Same Name.mp3', '/Music/Other/Same Name.mp3',
         '/Music/Deep/Nest/Leaf Song.ogg', '/Ünïcode/Ærø/Smørrebrød.opus',
         '/Ünïcode/Ærø/日本語.m4a', '/Music/Pop/naïve.mp3', '/Root Track.wav',
         '/Playlists/Sub/near.flac', '/Music/Rock/Straße.ape']

HARNESS = r'''
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "m3u.h"
typedef struct { char path[512]; uint32_t clus, index; int dir; } F;
static F files[64]; static int nfiles;
static unsigned char *pl; static uint32_t pl_len;
static int fold(int c) { return c >= 'A' && c <= 'Z' ? c + 32 : c; }
static int eq(const char *a, const char *b) {
    for (;; a++, b++) { if (fold((unsigned char)*a) != fold((unsigned char)*b)) return 0; if (!*a) return 1; }
}
static void *o(void *c, const char *p) { (void)c; return eq(p, "/Playlists/test.m3u") || eq(p, "/Playlists/Sub/test.m3u") || eq(p, "/test.m3u") ? (void *)1 : NULL; }
static int r(void *c, void *f, uint32_t off, uint8_t *b, uint32_t n) {
    (void)c; (void)f; if (off >= pl_len) return 0; if (n > pl_len - off) n = pl_len - off;
    memcpy(b, pl + off, n); return (int)n;
}
static uint32_t sz(void *c, void *f) { (void)c; (void)f; return pl_len; }
static void cl(void *c, void *f) { (void)c; (void)f; }
static int st(void *c, const char *p, M3uFileInfo *out) {
    (void)c; for (int i = 0; i < nfiles; i++) if (eq(files[i].path, p)) {
        out->clus = files[i].clus; out->index = files[i].index; out->is_dir = files[i].dir; return 0; }
    return -1;
}
static uint32_t lc(void *c) { (void)c; uint32_t n = 0; for (int i = 0; i < nfiles; i++) n += !files[i].dir; return n; }
static int ln(void *c, uint32_t n, char *p, uint32_t cap, M3uFileInfo *out) {
    (void)c; for (int i = 0; i < nfiles; i++) { if (files[i].dir) continue; if (n-- == 0) {
        snprintf(p, cap, "%s", files[i].path); out->clus = files[i].clus; out->index = files[i].index;
        out->is_dir = 0; return 0; } }
    return -1;
}
static void hexs(const char *s) { if (!*s) printf("-"); for (; *s; s++) printf("%02x", (unsigned char)*s); }
static unsigned char *unhex(const char *h, uint32_t *len) {
    size_t n = strlen(h) / 2; unsigned char *b = malloc(n + 1);
    for (size_t i = 0; i < n; i++) { unsigned v; sscanf(h + 2 * i, "%2x", &v); b[i] = (unsigned char)v; }
    b[n] = 0; *len = (uint32_t)n; return b;
}
int main(void) {
    static char line[1 << 16], name[512];
    M3uFs fs = { NULL, o, r, sz, cl, st, lc, ln };
    static M3uTrack out[1000];
    while (fgets(line, sizeof line, stdin)) {
        line[strcspn(line, "\n")] = 0;
        if (line[0] == 'F') {
            F *f = &files[nfiles++]; uint32_t len; char hex[1100];
            sscanf(line, "F %u %u %d %1099s", &f->clus, &f->index, &f->dir, hex);
            unsigned char *b = unhex(hex, &len); memcpy(f->path, b, len + 1); free(b);
        } else {
            sscanf(line, "P %511s", name);
            pl = unhex(strchr(line + 2, ' ') + 1, &pl_len);
            M3uStats s; int rc = m3u_import(&fs, name, out, 1000, &s);
            printf("%d %u %u %u %u %u\n", rc, s.total_entries, s.resolved, s.skipped_missing, s.skipped_url, s.overflow);
            for (uint32_t i = 0; rc == 0 && i < s.resolved; i++) {
                printf("%u %u %d %d ", out[i].clus, out[i].index, out[i].duration_s, (int)out[i].has_meta);
                hexs(out[i].artist); printf(" "); hexs(out[i].title); printf("\n");
            }
            free(pl);
        }
    }
    return 0;
}
'''

SPACES = [' ', '\t', '\u00a0', '\u3000', '\u2003']
BREAKS_UTF8 = ['\n', '\r\n', '\r', '\u0085', '\u2028', '\u2029']


def variant(rng, path, folder):
    """One way a playlist might name this library file."""
    form = rng.randrange(9)
    parts = path.strip('/').split('/')
    if form == 0:
        text = path
    elif form == 1:
        text = 'D:\\' + '\\'.join(parts)
    elif form == 2:   # relative to the playlist folder, with .. steps
        depth = folder.strip('/').count('/') + 1 if folder != '/' else 0
        text = '../' * depth + '/'.join(parts)
    elif form == 3:   # .. past the root is ignored
        text = '../../../' + '/'.join(parts)
    elif form == 4:   # case change: FAT ignores ASCII case
        text = '/' + '/'.join(p.upper() if rng.random() < 0.5 else p.lower() for p in parts)
    elif form == 5:   # accents folded: only the suffix stage finds it
        text = ''.join({'ö': 'o', 'é': 'e', 'ï': 'i', 'Æ': 'AE', 'ø': 'o', 'Ü': 'U', 'ß': 'ss'}.get(c, c)
                       for c in '/'.join(parts[-rng.randrange(1, len(parts) + 1):]))
    elif form == 6:   # bare suffix
        text = '/'.join(parts[-rng.randrange(1, len(parts) + 1):])
    elif form == 7:
        text = './' + '/'.join(parts).replace('/', '/./', 1)
    else:
        text = 'd:/' + '/'.join(parts)
    if rng.random() < 0.3:
        text = text.replace('/', '\\')
    return text


def playlist(rng):
    folder = rng.choice(['/Playlists', '/Playlists/Sub', '/'])
    name = (folder.rstrip('/') + '/test.m3u')
    lines = []
    for _ in range(rng.randrange(1, 14)):
        kind = rng.randrange(12)
        if kind < 5:
            lines.append(variant(rng, rng.choice(FILES), folder))
        elif kind == 5:
            dur = rng.choice(['342', '-1', '0', '+7', '-2147483648', '2147483648', '99999999999',
                              'x', '', '12abc'])
            text = rng.choice(['Deep Purple - Highway Star', 'Just A Title', ' padded title  ',
                               'A - B - C', '', 'Björk - Jóga', 'trail\t'])
            lines.append(f'#EXTINF:{dur}' + (f',{text}' if rng.random() < 0.85 else ''))
        elif kind == 6:
            lines.append(rng.choice(['#EXTM3U', '# comment', '#PLAYLIST:x', '']))
        elif kind == 7:
            lines.append(rng.choice(['http://example.com/a.mp3', 'file:///Music/x.mp3']))
        elif kind == 8:
            lines.append(rng.choice(DIRS))
        elif kind == 9:
            lines.append(rng.choice(['/Music/Rock/Nope.mp3', 'Missing.flac', 'C:\\x\\y.wav']))
        elif kind == 10:
            lines.append(rng.choice(SPACES) + variant(rng, rng.choice(FILES), folder) + rng.choice(SPACES))
        else:
            lines.append(''.join(chr(rng.choice([0x41, 0x2F, 0x20, 0xE9, 0x2026, 0x9F, 0x80, 0x5C,
                                                 0x3A, 0x2E]))
                                 for _ in range(rng.randrange(1, 12))))
    utf8 = rng.random() < 0.7
    if utf8:
        breaks = BREAKS_UTF8 if rng.random() < 0.3 else ['\n', '\r\n', '\r']
        text = ''.join(line + rng.choice(breaks) for line in lines)
        data = text.encode('utf-8')
        if rng.random() < 0.4:
            data = b'\xef\xbb\xbf' + data
        if rng.random() < 0.1:   # one stray byte flips the file to Windows-1252
            data += b'\xff\n'
    else:
        text = ''.join(line + rng.choice(['\n', '\r\n', '\r']) for line in lines)
        data = text.encode('cp1252', errors='replace')
        if rng.random() < 0.3:
            data += bytes([rng.choice([0x81, 0x8D, 0x9D, 0x90])]) + b'\n'
    return name, data


def generate():
    rng = random.Random(SEED)
    library = [(p, 0, 0, 1) for p in DIRS] + [(p, 100 + i, i, 0) for i, p in enumerate(FILES)]
    feed = [f'F {c} {i} {d} {p.encode().hex()}' for p, c, i, d in library]
    cases = [playlist(rng) for _ in range(PLAYLISTS)]
    feed += [f'P {name} {data.hex()}' for name, data in cases]
    with tempfile.TemporaryDirectory() as tmp:
        src = Path(tmp) / 'harness.c'
        src.write_text(HARNESS)
        exe = Path(tmp) / 'harness'
        subprocess.run(['cc', '-std=c99', '-O1', '-w', '-I', str(M3U), '-o', str(exe), str(src),
                        str(M3U / 'm3u.c')], check=True)
        out = subprocess.run([str(exe)], input='\n'.join(feed) + '\n', capture_output=True,
                             text=True, check=True).stdout.splitlines()
    lines = ['# Generated by tools/gen_fixture.py from CE m3u.c; do not edit.',
             '# F clus index is_dir path_hex | P playlist_path content_hex',
             '# = rc entries resolved missing urls overflow | T clus index duration has_meta artist title']
    lines += feed[:len(library)]
    it = iter(out)
    for name, data in cases:
        lines.append(f'P {name} {data.hex()}')
        result = next(it)
        lines.append('= ' + result)
        rc, _, resolved = (int(x) for x in result.split()[:3])
        for _ in range(resolved if rc == 0 else 0):
            lines.append('T ' + next(it))
    return '\n'.join(lines) + '\n'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--check', action='store_true')
    args = parser.parse_args()
    text = generate()
    if args.check:
        if FIXTURE.read_text() != text:
            print(f'{FIXTURE} is stale; rerun {Path(__file__).name}')
            return 1
        print(f'{FIXTURE.name} is current')
        return 0
    FIXTURE.write_text(text)
    print(f'wrote {FIXTURE}')
    return 0


if __name__ == '__main__':
    sys.exit(main())
