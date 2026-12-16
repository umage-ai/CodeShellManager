#!/usr/bin/env python3
"""Writes the app icon at every size the Linux and macOS packages need (standard library only).

The app icon is drawn in code (`csm_ui::app::app_icon`: a blue rounded square with a `>_`
prompt) and committed as `apps/codeshell/assets/codeshell.ico` at 16, 24, 32, 48, 64, 128 and
256 px (a Rust test keeps the .ico in step with the drawing). This script:

  - copies every size the .ico holds, pixel for pixel, to `<out>/<size>.png`;
  - draws the sizes it does not hold (512 and 1024, for hicolor and the macOS .icns) with a port
    of `app_icon`, and writes the same drawing as `<out>/icon.svg` (exact: the drawing is a
    rounded square and three round-capped strokes, which SVG expresses directly);
  - checks the port against EVERY image in the .ico first and refuses to write anything when they
    differ by more than rounding, so a change to the drawing in Rust cannot ship a stale 512 px
    icon or SVG. The colours are read from the .ico, not repeated here.

    python3 -I scripts/app-icons.py apps/codeshell/assets/codeshell.ico <out-dir>

Nothing is committed from its output: the release workflows run it.
"""

import math
import os
import struct
import sys
import zlib

# The sizes written. The .ico supplies the ones it has; the rest are drawn.
SIZES = [16, 24, 32, 48, 64, 128, 256, 512, 1024]

# The drawing, in fractions of the side (csm_ui::app::app_icon).
RADIUS = 0.22
HALF_WIDTH = 0.085
STROKES = [((0.28, 0.32), (0.46, 0.50)), ((0.46, 0.50), (0.28, 0.68)), ((0.54, 0.70), (0.74, 0.70))]
# How far a channel may differ from the .ico (Rust draws in f32, this port in f64).
TOLERANCE = 2


def read_ico(data):
    """Every 32-bit image in the .ico, as {side: rows of RGBA bytes}."""
    reserved, kind, count = struct.unpack_from("<HHH", data, 0)
    if reserved != 0 or kind != 1 or count == 0:
        raise SystemExit("not an .ico file")
    images = {}
    for i in range(count):
        w, h, _c, _r, _planes, _bpp, size, offset = struct.unpack_from("<BBBBHHII", data, 6 + 16 * i)
        w, h = w or 256, h or 256
        blob = data[offset:offset + size]
        if blob.startswith(b"\x89PNG"):
            raise SystemExit(f"{w}x{h}: PNG entries are not handled (the app's .ico holds BMP entries)")
        header_size, bw, bh2, _p, bpp = struct.unpack_from("<IiiHH", blob, 0)
        bh = bh2 // 2  # an icon's DIB height counts the AND mask too
        if bpp != 32 or bw != w or bh != h or w != h:
            raise SystemExit(f"unsupported icon entry: {bw}x{bh} at {bpp} bpp")
        stride = w * 4
        pixels = blob[header_size:]
        if len(pixels) < stride * h:
            raise SystemExit("truncated icon entry")
        rows = []
        for y in range(h):
            src = pixels[(h - 1 - y) * stride:(h - y) * stride]  # bottom-up, BGRA
            row = bytearray(stride)
            row[0::4], row[1::4], row[2::4], row[3::4] = src[2::4], src[1::4], src[0::4], src[3::4]
            rows.append(bytes(row))
        images[w] = rows
    return images


def colours(rows):
    """The background and the ink, read from the largest image: a pixel of the square's flat
    top-left area, and one in the middle of the `_` stroke."""
    n = len(rows)

    def px(x, y):
        r = rows[y]
        return tuple(r[x * 4:x * 4 + 3])

    bg = px(int(n * 0.5), int(n * 0.15))
    ink = px(int(n * 0.64), int(n * 0.70))
    if bg == ink:
        raise SystemExit("could not tell the background from the ink in the .ico")
    return bg, ink


