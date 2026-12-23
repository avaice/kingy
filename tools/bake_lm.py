#!/usr/bin/env python3
"""言語モデル（tools/ime_lm_export.py の lm.bin）の行列の重みを 16 ビットに広げて、アプリがそのまま計算に使う形にする。

  並びは元と同じで、先頭が "KLM2"、層の行列の重みだけが i16 になる。配列は 4 バイトの境界から始まる。

  tools/bake_lm.py assets/ime/lm.bin build/lm.bin
"""
from array import array
from pathlib import Path
import struct
import sys


def main(source, output):
    data = source.read_bytes()
    out = bytearray()
    at = 0

    def take(size, count, wide=False):
        """元の配列を一つ読んで、書き写す。wide なら i8 を i16 にする。"""
        nonlocal at
        at = -(-at // 4) * 4
        values = data[at:at + size * count]
        if len(values) != size * count:
            raise SystemExit(f"{source}: 途中で終わっている")
        at += len(values)
        out.extend(bytes(-len(out) % 4))
        if wide:
            values = array("h", array("b", values))
            if sys.byteorder != "little":
                values.byteswap()
            values = values.tobytes()
        out.extend(values)
        return values

    if take(1, 4) != b"KLM1":
        raise SystemExit(f"{source}: 言語モデルでない")
    out[:4] = b"KLM2"
    layers, d, kv, hidden, _, classes, members, length, count = struct.unpack("<9I", take(4, 9))
    take(1, 4)
    for _ in range(layers):
        take(1, 7)
        take(2, 1)
    take(4, count)
    take(2, count)
    size = classes * members
    take(1, size * d)
    take(2, size)
    take(2, size)
    take(2, length * d)
    for _ in range(layers):
        for rows, columns in ((d, d), (kv, d), (kv, d), (d, d), (hidden, d), (d, hidden)):
            take(1, rows * columns, wide=True)
            take(2, rows)
    take(2, d)
    take(1, classes * d)
    take(2, classes)
    if at != len(data):
        raise SystemExit(f"{source}: 余りがある")
    part = output.with_suffix(".part")
    part.write_bytes(out)
    part.replace(output)


if __name__ == "__main__":
    main(*map(Path, sys.argv[1:]))
