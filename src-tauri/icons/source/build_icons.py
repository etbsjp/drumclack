#!/usr/bin/env python3
"""原稿の SVG から src-tauri/icons/ の6ファイルを作る。

使い方（引数なしで作成、--check で作成済みのファイルの中身を確認）:
    python3 build_icons.py
    python3 build_icons.py --check
"""

import argparse
import io
import os
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

from PIL import Image, ImageChops, ImageStat

SOURCE_DIR = Path(__file__).resolve().parent
ICONS_DIR = SOURCE_DIR.parent
CHROME = os.environ.get("CHROME", "google-chrome")

# この画素数以下は、小さいサイズ用の原稿から作る。
SMALL_MAX_PX = 32
SOURCES = {"small": "app-icon-small.svg", "normal": "app-icon.svg"}

PNG_FILES = {"32x32.png": 32, "128x128.png": 128, "128x128@2x.png": 256, "icon.png": 256}

# 32px を先頭に置く。Tauri は先頭の絵を Windows の窓とタスクバーのアイコンに使う。
ICO_SIZES = [32, 16, 24, 48, 256]

# (種別, 実際の画素数, 用途)。is32 / il32 は色だけで、透明度は s8mk / l8mk に分けて入れる。
ICNS_ENTRIES = [
    ("is32", 16, "16x16"),
    ("ic11", 32, "16x16@2x"),
    ("il32", 32, "32x32"),
    ("ic12", 64, "32x32@2x"),
    ("ic07", 128, "128x128"),
    ("ic13", 256, "128x128@2x"),
    ("ic08", 256, "256x256"),
    ("ic14", 512, "256x256@2x"),
    ("ic09", 512, "512x512"),
    ("ic10", 1024, "512x512@2x"),
]
ICNS_MASKS = {"is32": "s8mk", "il32": "l8mk"}


def source_for(size):
    return "small" if size <= SMALL_MAX_PX else "normal"


def render(source, size):
    """原稿を size 四方で描く。Chrome で背景を透明にして撮り、左上を切り出す。"""
    svg = (SOURCE_DIR / SOURCES[source]).read_text(encoding="utf-8")
    page = (
        "<!DOCTYPE html><meta charset=utf-8><style>html,body{margin:0;background:transparent}"
        f"svg{{display:block;width:{size}px;height:{size}px}}</style>{svg}"
    )
    with tempfile.TemporaryDirectory() as tmp:
        html, shot = Path(tmp, "page.html"), Path(tmp, "shot.png")
        html.write_text(page, encoding="utf-8")
        subprocess.run(
            [
                CHROME, "--headless", "--disable-gpu", "--hide-scrollbars",
                "--force-device-scale-factor=1", "--force-color-profile=srgb",
                "--default-background-color=00000000", "--window-size=1100,1100",
                f"--user-data-dir={tmp}/profile", f"--screenshot={shot}", html.as_uri(),
            ],
            check=True, capture_output=True, timeout=120,
        )
        with Image.open(shot) as image:
            return image.convert("RGBA").crop((0, 0, size, size))


def png_bytes(image):
    out = io.BytesIO()
    image.save(out, "PNG", optimize=True)
    return out.getvalue()


def ico_bitmap(image):
    """ICO 用の 32 ビットの絵。画素は下の行から BGRA で並べ、後ろに1ビットの透明の印を付ける。"""
    size = image.width
    header = struct.pack("<IiiHHIIiiII", 40, size, size * 2, 1, 32, 0, 0, 0, 0, 0, 0)
    pixels = image.transpose(Image.Transpose.FLIP_TOP_BOTTOM).tobytes("raw", "BGRA")
    alpha = image.getchannel("A")
    stride = (size + 31) // 32 * 4
    mask = bytearray()
    for y in reversed(range(size)):
        bits = 0
        for x in range(size):
            bits = bits << 1 | (alpha.getpixel((x, y)) == 0)
        mask += (bits << (stride * 8 - size)).to_bytes(stride, "big")
    return header + pixels + bytes(mask)


def build_ico(images):
    # 48px 以下は古い Windows の部品でも読める非圧縮、256px は PNG で入れる。
    blobs = [png_bytes(images[s]) if s == 256 else ico_bitmap(images[s]) for s in ICO_SIZES]
    offset = 6 + 16 * len(blobs)
    out = struct.pack("<HHH", 0, 1, len(blobs))
    for size, blob in zip(ICO_SIZES, blobs):
        out += struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(blob), offset)
        offset += len(blob)
    return out + b"".join(blobs)


def icns_pack(channel):
    """ICNS の圧縮。同じ値が3つ以上続けば1つにまとめ、それ以外はそのまま並べる。"""
    out, literal, i = bytearray(), bytearray(), 0

    def flush():
        while literal:
            chunk = literal[:128]
            out.append(len(chunk) - 1)
            out.extend(chunk)
            del literal[:128]

    while i < len(channel):
        run = 1
        while run < 130 and i + run < len(channel) and channel[i + run] == channel[i]:
            run += 1
        if run >= 3:
            flush()
            out.extend((run + 125, channel[i]))
        else:
            literal.extend(channel[i:i + run])
        i += run
    flush()
    return bytes(out)


