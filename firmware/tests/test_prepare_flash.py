"""prepare_flash makes a dated candidate and recovery pair from the built image."""
import ast
import hashlib
import json
import subprocess
import sys
from pathlib import Path

import pytest

HERE = Path(__file__).resolve().parent
FIRMWARE = HERE.parent
TOOL = FIRMWARE / 'ref' / 'tools' / 'prepare_flash.py'
IMAGE = FIRMWARE / 'out' / 'neo.img'
OFFICIAL = FIRMWARE / 'ref' / 'DP3_V137.img'
sys.path.insert(0, str(TOOL.parent))
import prepare_flash as pf  # noqa: E402


@pytest.fixture(scope='module')
def built():
    if not IMAGE.exists():
        pytest.skip('run build.sh first to make out/neo.img')
    return IMAGE.read_bytes()


def run(*args):
    return subprocess.run([sys.executable, str(TOOL), *args], capture_output=True, text=True)


def differing(a, b):
    return [i for i, (x, y) in enumerate(zip(a, b)) if x != y]


def test_runs_end_to_end_on_the_built_image(built, tmp_path):
    out = tmp_path / 'review'
    done = run('--official', str(OFFICIAL), '--output', str(out))
    assert done.returncode == 0, done.stderr
    assert sorted(p.name for p in out.iterdir()) == [
        'DP3_CE_candidate.img', 'DP3_official_recovery.img', 'REVIEW.json', 'SHA256SUMS']
    candidate = (out / 'DP3_CE_candidate.img').read_bytes()
    recovery = (out / 'DP3_official_recovery.img').read_bytes()
    official = OFFICIAL.read_bytes()
    pf.audit(candidate)
    pf.audit(recovery)
    # Only the two header dates and the outer CRC differ from the sources.
    mirror = int.from_bytes(built[0x1F4:0x1F8], 'little')
    allowed = set(range(4)) | set(range(mirror, mirror + 4)) | set(range(len(built) - 4, len(built)))
    assert set(differing(built, candidate)) <= allowed
    assert set(differing(official, recovery)) <= allowed
    assert pf.image_date(candidate) > pf.image_date(official)
    assert pf.image_date(recovery) > pf.image_date(candidate)
    sums = dict(line.split()[::-1] for line in (out / 'SHA256SUMS').read_text().splitlines())
    assert sums['DP3_CE_candidate.img'] == hashlib.sha256(candidate).hexdigest()
    assert sums['DP3_official_recovery.img'] == hashlib.sha256(recovery).hexdigest()
    report = json.loads((out / 'REVIEW.json').read_text())
    assert report['modified_code_or_resources'] is False
    assert report['flash_gate']['prepared_candidate'] == 'passed'
    assert report['source_candidate']['sha256'] == hashlib.sha256(built).hexdigest()


def test_candidate_must_match_pins(built, tmp_path):
    other = bytearray(built)
    other[0x1000] ^= 1
    path = tmp_path / 'other.img'
    path.write_bytes(other)
    done = run('--candidate', str(path), '--official', str(OFFICIAL), '--output', str(tmp_path / 'o'))
    assert done.returncode != 0
    assert 'PINS.txt' in done.stderr
    assert not (tmp_path / 'o').exists()


def test_existing_output_is_refused(built, tmp_path):
    done = run('--official', str(OFFICIAL), '--output', str(tmp_path))
    assert done.returncode != 0
    assert 'already exists' in done.stderr


def test_no_old_patch_tree_is_needed():
    text = TOOL.read_text()
    assert 'boot_recovery' not in text and 'patches' not in text


def test_tool_never_opens_a_device_or_card():
    """It imports no transport or device module, and writes only through open(..., 'xb'/'x')."""
    tree = ast.parse(TOOL.read_text())
    imported = set()
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            imported |= {a.name.split('.')[0] for a in node.names}
        elif isinstance(node, ast.ImportFrom):
            imported.add(node.module.split('.')[0])
    assert not imported & {'usb', 'serial', 'socket', 'ctypes', 'subprocess', 'os', 'shutil'}
    writes = [n for n in ast.walk(tree) if isinstance(n, ast.Call)
              and isinstance(n.func, ast.Attribute) and n.func.attr in ('write_bytes', 'write_text')]
    assert not writes
