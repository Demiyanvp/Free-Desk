#!/usr/bin/env python3
"""Генератор иконок Free-Desk для Android (без сторонних библиотек)."""
import math
import os
import struct
import zlib

MASTER = 1024
SS = 2  # суперсэмплинг


def mix(a, b, t):
    t = max(0.0, min(1.0, t))
    return tuple(a[i] + (b[i] - a[i]) * t for i in range(3))


def rrect_sdf(px, py, cx, cy, hw, hh, r):
    qx = abs(px - cx) - (hw - r)
    qy = abs(py - cy) - (hh - r)
    ax = max(qx, 0.0)
    ay = max(qy, 0.0)
    return math.hypot(ax, ay) + min(max(qx, qy), 0.0) - r


def dist_seg(px, py, ax, ay, bx, by):
    dx, dy = bx - ax, by - ay
    l2 = dx * dx + dy * dy
    t = 0.0 if l2 == 0 else max(0.0, min(1.0, ((px - ax) * dx + (py - ay) * dy) / l2))
    return math.hypot(px - (ax + t * dx), py - (ay + t * dy))


ARROW = [
    (0.305, 0.300),
    (0.305, 0.560),
    (0.380, 0.487),
    (0.430, 0.588),
    (0.482, 0.564),
    (0.432, 0.464),
    (0.525, 0.456),
]


def point_in_poly(px, py, pts):
    inside = False
    j = len(pts) - 1
    for i in range(len(pts)):
        xi, yi = pts[i]
        xj, yj = pts[j]
        if (yi > py) != (yj > py):
            if px < (xj - xi) * (py - yi) / (yj - yi) + xi:
                inside = not inside
        j = i
    return inside


BG_TOP = (21, 27, 38)
BG_BOTTOM = (10, 13, 18)
SCREEN_A = (47, 109, 246)
SCREEN_B = (92, 182, 255)
FRAME = (236, 244, 255)
CURSOR = (255, 255, 255)
GLOW = (52, 120, 255)


def sample(px, py, with_bg, content_scale):
    """Вернуть RGBA (0..1) для точки в нормализованных координатах 0..1."""
    cx = 0.5 + (px - 0.5) / content_scale
    cy = 0.5 + (py - 0.5) / content_scale

    color = (0.0, 0.0, 0.0)
    alpha = 0.0

    if with_bg:
        outer = rrect_sdf(px, py, 0.5, 0.5, 0.5, 0.5, 0.235)
        if outer <= 0.0:
            base = mix(BG_TOP, BG_BOTTOM, py)
            glow = max(0.0, 1.0 - math.hypot(px - 0.5, py - 0.45) / 0.55)
            base = mix(base, GLOW, 0.22 * glow * glow)
            color = base
            alpha = 1.0

    # Монитор: заливка экрана + белая рамка.
    sdf = rrect_sdf(cx, cy, 0.5, 0.43, 0.335, 0.208, 0.058)
    frame_w = 0.050
    if sdf <= -frame_w:
        grad = (cx - 0.16) / 0.68 * 0.5 + (cy - 0.22) / 0.42 * 0.5
        color = mix(SCREEN_A, SCREEN_B, grad)
        alpha = 1.0
    elif sdf <= 0.0:
        color = FRAME
        alpha = 1.0

    # Подставка монитора.
    if dist_seg(cx, cy, 0.5, 0.635, 0.5, 0.715) <= frame_w / 2:
        color = FRAME
        alpha = 1.0
    if dist_seg(cx, cy, 0.385, 0.742, 0.615, 0.742) <= frame_w / 2 + 0.004:
        color = FRAME
        alpha = 1.0

    # Курсор.
    if point_in_poly(cx, cy, ARROW):
        color = CURSOR
        alpha = 1.0

    return color, alpha


