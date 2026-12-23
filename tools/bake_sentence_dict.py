#!/usr/bin/env python3
"""Mozc の公開辞書を、Kingy の読み引き用バイナリにする。"""
from array import array
from collections import Counter, deque
from concurrent.futures import ThreadPoolExecutor
from functools import lru_cache
from itertools import groupby
from pathlib import Path
import re
import shutil
import struct
import sys
import urllib.request

from bake_dict import drawable

REVISION = "2b9916deb8204f121a91e6ddad7bf88f0567d706"
BASE = f"https://raw.githubusercontent.com/google/mozc/{REVISION}/"
TABLES = [f"dictionary{i:02}.txt" for i in range(10)]
SOURCES = {name: f"src/data/dictionary_oss/{name}" for name in
           [*TABLES, "connection_single_column.txt", "id.def", "README.txt"]}
SOURCES["LICENSE"] = "LICENSE"
SOURCES["boundary.def"] = "src/data/rules/boundary.def"
MAX_WORD = 96
PUNCTUATION = "ー、。！？・「」『』（）…〜"  # 読みの符号は、ひらがなが 1〜86、続けてこの並び
TYPED = {"!": "！", "?": "？", "(": "（", ")": "）", "～": "〜"}  # 辞書の記号を、日本語入力で打つ字にする
# 固定した版の id.def の番号。名詞,一般（ユーザー辞書の語）、名詞,サ変接続（辞書にない字）、名詞,数,アラビア数字
SPECIAL = [1851, 1841, 2044]


def fetch(cache):
    cache.mkdir(parents=True, exist_ok=True)

    def download(item):
        name, url = item
        path = cache / name
        if not path.is_file():
            part = path.with_suffix(".part")
            with urllib.request.urlopen(BASE + url, timeout=60) as stream, part.open("wb") as file:
                shutil.copyfileobj(stream, file)
            part.replace(path)

    with ThreadPoolExecutor(max_workers=4) as pool:
        list(pool.map(download, SOURCES.items()))


@lru_cache(maxsize=4096)
def fits_font(char):
    return drawable(char)


def words(cache):
    """フォントにある字だけの語を、読み・表記・左右の品詞・コストで返す。"""
    # Mozc のこの版にないパソコン用語（一般名詞）
    yield "ぐらぼ".encode(), "グラボ".encode(), SPECIAL[0], SPECIAL[0], 4500
    # 「解体」と同じ読みの「買いたい」も一語で選べるようにする（買いの左品詞、たいの右品詞）
    yield "かいたい".encode(), "買いたい".encode(), 829, 152, 2000
    for name in TABLES:
        with (cache / name).open(encoding="utf-8") as file:
            for line in file:
                reading, left, right, cost, surface = line.rstrip("\n").split("\t", 5)[:5]
                if reading == surface:
                    reading = surface = TYPED.get(reading, reading)
                if not reading or not all("ぁ" <= c <= "ゖ" or c in PUNCTUATION for c in reading):
                    continue
                if not surface or not all(map(fits_font, surface)):
                    continue
                reading, surface = reading.encode(), surface.encode()
                if len(reading) > MAX_WORD or len(surface) > MAX_WORD:
                    continue
                yield reading, surface, int(left), int(right), int(cost)


def vocabulary(cache):
    pos = {}
    for line in (cache / "id.def").read_text(encoding="utf-8").splitlines():
        ident, label = line.split(" ", 1)
        fields = label.split(",")
        attach = (fields[0] in ("助詞", "助動詞") or
                  fields[1] in ("接尾", "非自立") or
                  fields[0] == "記号" and fields[1] != "括弧開")
        pos[int(ident)] = attach

    entries = {}
    for reading, surface, left, right, cost in words(cache):
        key = reading, surface, left, right
        if cost < entries.get(key, 32768):
            entries[key] = cost
    return sorted((*key, cost, pos[key[2]]) for key, cost in entries.items())


