"""The panel's own memory, rebuilt from the bytes the image sent it.

tests/machine.py records every byte on the 8080 bus as ('c', byte) for a
command and ('d', byte) for data. The panel keeps a 240 x 320 RGB565
frame: column and row address set (0x2A, 0x2B) give a window, memory
write (0x2C) fills it row by row from its top left, two bytes a pixel,
high byte first. `Frame.feed` replays a stream into that memory.
"""
import struct
import zlib

WIDTH, HEIGHT = 240, 320
CASET, RASET, RAMWR = 0x2A, 0x2B, 0x2C


class Frame:
    def __init__(self):
        self.pixels = [0] * (WIDTH * HEIGHT)
        self.window = (0, 0, WIDTH - 1, HEIGHT - 1)
        self.cmd, self.params, self.at, self.high = None, [], None, None

    def feed(self, stream):
        for kind, byte in stream:
            if kind == 'c':
                self.cmd, self.params, self.high = byte, [], None
                if byte == RAMWR:
                    x0, y0, _, _ = self.window
                    self.at = (x0, y0)
                continue
            if self.cmd in (CASET, RASET):
                self.params.append(byte)
                if len(self.params) == 4:
                    lo = self.params[0] << 8 | self.params[1]
                    hi = self.params[2] << 8 | self.params[3]
                    x0, y0, x1, y1 = self.window
                    self.window = (lo, y0, hi, y1) if self.cmd == CASET else (x0, lo, x1, hi)
            elif self.cmd == RAMWR and self.at is not None:
                if self.high is None:
                    self.high = byte
                    continue
                x, y = self.at
                x0, y0, x1, y1 = self.window
                if y <= y1 and 0 <= x < WIDTH and 0 <= y < HEIGHT:
                    self.pixels[y * WIDTH + x] = self.high << 8 | byte
                self.high = None
                self.at = (x + 1, y) if x < x1 else (x0, y + 1)
        return self


def png_pixels(raw):
    """RGB565 words of a PNG from crates/ui-sim (8-bit RGB, Sub filter or
    any other), inverting its `v * 255 / max` channel expansion."""
    assert raw[:8] == b'\x89PNG\r\n\x1a\n'
    at, idat, width, height = 8, b'', 0, 0
    while at < len(raw):
        n, kind = struct.unpack_from('>I4s', raw, at)
        body = raw[at + 8:at + 8 + n]
        if kind == b'IHDR':
            width, height = struct.unpack_from('>II', body)
        elif kind == b'IDAT':
            idat += body
        at += 12 + n
    data = zlib.decompress(idat)
    stride = width * 3
    prev = bytearray(stride)
    inv5 = {v * 255 // 31: v for v in range(32)}
    inv6 = {v * 255 // 63: v for v in range(64)}
    out = []
    for y in range(height):
        f = data[y * (stride + 1)]
        row = bytearray(data[y * (stride + 1) + 1:(y + 1) * (stride + 1)])
        for i in range(stride):
            a = row[i - 3] if i >= 3 else 0
            b, c = prev[i], prev[i - 3] if i >= 3 else 0
            if f == 1:
                row[i] = (row[i] + a) & 255
            elif f == 2:
                row[i] = (row[i] + b) & 255
            elif f == 3:
                row[i] = (row[i] + (a + b) // 2) & 255
            elif f == 4:
                p = a + b - c
                pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                row[i] = (row[i] + (a if pa <= pb and pa <= pc else b if pb <= pc else c)) & 255
        prev = row
        for x in range(width):
            r, g, b = row[3 * x:3 * x + 3]
            out.append(inv5[r] << 11 | inv6[g] << 5 | inv5[b])
    return out


def to_png(pixels):
    """RGB565 words as an 8-bit RGB PNG, for looking at a failure."""
    raw = bytearray()
    for y in range(HEIGHT):
        raw.append(0)
        for p in pixels[y * WIDTH:(y + 1) * WIDTH]:
            raw += bytes(((p >> 11) * 255 // 31, (p >> 5 & 63) * 255 // 63, (p & 31) * 255 // 31))

    def chunk(kind, body):
        return struct.pack('>I', len(body)) + kind + body + struct.pack('>I', zlib.crc32(kind + body))
    return (b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', WIDTH, HEIGHT, 8, 2, 0, 0, 0))
            + chunk(b'IDAT', zlib.compress(bytes(raw))) + chunk(b'IEND', b''))
