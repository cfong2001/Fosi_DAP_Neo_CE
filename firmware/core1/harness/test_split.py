#!/usr/bin/env python3
"""Check the bounds of a program's split of HIGHRAM1, on both sides.

    test_split.py --build build --cc CC --ldflags FLAGS VECTOR OBJECT...

The linker side: the OBJECTs of one program (the WAV program) are linked
with budgets in and out of bounds, and the shared linker script must refuse
exactly the ones out of bounds. Two splits far from every program's own,
the smallest rings and the largest, are then stamped and played under the
emulator, which must give VECTOR's reference PCM. The core-0 side: the
image header check must refuse a header for every bound a split can break.

SPDX-License-Identifier: GPL-3.0-or-later
"""
import argparse
import shlex
import struct
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE.parent / "tools"))
import emu  # noqa: E402
from abi import ABI as A  # noqa: E402
from stamp_image import stamp  # noqa: E402

K = 1024
# (input ring, PCM ring, stack, links)
BUDGETS = [
    (64 * K, 64 * K, 4 * K, True),
    (4 * K, 4 * K, 4 * K, True),
    (128 * K, 64 * K, 4 * K, True),
    (16 * K, 32 * K, 4 * K, True),
    (2 * K, 64 * K, 4 * K, False),     # ring below CE_RING_MIN
    (64 * K, 256 * K, 4 * K, False),   # ring above CE_RING_MAX
    (24 * K, 64 * K, 4 * K, False),    # ring not a power of two
    (128 * K, 128 * K, 4 * K, False),  # rings leave no program RAM
    (128 * K, 64 * K, 56 * K, False),  # the stack does not fit what is left
]
PLAYED = [(4 * K, 4 * K), (128 * K, 64 * K)]


def link(args, work, in_ring, out_ring, stack):
    """(ok, linker output, ELF path) for the program at this budget."""
    name = f"split_{in_ring}_{out_ring}_{stack}"
    script = work / f"{name}.ld"
    source = (f"#define CE_IN_RING_BYTES {in_ring}\n#define CE_OUT_RING_BYTES {out_ring}\n"
              f"#define CE_STACK_SIZE {stack}\n#define CE_ARENA_SIZE 0\n#include \"core1.ld.S\"\n")
    root = HERE.parent
    subprocess.run([args.cc, "-E", "-P", "-x", "assembler-with-cpp", f"-I{root / 'include'}",
                    f"-I{root / 'ld'}", "-", "-o", str(script)], input=source, text=True, check=True)
    elf = work / f"{name}.elf"
    result = subprocess.run([args.cc, *shlex.split(args.ldflags), f"-T{script}", "-o", str(elf),
                             *args.objects, "-lgcc"], capture_output=True, text=True)
    asserts = [line.partition("ld: ")[2] for line in result.stderr.splitlines() if "ld: " in line]
    return result.returncode == 0, "; ".join(asserts) or result.stderr.strip(), elf


def header_cases():
    """(what, ram, in ring, PCM ring) that core 0 must refuse."""
    space = A["CE_PROGRAM_SPACE"]
    return [
        ("RAM not whole pages", space - 128 * K - 100, 64 * K, 64 * K),
        ("RAM below CE_PROGRAM_RAM_MIN", 0, 64 * K, 64 * K),
        ("ring below CE_RING_MIN", space - 66 * K, 2 * K, 64 * K),
        ("ring above CE_RING_MAX", 4 * K, 4 * K, 256 * K),
        ("ring not a power of two", space - 88 * K, 24 * K, 64 * K),
        ("split larger than the space", space - 64 * K, 64 * K, 64 * K),
        ("RAM wraps the space check", 0xFFFFF000, 4 * K, 4 * K),
    ]


def with_split(image, ram, in_ring, out_ring):
    patched = bytearray(image)
    struct.pack_into("<3I", patched, A["CE_IMAGE_HEADER_OFFSET"] + A["CE_IMG_OFS_RAM_BYTES"], ram, in_ring, out_ring)
    return bytes(stamp(patched))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--build", type=Path, required=True)
    parser.add_argument("--cc", required=True)
    parser.add_argument("--ldflags", required=True)
    parser.add_argument("vector", type=Path)
    parser.add_argument("objects", nargs="+")
    args = parser.parse_args()
    failures = checks = 0

    def expect(ok, what):
        nonlocal failures, checks
        checks += 1
        failures += not ok
        print(f"{'ok  ' if ok else 'FAIL'} {what}")

    reference = args.vector.with_suffix(".ref").read_bytes()
    work = args.build / "split"
    work.mkdir(parents=True, exist_ok=True)
    elves = {}
    for in_ring, out_ring, stack, links in BUDGETS:
        ok, message, elf = link(args, work, in_ring, out_ring, stack)
        what = f"link with rings {in_ring // K}+{out_ring // K} KiB, stack {stack // K} KiB"
        expect(ok == links, f"{what} {'links' if ok else 'fails: ' + message}")
        if ok:
            elves[(in_ring, out_ring)] = elf
    for in_ring, out_ring in PLAYED:
        elf = elves[(in_ring, out_ring)]
        image_path = elf.with_suffix(".bin")
        subprocess.run([args.cc.replace("gcc", "objcopy"), "-O", "binary", "-j", ".text", "-j", ".data",
                        str(elf), str(image_path)], check=True)
        image = bytes(stamp(bytearray(image_path.read_bytes())))
        header = emu.check_image(image)
        report = emu.play(elf, image, A["CE_CODEC_WAV"], [str(args.vector)], work / "out.raw")
        same = (work / "out.raw").read_bytes() == reference
        expect(header["in_ring_bytes"] == in_ring and header["out_ring_bytes"] == out_ring and same,
               f"rings {in_ring // K}+{out_ring // K} KiB play {args.vector.name} exactly "
               f"({report['bytes']} bytes, {header['ram_bytes'] // K} KiB RAM)")
    image = (args.build / "wav.bin").read_bytes()
    for what, ram, in_ring, out_ring in header_cases():
        try:
            emu.check_image(with_split(image, ram, in_ring, out_ring))
            expect(False, f"core 0 loads a header with {what}")
        except emu.Failure:
            expect(True, f"core 0 refuses a header with {what}")
    print(f"split: {checks - failures}/{checks} checks pass")
    sys.exit(1 if failures else 0)


if __name__ == "__main__":
    main()
