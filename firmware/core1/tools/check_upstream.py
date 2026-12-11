#!/usr/bin/env python3
"""Check the pin and licence of every third-party codec.

    check_upstream.py [CODECS_DIR]

A codec directory that holds vendored code in upstream/ must have an UPSTREAM
file. Every UPSTREAM file must name the source URL, the full commit id, the
SHA-256 of the pinned source and an SPDX licence that may be combined with
GPL-3.0-or-later. PORTING.md describes the format.

SPDX-License-Identifier: GPL-3.0-or-later
"""
import re
import sys
from pathlib import Path

REQUIRED = ("name", "url", "commit", "sha256", "licence", "licence_file")
COMPATIBLE = {
    "GPL-2.0-or-later", "GPL-3.0-or-later", "GPL-3.0-only", "LGPL-2.0-or-later", "LGPL-2.1-or-later",
    "LGPL-3.0-or-later",
    "BSD-2-Clause", "BSD-3-Clause", "MIT", "ISC", "Zlib", "Apache-2.0",
}
REFUSED = {
    "GPL-2.0-only": "GPL-2.0-only code cannot be combined with GPL-3.0",
    "LGPL-2.0-only": "LGPL-2.0-only code cannot be combined with GPL-3.0",
    "RPSL-1.0": "the Helix RPSL is not GPL-compatible",
    "LicenseRef-RCSL": "the Helix RCSL is not GPL-compatible",
}


def licence_problem(expression):
    alternatives = expression.split(" OR ")
    problems = []
    for alternative in alternatives:
        for spdx in alternative.split(" AND "):
            spdx = spdx.strip("() ")
            if spdx not in COMPATIBLE:
                problems.append(REFUSED.get(spdx, f"{spdx} is not on the GPL-3.0-compatible list"))
                break
        else:
            return None
    return "; ".join(problems)


def check(path):
    fields = {}
    for line in path.read_text().splitlines():
        if line.strip() and not line.lstrip().startswith("#"):
            key, _, value = line.partition(":")
            fields[key.strip()] = value.strip()
    problems = [f"missing {key}" for key in REQUIRED if not fields.get(key)]
    if fields.get("commit") and not re.fullmatch(r"[0-9a-f]{40}|[0-9a-f]{64}", fields["commit"]):
        problems.append("commit must be a full lowercase commit id")
    if fields.get("sha256") and not re.fullmatch(r"[0-9a-f]{64}", fields["sha256"]):
        problems.append("sha256 must be 64 lowercase hex digits")
    if fields.get("licence"):
        problem = licence_problem(fields["licence"])
        if problem:
            problems.append(problem)
    return problems


def main():
    codecs = Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).resolve().parent.parent / "codecs"
    failures = 0
    checked = 0
    for directory in sorted(p for p in codecs.iterdir() if p.is_dir()):
        pin = directory / "UPSTREAM"
        if not pin.exists():
            if (directory / "upstream").exists():
                print(f"FAIL {directory.name}: upstream/ has no UPSTREAM file")
                failures += 1
            continue
        checked += 1
        for problem in check(pin):
            print(f"FAIL {directory.name}: {problem}")
            failures += 1
    print(f"upstream: {checked} pinned codecs checked, {failures} problems")
    sys.exit(1 if failures else 0)


if __name__ == "__main__":
    main()