def boundaries(cache):
    """品詞ごとの、入力の先頭と末尾に置いたときの加点（Mozc の boundary.def。先に合った規則を使う）。"""
    rules = {"PREFIX": [], "SUFFIX": []}
    for line in (cache / "boundary.def").read_text(encoding="utf-8").splitlines():
        if line and not line.startswith("#"):
            label, feature, cost = line.split()[:3]
            pattern = "^" + feature.replace("*", "[^,]+")
            rules[label].append((re.compile(pattern if pattern.endswith(",") else pattern + "(?:,|$)"), int(cost)))
    for line in (cache / "id.def").read_text(encoding="utf-8").splitlines():
        ident, feature = line.split(" ", 1)
        yield (int(ident), *(next((cost for pattern, cost in rules[label] if pattern.match(feature)), 0)
                             for label in rules))


def section(data):
    return bytes(data) + bytes(-len(data) % 4)


def bitvector(bits):
    """1 バイトに 1 ビットの列を詰め、256 ビットごとに、そこまでの 1 の数を付ける。"""
    words = (len(bits) + 31) // 32
    packed = int(bits.translate(bytes.maketrans(b"\0\1", b"01"))[::-1] or b"0", 2).to_bytes(words * 4, "little")
    ranks = array("I", [0])
    for at in range(0, len(packed) - 31, 32):
        ranks.append(ranks[-1] + bin(int.from_bytes(packed[at:at + 32], "little")).count("1"))
    return struct.pack("<I", len(bits)) + packed + struct.pack(f"<{len(ranks)}I", *ranks)


def louds(keys):
    """整列した列から LOUDS のトライを作る。節は幅優先で数え、根が 0。

    ビット列は、節ごとに子の数だけ 1 を並べて 0 で閉じる。返すのは、ビット列、
    節 1 からのラベル、列ごとの終わりの節の番号。
    """
    bits = bytearray()
    labels = []
    ends = [0] * len(keys)
    queue = deque([(0, len(keys), 0)])
    node = 0
    while queue:
        start, end, depth = queue.popleft()
        if len(keys[start]) == depth:
            ends[start] = node
            start += 1
        while start < end:
            label = keys[start][depth]
            stop = start + 1
            while stop < end and keys[stop][depth] == label:
                stop += 1
            bits.append(1)
            labels.append(label)
            queue.append((start, stop, depth + 1))
            start = stop
        bits.append(0)
        node += 1
    return bits, labels, ends


def matrix(source, entries, boundaries):
    left_ids = sorted({0, *SPECIAL, *(row[2] for row in entries)})
    right_ids = sorted({0, *SPECIAL, *(row[3] for row in entries)})
    with source.open() as file:
        size = int(next(file))
        costs = array("h", map(int, file))
    if len(costs) != size * size:
        raise ValueError("invalid Mozc connection matrix")
    costs[0] = 0
    # 先頭・末尾の加点は、文頭（行 0）と文末（列 0）の連接コストに足しておく。
    for ident, prefix, suffix in boundaries:
        if ident:
            costs[ident] += prefix
            costs[ident * size] += suffix

    def intern(values):
        unique = {}
        mapping = [unique.setdefault(value, len(unique)) for value in values]
        return list(unique), mapping

    rows, right_map = intern(
        array("h", (costs[right * size + left] for left in left_ids)).tobytes()
        for right in right_ids
    )
    rows = [struct.unpack(f"={len(left_ids)}h", row) for row in rows]
    columns, left_map = intern(zip(*rows))
    # 行ごとに、いちばん多い値を既定値にして、それ以外の升だけを持つ。コストは丸めない。
    defaults = array("h")
    starts = array("I", [0])
    blocks = bytearray()
    values = array("h")
    for row in zip(*columns):
        default = Counter(row).most_common(1)[0][0]
        defaults.append(default)
        before = 0
        for base in range(0, len(row), 32):
            bits = 0
            for bit, value in enumerate(row[base:base + 32]):
                if value != default:
                    bits |= 1 << bit
                    values.append(value)
            blocks.extend(struct.pack("<IH", bits, before))
            before += bin(bits).count("1")
        starts.append(len(values))
    packed = [struct.pack(f"<{len(part)}{part.typecode}", *part) for part in (defaults, starts)]
    packed += [blocks, struct.pack(f"<{len(values)}h", *values)]
    return packed, dict(zip(left_ids, left_map)), dict(zip(right_ids, right_map)), len(columns), len(defaults)


def codes(reading):
    return bytes(ord(c) - 0x3040 if "ぁ" <= c <= "ゖ" else 87 + PUNCTUATION.index(c) for c in reading.decode())


