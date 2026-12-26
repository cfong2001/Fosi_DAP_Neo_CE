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
    assert report['outside_modules_0_33_39_61_and_71_80'] == 'identical to stock V137'
    assert sorted(report['core1_modules']) == [str(i) for i in range(71, 81)]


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
    _, code_len = region(candidate, 0, 'code')
    struct.pack_into('<I', raw, off + 4, (0x03050000 + code_len) | 1)
    with pytest.raises(fg.Refused, match='reset'):
        fg.gate(refix(bytes(raw)), template)


def with_stock_decoders(raw, template):
    out = bytearray(raw)
    start, end = fg.core1_programs.stock_region(fg.Image(template))
    lo, hi = fg.core1_programs.RECORDS
    out[start:end], out[lo:hi] = template[start:end], template[lo:hi]
    return refix(bytes(out))


def test_patched_stock_image_is_refused():
    # CE's minimal image patches stock's decoders, module 39 (the sort
    # keys) and module 1 (the wheel timer); this gate is for images that
    # keep every other module stock.
    minimal = (fg.REPO / 'release' / 'DP3_V137_CE_minimal.img').read_bytes()
    template = fg.TEMPLATE.read_bytes()
    with pytest.raises(fg.Refused, match='overlays: magic'):
        fg.gate(minimal, template)
    start, end = fg.overlays.region(fg.Image(template))
    stock_39 = bytearray(minimal)
    stock_39[start:end] = template[start:end]
    with pytest.raises(fg.Refused, match='core-1 modules: module 71 record'):
        fg.gate(refix(bytes(stock_39)), template)
    with pytest.raises(fg.Refused, match='module 1'):
        fg.gate(with_stock_decoders(bytes(stock_39), template), template)


# Rule 4: modules 71..80 hold CE's core-1 programs.

RECORD = fg.core1_programs.RECORD_TABLE
HEADER = fg.core1_programs.ABI['CE_IMAGE_HEADER_OFFSET']


def restamp(raw, off, length):
    """Recompute a stored core-1 image's CRC so only the intended damage remains."""
    import zlib
    crc_at = off + HEADER + fg.core1_programs.ABI['CE_IMG_OFS_IMAGE_CRC32']
    struct.pack_into('<I', raw, crc_at, 0)
    struct.pack_into('<I', raw, crc_at, zlib.crc32(bytes(raw[off:off + length])))


def test_stock_decoders_still_pass(images):
    # pack.py without programs keeps stock's decoders; the gate accepts both.
    candidate, template = images
    report = fg.gate(with_stock_decoders(candidate, template), template)
    assert report['core1_modules'] == 'stock'


def damaged(candidate, module, change):
    raw = bytearray(candidate)
    off, length = region(candidate, module, 'code')
    change(raw, off, length)
    return refix(bytes(raw))


@pytest.mark.parametrize('what, change', [
    ('CRC-32', lambda raw, off, n: raw.__setitem__(off + n - 1, raw[off + n - 1] ^ 1)),
    ('magic', lambda raw, off, n: (struct.pack_into('<I', raw, off + HEADER, 0x49314544),
                                   restamp(raw, off, n))),
    ('ABI version', lambda raw, off, n: (struct.pack_into('<I', raw, off + HEADER + 4, 1),
                                         restamp(raw, off, n))),
    ('image_bytes', lambda raw, off, n: (struct.pack_into('<I', raw, off + HEADER + 8, n - 4),
                                         restamp(raw, off, n))),
])
def test_invalid_core1_image_is_refused(images, what, change):
    candidate, template = images
    with pytest.raises(fg.Refused, match=f'core-1 modules: module 76: .*{what}'):
        fg.gate(damaged(candidate, 76, change), template)


def set_record(candidate, module, **fields):
    raw = bytearray(candidate)
    names = ('code_load', 'code_exec', 'code_len', 'data_load', 'data_exec', 'data_len',
             'bss_exec', 'bss_len')
    values = list(struct.unpack_from('<8I', raw, RECORD + 32 * module))
    for name, value in fields.items():
        values[names.index(name)] = value
    struct.pack_into('<8I', raw, RECORD + 32 * module, *values)
    return refix(bytes(raw))


