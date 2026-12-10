"""The committed image in release/ is the one PINS.txt pins."""
import hashlib
from pathlib import Path

FIRMWARE = Path(__file__).resolve().parent.parent
RELEASE = FIRMWARE / 'release'


def pinned():
    for line in (FIRMWARE / 'PINS.txt').read_text().splitlines():
        name, _, sha = line.partition(' ')
        if name == 'neo.img':
            return sha.strip()
    raise AssertionError('PINS.txt pins no neo.img')


def test_release_image_matches_pins():
    raw = (RELEASE / 'neo.img').read_bytes()
    assert hashlib.sha256(raw).hexdigest() == pinned(), 'rebuild and copy out/neo.img to release/'


def test_checksum_file_matches_pins():
    sha, name = (RELEASE / 'neo.img.sha256').read_text().split()
    assert (sha, name) == (pinned(), 'neo.img')
