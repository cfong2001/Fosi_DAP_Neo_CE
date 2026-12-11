#!/usr/bin/env python3
"""Correlate image-resource names with image record IDs.

The image section ends with a packer name manifest of exactly 108-byte
records: name[64] + 32 leftover bytes + {u32 bitmap offset, u32 w, u32 h}.
Record k describes image record k. This script parses that manifest
directly (see analysis/image_manifest_format.md), validates every record
against the image table, and prints the id -> name mapping.

The legacy ASCII-scan correlation is kept as `--scan` and runs
automatically as a cross-check when the manifest is missing or fails
validation (e.g. if a future stock changes the record size).

Run from ~/workspace/fosi-dap-neo (default image: repo-root DP3_V137.img).
"""
import argparse
import json
import re
import struct
import sys

sys.path.insert(0, 'repo/tools')
from rknano_image import Image


def exact_manifest(raw, im):
    """Return list of {id, name, offset, width, height} from the 108-byte
    records, or None when the manifest does not validate."""
    sec = im.sections['images']
    blob = raw[sec['offset']:sec['offset'] + sec['length']]
    count = struct.unpack_from('<I', blob, 0x10)[0]
    ents = [struct.unpack_from('<HHHHII', blob, 0x20 + 16 * i) for i in range(count)]
    bitmap_end = max(d + l for _w, _h, _x, _y, l, d in ents)
    tail = blob[bitmap_end:]
    if len(tail) < count * 108:
        return None
    out = []
    for i in range(count):
        o = bitmap_end + 108 * i
        name = blob[o:o + 64].split(b'\0')[0].decode('ascii', 'replace')
        doff, w, h = struct.unpack_from('<3I', blob, o + 96)
        ew, eh, ex, ey, el, ed = ents[i]
        if doff != ed or (w, h) != (ew, eh):
            return None  # record does not describe image i: not a manifest
        out.append({'id': i, 'name': name, 'offset': ed, 'width': ew,
                    'height': eh, 'x': ex, 'y': ey, 'length': el})
    return out


def scan_names(raw):
    """Legacy heuristic: printable runs that look like resource names."""
    names = []
    for m in re.finditer(rb'[ -~]{4,}', raw):
        s = m.group().decode('ascii')
        if re.fullmatch(r'[A-Za-z0-9_]+_\(\d+,\d+\)', s) or re.fullmatch(r'A_[A-Za-z0-9_]+', s):
            names.append(s)
    return names


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument('--image', default='DP3_V137.img')
    ap.add_argument('--json', help='write the id -> name map to this file')
    ap.add_argument('--scan', action='store_true',
                    help='also run the legacy ASCII scan and compare')
    ap.add_argument('--filter', default=None,
                    help='only print names containing this substring (case-insensitive)')
    args = ap.parse_args()

    raw = open(args.image, 'rb').read()
    im = Image(raw)
    imgs = list(im.images())
    manifest = exact_manifest(raw, im)

    if manifest is None:
        print('exact manifest did not validate; falling back to ASCII scan')
        names = scan_names(raw)
        print(f'{len(names)} candidate name strings, {len(imgs)} image records')
        mapping = [{'id': i, 'name': names[i] if i < len(names) else ''}
                   for i in range(len(imgs))]
    else:
        print(f'{len(manifest)} name records validated against {len(imgs)} image records')
        mapping = manifest

    for e in mapping:
        if args.filter is None or args.filter.lower() in e['name'].lower():
            print(f"id {e['id']:3d}: {e['name']}  ({e['width']}x{e['height']} "
                  f"@({e['x']},{e['y']}) len {e['length']:#x})")

    if args.scan and manifest is not None:
        scanned = scan_names(raw)
        match = sum(1 for e in mapping if e['name'] in scanned)
        print(f'cross-check: {match}/{len(mapping)} exact names also found by the legacy scan')

    if args.json:
        json.dump(mapping, open(args.json, 'w'), indent=1)
        print(f'written: {args.json}')


if __name__ == '__main__':
    main()
