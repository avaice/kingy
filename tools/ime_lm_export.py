#!/usr/bin/env python3
"""学習したモデルを、整数だけで計算する形式（lm.bin）に変換する。

  変換したあと、整数の計算での損失と、上位の経路を採点し直したときの正解の数を、元のモデルと並べて出す。
  整数の計算は Packed.follow のとおり。製品もこれと同じ結果を出す。それを確かめるための値を、lm.bin の
  となりの lm.check に書く（「T<TAB>文字の番号…<TAB>二文字目からの確からしさ…」と「C<TAB>文字…<TAB>番号…」）。

  tools/ime_lm_export.py <chars.txt と corpus.bin のフォルダ> <model.pt> <lm.bin> <imeeval --paths の出力>
"""
from functools import partial
import math
from pathlib import Path
import struct
import sys

import torch

from ime_lm_score import counts, follow, load, read
from ime_lm_train import CLASSES, HEADS, HELD, LENGTH, MEMBERS, SIZE

D = torch.float64  # 整数の計算をこの型でまねる。途中の値はどれも 2^53 未満で、誤差は出ない
UNIT = 256         # 大きさをそろえたあとの値の倍率
NARROW = 127       # 重みと、過去の文字ごとに覚える値の範囲
Q, H = 1023, 4095  # 途中の値の範囲
FINE = 64          # 確からしさの対数の単位（1/64）
RESIDUAL = 1024    # 文字を表す値の大きさ（二乗平均の平方根）
PART = 0.9999      # 過去の文字ごとに覚える値のうち、範囲に収める割合
WEIGHTS = (1.0, 1.5)

# exp(-i / 16) の 32768 倍。
EXP = []
value = 32768 << 8
for _ in range(256):
    EXP.append(value >> 8)
    value = value * 61565 // 65536
# 64 × ln(1 + (i + 0.5) / 32)
LN = [1, 3, 5, 7, 8, 10, 12, 13, 15, 17, 18, 20, 21, 23, 24, 25, 27, 28, 29, 30, 32, 33, 34, 35, 36, 38, 39, 40, 41, 42, 43, 44]


def unit(x):
    return x * torch.rsqrt(x.square().mean(-1, keepdim=True) + 1e-12)


class Folded:
    """元のモデルの重み。大きさをそろえるときの倍率は、次の行列に掛けてある。"""

    def __init__(self, model):
        def get(parameter):
            return parameter.detach().to(D)

        self.d = model.embed.weight.shape[1]
        self.embed, self.position = get(model.embed.weight), get(model.position.weight)
        self.layers = []
        for block in model.blocks:
            first, second = get(block.norm1.weight), get(block.norm2.weight)
            self.layers.append({"q": get(block.q.weight) * first, "k": get(block.k.weight) * first, "v": get(block.v.weight) * first,
                                "o": get(block.o.weight), "up": get(block.up.weight) * second, "down": get(block.down.weight)})
        self.gain, self.classes = get(model.norm.weight), get(model.classes.weight)

    @torch.no_grad()
    def ranges(self, tokens):
        """途中の値の大きさ。名前ごとに (最大, PART の位置の値, 二乗平均の平方根)。"""
        seen = {}

        def note(name, value):
            flat = value.abs().flatten()
            seen[name] = (flat.max().item(), torch.quantile(flat[torch.randperm(len(flat), device=flat.device)[:4_000_000]].float(), PART).item(),
                          flat.square().mean().sqrt().item())

        b, t = tokens.shape
        width = self.d // HEADS
        x = self.embed[tokens] + self.position[:t]
        note("x", x)
        mask = torch.ones(t, t, dtype=torch.bool, device=x.device).tril()
        for index, layer in enumerate(self.layers):
            n = unit(x)
            q, k, v = (n @ layer[name].T for name in "qkv")
            note(f"q{index}", q), note(f"k{index}", k), note(f"v{index}", v)
            qh = q.view(b, t, HEADS, width).transpose(1, 2)
            kh = k.view(b, t, -1, width).transpose(1, 2)
            share = HEADS // kh.shape[1]
            vh = v.view(b, t, -1, width).transpose(1, 2).repeat_interleave(share, 1)
            scores = (qh @ kh.repeat_interleave(share, 1).transpose(-1, -2) / math.sqrt(width)).masked_fill(~mask, -math.inf)
            x = x + (scores.softmax(-1) @ vh).transpose(1, 2).reshape(b, t, self.d) @ layer["o"].T
            h = (unit(x) @ layer["up"].T).relu()
            note(f"h{index}", h)
            x = x + h @ layer["down"].T
        note("i", unit(x) * self.gain)
        return seen


