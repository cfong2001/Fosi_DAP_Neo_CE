#!/usr/bin/env python3
"""pack.py refuses inputs that break the template pin or the module 0 contract."""
import struct
import sys
import unittest
from pathlib import Path

FIRMWARE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(FIRMWARE / 'tools'))
import pack  # noqa: E402

TEMPLATE = pack.TEMPLATE.read_bytes()
CODE_CAPACITY = 0x29C14
RESET = pack.CODE_EXEC + 0x41
VECTOR = struct.pack('<II', pack.INITIAL_SP, RESET)


def elf(sections):
    """A minimal ELF32 ARM file with the given (name, type, addr, payload or size) sections."""
    names = b'\0' + b''.join(name.encode() + b'\0' for name, *_ in sections) + b'.shstrtab\0'
    body = bytearray(52)
    headers = [bytes(40)]
    name_at = 1
    for name, kind, addr, payload in sections:
        size = payload if kind == pack.SHT_NOBITS else len(payload)
        offset = len(body)
        if kind != pack.SHT_NOBITS:
            body += payload
        headers.append(struct.pack('<10I', name_at, kind, pack.SHF_ALLOC, addr, offset, size, 0, 0, 4, 0))
        name_at += len(name) + 1
    headers.append(struct.pack('<10I', name_at, 3, 0, 0, len(body), len(names), 0, 0, 1, 0))
    body += names
    shoff = len(body)
    body += b''.join(headers)
    struct.pack_into('<16sHHIIIIIHHHHHH', body, 0, b'\x7fELF\x01\x01\x01', 2, pack.EM_ARM, 1,
                     RESET, 0, shoff, 0, 52, 32, 0, 40, len(headers), len(headers) - 1)
    return bytes(body)


def module(code=VECTOR + bytes(0x40), data=VECTOR, extra=()):
    return elf([('.code', pack.SHT_PROGBITS, pack.CODE_EXEC, code),
                ('.data', pack.SHT_PROGBITS, pack.DATA_EXEC, data),
                ('.bss', pack.SHT_NOBITS, pack.DATA_EXEC + 8, 4), *extra])


