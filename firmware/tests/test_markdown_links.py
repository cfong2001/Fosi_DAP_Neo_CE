"""Every relative link in the repository's Markdown points at a file that exists."""
import re
import subprocess
from pathlib import Path
from urllib.parse import unquote

import pytest

ROOT = Path(__file__).resolve().parents[2]
INLINE = re.compile(r'!?\[[^\]]*\]\(\s*<?([^)\s>]+)')
DEFINITION = re.compile(r'^\s{0,3}\[[^\]]+\]:\s*<?(\S+?)>?\s*$')
FENCE = re.compile(r'^\s*(```|~~~)')


def markdown_files():
    out = subprocess.run(['git', 'ls-files', '*.md'], cwd=ROOT, capture_output=True,
                         text=True, check=True).stdout.split('\n')
    return [ROOT / name for name in out if name and (ROOT / name).exists()]


def targets(text):
    fenced = False
    for number, line in enumerate(text.splitlines(), 1):
        if FENCE.match(line):
            fenced = not fenced
        if fenced:
            continue
        found = INLINE.findall(re.sub(r'`[^`]*`', '', line))
        if m := DEFINITION.match(line):
            found.append(m.group(1))
        for target in found:
            yield number, target


def broken_links():
    broken = []
    for path in markdown_files():
        for number, target in targets(path.read_text(encoding='utf-8')):
            if re.match(r'[A-Za-z][A-Za-z0-9+.-]*:|#|//', target):
                continue
            local = unquote(target.split('#')[0].split('?')[0])
            if not local:
                continue
            base = ROOT if local.startswith('/') else path.parent
            if not (base / local.lstrip('/')).exists():
                broken.append(f'{path.relative_to(ROOT)}:{number}: {target}')
    return broken


def test_no_broken_relative_links():
    assert broken_links() == []


def test_the_checker_finds_a_broken_link():
    assert list(targets('see [a](missing.md#x) and ![i](p.png)\n`[no](skip.md)`')) == [
        (1, 'missing.md#x'), (1, 'p.png')]
