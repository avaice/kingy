#!/usr/bin/env python3
"""言語モデルが読む文字の一覧と、文字を番号に直した学習データを作る。

  chars.txt   文字の一覧。番号 2 から順に並ぶ（0 は改行、1 は一覧にない文字）
  corpus.bin  corpus.txt の文字を番号（16 ビット）に直したもの

  一覧には、辞書の表記に出る文字をすべて入れ、残りを corpus.txt に多く出る順に埋める。
  番号は多く出る順に付ける。

  tools/ime_lm_data.py build/ime-eval/vocab.tsv <corpus.txt> <出力のフォルダ>
"""
import collections
from pathlib import Path
import sys

SIZE = 8192
BREAK, UNKNOWN = 0, 1


def blocks(corpus):
    with corpus.open(encoding="utf-8", newline="\n") as file:
        while True:
            block = file.read(1 << 25)
            if not block:
                return
            yield block


class Table(dict):
    def __missing__(self, key):
        return UNKNOWN


def main(words, corpus, output):
    required = set()
    with words.open(encoding="utf-8") as file:
        for line in file:
            required.update(line.rstrip("\n").partition("\t")[2])
    if len(required) > SIZE - 2:
        sys.exit(f"{words}: 辞書の文字が {len(required)} 種あり、一覧に入りきらない")
    counts = collections.Counter()
    for block in blocks(corpus):
        counts.update(block)
    del counts["\n"]

    def order(ch):
        return -counts[ch], ch

    others = sorted(set(counts) - required, key=order)[:SIZE - 2 - len(required)]
    chars = sorted(required | set(others), key=order)
    table = Table({ord(ch): index + 2 for index, ch in enumerate(chars)})
    table[ord("\n")] = BREAK

    output.mkdir(parents=True, exist_ok=True)
    (output / "chars.txt").write_bytes("".join(chars).encode("utf-8"))
    part = output / "corpus.part"
    with part.open("wb") as file:
        for block in blocks(corpus):
            file.write(block.translate(table).encode("utf-16-le"))
    part.replace(output / "corpus.bin")
    total = sum(counts.values())
    known = sum(counts[ch] for ch in chars)
    print(f"{output}: 文字 {len(chars)} 種、{total} 字のうち一覧にない文字 {total - known} 字")


if __name__ == "__main__":
    main(*map(Path, sys.argv[1:]))
