"""The committed images in release/ are the ones PINS.txt pins, and pass the
flash gate."""
import hashlib
import sys
from pathlib import Path

import pytest

FIRMWARE = Path(__file__).resolve().parent.parent
RELEASE = FIRMWARE / 'release'
sys.path.insert(0, str(FIRMWARE / 'tools'))
import flash_gate  # noqa: E402

# The current image, the one with the album shelf, the one with the city, and
# the experiment with the panel's refresh.
IMAGES = ['neo.img', 'shelf/neo.img', 'city/neo.img', 'test-119hz/neo.img']


def pins():
    lines = (FIRMWARE / 'PINS.txt').read_text().splitlines()
    return dict(line.split() for line in lines if line.strip() and not line.startswith('#'))


def test_every_pin_has_its_image():
    assert sorted(pins()) == sorted(IMAGES)
    assert sorted(str(p.relative_to(RELEASE)) for p in RELEASE.rglob('*.img')) == sorted(IMAGES)


@pytest.mark.parametrize('image', IMAGES)
def test_release_image_matches_pins(image):
    raw = (RELEASE / image).read_bytes()
    assert hashlib.sha256(raw).hexdigest() == pins()[image], 'rebuild and copy the image to release/'


@pytest.mark.parametrize('image', IMAGES)
def test_checksum_file_matches_pins(image):
    sha, name = (RELEASE / f'{image}.sha256').read_text().split()
    assert (sha, name) == (pins()[image], 'neo.img')


@pytest.mark.parametrize('image', IMAGES)
def test_release_image_passes_the_flash_gate(image):
    flash_gate.gate((RELEASE / image).read_bytes(), flash_gate.TEMPLATE.read_bytes())
