#!/usr/bin/env python3
"""Stamp image_bytes and image_crc32 into a core-1 image header, in place.

The CRC is zlib's CRC-32 over the whole image with the CRC field zero.
Core 0 recomputes it the same way before it loads the image.

SPDX-License-Identifier: GPL-3.0-or-later
"""
import struct
import sys
import zlib
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "harness"))
from abi import ABI  # noqa: E402


def stamp(image: bytearray) -> bytearray:
    base = ABI["CE_IMAGE_HEADER_OFFSET"]
    magic, version = struct.unpack_from("<II", image, base)
    if magic != ABI["CE_IMAGE_MAGIC"] or version != ABI["CE_ABI_VERSION"]:
        sys.exit(f"no ABI {ABI['CE_ABI_VERSION']} image header at {base:#x}")
    if len(image) > ABI["CE_CODE_SIZE"]:
        sys.exit(f"image is {len(image)} bytes, the code window is {ABI['CE_CODE_SIZE']}")
    struct.pack_into("<II", image, base + ABI["CE_IMG_OFS_IMAGE_BYTES"], len(image), 0)
    struct.pack_into("<I", image, base + ABI["CE_IMG_OFS_IMAGE_CRC32"], zlib.crc32(image))
    return image


if __name__ == "__main__":
    path = Path(sys.argv[1])
    path.write_bytes(stamp(bytearray(path.read_bytes())))
