#!/usr/bin/env python3
"""Generate TurboRAM Cache icons (PNG + ICO) with only the stdlib.

v0.7.0 logo: a digital memory chip (pins on all four sides) with a
bold lightning bolt at its centre, on a deep-navy rounded square
with a teal-to-blue circuit ring. Simple flat shapes stay readable
at 16 px. Run before `tauri build` so binary icons never need to
be committed.
"""
import os
import struct
import zlib

TEAL = (13, 148, 136, 255)
YELLOW = (250, 204, 21, 255)
CLEAR = (0, 0, 0, 0)
BOLT = [(0.545, 0.355), (0.445, 0.53), (0.505, 0.53), (0.465, 0.655),
        (0.575, 0.475), (0.515, 0.475)]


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


def _in_rect(u, v, x0, y0, x1, y1):
    return x0 <= u <= x1 and y0 <= v <= y1


def pixel(x, y, size):
    u, v = (x + 0.5) / size, (y + 0.5) / size
    # Rounded-square tile.
    r = 0.22
    dx = max(r - u, 0.0, u - (1 - r))
    dy = max(r - v, 0.0, v - (1 - r))
    if dx * dx + dy * dy > r * r:
        return CLEAR
    # Deep-navy digital background with a soft diagonal glow.
    base = _lerp((10, 18, 34), (16, 42, 58), (u * 0.4 + v * 0.6))
    glow = max(0.0, 1.0 - ((u - 0.5) ** 2 + (v - 0.5) ** 2) * 3.0)
    base = _lerp(base, (20, 90, 90), glow * 0.35)
    accent = _lerp((45, 212, 191), (56, 189, 248), (u + v) / 2)
    # Circuit ring just inside the tile edge.
    edge = min(u, v, 1 - u, 1 - v)
    if 0.035 <= edge <= 0.065:
        base = accent
    # Circuit dots in the corners (traces), hidden naturally at 16 px.
    for cx, cy in [(0.16, 0.16), (0.84, 0.16), (0.16, 0.84), (0.84, 0.84)]:
        if (u - cx) ** 2 + (v - cy) ** 2 <= 0.028 ** 2:
            base = accent
    # Memory-chip pins on all four sides.
    for c in (0.40, 0.50, 0.60):
        if _in_rect(u, v, c - 0.022, 0.205, c + 0.022, 0.295):
            base = accent
        if _in_rect(u, v, c - 0.022, 0.705, c + 0.022, 0.795):
            base = accent
        if _in_rect(u, v, 0.205, c - 0.022, 0.295, c + 0.022):
            base = accent
        if _in_rect(u, v, 0.705, c - 0.022, 0.795, c + 0.022):
            base = accent
    # Chip body: dark centre, thick gradient outline.
    if _in_rect(u, v, 0.29, 0.29, 0.71, 0.71):
        base = (8, 20, 34, 255)
    chip_edge = min(u - 0.29, v - 0.29, 0.71 - u, 0.71 - v)
    if _in_rect(u, v, 0.29, 0.29, 0.71, 0.71) and chip_edge <= 0.045:
        base = accent
    # Bold bolt at the centre: white core so it reads at 16 px.
    if inside(u, v, BOLT):
        return _lerp((255, 255, 255), (165, 243, 252), v)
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