def rows(weight, factor):
    """行ごとに 8 ビットにした行列と、行ごとの倍率、ずらす数。

    (行と入力の積和 × 行の倍率) >> ずらす数 が、小数で計算した結果の factor 倍になる。
    """
    peak = weight.abs().amax(1).clamp_min(1e-30)
    scale = peak / NARROW * factor
    shift = min(40, math.floor(math.log2(65535 / scale.max().item())))
    return (weight * (NARROW / peak)[:, None]).round(), (scale * 2.0 ** shift).round(), shift


def norm(x):
    rms = (x.square().sum(-1, keepdim=True) / x.shape[-1]).floor().sqrt().floor() + 1
    return (x * ((UNIT << 24) / rms).floor() / (1 << 24)).floor()


class Packed:
    """整数にしたモデル。"""

    def __init__(self, folded, seen):
        self.d = folded.d
        width = self.d // HEADS
        residual = RESIDUAL / seen["x"][2]
        last = NARROW / seen["i"][0]
        peak = folded.embed.abs().amax(1).clamp_min(1e-30)
        self.embed = (folded.embed * (NARROW / peak)[:, None]).round()
        self.enter_shift = min(40, math.floor(math.log2(65535 / (peak.max().item() / NARROW * residual))))
        self.enter = (peak / NARROW * residual * 2.0 ** self.enter_shift).round()
        self.leave_shift = min(40, math.floor(math.log2(65535 / (peak.max().item() / NARROW * FINE / last))))
        self.leave = (peak / NARROW * FINE / last * 2.0 ** self.leave_shift).round()
        self.position = (folded.position * residual).round().clamp(-32767, 32767)
        self.layers = []
        for index, layer in enumerate(folded.layers):
            q, k, v, h = (limit / seen[f"{name}{index}"][pick] for name, limit, pick in (("q", Q / 2, 0), ("k", NARROW, 1), ("v", NARROW, 1), ("h", H / 2, 0)))
            look = 16 / (q * k * math.sqrt(width))
            look_shift = min(40, math.floor(math.log2(65535 / look)))
            self.layers.append({"q": rows(layer["q"], q / UNIT), "k": rows(layer["k"], k / UNIT), "v": rows(layer["v"], v / UNIT),
                                "o": rows(layer["o"], residual / (16 * v)), "up": rows(layer["up"], h / UNIT), "down": rows(layer["down"], residual / h),
                                "look": (round(look * 2.0 ** look_shift), look_shift)})
        gain = folded.gain * last / UNIT
        self.gain_shift = min(30, math.floor(math.log2(32767 / gain.abs().max().item())))
        self.gain = (gain * 2.0 ** self.gain_shift).round()
        self.classes = rows(folded.classes, FINE / last)
        self.exp = torch.tensor(EXP, dtype=D, device="cuda")
        self.ln = torch.tensor(LN, dtype=D, device="cuda")

    def pick(self, logits, target):
        top = logits.amax(-1, keepdim=True)
        total = self.exp[((top - logits + 2) / 4).floor().clamp(0, 255).long()].sum(-1)
        bits = (total + 0.5).log2().floor()
        ln = ((bits - 15) * 2839 / 64).floor() + self.ln[((total / 2.0 ** (bits - 5)).floor() - 32).long()]
        return (logits - top).gather(-1, target[..., None]).squeeze(-1) - ln

    @torch.no_grad()
    def follow(self, tokens, targets):
        """tokens の各文字の次に targets が来る確からしさの対数。"""
        b, t = tokens.shape
        d, width = self.d, self.d // HEADS

        def apply(x, matrix, low, high):
            weight, scale, shift = matrix
            return ((x @ weight.T) * scale / 2.0 ** shift).floor().clamp(low, high)

        x = (self.embed[tokens] * self.enter[tokens][..., None] / 2.0 ** self.enter_shift).floor() + self.position[:t]
        mask = torch.ones(t, t, dtype=torch.bool, device=x.device).tril()
        for layer in self.layers:
            n = norm(x)
            q, k, v = apply(n, layer["q"], -Q, Q), apply(n, layer["k"], -NARROW, NARROW), apply(n, layer["v"], -NARROW, NARROW)
            qh = q.view(b, t, HEADS, width).transpose(1, 2)
            kh = k.view(b, t, -1, width).transpose(1, 2)
            share = HEADS // kh.shape[1]
            vh = v.view(b, t, -1, width).transpose(1, 2).repeat_interleave(share, 1)
            scores = (qh @ kh.repeat_interleave(share, 1).transpose(-1, -2)).masked_fill(~mask, -math.inf)
            scale, shift = layer["look"]
            weights = self.exp[(((scores.amax(-1, keepdim=True) - scores) * scale + 2.0 ** (shift - 1)) / 2.0 ** shift).floor().clamp(0, 255).long()] * mask
            mixed = ((weights @ vh) / (weights.sum(-1, keepdim=True) / 16).floor()).trunc()
            x = x + apply(mixed.transpose(1, 2).reshape(b, t, d), layer["o"], -math.inf, math.inf)
            x = x + apply(apply(norm(x), layer["up"], 0, H), layer["down"], -math.inf, math.inf)
        last = (norm(x) * self.gain / 2.0 ** self.gain_shift).floor().clamp(-NARROW, NARROW)
        group = targets // MEMBERS
        members = ((last @ self.embed.T) * self.leave / 2.0 ** self.leave_shift).floor().unflatten(-1, (CLASSES, MEMBERS))
        members = members.gather(2, group[..., None, None].expand(-1, -1, 1, MEMBERS)).squeeze(2)
        return (self.pick(apply(last, self.classes, -math.inf, math.inf), group) + self.pick(members, targets % MEMBERS)) / FINE

    def write(self, path, chars):
        """ヘッダー、ずらす数、文字の一覧（番号の順と、文字コードの順に並べた番号）、重みの順。

        数は下位バイトが先で、配列は 4 バイトの境界から始まる。
        """
        out = bytearray()

        def put(code, values):
            out.extend(b"\0" * (-len(out) % 4))
            values = [int(value) for value in (values.flatten().tolist() if isinstance(values, torch.Tensor) else values)]
            out.extend(struct.pack(f"<{len(values)}{code}", *values))

        first = self.layers[0]
        out.extend(b"KLM1")
        put("I", [len(self.layers), self.d, len(first["k"][0]), len(first["up"][0]), HEADS, CLASSES, MEMBERS, LENGTH, len(chars)])
        put("B", [self.enter_shift, self.leave_shift, self.gain_shift, self.classes[2]])
        for layer in self.layers:
            put("B", [layer[name][2] for name in ("q", "k", "v", "o", "up", "down")] + [layer["look"][1]])
            put("H", [layer["look"][0]])
        put("I", [ord(ch) for ch in chars])
        put("H", sorted(range(len(chars)), key=chars.__getitem__))
        put("b", self.embed), put("H", self.enter), put("H", self.leave), put("h", self.position)
        for layer in self.layers:
            for name in ("q", "k", "v", "o", "up", "down"):
                put("b", layer[name][0]), put("H", layer[name][1])
        put("h", self.gain), put("b", self.classes[0]), put("H", self.classes[1])
        path.write_bytes(out)
        return len(out)


