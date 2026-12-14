"""Draws the application icon: a dark rounded tile with an open book and an
amber waveform rule. Pure standard library so it can run anywhere.

Writes app.ico for Windows and app.icns for macOS."""

import struct
import zlib
from pathlib import Path

ICO_SIZES = [256, 128, 64, 48, 32, 16]

# ICNS element type -> pixel size. The @2x types reuse the same PNGs.
ICNS_TYPES = [
    (b'icp4', 16),
    (b'icp5', 32),
    (b'icp6', 64),
    (b'ic07', 128),
    (b'ic08', 256),
    (b'ic09', 512),
    (b'ic10', 1024),
    (b'ic11', 32),
    (b'ic12', 64),
    (b'ic13', 256),
    (b'ic14', 512),
]

BG = (17, 17, 19, 255)
PAGE = (241, 239, 233, 255)
RULE = (232, 179, 74, 255)


def blend(px, colour, alpha):
    r, g, b, a = px
    nr, ng, nb, na = colour
    out_a = a + na * alpha * (255 - a) / 255
    if out_a <= 0:
        return (0, 0, 0, 0)
    out_r = (r * a + nr * na * alpha) / (a + na * alpha)
    out_g = (g * a + ng * na * alpha) / (a + na * alpha)
    out_b = (b * a + nb * na * alpha) / (a + na * alpha)
    return (int(out_r), int(out_g), int(out_b), int(out_a))


def rounded_rect(canvas, size, x0, y0, x1, y1, radius, colour):
    for y in range(int(y0), int(y1)):
        for x in range(int(x0), int(x1)):
            cx = min(max(x + 0.5, x0 + radius), x1 - radius)
            cy = min(max(y + 0.5, y0 + radius), y1 - radius)
            dx = x + 0.5 - cx
            dy = y + 0.5 - cy
            if dx * dx + dy * dy <= radius * radius:
                canvas[y][x] = colour


def draw(size):
    canvas = [[(0, 0, 0, 0) for _ in range(size)] for _ in range(size)]
    s = size / 256.0
    rounded_rect(canvas, size, 8 * s, 8 * s, 248 * s, 248 * s, 52 * s, BG)

    # Open book: two pages with a darker spine between them.
    rounded_rect(canvas, size, 50 * s, 78 * s, 122 * s, 172 * s, 10 * s, PAGE)
    rounded_rect(canvas, size, 134 * s, 78 * s, 206 * s, 172 * s, 10 * s, PAGE)
    rounded_rect(canvas, size, 122 * s, 78 * s, 134 * s, 172 * s, 4 * s, BG)

    # Reading lines on the pages.
    for offset in (0, 22, 44):
        rounded_rect(canvas, size, 64 * s, (100 + offset) * s, 108 * s, (108 + offset) * s, 4 * s, BG)
        rounded_rect(canvas, size, 148 * s, (100 + offset) * s, 192 * s, (108 + offset) * s, 4 * s, BG)

    # Waveform under the book.
    bars = [(72, 36), (96, 54), (120, 72), (144, 54), (168, 34)]
    for x, height in bars:
        rounded_rect(canvas, size, x * s, (204 - height / 2) * s, (x + 16) * s, (204 + height / 2) * s, 8 * s, RULE)
    return canvas


def png_bytes(canvas):
    size = len(canvas)
    raw = bytearray()
    for row in canvas:
        raw.append(0)
        for px in row:
            raw.extend(px)

    def chunk(tag, payload):
        return (
            struct.pack('>I', len(payload))
            + tag
            + payload
            + struct.pack('>I', zlib.crc32(tag + payload) & 0xFFFFFFFF)
        )

    header = struct.pack('>IIBBBBB', size, size, 8, 6, 0, 0, 0)
    return (
        b'\x89PNG\r\n\x1a\n'
        + chunk(b'IHDR', header)
        + chunk(b'IDAT', zlib.compress(bytes(raw), 9))
        + chunk(b'IEND', b'')
    )


def write_ico(pngs):
    images = [(size, pngs[size]) for size in ICO_SIZES]
    header = struct.pack('<HHH', 0, 1, len(images))
    offset = 6 + 16 * len(images)
    entries = b''
    payload = b''
    for size, data in images:
        dim = 0 if size >= 256 else size
        entries += struct.pack('<BBBBHHII', dim, dim, 0, 0, 1, 32, len(data), offset)
        payload += data
        offset += len(data)
    out = Path(__file__).with_name('app.ico')
    out.write_bytes(header + entries + payload)
    print(f'wrote {out} ({out.stat().st_size} bytes)')


def write_icns(pngs):
    elements = b''
    for tag, size in ICNS_TYPES:
        data = pngs[size]
        elements += tag + struct.pack('>I', len(data) + 8) + data
    out = Path(__file__).with_name('app.icns')
    out.write_bytes(b'icns' + struct.pack('>I', len(elements) + 8) + elements)
    print(f'wrote {out} ({out.stat().st_size} bytes)')


def main():
    pngs = {size: png_bytes(draw(size)) for size in sorted(set(ICO_SIZES + [s for _, s in ICNS_TYPES]))}
    write_ico(pngs)
    write_icns(pngs)


if __name__ == '__main__':
    main()
