#!/usr/bin/env python3
"""生成「攻防自动排队助手-OCR版」多尺寸 ICO（纯标准库，无第三方依赖）。"""
import math
import os
import struct
import zlib

S = 256
BGRA = bytearray(S * S * 4)


def set_px(x, y, rgb, alpha=255):
    if 0 <= x < S and 0 <= y < S:
        i = (y * S + x) * 4
        BGRA[i] = rgb[2]
        BGRA[i + 1] = rgb[1]
        BGRA[i + 2] = rgb[0]
        BGRA[i + 3] = alpha


def in_rounded(x, y, x0, y0, x1, y1, r):
    if not (x0 <= x < x1 and y0 <= y < y1):
        return False
    dx = max(x0 + r - x, 0, x - (x1 - r - 1))
    dy = max(y0 + r - y, 0, y - (y1 - r - 1))
    return dx * dx + dy * dy <= r * r


def in_poly(x, y, poly):
    inside = False
    n = len(poly)
    j = n - 1
    for i in range(n):
        xi, yi = poly[i]
        xj, yj = poly[j]
        if (yi > y) != (yj > y) and x < (xj - xi) * (y - yi) / (yj - yi) + xi:
            inside = not inside
        j = i
    return inside


def scale_poly(poly, k):
    cx = sum(p[0] for p in poly) / len(poly)
    cy = sum(p[1] for p in poly) / len(poly)
    return [(cx + (x - cx) * k, cy + (y - cy) * k) for x, y in poly]


LIGHTNING = [(148, 68), (92, 148), (126, 148), (108, 202), (172, 116), (136, 116)]
LIGHTNING_OUT = scale_poly(LIGHTNING, 1.13)

for y in range(S):
    t = y / (S - 1)
    grad = (int(13 + 24 * t), int(29 + 38 * t), int(54 + 56 * t))
    for x in range(S):
        if in_rounded(x, y, 6, 6, 250, 250, 52):
            if in_rounded(x, y, 10, 10, 246, 246, 48):
                set_px(x, y, grad)
            else:
                set_px(x, y, (74, 146, 226))
        else:
            set_px(x, y, (0, 0, 0), 0)

# 黄色四角扫描框
YELLOW = (255, 214, 74)
for cx, cy, sx, sy in [(48, 48, 1, 1), (208, 48, -1, 1), (48, 208, 1, -1), (208, 208, -1, -1)]:
    for d in range(0, 44):
        for w in range(0, 10):
            set_px(cx + sx * d, cy + sy * w, YELLOW)
            set_px(cx + sx * w, cy + sy * d, YELLOW)

# 闪电轮廓与主体
for y in range(S):
    for x in range(S):
        if in_poly(x + 0.5, y + 0.5, LIGHTNING_OUT):
            set_px(x, y, (12, 24, 44))
        if in_poly(x + 0.5, y + 0.5, LIGHTNING):
            set_px(x, y, (255, 231, 112))

# 右下角就绪绿点
for y in range(170, 206):
    for x in range(170, 206):
        d2 = (x - 188) ** 2 + (y - 188) ** 2
        if d2 <= 14 * 14:
            set_px(x, y, (12, 24, 44))
        if d2 <= 10 * 10:
            set_px(x, y, (52, 224, 138))


def downsample(size):
    out = bytearray(size * size * 4)
    step = S / size
    for y in range(size):
        for x in range(size):
            x0, x1 = int(x * step), max(int(x * step) + 1, int((x + 1) * step))
            y0, y1 = int(y * step), max(int(y * step) + 1, int((y + 1) * step))
            acc = [0, 0, 0, 0]
            n = 0
            for sy in range(y0, min(y1, S)):
                for sx in range(x0, min(x1, S)):
                    i = (sy * S + sx) * 4
                    for c in range(4):
                        acc[c] += BGRA[i + c]
                    n += 1
            o = (y * size + x) * 4
            for c in range(4):
                out[o + c] = acc[c] // n
    return out


def dib_entry(size, bgra):
    h = size
    ihdr = struct.pack('<IiiHHIIiiII', 40, size, h * 2, 1, 32, 0, size * h * 4, 0, 0, 0, 0)
    rows = bytearray()
    for y in range(h - 1, -1, -1):  # bottom-up
        rows += bgra[y * size * 4:(y + 1) * size * 4]
    and_row = ((size + 31) // 32) * 4
    and_mask = bytes(and_row * h)  # 全 0：使用 alpha 通道
    return ihdr + bytes(rows) + and_mask


def png_rgba(size, bgra):
    raw = bytearray()
    for y in range(size):
        raw.append(0)
        row = bgra[y * size * 4:(y + 1) * size * 4]
        for i in range(0, len(row), 4):
            raw += bytes((row[i + 2], row[i + 1], row[i], row[i + 3]))

    def chunk(tag, data):
        body = tag + data
        return struct.pack('>I', len(data)) + body + struct.pack('>I', zlib.crc32(body) & 0xFFFFFFFF)

    return (b'\x89PNG\r\n\x1a\n'
            + chunk(b'IHDR', struct.pack('>IIBBBBB', size, size, 8, 6, 0, 0, 0))
            + chunk(b'IDAT', zlib.compress(bytes(raw), 9))
            + chunk(b'IEND', b''))


here = os.path.dirname(os.path.abspath(__file__))
sizes = [16, 32, 48, 256]
entries = []
blobs = []
offset = 6 + 16 * len(sizes)
for s in sizes:
    bgra = downsample(s)
    blob = dib_entry(s, bgra)
    entries.append(struct.pack('<BBBBHHII', s if s < 256 else 0, s if s < 256 else 0,
                               0, 0, 1, 32, len(blob), offset))
    blobs.append(blob)
    offset += len(blob)
ico = struct.pack('<HHH', 0, 1, len(sizes)) + b''.join(entries) + b''.join(blobs)
with open(os.path.join(here, 'icon.ico'), 'wb') as f:
    f.write(ico)
with open(os.path.join(here, 'icon_preview.png'), 'wb') as f:
    f.write(png_rgba(S, BGRA))
with open(os.path.join(here, 'icon.rc'), 'w', encoding='ascii') as f:
    f.write('1 ICON "icon.ico"\n')
print('icon.ico:', len(ico), 'bytes, sizes:', sizes)
