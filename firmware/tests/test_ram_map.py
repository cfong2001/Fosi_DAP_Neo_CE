"""tools/ram_map.py refuses a module 0 whose RAM breaks its map.

Each case changes the sections, symbols or stock records the tool reads
from one known-good layout: device/neo.ld's regions as this firmware uses
them, and DP3_V137.img's module table.
"""
import sys
from pathlib import Path

import pytest

FIRMWARE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(FIRMWARE / 'tools'))
import pack  # noqa: E402
import ram_map as rm  # noqa: E402

NOBITS, PROGBITS = pack.SHT_NOBITS, pack.SHT_PROGBITS


def sections(**change):
    """A layout like the device's: label -> (kind, addr, size, payload)."""
    base = {'.code': (PROGBITS, 0x03050000, 150_000, b''),
            '.data': (PROGBITS, 0x03004000, 8, b''),
            '.bss': (NOBITS, 0x03004008, 280_000, None),
            '.tail_ram': (NOBITS, 0x03077000, 4096, None),
            '.high_ram': (NOBITS, 0x0307E960, 120_000, None),
            '.overlay.eq': (PROGBITS, 0x0307A000, 11_000, b'')}
    base.update(change)
    return base


def symbols(arena=(0x0301B208, 163_840)):
    return [(0x03004008, 6144, 'neo_device::HANDLER_STACK'),
            (arena[0], arena[1], 'neo_device::library::ARENA')]


def test_the_device_layout_passes():
    usage, overlays = rm.measure(sections())
    rm.check_reserves(usage)
    rm.check_module8(symbols())
    rm.check_records(rm.STOCK.read_bytes())
    assert overlays == {'eq': 11_000}
    assert usage['TAIL_RAM'] == (4096, 8192)


@pytest.mark.parametrize('label, value, reason', [
    ('.bss', (NOBITS, 0x03004008, 0x4C000, None), 'leaves RAM'),
    ('.high_ram', (NOBITS, 0x0307E000, 4096, None), 'leaves HIGH_RAM'),
    ('.tail_ram', (NOBITS, 0x03079000, 8192, None), 'leaves TAIL_RAM'),
    ('.overlay.big', (PROGBITS, 0x0307A000, 0x4600, b''), 'leaves the window'),
    ('.stack_ram', (NOBITS, 0x03000000, 64, None), 'belongs to no region'),
])
def test_a_section_outside_its_region_is_refused(label, value, reason):
    with pytest.raises(rm.Refused, match=reason):
        rm.measure(sections(**{label: value}))


@pytest.mark.parametrize('label, size, region', [
    ('.bss', 311_296 - 8 - 1023, 'RAM'),
    ('.code', 159_744 - 1023, 'CODE'),
    ('.tail_ram', 12_288 - 1023, 'TAIL_RAM'),
    ('.high_ram', 133_964 - 1023, 'HIGH_RAM'),
])
def test_a_region_under_its_reserve_is_refused(label, size, region):
    kind, addr, _, payload = sections()[label]
    usage, _ = rm.measure(sections(**{label: (kind, addr, size, payload)}))
    with pytest.raises(rm.Refused, match=f'{region} has 1023 bytes free'):
        rm.check_reserves(usage)


def test_module8_over_a_live_symbol_is_refused():
    # The arena moved up past SAVEINFO: module 8 would write live RAM.
    with pytest.raises(rm.Refused, match='SAVEINFO'):
        rm.check_module8(symbols(arena=(0x03024000, 163_840)))


def test_a_record_loading_taken_ram_is_refused():
    raw = bytearray(rm.STOCK.read_bytes())
    assert rm.Image(bytes(raw)).modules[4]['bss_len']
    # Module 4's BSS (record field 6) moved into SYSRAM0's last 16 KiB.
    at = 0x208 + 32 * 4 + 24
    raw[at:at + 4] = (0x0304C100).to_bytes(4, 'little')
    with pytest.raises(rm.Refused, match='module 4 bss'):
        rm.check_records(bytes(raw))


@pytest.mark.parametrize('image, target', [('neo.img', '.'), ('shelf.img', 'shelf'), ('city.img', 'city'),
                                           ('test-119hz.img', 'test-119hz')])
def test_the_built_elf_is_the_one_in_the_image(image, target):
    """The emulated tests take addresses from the ELF. One from another
    build makes them watch the wrong code, and some then pass."""
    built = FIRMWARE / 'out' / image
    elf = FIRMWARE / 'target' / target / 'thumbv7m-none-eabi' / 'release' / 'neo-device'
    if not built.exists() or not elf.exists():
        pytest.skip('not built here')
    raw = built.read_bytes()
    offset, capacity = pack.Image(raw).module_region(0, 'code')
    code = pack.module_from_elf(elf.read_bytes(), capacity)[0]
    assert raw[offset:offset + len(code)] == code, f'{elf} is not the build in {built}'
