"""The flash gate passes the built image and refuses each kind of damage."""
import struct
import sys
from pathlib import Path

import pytest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / 'tools'))
import flash_gate as fg  # noqa: E402

IMAGE = HERE.parent / 'out' / 'neo.img'


@pytest.fixture(scope='module')
def images():
    if not IMAGE.exists():
        pytest.skip('run build.sh first to make out/neo.img')
    return IMAGE.read_bytes(), fg.TEMPLATE.read_bytes()


def refix(raw):
    """Refresh the header mirror and CRC so only the intended damage remains."""
    out = bytearray(raw)
    mirror = struct.unpack_from('<I', out, 0x1F4)[0]
    out[mirror:mirror + 512] = out[:512]
    struct.pack_into('<I', out, len(out) - 4, fg.rk_crc32(bytes(out[:-4])))
    return bytes(out)


def region(raw, index, kind):
    return fg.Image(raw).module_region(index, kind)


def test_built_image_passes(images):
    candidate, template = images
    report = fg.gate(candidate, template)
    assert report['package'] == 'passed'
    assert report['outside_module0'] == 'identical to stock V137'


@pytest.mark.parametrize('what', ['module 8 code', 'module 1 code', 'images resources'])
def test_foreign_byte_is_refused(images, what):
    candidate, template = images
    raw = bytearray(candidate)
    if what.startswith('module'):
        index = int(what.split()[1])
        off, _ = region(candidate, index, 'code')
    else:
        off = fg.Image(candidate).sections['images']['offset'] + 64
    raw[off] ^= 0xFF
    with pytest.raises(fg.Refused, match=what.split()[0]):
        fg.gate(refix(bytes(raw)), template)


def test_stale_mirror_is_refused(images):
    candidate, template = images
    raw = bytearray(candidate)
    mirror = struct.unpack_from('<I', raw, 0x1F4)[0]
    raw[mirror + 0x210] ^= 0x01
    with pytest.raises(fg.Refused, match='package check'):
        fg.gate(bytes(raw), template)


def test_wrong_entry_sp_is_refused(images):
    candidate, template = images
    raw = bytearray(candidate)
    off, _ = region(candidate, 0, 'data')
    struct.pack_into('<I', raw, off, 0x03010000)
    with pytest.raises(fg.Refused, match='entry vector SP'):
        fg.gate(refix(bytes(raw)), template)


def test_reset_outside_code_is_refused(images):
    candidate, template = images
    raw = bytearray(candidate)
    off, _ = region(candidate, 0, 'data')
    struct.pack_into('<I', raw, off + 4, 0x03070001)
    with pytest.raises(fg.Refused, match='reset'):
        fg.gate(refix(bytes(raw)), template)


def test_patched_stock_image_is_refused():
    # CE's minimal image patches module 1 (the wheel timer); this gate is for
    # images that keep every module except 0 stock.
    minimal = fg.REPO / 'release' / 'DP3_V137_CE_minimal.img'
    with pytest.raises(fg.Refused, match='module 1'):
        fg.gate(minimal.read_bytes(), fg.TEMPLATE.read_bytes())
