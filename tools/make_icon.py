# -*- coding: utf-8 -*-
"""生成 assets/ouuutput.ico —— 和 brand.rs / ouuut.com 完全一致的六色和色六景手绘 O。

唯一真相源：轮廓 `MARK_64`、六扇区 `WEDGES_64` 与色板 `COLORS_DARK` 全部直接从
`crates/ouuutput-core/src/brand.rs` 解析，不抄第二份。

尺寸包含 16 / 24 / 32 / 48 / 64 / 256（256 存为 PNG 帧，其余为 32bpp BGRA DIB），
兼顾任务栏小图标、桌面/开始菜单快捷方式与 Windows 11 高分屏。
跑法：python tools/make_icon.py
"""
import os
import re
import struct
import zlib

SIZES = [16, 24, 32, 48, 64, 256]


def load_brand(root):
    src = open(
        os.path.join(root, "crates", "ouuutput-core", "src", "brand.rs"),
        encoding="utf-8",
    ).read()

    m_mark = re.search(r"pub const MARK_64:[^=]+=\s*\[(.*?)\];", src, re.S)
    if not m_mark:
        raise RuntimeError("brand.rs 里找不到 MARK_64")
    mark = [(float(a), float(b)) for a, b in re.findall(r"\(\s*([0-9.-]+)\s*,\s*([0-9.-]+)\s*\)", m_mark.group(1))]

    m_wedges = re.search(r"pub const WEDGES_64:[^=]+=\s*\[(.*?)\];", src, re.S)
    if not m_wedges:
        raise RuntimeError("brand.rs 里找不到 WEDGES_64")
    wedges = []
    for block in re.findall(r"&\[(.*?)\]", m_wedges.group(1), re.S):
        pts = [(float(a), float(b)) for a, b in re.findall(r"\(\s*([0-9.-]+)\s*,\s*([0-9.-]+)\s*\)", block)]
        wedges.append(pts)
    if len(wedges) != 6:
        raise RuntimeError(f"WEDGES_64 预期 6 个扇区，实际 {len(wedges)}")

    m_col = re.search(r"pub const COLORS_DARK:[^=]+=\s*\[(.*?)\];", src, re.S)
    if not m_col:
        raise RuntimeError("brand.rs 里找不到 COLORS_DARK")
    colors = [
        (int(r, 16), int(g, 16), int(b, 16))
        for r, g, b in re.findall(r"\(\s*0x([0-9A-Fa-f]+)\s*,\s*0x([0-9A-Fa-f]+)\s*,\s*0x([0-9A-Fa-f]+)\s*\)", m_col.group(1))
    ]
    if len(colors) != 6:
        raise RuntimeError(f"COLORS_DARK 预期 6 色，实际 {len(colors)}")

    return mark, wedges, colors


def in_poly(poly, x, y):
    n = len(poly)
    inside = False
    j = n - 1
    for i in range(n):
        xi, yi = poly[i]
        xj, yj = poly[j]
        if (yi > y) != (yj > y):
            if x < (xj - xi) * (y - yi) / (yj - yi) + xi:
                inside = not inside
        j = i
    return inside


def wedge_index(wedges, x, y):
    for i in range(5, -1, -1):
        if in_poly(wedges[i], x, y):
            return i
    return 0


def render_bgra(size, mark, wedges, colors, ss=4):
    """4x4 超采样抗锯齿，直通 BGRA（非预乘），行序自上而下。"""
    px = bytearray(size * size * 4)
    inv = 64.0 / float(size)
    inv_ss = 1.0 / float(ss)
    total = ss * ss
    half_total = total // 2
    for py in range(size):
        row_off = py * size * 4
        for px_i in range(size):
            hits = 0
            sr = sg = sb = 0
            for sy in range(ss):
                y64 = (py + (sy + 0.5) * inv_ss) * inv
                for sx in range(ss):
                    x64 = (px_i + (sx + 0.5) * inv_ss) * inv
                    if in_poly(mark, x64, y64):
                        r, g, b = colors[wedge_index(wedges, x64, y64)]
                        sr += r
                        sg += g
                        sb += b
                        hits += 1
            if hits:
                a = min(255, (hits * 255 + half_total) // total)
                o = row_off + px_i * 4
                px[o] = (sb + hits // 2) // hits
                px[o + 1] = (sg + hits // 2) // hits
                px[o + 2] = (sr + hits // 2) // hits
                px[o + 3] = a
    return bytes(px)


def encode_png_rgba(size, bgra):
    rows = []
    stride = size * 4
    for y in range(size):
        row = bytearray([0])
        base = y * stride
        for x in range(size):
            o = base + x * 4
            row.extend((bgra[o + 2], bgra[o + 1], bgra[o], bgra[o + 3]))
        rows.append(bytes(row))
    raw = b"".join(rows)

    def chunk(tag, data):
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)

    ihdr = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b"")


def ico_entry_data(size, mark, wedges, colors):
    ss = 2 if size >= 256 else 4
    bgra = render_bgra(size, mark, wedges, colors, ss=ss)
    if size >= 256:
        return encode_png_rgba(size, bgra)
    stride = size * 4
    bottom_up = b"".join(bgra[y * stride : (y + 1) * stride] for y in range(size - 1, -1, -1))
    mask_row = ((size + 31) // 32) * 4
    header = struct.pack("<IIIHHIIIIII", 40, size, size * 2, 1, 32, 0, len(bottom_up), 0, 0, 0, 0)
    return header + bottom_up + b"\x00" * (mask_row * size)


def build(path, mark, wedges, colors):
    imgs = [ico_entry_data(s, mark, wedges, colors) for s in SIZES]
    out = bytearray(struct.pack("<HHH", 0, 1, len(SIZES)))
    offset = 6 + 16 * len(SIZES)
    for size, img in zip(SIZES, imgs):
        dim = 0 if size >= 256 else size
        out += struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(img), offset)
        offset += len(img)
    for img in imgs:
        out += img
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "wb") as f:
        f.write(out)
    print(f"写出 {path} ({len(out)} bytes, sizes={SIZES}, 轮廓 {len(mark)} 点, 6 色扇区)")


if __name__ == "__main__":
    root = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
    mark, wedges, colors = load_brand(root)
    build(os.path.join(root, "assets", "ouuutput.ico"), mark, wedges, colors)
