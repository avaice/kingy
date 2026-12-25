#!/usr/bin/env python3
"""ディスクイメージに GPT を書く（dev.sh が使う）: make_gpt.py [--block 4096] <イメージ> <種類:開始セクタ:セクタ数:名前>...
位置と大きさは、ブロックの大きさによらず 512 バイト単位"""
import struct
import sys
import uuid
import zlib

KINDS = {
    "efi": "C12A7328-F81F-11D2-BA4B-00A0C93EC93B",
    "apfs": "7C3457EF-0000-11AA-AA11-00306543ECAC",
    "basic": "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7",  # macOS・Windows が FAT32 に使う種類
}


args = sys.argv[1:]
BLOCK = 512
if args[0] == "--block":
    BLOCK = int(args[1])
    args = args[2:]
TABLE = 128 * 128 // BLOCK  # 表のブロック数


def entry(partition):
    kind, start, count, name = partition.split(":")
    start, count = int(start) * 512 // BLOCK, int(count) * 512 // BLOCK
    fields = struct.pack("<QQQ", start, start + count - 1, 0)
    return uuid.UUID(KINDS[kind]).bytes_le + uuid.uuid4().bytes_le + fields + name.encode("utf-16-le").ljust(72, b"\0")


entries = b"".join(map(entry, args[1:])).ljust(128 * 128, b"\0")
guid = uuid.uuid4().bytes_le


def header(current, backup, table, last):
    fields = struct.pack("<8sIIIIQQQQ16sQIII", b"EFI PART", 0x10000, 92, 0, 0, current, backup, 2 + TABLE, last - TABLE - 1, guid, table, 128, 128, zlib.crc32(entries))
    return (fields[:16] + struct.pack("<I", zlib.crc32(fields)) + fields[20:]).ljust(BLOCK, b"\0")


with open(args[0], "r+b") as image:
    last = image.seek(0, 2) // BLOCK - 1
    mbr = bytearray(512)
    mbr[446:462] = struct.pack("<BBBBBBBBII", 0, 0, 2, 0, 0xEE, 0xFF, 0xFF, 0xFF, 1, min(last, 0xFFFFFFFF))  # ディスク全体を覆う保護用の行
    mbr[510:512] = b"\x55\xAA"
    image.seek(0)
    image.write(mbr.ljust(BLOCK, b"\0") + header(1, last, 2, last) + entries)
    image.seek((last - TABLE) * BLOCK)
    image.write(entries + header(last, 1, last - TABLE, last))
