#!/usr/bin/env python3
"""Draws desktop/src-tauri/icons/icon.ico: the tray glyph in white on a blue disc, in several sizes.

The macOS menu bar uses the plain glyph (icons/icon.png). A Windows taskbar can be light or
dark, so the Windows icon carries its own background. Only the standard library is needed.

Usage: scripts/make-tray-icon.py [icons-dir]
"""

import struct
import sys
import zlib
from pathlib import Path

SIZES = (16, 24, 32, 48, 64, 128, 256)
BACKGROUND = (31, 111, 235)
GLYPH_SHARE = 0.78


def read_png(path):
    data = Path(path).read_bytes()
    pos, idat, width, height = 8, b"", 0, 0
    while pos < len(data):
        length, kind = struct.unpack(">I4s", data[pos : pos + 8])
        chunk = data[pos + 8 : pos + 8 + length]
        if kind == b"IHDR":
            width, height = struct.unpack(">II", chunk[:8])
        if kind == b"IDAT":
            idat += chunk
        pos += 12 + length
    return width, height, unfilter(zlib.decompress(idat), width, height)


def paeth(a, b, c):
    pa, pb, pc = abs(b - c), abs(a - c), abs(a + b - 2 * c)
    if pa <= pb and pa <= pc:
        return a
    return b if pb <= pc else c


def unfilter_row(kind, line, prev):
    for x in range(len(line)):
        left = line[x - 4] if x >= 4 else 0
        up = prev[x]
        corner = prev[x - 4] if x >= 4 else 0
        add = (0, left, up, (left + up) // 2, paeth(left, up, corner))[kind]
        line[x] = (line[x] + add) & 255
    return line


def unfilter(raw, width, height):
    stride, rows, prev, i = width * 4, [], bytearray(width * 4), 0
    for _ in range(height):
        kind = raw[i]
        line = unfilter_row(kind, bytearray(raw[i + 1 : i + 1 + stride]), prev)
        rows.append(line)
        prev, i = line, i + 1 + stride
    return rows


def glyph_alpha(rows, width, height):
    return [[rows[y][x * 4 + 3] / 255.0 for x in range(width)] for y in range(height)]


def disc_with_glyph(alpha, size):
    centre, radius = (size - 1) / 2, size / 2
    pixels = []
    for y in range(size):
        row = []
        for x in range(size):
            row.append(pixel(alpha, size, x, y, centre, radius))
        pixels.append(row)
    return pixels


def sample(alpha, size, x, y):
    span = len(alpha)
    inner = size * GLYPH_SHARE
    gx = (x - (size - inner) / 2) / inner * span
    gy = (y - (size - inner) / 2) / inner * span
    if not (0 <= gx < span - 1 and 0 <= gy < span - 1):
        return 0.0
    x0, y0 = int(gx), int(gy)
    fx, fy = gx - x0, gy - y0
    top = alpha[y0][x0] * (1 - fx) + alpha[y0][x0 + 1] * fx
    bottom = alpha[y0 + 1][x0] * (1 - fx) + alpha[y0 + 1][x0 + 1] * fx
    return top * (1 - fy) + bottom * fy


def pixel(alpha, size, x, y, centre, radius):
    distance = ((x - centre) ** 2 + (y - centre) ** 2) ** 0.5
    cover = max(0.0, min(1.0, radius - distance))
    glyph = sample(alpha, size, x, y)
    colour = [round(c * (1 - glyph) + 255 * glyph) for c in BACKGROUND]
    return (*colour, round(cover * 255))


def png_bytes(pixels):
    size = len(pixels)
    raw = b"".join(b"\x00" + bytes(v for p in row for v in p) for row in pixels)

    def chunk(kind, body):
        crc = zlib.crc32(kind + body) & 0xFFFFFFFF
        return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", crc)

    header = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", header)
        + chunk(b"IDAT", zlib.compress(raw, 9))
        + chunk(b"IEND", b"")
    )


def ico_bytes(images):
    head = struct.pack("<HHH", 0, 1, len(images))
    offset = 6 + 16 * len(images)
    entries, bodies = b"", b""
    for size, png in images:
        side = 0 if size >= 256 else size
        entries += struct.pack("<BBBBHHII", side, side, 0, 0, 1, 32, len(png), offset)
        bodies += png
        offset += len(png)
    return head + entries + bodies


def main():
    icons = Path(sys.argv[1] if len(sys.argv) > 1 else "desktop/src-tauri/icons")
    width, height, rows = read_png(icons / "128x128.png")
    alpha = glyph_alpha(rows, width, height)
    images = [(size, png_bytes(disc_with_glyph(alpha, size))) for size in SIZES]
    (icons / "icon.ico").write_bytes(ico_bytes(images))
    print(f"wrote {icons / 'icon.ico'}")


if __name__ == "__main__":
    main()