def katakana(reading):
    return "".join(chr(ord(c) + 0x60) if "ぁ" <= c <= "ゖ" else c for c in reading)


def dictionary(entries, left_ids, right_ids):
    """読みのトライ、読みごとの語、表記のトライ。

    語は 1 つが (品詞の組, コスト, 表記) で、決まったビット数に詰める。表記は 0 が
    読みそのまま、1 が読みのカタカナ、それ以外は表記のトライの節の番号 + 1。
    """
    groups = [(codes(reading), reading.decode(), list(group))
              for reading, group in groupby(entries, key=lambda row: row[0])]
    groups.sort()
    key_bits, key_labels, key_ends = louds([key for key, _, _ in groups])
    terminal = bytearray(len(key_labels) + 1)
    for end in key_ends:
        terminal[end] = 1

    stored = sorted({surface.decode() for _, reading, group in groups for _, surface, *_ in group
                     if surface.decode() not in (reading, katakana(reading))})
    value_bits, value_labels, value_ends = louds(stored)
    value_labels = [ord(char) for char in value_labels]
    if max(value_labels) > 0xffff:
        raise ValueError("表記に基本多言語面の外の字がある")
    surfaces = dict(zip(stored, value_ends))

    pairs = {}
    records = []
    first = bytearray()
    # 語は、読みの終わりの節の番号の順に並べる（終わりの節を数えた番号が、そのまま読みの番号になる）。
    # 同じ読みの中は表記の順のままにする（候補の点数が同じとき、この順に出る）。
    for _, (_, reading, group) in sorted(zip(key_ends, groups)):
        tokens = []
        for _, surface, left, right, cost, attach in group:
            surface = surface.decode()
            pair = left_ids[left] | attach << 15, right_ids[right]
            kind = 0 if surface == reading else 1 if surface == katakana(reading) else surfaces[surface] + 1
            tokens.append((cost, kind, pairs.setdefault(pair, len(pairs))))
        first.extend(b"\1" + bytes(len(tokens) - 1))
        records.extend(tokens)

    widths = [max(max(column).bit_length(), 1) for column in zip(*records)]
    width = sum(widths)
    if width > 56 or min(cost for cost, _, _ in records) < 0:
        raise ValueError("語が 56 ビットに収まらない")
    packed = bytearray()
    for at in range(0, len(records), 8):
        value = 0
        for index, (cost, kind, pair) in enumerate(records[at:at + 8]):
            value |= (pair | cost << widths[2] | kind << widths[2] + widths[0]) << width * index
        packed.extend(value.to_bytes(width, "little"))
    packed.extend(bytes(8))  # 読む側は、どの語も 8 バイトまとめて読む

    sections = [bitvector(key_bits), bytes(key_labels), bitvector(terminal), bitvector(first), packed,
                b"".join(struct.pack("<HH", *pair) for pair in pairs),
                bitvector(value_bits), struct.pack(f"<{len(value_labels)}H", *value_labels)]
    return sections, (widths[2], widths[0], widths[1])


def main(cache, output, notice):
    fetch(cache)
    entries = vocabulary(cache)
    costs, left_ids, right_ids, columns, rows = matrix(cache / "connection_single_column.txt", entries, boundaries(cache))
    sections, widths = dictionary(entries, left_ids, right_ids)
    sections = [section(data) for data in (*sections, *costs)]
    header = struct.pack("<4s8H4B12I", b"KIM5", columns, rows,
                         *(ids[ident] for ident in SPECIAL for ids in (left_ids, right_ids)),
                         *widths, 0, *map(len, sections))
    part = output.with_suffix(".part")
    with part.open("wb") as file:
        for data in (header, *sections):
            file.write(data)
    notice.write_text("Mozc " + REVISION + "\n\n" +
                      (cache / "LICENSE").read_text(encoding="utf-8") + "\n" +
                      (cache / "README.txt").read_text(encoding="utf-8") + "\n" +
                      (Path(__file__).resolve().parent.parent / "assets/ime/LICENSE.txt").read_text(encoding="utf-8"),
                      encoding="utf-8")
    part.replace(output)
    print(f"IME: {len(entries)} 語 / {output.stat().st_size:,} bytes")


if __name__ == "__main__":
    main(*map(Path, sys.argv[1:]))
