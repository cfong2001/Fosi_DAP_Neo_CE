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


if __name__ == '__main__':
    unittest.main()
