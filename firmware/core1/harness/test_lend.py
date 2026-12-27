#!/usr/bin/env python3
"""What the MP4 program lends to core 0 (codecs/aac/aac.c, lend), HAND=1.

    test_lend.py HAND_BUILD BUILD

The first AAC-LC stream lends the SBR and PS code and most of the stream
pool. From then on core 1 may not touch it: its whole pages have no access,
and the rest is overwritten with 0xDE. Every AAC and HE-AAC vector plays after one such stream, some with a
seek: AAC-LC must sound as in BUILD, whose program lends nothing, bit for
bit, and a stream that BUILD plays with SBR must give CE_ERR_STATE, for the
program to be loaded again. A stream with SBR that comes first lends nothing
and plays as in BUILD.

SPDX-License-Identifier: GPL-3.0-or-later
"""
import json
import struct
import subprocess
import sys
import tempfile
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path

import check
import emu
from abi import ABI as A

TOLD = A["CE_DSP_BLOCK"] + 0x60  # runtime/hand.h
FIRST = "aac_sine_44k1_2ch"
SEEKS = {"aac_mix_128k_44k1_2ch", "aac_elst_trim", "aac_mono_22k05_1ch", FIRST}
WIPED = b"\xde"


class Lending(emu.Core1):
    """Core 1 without what it lent."""

    lent = 0

    def run(self):
        super().run()
        code, ram, end = struct.unpack("<3I", self.u.mem_read(TOLD, 12))
        if end and not self.lent:
            self.lent = end - ram
            for start, stop in ((code, len(self.code)), (ram, end)):
                self.u.mem_write(start, WIPED * (stop - start))
                page = emu.round_up(start)
                self.u.mem_protect(page, (stop & -emu.PAGE) - page, emu.UC_PROT_NONE)


def play(hand, inputs, seek=None):
    """(PCM, reports, bytes lent) of the program that lends."""
    made = []

    def boot(*args):
        made.append(Lending(*args))
        return made[-1]

    emu.Core1, kept = boot, emu.Core1
    try:
        with tempfile.TemporaryDirectory() as d:
            out = Path(d) / "pcm"
            report = emu.play(hand / "mp4.elf", (hand / "mp4.bin").read_bytes(), A["CE_CODEC_AAC"],
                              inputs, out, seek=seek)
            return out.read_bytes(), report["streams"], made[0].lent
    finally:
        emu.Core1 = kept


def host(build, path, seek=None):
    """(PCM, report) of BUILD's decoder, which check.py holds the emulated
    one to."""
    split = ":".join(map(str, check.host_split(build, "aac")))
    with tempfile.TemporaryDirectory() as d:
        out = Path(d) / "pcm"
        run = subprocess.run([build / "host" / "ce_host", "--codec", "aac", "--seed", "1", "--split", split,
                              *(["--seek", f"{seek[0]}:{seek[1]}"] if seek else []), out, path],
                             capture_output=True, text=True, check=True)
        return out.read_bytes(), json.loads(run.stdout)["streams"][0]


def one(job):
    hand, build, path, seek = job
    first = path.parent / f"{FIRST}.m4a"
    (alone, want), (before, _) = host(build, path, seek), host(build, first)
    if seek:
        pcm, (got,), lent = play(hand, [path], seek)
        return path.stem, "after a seek", lent and pcm == alone and got == want, lent
    pcm, (_, got), lent = play(hand, [first, path])
    if want["open"] != "OK":
        return path.stem, "refused", lent and got["open"] == "STATE" and pcm == before, lent
    if got["open"] == "OK":
        return path.stem, "same", lent and pcm == before + alone and got == want, lent
    own, (told,), none = play(hand, [path])
    ok = lent and got["open"] == "STATE" and pcm == before and not none and own == alone and told == want
    return path.stem, "loads again", ok, lent


def main():
    hand, build = (Path(p).resolve() for p in sys.argv[1:3])
    vectors = sorted((build / "vectors").glob("aac_*.m4a")) + sorted((build / "vectors").glob("he_aac*.m4a"))
    jobs = [(hand, build, v, None) for v in vectors]
    jobs += [(hand, build, v, (9000, 2500)) for v in vectors if v.stem in SEEKS]
    failed, kinds = 0, {}
    with ProcessPoolExecutor() as pool:
        for name, kind, ok, lent in pool.map(one, jobs):
            kinds[kind] = kinds.get(kind, 0) + 1
            failed += not ok
            if not ok:
                print(f"FAILED {name}: {kind}")
    text = subprocess.run(["arm-none-eabi-nm", str(hand / "mp4.elf")], capture_output=True, text=True, check=True).stdout
    last = int(next(line for line in text.splitlines() if line.endswith(" __ce_last")).split()[0], 16)
    print(f"{len(jobs)} plays: {kinds}, {failed} failed; {A['CE_CODE_SIZE'] - last} bytes of code and {lent} of RAM lent")
    want = {"same", "loads again", "after a seek", "refused"}
    sys.exit(bool(failed) or set(kinds) != want)


if __name__ == "__main__":
    main()