def draw(side, bg, ink):
    """`csm_ui::app::app_icon(side)`, as rows of RGBA bytes."""
    n = float(max(side, 16))
    radius = n * RADIUS
    w = n * HALF_WIDTH
    strokes = [((a[0] * n, a[1] * n), (b[0] * n, b[1] * n)) for a, b in STROKES]

    def square(x, y):
        dx = abs(x - n / 2) - (n / 2 - radius)
        dy = abs(y - n / 2) - (n / 2 - radius)
        d = math.hypot(max(dx, 0.0), max(dy, 0.0)) + min(max(dx, dy), 0.0) - radius
        return min(max(0.5 - d, 0.0), 1.0)

    def seg(px, py, a, b):
        vx, vy = b[0] - a[0], b[1] - a[1]
        h = min(max(((px - a[0]) * vx + (py - a[1]) * vy) / (vx * vx + vy * vy), 0.0), 1.0)
        return math.hypot(px - a[0] - vx * h, py - a[1] - vy * h)

    def rnd(v):  # Rust's f32::round: half away from zero (values here are never negative)
        return int(math.floor(v + 0.5))

    rows = []
    for y in range(side):
        row = bytearray(side * 4)
        py = y + 0.5
        for x in range(side):
            px = x + 0.5
            a = square(px, py)
            d = min(seg(px, py, p, q) for p, q in strokes)
            k = min(max(w - d + 0.5, 0.0), 1.0)
            i = x * 4
            for c in range(3):
                row[i + c] = rnd(bg[c] * (1.0 - k) + ink[c] * k)
            row[i + 3] = rnd(a * 255.0)
        rows.append(bytes(row))
    return rows


def svg(bg, ink):
    """The same drawing as SVG, on a 256 unit canvas: the stroke's half width is the raster's
    distance threshold, and round caps and joins are the raster's distance-to-segment shape."""
    s = 256.0

    def f(v):
        return f"{v * s:.2f}".rstrip("0").rstrip(".")

    hexc = lambda c: "#%02x%02x%02x" % c  # noqa: E731
    (a, b), (_b2, c) = STROKES[0], STROKES[1]
    (d, e) = STROKES[2]
    return (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<!-- CodeShellManager (ai.umage.CodeShellManager). Generated by scripts/app-icons.py from the\n'
        '     drawing in csm_ui::app::app_icon; do not edit by hand. -->\n'
        '<svg xmlns="http://www.w3.org/2000/svg" width="256" height="256" viewBox="0 0 256 256">\n'
        f'  <rect width="256" height="256" rx="{f(RADIUS)}" ry="{f(RADIUS)}" fill="{hexc(bg)}"/>\n'
        f'  <g fill="none" stroke="{hexc(ink)}" stroke-width="{f(2 * HALF_WIDTH)}" stroke-linecap="round" stroke-linejoin="round">\n'
        f'    <polyline points="{f(a[0])},{f(a[1])} {f(b[0])},{f(b[1])} {f(c[0])},{f(c[1])}"/>\n'
        f'    <line x1="{f(d[0])}" y1="{f(d[1])}" x2="{f(e[0])}" y2="{f(e[1])}"/>\n'
        '  </g>\n'
        '</svg>\n'
    )


def png(rows):
    def chunk(tag, payload):
        return struct.pack(">I", len(payload)) + tag + payload + struct.pack(">I", zlib.crc32(tag + payload) & 0xFFFFFFFF)

    side = len(rows)
    ihdr = struct.pack(">IIBBBBB", side, side, 8, 6, 0, 0, 0)  # 8-bit RGBA
    raw = b"".join(b"\x00" + r for r in rows)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b"")


def main():
    if len(sys.argv) != 3:
        raise SystemExit(__doc__)
    with open(sys.argv[1], "rb") as fh:
        ico = read_ico(fh.read())
    bg, ink = colours(ico[max(ico)])

    # The port must reproduce every image the .ico holds before it may draw the others.
    for side, rows in sorted(ico.items()):
        mine = draw(side, bg, ink)
        worst = max(abs(p - q) for r1, r2 in zip(rows, mine) for p, q in zip(r1, r2))
        if worst > TOLERANCE:
            raise SystemExit(
                f"{side}px: scripts/app-icons.py no longer matches the .ico (a channel differs by {worst}).\n"
                "The drawing in csm_ui::app::app_icon changed: port the change to this script."
            )

    out = sys.argv[2]
    os.makedirs(out, exist_ok=True)
    for side in SIZES:
        rows = ico.get(side) or draw(side, bg, ink)
        with open(os.path.join(out, f"{side}.png"), "wb") as fh:
            fh.write(png(rows))
        print(f"{out}/{side}.png ({'from the .ico' if side in ico else 'drawn'})")
    with open(os.path.join(out, "icon.svg"), "w", encoding="utf-8", newline="\n") as fh:
        fh.write(svg(bg, ink))
    print(f"{out}/icon.svg")


if __name__ == "__main__":
    main()