def held(follow, tokens):
    """学習に使っていない部分での損失（ビット/字）。"""
    offsets = torch.linspace(0, HELD - LENGTH - 2, 1024).long()
    total = count = 0
    for part in offsets.split(64):
        batch = tokens[part[:, None] + torch.arange(LENGTH + 1)].to("cuda").long()
        value = follow(batch[:, :-1], batch[:, 1:])
        total += value.sum().item()
        count += value.numel()
    return -total / count / math.log(2)


def main(data, saved, output, listing):
    model, table = load(data, saved)
    chars = (data / "chars.txt").read_text(encoding="utf-8")
    path = data / "corpus.bin"
    head, tail = bytearray(1 << 21), bytearray(HELD * 2)
    with path.open("rb") as file:
        file.readinto(head)
        file.seek(path.stat().st_size - HELD * 2)
        file.readinto(tail)
    early = torch.frombuffer(head, dtype=torch.int16)
    tokens = torch.frombuffer(tail, dtype=torch.int16)
    folded = Folded(model)
    torch.manual_seed(1)
    packed = Packed(folded, folded.ranges(early[(torch.arange(64) * 16000)[:, None] + torch.arange(LENGTH)].to("cuda").long()))
    print(f"{output}: {packed.write(output, chars)} バイト")
    batch = tokens[(torch.arange(16) * 500_000)[:, None] + torch.arange(LENGTH)].to("cuda").long()
    lines = ["T\t" + " ".join(map(str, row)) + "\t" + " ".join(str(round(value * FINE)) for value in scores)
             for row, scores in zip(batch.tolist(), packed.follow(batch[:, :-1], batch[:, 1:]).tolist())]
    text = "今日は、𠮷野家でＡ定食を食べた。\n"
    lines.append("C\t" + " ".join(f"{ord(ch):x}" for ch in text) + "\t" + " ".join(str(table.get(ch, 1)) for ch in text))
    output.with_suffix(".check").write_text("\n".join(lines) + "\n", encoding="utf-8")
    sets = read(listing)
    for label, score in (("元のモデル", partial(follow, model)), ("整数の計算", packed.follow)):
        print(f"{label}: 損失 {held(score, tokens):.3f} ビット/字  " + "  ".join(
            f"{name} 正解 " + "・".join(map(str, counts(score, table, questions, WEIGHTS))) for name, questions in sets), flush=True)


if __name__ == "__main__":
    try:
        main(*map(Path, sys.argv[1:]))
    finally:
        torch.cuda.empty_cache()  # 確保したままの GPU のメモリがあると、終了に何分もかかる
