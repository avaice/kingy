#!/usr/bin/env python3
"""Mozc の公開辞書を、Kingy の読み引き用バイナリにする。"""
from array import array
from concurrent.futures import ThreadPoolExecutor
from functools import lru_cache
from itertools import groupby
from pathlib import Path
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
VOCABULARY = 150_000
PER_READING = 32
MAX_WORD = 96
COMMON_NOUN = 1851  # 固定した版の id.def の 名詞,一般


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
    for name in TABLES:
        with (cache / name).open(encoding="utf-8") as file:
            for line in file:
                reading, left, right, cost, surface = line.rstrip("\n").split("\t", 5)[:5]
                if not reading or not all("ぁ" <= c <= "ゖ" or c in "ー、。！？・" for c in reading):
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
                  fields[0] == "記号")
        pos[int(ident)] = attach

    # 低コストの語と活用・機能語を優先して、小型の語彙に収める。
    entries = {}
    for reading, surface, left, right, cost in words(cache):
        key = reading, surface, left, right
        if cost < entries.get(key, 32768):
            entries[key] = cost

    counts = {}
    selected = []
    def priority(item):
        (_, _, left, right), cost = item
        return cost - 3500 * (pos[left] or pos[right])

    # 並べ替えは安定なので、コストが同じ場合にも出力は再現できる。
    for (reading, surface, left, right), cost in sorted(entries.items(), key=priority):
        count = counts.get(reading, 0)
        if count < PER_READING:
            selected.append((reading, surface, left, right, cost, pos[left]))
            counts[reading] = count + 1
            if len(selected) == VOCABULARY:
                break
    return sorted(selected)


def matrix(source, entries):
    left_ids = sorted({0, COMMON_NOUN, *(row[2] for row in entries)})
    right_ids = sorted({0, COMMON_NOUN, *(row[3] for row in entries)})
    with source.open() as file:
        size = int(next(file))
        costs = array("h", map(int, file))
    if len(costs) != size * size:
        raise ValueError("invalid Mozc connection matrix")
    costs[0] = 0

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
    rows = list(zip(*columns))
    # 同一の 4 行 × 2 列のタイルを共有する。コストは丸めず、ディスク上の
    # バイト列から 1 セルずつ定数時間で引く。端のタイルはゼロで埋める。
    tiles = {}
    index = bytearray()
    for base_row in range(0, len(rows), 4):
        for base_col in range(0, len(columns), 2):
            cells = tuple(rows[row][col] if row < len(rows) and col < len(columns) else 0
                          for row in range(base_row, base_row + 4)
                          for col in range(base_col, base_col + 2))
            index.extend(tiles.setdefault(cells, len(tiles)).to_bytes(3, "little"))
    packed = index + b"".join(struct.pack("<8h", *tile) for tile in tiles)
    return packed, dict(zip(left_ids, left_map)), dict(zip(right_ids, right_map)), len(columns), len(rows)


def trie(entries, left_ids, right_ids):
    nodes = bytearray()
    surfaces = bytearray()
    offsets = {}
    readings = [(key, list(group)) for key, group in groupby(entries, key=lambda row: row[0])]

    def node(start, end, depth):
        first, last = readings[start][0], readings[end - 1][0]
        prefix_start = depth
        while depth < len(first) and depth < len(last) and first[depth] == last[depth]:
            depth += 1
        prefix = first[prefix_start:depth]
        tokens = []
        if len(first) == depth:
            tokens = readings[start][1]
            start += 1
        children = []
        while start < end:
            label = readings[start][0][depth]
            stop = start + 1
            while stop < end and readings[stop][0][depth] == label:
                stop += 1
            children.append((label, start, stop))
            start = stop
        here = len(nodes)
        nodes.extend(bytes((len(prefix), len(tokens), len(children))))
        nodes.extend(prefix)
        for _, surface, left, right, cost, attach in tokens:
            if surface not in offsets:
                offsets[surface] = len(surfaces)
                surfaces.extend(bytes((len(surface),)) + surface)
            nodes.extend(offsets[surface].to_bytes(3, "little"))
            nodes.extend(struct.pack("<HHhB", left_ids[left], right_ids[right], cost, attach))
        children_at = len(nodes)
        nodes.extend(bytes(4 * len(children)))
        for i, (label, start, stop) in enumerate(children):
            at = children_at + 4 * i
            nodes[at:at+4] = bytes((label,)) + node(start, stop, depth + 1).to_bytes(3, "little")
        return here

    node(0, len(readings), 0)
    return nodes, surfaces


def main(cache, output, notice):
    fetch(cache)
    entries = vocabulary(cache)
    costs, left_ids, right_ids, columns, rows = matrix(cache / "connection_single_column.txt", entries)
    nodes, surfaces = trie(entries, left_ids, right_ids)
    header = struct.pack("<4sIIIHHHH", b"KIM3", len(nodes), len(surfaces), len(costs),
                         columns, rows, left_ids[COMMON_NOUN], right_ids[COMMON_NOUN])
    part = output.with_suffix(".part")
    with part.open("wb") as file:
        for section in (header, nodes, surfaces, costs):
            file.write(section)
    notice.write_text("Mozc " + REVISION + "\n\n" +
                      (cache / "LICENSE").read_text(encoding="utf-8") + "\n" +
                      (cache / "README.txt").read_text(encoding="utf-8"), encoding="utf-8")
    part.replace(output)
    print(f"IME: {len(entries)} 語 / {output.stat().st_size:,} bytes")


if __name__ == "__main__":
    main(*map(Path, sys.argv[1:]))
