#!/usr/bin/env python3
# フォントの行の上下の幅（hhea と OS/2 win の ascent/descent）を、大文字の中心が行の中心に来るように配り直す。
# 合計は変えない。使い方: balance_font.py 元.ttf 先.ttf（中身が同じなら書かない）
import struct
import sys

src, dst = sys.argv[1], sys.argv[2]
data = bytearray(open(src, "rb").read())
count = struct.unpack_from(">H", data, 4)[0]
tables = {}
for i in range(count):
    tag, _, offset, length = struct.unpack_from(">4sIII", data, 12 + 16 * i)
    tables[tag] = (12 + 16 * i, offset, length)

hhea, os2 = tables[b"hhea"][1], tables[b"OS/2"][1]
ascent, descent = struct.unpack_from(">hh", data, hhea + 4)
cap = struct.unpack_from(">h", data, os2 + 88)[0]
total = ascent - descent
up = (total + cap + 1) // 2
struct.pack_into(">hh", data, hhea + 4, up, up - total)
struct.pack_into(">HH", data, os2 + 74, up, total - up)


def checksum(b):
    b = bytes(b) + b"\0" * (-len(b) % 4)
    return sum(struct.unpack(f">{len(b) // 4}I", b)) & 0xFFFFFFFF


head = tables[b"head"][1]
struct.pack_into(">I", data, head + 8, 0)
for record, offset, length in tables.values():
    struct.pack_into(">I", data, record + 4, checksum(data[offset:offset + length]))
struct.pack_into(">I", data, head + 8, (0xB1B0AFBA - checksum(data)) & 0xFFFFFFFF)

try:
    if open(dst, "rb").read() == data:
        sys.exit()
except FileNotFoundError:
    pass
open(dst, "wb").write(data)