def test_program_outside_stock_range_is_refused(images):
    candidate, template = images
    load = fg.Image(candidate).modules[80]['code_load']
    moved = set_record(candidate, 80, code_load=load + 0x40000)
    with pytest.raises(fg.Refused, match='leaves the stock decoder range'):
        fg.gate(moved, template)


def test_overlapping_programs_are_refused(images):
    candidate, template = images
    image = fg.Image(candidate)
    # Module 79 claims module 78's bytes as well as its own: still a valid
    # image only if it is the same one, so point both records at 78's.
    m78 = image.modules[78]
    twin = set_record(candidate, 79, code_load=m78['code_load'], code_len=m78['code_len'])
    with pytest.raises(fg.Refused, match='overlap'):
        fg.gate(twin, template)


def test_bytes_between_programs_must_be_zero(images):
    candidate, template = images
    raw = bytearray(candidate)
    start, end = fg.core1_programs.stock_region(fg.Image(template))
    raw[end - 1] = 0x5A
    with pytest.raises(fg.Refused, match='not zero'):
        fg.gate(refix(bytes(raw)), template)


@pytest.mark.parametrize('field, value, reason', [
    ('code_exec', 0x01020000, 'no data or .bss'),
    ('data_len', 4, 'segments overlap'),
    ('bss_len', 0x100, 'no data or .bss'),
])
def test_core1_record_shape_is_refused(images, field, value, reason):
    candidate, template = images
    with pytest.raises(fg.Refused, match=reason):
        fg.gate(set_record(candidate, 73, **{field: value}), template)


def test_byte_after_decoder_records_is_refused(images):
    # Module 81 is stock code that follows the decoder run's records.
    candidate, template = images
    raw = bytearray(candidate)
    raw[RECORD + 32 * 81] ^= 0x01
    with pytest.raises(fg.Refused):
        fg.gate(refix(bytes(raw)), template)


# Rule 5: the interface's asset blob in module 61.

def without_overlays(raw, template):
    """The image with module 39 stock, and the overlays that follow the
    assets in module 61 gone with it."""
    raw, stock = bytearray(raw), fg.Image(template)
    for start, end in fg.overlays.check_packed(stock, fg.Image(bytes(raw)))['far']:
        raw[start:end] = bytes(end - start)
    start, end = fg.overlays.region(stock)
    raw[start:end] = template[start:end]
    return refix(bytes(raw))


def test_built_image_carries_the_asset_blob(images):
    candidate, template = images
    report = fg.gate(candidate, template)
    blob = fg.ui_assets.BLOB.read_bytes()
    assert report['ui_assets']['bytes'] == len(blob)
    start, end = fg.ui_assets.region(fg.Image(template))
    assert candidate[start:start + len(blob)] == blob
    assert not any(without_overlays(candidate, template)[start + len(blob):end])


def test_stock_module_61_still_passes(images):
    candidate, template = images
    raw = bytearray(without_overlays(candidate, template))
    start, end = fg.ui_assets.region(fg.Image(template))
    raw[start:end] = template[start:end]
    assert fg.gate(refix(bytes(raw)), template)['ui_assets'] == 'stock'


def test_nothing_on_the_boot_or_update_path_loads_module_61():
    stock = fg.Image(fg.TEMPLATE.read_bytes())
    assert fg.ui_assets.overlays_loaded(stock, 1) == {2, 4}
    assert fg.ui_assets.overlays_loaded(stock, 8) == set()


def blob_damage(candidate, change):
    raw = bytearray(candidate)
    start, _ = fg.ui_assets.region(fg.Image(candidate))
    change(raw, start)
    return refix(bytes(raw))


def restamp_blob(raw, start):
    import zlib
    length = struct.unpack_from('<I', raw, start + 12)[0]
    struct.pack_into('<I', raw, start + 16, 0)
    struct.pack_into('<I', raw, start + 16, zlib.crc32(bytes(raw[start:start + length])))