def render(with_bg, content_scale=1.0):
    size = MASTER
    step = 1.0 / (size * SS)
    rows = []
    samples = SS * SS
    for y in range(size):
        row = bytearray()
        for x in range(size):
            r = g = b = a = 0.0
            for sy in range(SS):
                for sx in range(SS):
                    px = (x * SS + sx + 0.5) * step
                    py = (y * SS + sy + 0.5) * step
                    col, al = sample(px, py, with_bg, content_scale)
                    r += col[0] * al
                    g += col[1] * al
                    b += col[2] * al
                    a += al
            if a > 0.0:
                row += bytes(
                    (
                        int(max(0, min(255, r / a))) ,
                        int(max(0, min(255, g / a))),
                        int(max(0, min(255, b / a))),
                        int(max(0, min(255, 255.0 * a / samples))),
                    )
                )
            else:
                row += b"\x00\x00\x00\x00"
        rows.append(bytes(row))
    return rows


def resize(rows, src, dst):
    step = src / dst
    out = []
    for y in range(dst):
        row = bytearray()
        y0 = int(y * step)
        y1 = max(y0 + 1, int((y + 1) * step))
        for x in range(dst):
            x0 = int(x * step)
            x1 = max(x0 + 1, int((x + 1) * step))
            r = g = b = a = 0.0
            count = 0
            for yy in range(y0, min(y1, src)):
                srow = rows[yy]
                for xx in range(x0, min(x1, src)):
                    i = xx * 4
                    r += srow[i]
                    g += srow[i + 1]
                    b += srow[i + 2]
                    a += srow[i + 3]
                    count += 1
            count = max(count, 1)
            row += bytes((int(r / count), int(g / count), int(b / count), int(a / count)))
        out.append(bytes(row))
    return out


def write_png(path, rows):
    height = len(rows)
    width = len(rows[0]) // 4
    raw = b"".join(b"\x00" + row for row in rows)

    def chunk(tag, data):
        return (
            struct.pack(">I", len(data))
            + tag
            + data
            + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)
        )

    png = b"\x89PNG\r\n\x1a\n"
    png += chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0))
    png += chunk(b"IDAT", zlib.compress(raw, 9))
    png += chunk(b"IEND", b"")
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "wb") as handle:
        handle.write(png)


def main():
    base = os.path.join(
        os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "app", "src", "main", "res"
    )
    densities = {"mdpi": 1.0, "hdpi": 1.5, "xhdpi": 2.0, "xxhdpi": 3.0, "xxxhdpi": 4.0}

    print("Рендер основной иконки…")
    icon = render(with_bg=True)
    print("Рендер foreground для адаптивной иконки…")
    foreground = render(with_bg=False, content_scale=0.66)

    for name, factor in densities.items():
        folder = os.path.join(base, f"mipmap-{name}")
        write_png(os.path.join(folder, "ic_launcher.png"), resize(icon, MASTER, int(48 * factor)))
        write_png(
            os.path.join(folder, "ic_launcher_foreground.png"),
            resize(foreground, MASTER, int(108 * factor)),
        )
        print(f"  {name}: готово")

    os.makedirs(os.path.join(base, "mipmap-anydpi-v26"), exist_ok=True)
    with open(os.path.join(base, "mipmap-anydpi-v26", "ic_launcher.xml"), "w", encoding="utf-8") as handle:
        handle.write(
            '<?xml version="1.0" encoding="utf-8"?>\n'
            '<adaptive-icon xmlns:android="http://schemas.android.com/apk/res/android">\n'
            '    <background android:drawable="@color/icon_background" />\n'
            '    <foreground android:drawable="@mipmap/ic_launcher_foreground" />\n'
            "</adaptive-icon>\n"
        )
    os.makedirs(os.path.join(base, "values"), exist_ok=True)
    with open(os.path.join(base, "values", "colors.xml"), "w", encoding="utf-8") as handle:
        handle.write(
            '<?xml version="1.0" encoding="utf-8"?>\n'
            "<resources>\n"
            '    <color name="icon_background">#151B26</color>\n'
            "</resources>\n"
        )
    print("Иконки готовы")


if __name__ == "__main__":
    main()
