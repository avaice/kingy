#!/usr/bin/env python3
"""かな漢字変換の上位の経路を言語モデルで採点し直したときの、正解の数を出す。

  経路の点は「-コスト / 500 + 重み × モデルが出す確からしさの対数」。重みを変えて正解を数える。
  切った読みは、選んだ表記を文脈につないで順に採点する。

  tools/ime_lm_score.py <chars.txt のフォルダ> <model.pt> <imeeval --paths の出力>
"""
from functools import partial
from pathlib import Path
import sys

import torch
import torch.nn.functional as F

from ime_lm_train import LENGTH, MEMBERS, Model

LISTED = 20  # 採点し直す経路の数
WEIGHTS = (0.0, 0.1, 0.2, 0.3, 0.5, 0.7, 1.0, 1.5, 2.0, 3.0, 5.0, float("inf"))


def load(data, saved):
    """モデルと、文字から番号への表。"""
    table = {ch: index + 2 for index, ch in enumerate((data / "chars.txt").read_text(encoding="utf-8"))}
    table["\n"] = 0
    state = torch.load(saved, map_location="cuda")
    layers, d = map(int, state["shape"].split("x"))
    model = Model(layers, d).to("cuda")
    model.load_state_dict(state["model"])
    print(f"{saved}: {state['shape']}、{state['step']}/{state['steps']} ステップ")
    return model, table


def read(listing):
    """imeeval が書き出した上位の経路。[(名前, [(文脈, 正解, [切った読みごとの、打鍵ごとの [(コスト, 表記)]])])]"""
    sets = []
    for line in listing.read_text(encoding="utf-8").split("\n"):
        kind, _, rest = line.partition("\t")
        if kind == "F":
            sets.append((rest, []))
        elif kind == "Q":
            context, *answers = rest.split("\t")
            sets[-1][1].append((context, answers, []))
        elif kind in ("K", "P"):
            pieces = sets[-1][1][-1][2]
            index, *fields = rest.split("\t")
            if int(index) == len(pieces):
                pieces.append([])
            if kind == "K" or not pieces[-1]:
                pieces[-1].append([])
            if kind == "P" and len(pieces[-1][-1]) < LISTED:
                pieces[-1][-1].append((int(fields[0]), fields[1]))
    return sets


@torch.no_grad()
def follow(model, inputs, targets):
    """inputs の各文字の次に targets が来る確からしさの対数。"""
    with torch.autocast("cuda", dtype=torch.float16):
        x = model.embed(inputs) + model.position(torch.arange(inputs.shape[1], device="cuda"))
        for block in model.blocks:
            x = block(x)
        x = model.norm(x)
        group = targets // MEMBERS
        members = (x @ model.embed.weight.t()).unflatten(-1, (-1, MEMBERS)).gather(2, group[..., None, None].expand(-1, -1, 1, MEMBERS)).squeeze(2)
        loss = F.cross_entropy(model.classes(x).float().transpose(1, 2), group, reduction="none") \
            + F.cross_entropy(members.float().transpose(1, 2), targets % MEMBERS, reduction="none")
    return -loss


def letters(follow, table, context, candidates):
    """context に続けて candidates のそれぞれが書かれるときの、文字ごとの確からしさの対数。"""
    longest = max(map(len, candidates))
    before = [table.get(ch, 1) for ch in context][-(LENGTH - longest):] if longest < LENGTH else []
    before = before or [0]
    values = []
    for start in range(0, len(candidates), 256):
        rows = [before + [table.get(ch, 1) for ch in candidate][:LENGTH + 1 - len(before)] for candidate in candidates[start:start + 256]]
        width = max(map(len, rows))
        tokens = torch.tensor([row + [0] * (width - len(row)) for row in rows], device="cuda")
        value = follow(tokens[:, :-1], tokens[:, 1:])
        values += [value[index, len(before) - 1:len(row) - 1].tolist() for index, row in enumerate(rows)]
    return values


def counts(follow, table, questions, weights):
    """上位の経路を採点し直したときの正解の数（重みごと）。"""
    known, result = {}, []
    for weight in weights:
        correct = 0
        for context, answers, pieces in questions:
            written = ""
            for keys in pieces:
                paths = keys[-1]
                key = (context + written, tuple(text for _, text in paths))
                if key not in known:
                    known[key] = [sum(value) for value in letters(follow, table, key[0], list(key[1]))]
                scores = [value if weight == float("inf") else -cost / 500 + weight * value for (cost, _), value in zip(paths, known[key])]
                written += paths[max(range(len(paths)), key=scores.__getitem__)][1]
            correct += written in answers
        result.append(correct)
    return result


def spellings(pieces):
    """切った読みごとの経路から一つずつ選んで作れる表記。"""
    texts = {""}
    for keys in pieces:
        texts = {before + text for before in texts for _, text in keys[-1]}
    return texts


def main(data, saved, listing):
    model, table = load(data, saved)
    for name, questions in read(listing):
        within = sum(any(answer in spellings(pieces) for answer in answers) for _, answers, pieces in questions)
        print(f"{name}  {len(questions)} 問  上位 {LISTED} 本に正解がある {within}")
        for weight, correct in zip(WEIGHTS, counts(partial(follow, model), table, questions, WEIGHTS)):
            print(f"  重み {weight:g}: 正解 {correct}")


if __name__ == "__main__":
    try:
        main(*map(Path, sys.argv[1:]))
    finally:
        torch.cuda.empty_cache()  # 確保したままの GPU のメモリがあると、終了に何分もかかる