@pytest.mark.parametrize('what, change', [
    ('CRC-32', lambda raw, at: raw.__setitem__(at + 100, raw[at + 100] ^ 1)),
    ('magic', lambda raw, at: (raw.__setitem__(at, 0x4F), restamp_blob(raw, at))),
    ('version', lambda raw, at: (struct.pack_into('<I', raw, at + 8, fg.ui_assets.VERSION + 1),
                 restamp_blob(raw, at))),
    ('leaves module 61', lambda raw, at: struct.pack_into('<I', raw, at + 12, 0x20000)),
    ('not zero', lambda raw, at: raw.__setitem__(
        at + struct.unpack_from('<I', raw, at + 12)[0] + 3, 0x5A)),
])
def test_invalid_asset_blob_is_refused(images, what, change):
    candidate, template = images
    with pytest.raises(fg.Refused, match=f'interface assets: .*{what}'):
        fg.gate(blob_damage(without_overlays(candidate, template), change), template)


@pytest.mark.parametrize('what, reason', [('record', 'header or padding'),
                                          ('data', 'module 61 data')])
def test_module_61_record_and_data_stay_stock(images, what, reason):
    candidate, template = images
    raw = bytearray(candidate)
    if what == 'record':
        raw[RECORD + 32 * 61 + 28] ^= 0x01  # its .bss length
    else:
        raw[region(candidate, 61, 'data')[0]] ^= 0x01
    with pytest.raises(fg.Refused, match=reason):
        fg.gate(refix(bytes(raw)), template)


# Rule 6: module 0's overlays in module 39.

# The overlays the image carries (DESIGN.md, "Overlays"): the directory is
# format version 2, which holds up to 24.
OVERLAYS = {'boot', 'browse', 'cover', 'eq', 'finish', 'library', 'lyrics', 'order', 'player', 'power', 'save',
            'setup', 'update', 'usb', 'usbchoice'}


def test_built_image_carries_the_overlays(images):
    candidate, template = images
    report = fg.gate(candidate, template)
    assert set(report['overlays']['overlays']) == OVERLAYS
    start, end = fg.overlays.region(fg.Image(template))
    length = report['overlays']['bytes']
    assert struct.unpack_from('<I', candidate, start + 8)[0] == 2, 'the directory is format version 2'
    assert len(report['overlays']['overlays']) > 8, 'more overlays than version 1 held'
    assert candidate[start:start + 8] == fg.overlays.MAGIC and not any(candidate[start + length:end])


def test_the_city_carries_its_overlays_too(images):
    city = IMAGE.with_name('city.img')
    if not city.exists():
        pytest.skip('run build.sh --city first to make out/city.img')
    report = fg.gate(city.read_bytes(), images[1])
    assert set(report['overlays']['overlays']) == OVERLAYS | {
        'capital', 'city', 'hand', 'intro', 'land', 'light', 'map', 'streets', 'town'}


def test_an_overlay_over_module_33_leaves_the_rest_of_it_stock(images):
    city, template = IMAGE.with_name('city.img'), images[1]
    if not city.exists():
        pytest.skip('run build.sh --city first to make out/city.img')
    start, end = fg.overlays.last_room(fg.Image(template))
    city = city.read_bytes()
    inside = [(a, b) for a, b in fg.gate(city, template)['overlays']['far'] if start <= a < end]
    assert inside, 'no overlay is there: the room is no longer needed'
    at = max(b for _, b in inside)
    assert city[at:end] == template[at:end]
    raw = bytearray(city)
    raw[at] ^= 1
    with pytest.raises(fg.Refused, match='module 33 data'):
        fg.gate(refix(bytes(raw)), template)


def test_stock_module_39_still_passes(images):
    candidate, template = images
    assert fg.gate(without_overlays(candidate, template), template)['overlays'] == 'stock'


