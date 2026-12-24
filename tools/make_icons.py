#!/usr/bin/env python3
"""Generate TurboRAM Cache icons (PNG + ICO) with only the stdlib.

3D glossy teal rounded square with a yellow lightning bolt (contrasts with the deep-orange app background). Run before `tauri build`
so binary icons never need to be committed.
"""
import os
import struct
import zlib

TEAL = (13, 148, 136, 255)
YELLOW = (250, 204, 21, 255)
CLEAR = (0, 0, 0, 0)
BOLT = [(0.56, 0.08), (0.30, 0.55), (0.46, 0.55), (0.40, 0.92),
        (0.72, 0.42), (0.55, 0.42)]


def inside(px, py, poly):
    inside_flag = False
    j = len(poly) - 1
    for i in range(len(poly)):
        xi, yi = poly[i]
        xj, yj = poly[j]
        if (yi > py) != (yj > py):
            x_at = xi + (py - yi) * (xj - xi) / (yj - yi)
            if px < x_at:
                inside_flag = not inside_flag
        j = i
    return inside_flag


def _lerp(a, b, t):
    return tuple(int(a[i] + (b[i] - a[i]) * t) for i in range(3)) + (255,)


def pixel(x, y, size):
    u, v = (x + 0.5) / size, (y + 0.5) / size
    r = 0.22
    dx = max(r - u, 0.0, u - (1 - r))
    dy = max(r - v, 0.0, v - (1 - r))
    if dx * dx + dy * dy > r * r:
        return CLEAR
    # 3D teal body: diagonal gradient, darker at the bottom edge.
    base = _lerp((45, 212, 191), (19, 78, 74), (u * 0.35 + v * 0.85))
    # Glossy highlight sweeping across the top half.
    gloss = max(0.0, 1.0 - abs(v - 0.18 - u * 0.25) * 3.2) * 0.45
    base = _lerp(base, (255, 255, 255), gloss * (1.0 - v))
    # Bolt drop shadow, offset down-right.
    if inside(u - 0.025, v - 0.035, BOLT):
        base = _lerp(base, (0, 0, 0), 0.45)
    # Bolt with its own yellow-to-orange gradient.
    if inside(u, v, BOLT):
        return _lerp((253, 224, 71), (245, 158, 11), v)
    # Thin bright rim along the top edge for a bevelled look.
    if v < 0.035:
        base = _lerp(base, (255, 255, 255), 0.55)
    return base


def png_bytes(size):
    raw = bytearray()
    for y in range(size):
        raw.append(0)
        for x in range(size):
            raw.extend(pixel(x, y, size))

    def chunk(tag, data):
        c = struct.pack(">I", len(data)) + tag + data
        return c + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)

    ihdr = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr)
            + chunk(b"IDAT", zlib.compress(bytes(raw), 9))
            + chunk(b"IEND", b""))


def ico_bytes(sizes=(16, 32, 48, 256)):
    images = [png_bytes(s) for s in sizes]
    header = struct.pack("<HHH", 0, 1, len(sizes))
    offset = 6 + 16 * len(sizes)
    entries = b""
    for s, img in zip(sizes, images):
        entries += struct.pack("<BBBBHHII", s % 256, s % 256, 0, 0, 1, 32,
                               len(img), offset)
        offset += len(img)
    return header + entries + b"".join(images)


def main():
    here = os.path.dirname(os.path.abspath(__file__))
    icons = os.path.join(here, "..", "src-tauri", "icons")
    os.makedirs(icons, exist_ok=True)
    for name, size in [("32x32.png", 32), ("128x128.png", 128),
                       ("128x128@2x.png", 256), ("icon.png", 512)]:
        with open(os.path.join(icons, name), "wb") as f:
            f.write(png_bytes(size))
    with open(os.path.join(icons, "icon.ico"), "wb") as f:
        f.write(ico_bytes())
    print("icons written to", icons)


if __name__ == "__main__":
    main()
