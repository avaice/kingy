#!/usr/bin/env python3
"""読みを一字ずつ打つたびに上位の経路を先に読んでおくと、変換の時点でモデルが読む文字がどれだけ残るかを数える。

  候補の文字を一つ読むごとに 1 回と数える（書き出しが同じ候補は共有し、前の打鍵で読んだ分は数えない）。
  見込みのいちばん高い候補から一文字ずつ読む。残りの文字は、一文字あたり「見込み」だけ点が下がるとみなす
  （0 なら、選ぶ経路は全部読んだときと同じ）。打っている間に読めるのは一打鍵あたり「上限」回まで。

  tools/ime_lm_typing.py <chars.txt のフォルダ> <model.pt> <imeeval --typing の出力> <重み>
"""
from functools import partial
import heapq
from pathlib import Path
import sys

import torch

from ime_lm_score import follow, letters, load, read

EVER = float("inf")
POLICIES = [(0.0, EVER), (0.0, 16), (0.0, 8), (0.0, 4), (0.0, 0), (-1.0, EVER), (-1.0, 8), (-2.0, EVER), (-2.0, 8), (-2.0, 4), (-2.0, 0)]


def search(paths, known, weight, slope, seen, limit):
    """(選んだ経路, 新しく読んだ数)。limit 回読んでも決まらなければ、経路は None。"""
    new = 0
    heap = [(cost / 500 - weight * slope * len(text), index, 0, -cost / 500) for index, (cost, text) in enumerate(paths)]
    heapq.heapify(heap)
    while True:
        _, index, end, score = heapq.heappop(heap)
        text = paths[index][1]
        value = known[text]
        if end == len(value):
            return index, new
        if end and text[:end] not in seen:
            if new >= limit:
                return None, new
            seen.add(text[:end])
            new += 1
        score += weight * value[end]
        heapq.heappush(heap, (-(score + weight * slope * (len(value) - end - 1)), index, end + 1, score))


def main(data, saved, typing, weight):
    weight = float(weight)
    model, table = load(data, saved)
    for name, questions in read(typing):
        tallies = {policy: ([], [], [], [0]) for policy in POLICIES}  # 変換の時点、打鍵ごと、覚えた文字、正解
        strokes = 0
        for context, answers, pieces in questions:
            written = dict.fromkeys(POLICIES, "")
            for keys in pieces:
                keys = [paths for paths in keys if paths]
                strokes += len(keys)
                texts = sorted({text for paths in keys for _, text in paths})
                for policy in POLICIES:
                    slope, limit = policy
                    known = dict(zip(texts, letters(partial(follow, model), table, context + written[policy], texts)))
                    last, each, tree, _ = tallies[policy]
                    seen = set()
                    each += [search(paths, known, weight, slope, seen, limit)[1] for paths in keys[:-1]]
                    chosen, new = search(keys[-1], known, weight, slope, seen, EVER)
                    last.append(new)
                    tree.append(len(seen))
                    written[policy] += keys[-1][chosen][1]
            for policy in POLICIES:
                tallies[policy][3][0] += written[policy] in answers
        print(f"{name}  {len(questions)} 問、打鍵 {strokes} 回")
        print("  見込み 上限 | 正解 | 変換の時点で読む数 平均 中央 90% 99% 最大 | 打鍵ごとに読む数 平均 90% 最大 | 覚える文字 最大")
        for (slope, limit), (last, each, tree, correct) in tallies.items():
            last.sort()
            each = sorted(each) or [0]

            def at(values, part):
                return values[min(len(values) - 1, int(len(values) * part))]

            print(f"  {slope:g}\t{limit:g}\t| {correct[0]} | {sum(last) / len(last):.1f}\t{at(last, 0.5)}\t{at(last, 0.9)}\t{at(last, 0.99)}\t{last[-1]}"
                  f" | {sum(each) / len(each):.1f}\t{at(each, 0.9)}\t{each[-1]} | {max(tree)}")


if __name__ == "__main__":
    try:
        main(Path(sys.argv[1]), Path(sys.argv[2]), Path(sys.argv[3]), sys.argv[4])
    finally:
        torch.cuda.empty_cache()  # 確保したままの GPU のメモリがあると、終了に何分もかかる