def test_an_overlay_after_the_assets_is_checked_too(images):
    candidate, template = images
    far = fg.gate(candidate, template)['overlays']['far']
    if not far:
        pytest.skip('every overlay of this image fits in module 39')
    raw = bytearray(candidate)
    raw[far[0][0] + 8] ^= 1
    with pytest.raises(fg.Refused, match='CRC-32 does not match its entry'):
        fg.gate(refix(bytes(raw)), template)
    raw = bytearray(candidate)
    _, end = fg.ui_assets.region(fg.Image(template))
    raw[end - 1] = 0x5A
    with pytest.raises(fg.Refused, match='interface assets: .*not zero'):
        fg.gate(refix(bytes(raw)), template)


def test_nothing_on_the_boot_or_update_path_loads_module_33_or_39():
    stock = fg.Image(fg.TEMPLATE.read_bytes())
    assert not {33, 39} & fg.ui_assets.overlays_loaded(stock, 1)
    assert not {33, 39} & fg.ui_assets.overlays_loaded(stock, 8)


def overlay_damage(candidate, change):
    raw = bytearray(candidate)
    start, _ = fg.overlays.region(fg.Image(candidate))
    change(raw, start)
    return refix(bytes(raw))


def first_overlay(raw, at):
    """File offset of the first overlay's bytes."""
    return at + struct.unpack_from('<I', raw, at + fg.overlays.HEADER + fg.overlays.NAME)[0]


def flip_first_overlay(raw, at):
    raw[first_overlay(raw, at)] ^= 1
    restamp_blob(raw, at)


def grow_first_overlay(raw, at):
    struct.pack_into('<I', raw, at + fg.overlays.HEADER + fg.overlays.NAME + 4, 0x5000)
    restamp_blob(raw, at)


@pytest.mark.parametrize('what, change', [
    ('CRC-32 does not match the header', lambda raw, at: raw.__setitem__(at + 100, raw[at + 100] ^ 1)),
    ('magic', lambda raw, at: (raw.__setitem__(at, 0x4F), restamp_blob(raw, at))),
    ('version', lambda raw, at: (struct.pack_into('<I', raw, at + 8, 1), restamp_blob(raw, at))),
    ('the directory holds 1 to 24', lambda raw, at: (struct.pack_into('<I', raw, at + 20, 25),
                                                      restamp_blob(raw, at))),
    ('window', lambda raw, at: (struct.pack_into('<I', raw, at + 24, 0x0307B000),
                                restamp_blob(raw, at))),
    ('another module 0', lambda raw, at: (struct.pack_into('<I', raw, at + 28, 0),
                                          restamp_blob(raw, at))),
    ('CRC-32 does not match its entry', flip_first_overlay),
    ('leaves the blob|overflows the window', grow_first_overlay),
    ('leaves module 39', lambda raw, at: struct.pack_into('<I', raw, at + 12, 0x30000)),
    ('not zero', lambda raw, at: raw.__setitem__(
        at + struct.unpack_from('<I', raw, at + 12)[0] + 3, 0x5A)),
])
def test_invalid_overlay_blob_is_refused(images, what, change):
    candidate, template = images
    with pytest.raises(fg.Refused, match=f'overlays: .*({what})'):
        fg.gate(overlay_damage(candidate, change), template)


def test_overlays_follow_their_module_0(images):
    """A module 0 other than the one the overlays were linked with fails."""
    candidate, template = images
    raw = bytearray(candidate)
    off, _ = region(candidate, 0, 'code')
    raw[off + 0x200] ^= 0x01
    with pytest.raises(fg.Refused, match='overlays: the overlays were linked with another module 0'):
        fg.gate(refix(bytes(raw)), template)


@pytest.mark.parametrize('what, reason', [('record', 'header or padding'),
                                          ('data', 'module 39 data')])
def test_module_39_record_and_data_stay_stock(images, what, reason):
    candidate, template = images
    raw = bytearray(candidate)
    if what == 'record':
        raw[RECORD + 32 * 39 + 28] ^= 0x01  # its .bss length
    else:
        raw[region(candidate, 39, 'data')[0]] ^= 0x01
    with pytest.raises(fg.Refused, match=reason):
        fg.gate(refix(bytes(raw)), template)