def build_icns(images):
    body = b""
    for kind, size, _ in ICNS_ENTRIES:
        image = images[size]
        if kind in ICNS_MASKS:
            red, green, blue, alpha = image.split()
            parts = [
                (kind, b"".join(icns_pack(c.tobytes()) for c in (red, green, blue))),
                (ICNS_MASKS[kind], alpha.tobytes()),
            ]
        else:
            parts = [(kind, png_bytes(image))]
        for name, data in parts:
            body += name.encode("ascii") + struct.pack(">I", len(data) + 8) + data
    return b"icns" + struct.pack(">I", len(body) + 8) + body


def build():
    sizes = {*PNG_FILES.values(), *ICO_SIZES, *(size for _, size, _ in ICNS_ENTRIES)}
    images = {size: render(source_for(size), size) for size in sorted(sizes)}
    for name, size in PNG_FILES.items():
        (ICONS_DIR / name).write_bytes(png_bytes(images[size]))
    (ICONS_DIR / "icon.ico").write_bytes(build_ico(images))
    (ICONS_DIR / "icon.icns").write_bytes(build_icns(images))


def read_ico(path):
    """(用途, 絵) を、ファイルに入っている順に返す。"""
    data = path.read_bytes()
    count = struct.unpack_from("<H", data, 4)[0]
    for i in range(count):
        length, offset = struct.unpack_from("<II", data, 6 + 16 * i + 8)
        # 1枚だけの ICO に組み直し、Pillow に読ませる。
        entry = data[6 + 16 * i:6 + 16 * i + 12] + struct.pack("<I", 22)
        single = struct.pack("<HHH", 0, 1, 1) + entry + data[offset:offset + length]
        image = Image.open(io.BytesIO(single)).convert("RGBA")
        yield f"{image.width}x{image.height}", image


def icns_unpack(data, channel_size):
    out, i = bytearray(), 0
    while len(out) < channel_size * 3:
        head = data[i]
        if head < 128:
            out += data[i + 1:i + 2 + head]
            i += head + 2
        else:
            out += data[i + 1:i + 2] * (head - 125)
            i += 2
    return [bytes(out[n * channel_size:(n + 1) * channel_size]) for n in range(3)]


def read_icns(path):
    data = path.read_bytes()
    blocks, offset = {}, 8
    while offset < len(data):
        kind, length = struct.unpack_from(">4sI", data, offset)
        blocks[kind.decode("ascii")] = data[offset + 8:offset + length]
        offset += length
    names = {kind: (size, use) for kind, size, use in ICNS_ENTRIES}
    for kind, block in blocks.items():
        if kind in ICNS_MASKS.values():
            continue
        size, use = names[kind]
        if kind in ICNS_MASKS:
            channels = [*icns_unpack(block, size * size), blocks[ICNS_MASKS[kind]]]
            image = Image.merge("RGBA", [Image.frombytes("L", (size, size), c) for c in channels])
        else:
            image = Image.open(io.BytesIO(block)).convert("RGBA")
        yield f"{kind} {use}", image


def difference(a, b):
    """2枚の絵の違い（0〜255 の平均）。透明な所の色は見ない。"""
    flat = [Image.alpha_composite(Image.new("RGBA", i.size, "white"), i).convert("RGB") for i in (a, b)]
    return sum(ImageStat.Stat(ImageChops.difference(*flat)).mean) / 3


def check():
    """6ファイルの絵を取り出し、大きさ・原稿・角の透明を確かめる。問題があれば False を返す。"""
    found = [(name, use, image) for name in PNG_FILES
             for use, image in [("-", Image.open(ICONS_DIR / name).convert("RGBA"))]]
    found += [("icon.ico", use, image) for use, image in read_ico(ICONS_DIR / "icon.ico")]
    found += [("icon.icns", use, image) for use, image in read_icns(ICONS_DIR / "icon.icns")]

    ok, rendered = True, {}
    for name, use, image in found:
        size = image.width
        if size not in rendered:
            rendered[size] = {source: render(source, size) for source in SOURCES}
        diffs = {source: difference(image, r) for source, r in rendered[size].items()}
        nearest = min(diffs, key=diffs.get)
        corners = [image.getpixel((x, y))[3] for x in (0, size - 1) for y in (0, size - 1)]
        good = image.height == size and nearest == source_for(size) and diffs[nearest] < 1 and not any(corners)
        ok &= good
        print(f"{'OK' if good else 'NG'}  {name:15} {use:16} {size:4}px  {SOURCES[nearest]:18} "
              f"差: small={diffs['small']:.2f} normal={diffs['normal']:.2f}  四隅の不透明度={corners}")

    # 決めた大きさが過不足なく入っているか。
    ico = [image.width for name, _, image in found if name == "icon.ico"]
    icns = [(use, image.width) for name, use, image in found if name == "icon.icns"]
    pngs = {name: image.width for name, _, image in found if name in PNG_FILES}
    complete = (
        ico == ICO_SIZES
        and icns == [(f"{kind} {use}", size) for kind, size, use in ICNS_ENTRIES]
        and pngs == PNG_FILES
    )
    print("大きさの過不足:", "なし" if complete else "あり")
    return bool(ok and complete)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description="アプリのアイコンを原稿の SVG から作る")
    parser.add_argument("--check", action="store_true", help="作成済みのファイルの中身を確かめる")
    if parser.parse_args().check:
        sys.exit(0 if check() else 1)
    build()