class Refusals(unittest.TestCase):
    def refused(self, template, image, reason):
        with self.assertRaisesRegex(pack.Refused, reason):
            pack.pack(template, image)

    def test_wrong_template(self):
        bad = bytearray(TEMPLATE)
        bad[0x1000] ^= 1
        self.refused(bytes(bad), module(), 'SHA-256 mismatch')

    def test_oversize_code(self):
        self.refused(TEMPLATE, module(code=VECTOR + bytes(CODE_CAPACITY - 4)), 'over the stock')

    def test_data_beyond_entry_vector(self):
        self.refused(TEMPLATE, module(data=VECTOR + bytes(4)), 'entry vector')

    def test_entry_vector_outside_code(self):
        self.refused(TEMPLATE, module(data=struct.pack('<II', pack.INITIAL_SP, 0x0307D165)),
                     'Thumb address')

    def test_unexpected_section(self):
        self.refused(TEMPLATE, module(extra=[('.got', pack.SHT_PROGBITS, 0x03004100, bytes(4))]),
                     'outside the module 0 contract')

    def test_bss_past_ram(self):
        image = elf([('.code', pack.SHT_PROGBITS, pack.CODE_EXEC, VECTOR + bytes(0x40)),
                     ('.data', pack.SHT_PROGBITS, pack.DATA_EXEC, VECTOR),
                     ('.bss', pack.SHT_NOBITS, pack.DATA_EXEC + 8, pack.RAM_END)])
        self.refused(TEMPLATE, image, 'leaves RAM')

    def test_overlay_off_the_window(self):
        overlay = ('.overlay.x', pack.SHT_PROGBITS, pack.overlays.WINDOW + 4, bytes(8))
        self.refused(TEMPLATE, module(extra=[overlay]), 'not code at the window')

    def test_overlay_larger_than_the_window(self):
        size = pack.overlays.WINDOW_END - pack.overlays.WINDOW + 4
        overlay = ('.overlay.x', pack.SHT_PROGBITS, pack.overlays.WINDOW, bytes(size))
        self.refused(TEMPLATE, module(extra=[overlay]), 'overflows the window')

    def test_overlays_go_to_module_39(self):
        code = VECTOR + bytes(0x40)
        overlay = ('.overlay.x', pack.SHT_PROGBITS, pack.overlays.WINDOW, b'\x01\x02\x03')
        image, *_rest, linked = pack.pack(TEMPLATE, module(code=code, extra=[overlay]))
        stock = pack.Image(TEMPLATE)
        start, end = pack.overlays.region(stock)
        self.assertEqual(linked, [('x', b'\x01\x02\x03')])
        report = pack.overlays.check_packed(stock, pack.Image(image))
        self.assertEqual(report['overlays'], {'x': 3})
        self.assertEqual(image[:start], pack.pack(TEMPLATE, module(code=code))[0][:start])

    def test_overlays_past_module_39_go_after_the_assets(self):
        size = pack.overlays.WINDOW_END - pack.overlays.WINDOW
        extra = [(f'.overlay.o{k}', pack.SHT_PROGBITS, pack.overlays.WINDOW, bytes([k + 1] * size))
                 for k in range(12)]
        assets = pack.ui_assets.BLOB.read_bytes()
        image, *_rest = pack.pack(TEMPLATE, module(extra=extra[:9]), assets=assets)
        stock = pack.Image(TEMPLATE)
        report = pack.overlays.check_packed(stock, pack.Image(image))
        self.assertEqual(len(report['overlays']), 9)
        # The seven that fit, and the two that do not, where the loader looks.
        start, _ = pack.overlays.region(stock)
        _, end = pack.core1_programs.stock_region(stock)
        self.assertEqual(len(report['far']), 2)
        for (a, b), k in zip(report['far'], (7, 8)):
            self.assertEqual(image[a:b], bytes([k + 1] * size))
        reach = (FIRMWARE / 'device' / 'src' / 'overlay.rs').read_text()
        self.assertIn(f'const REACH: u32 = {end:#X}'.replace('0X16', '0x16_')
                      + f' - {start:#X}'.replace('0X5', '0x5_'), reach)
        # A byte past them is refused, and so are more than fit.
        spoilt = bytearray(image)
        spoilt[report['far'][-1][1] + 4] = 1
        with self.assertRaisesRegex(pack.ui_assets.Bad, 'not zero'):
            pack.ui_assets.check_packed(stock, pack.Image(bytes(spoilt)), report['far'])
        with self.assertRaisesRegex(pack.Refused, 'do not fit'):
            pack.pack(TEMPLATE, module(extra=extra), assets=assets)
        with self.assertRaisesRegex(pack.Refused, 'do not fit'):
            pack.pack(TEMPLATE, module(extra=extra[:9]))

    def test_overlays_past_the_assets_go_after_the_programs(self):
        size, far = 1000, [(5000, 7100), (9000, 10_000)]
        linked = [(f'o{k}', bytes([k + 1] * size)) for k in range(5)]
        blob, held = pack.overlays.build(linked, b'', 2500, far)
        there = [(a, h) for (a, _), h in zip(far, held)]
        report = pack.overlays.check_blob(blob, b'', there)
        self.assertEqual(report['far'], [(5000, 6000), (6000, 7000), (9000, 10_000)])
        self.assertEqual(held, [linked[2][1] + linked[3][1], linked[4][1]])
        with self.assertRaisesRegex(pack.overlays.Bad, 'leaves the blob'):
            pack.overlays.check_blob(blob, b'', there[:1])
        with self.assertRaisesRegex(pack.overlays.Bad, 'do not fit.*100, 0 bytes left'):
            pack.overlays.build(linked + [('o5', b'x')] * 1 + [('o6', bytes(size))], b'', 2500, far)

    def test_directory_is_version_2_and_holds_24(self):
        self.assertEqual(pack.overlays.VERSION, 2)
        self.assertEqual(pack.overlays.MAX, 24)
        code = VECTOR + bytes(0x40)
        extra = [(f'.overlay.o{k}', pack.SHT_PROGBITS, pack.overlays.WINDOW, bytes([k + 1] * 8))
                 for k in range(pack.overlays.MAX)]
        image, *_rest, linked = pack.pack(TEMPLATE, module(code=code, extra=extra))
        self.assertEqual(len(linked), 24)
        stock = pack.Image(TEMPLATE)
        report = pack.overlays.check_packed(stock, pack.Image(image))
        self.assertEqual(sorted(report['overlays']), sorted(f'o{k}' for k in range(24)))
        start, _ = pack.overlays.region(stock)
        self.assertEqual(struct.unpack_from('<I', image, start + 8)[0], 2)

    def test_directory_of_25_is_refused(self):
        extra = [(f'.overlay.o{k}', pack.SHT_PROGBITS, pack.overlays.WINDOW, bytes(8))
                 for k in range(pack.overlays.MAX + 1)]
        self.refused(TEMPLATE, module(extra=extra), 'directory holds 1 to 24')


if __name__ == '__main__':
    unittest.main()
