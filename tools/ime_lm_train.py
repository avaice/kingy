#!/usr/bin/env python3
"""文字単位の言語モデルを学習する（PyTorch と、16 ビット小数で計算できる GPU が要る）。

  model.pt  学習したモデル。途中のものがあれば、続きから学習する
  log.txt   学習の経過

  tools/ime_lm_train.py <chars.txt と corpus.bin のフォルダ> <出力のフォルダ> <層の数>x<次元> <学習する文字数（百万）>
"""
import math
from pathlib import Path
import sys
import time

import torch
import torch.nn as nn
import torch.nn.functional as F

SIZE = 8192    # 文字の種類（ime_lm_data.py と同じ）
CLASSES = 64   # 出力は「文字の組 → 組の中の文字」の二段。組は、番号の順に MEMBERS 個ずつ
MEMBERS = SIZE // CLASSES
HEADS = 8
LENGTH = 128   # 一度に読ませる文字数
BATCH = 256
HELD = 1 << 23  # 末尾のこの文字数は学習に使わず、損失を確かめるのに使う
PEAK = 1e-3    # 学習率の最大


class Block(nn.Module):
    def __init__(self, d, kv, hidden):
        super().__init__()
        self.norm1 = nn.RMSNorm(d)
        self.q = nn.Linear(d, d, bias=False)
        self.k = nn.Linear(d, kv, bias=False)
        self.v = nn.Linear(d, kv, bias=False)
        self.o = nn.Linear(d, d, bias=False)
        self.norm2 = nn.RMSNorm(d)
        self.up = nn.Linear(d, hidden, bias=False)
        self.down = nn.Linear(hidden, d, bias=False)

    def forward(self, x):
        b, t, d = x.shape
        width = d // HEADS
        n = self.norm1(x)
        q = self.q(n).view(b, t, HEADS, width).transpose(1, 2)
        # 過去の文字ごとに覚える k と v は、q より組が少ない。となり合う q が同じ組を使う
        k = self.k(n).view(b, t, -1, width).transpose(1, 2)
        v = self.v(n).view(b, t, -1, width).transpose(1, 2)
        share = HEADS // k.shape[1]
        mixed = F.scaled_dot_product_attention(q, k.repeat_interleave(share, 1), v.repeat_interleave(share, 1), is_causal=True)
        x = x + self.o(mixed.transpose(1, 2).reshape(b, t, d))
        return x + self.down(F.relu(self.up(self.norm2(x))))


class Model(nn.Module):
    def __init__(self, layers, d):
        super().__init__()
        self.embed = nn.Embedding(SIZE, d)
        self.position = nn.Embedding(LENGTH, d)
        self.blocks = nn.ModuleList(Block(d, d // 2, 2 * d) for _ in range(layers))
        self.norm = nn.RMSNorm(d)
        self.classes = nn.Linear(d, CLASSES, bias=False)
        for module in self.modules():
            if isinstance(module, (nn.Linear, nn.Embedding)):
                nn.init.normal_(module.weight, std=0.02)
        for block in self.blocks:
            for linear in (block.o, block.down):
                nn.init.normal_(linear.weight, std=0.02 / math.sqrt(2 * layers))

    def forward(self, tokens, targets):
        """tokens の各文字の次に targets が来る確からしさの、対数の平均（符号は逆）。"""
        x = self.embed(tokens) + self.position(torch.arange(tokens.shape[1], device=tokens.device))
        for block in self.blocks:
            x = block(x)
        x = self.norm(x).flatten(0, 1)
        targets = targets.flatten()
        group = targets // MEMBERS
        # 組の中の文字は、入力と同じ表で選ぶ
        members = (x @ self.embed.weight.t()).view(-1, CLASSES, MEMBERS)[torch.arange(len(group), device=group.device), group]
        return F.cross_entropy(self.classes(x).float(), group) + F.cross_entropy(members.float(), targets % MEMBERS)


def rate(step, steps):
    warm = min(1000, steps // 10)
    if step < warm:
        return PEAK * (step + 1) / warm
    return PEAK * (0.05 + 0.95 * 0.5 * (1 + math.cos(math.pi * (step - warm) / max(1, steps - warm))))


def main(data, output, shape, millions):
    layers, d = map(int, shape.split("x"))
    steps = int(float(millions) * 1e6) // (BATCH * LENGTH)
    device = torch.device("cuda")
    path = data / "corpus.bin"
    raw = bytearray(path.stat().st_size)
    with path.open("rb") as file:
        file.readinto(raw)
    tokens = torch.frombuffer(raw, dtype=torch.int16)
    train = len(tokens) - HELD
    span = torch.arange(LENGTH + 1)
    generator = torch.Generator()

    def windows(offsets):
        return tokens[offsets[:, None] + span].to(device).long()

    torch.manual_seed(1)
    model = Model(layers, d).to(device)

    def decays(name, parameter):  # 行列だけを小さく保つ
        return parameter.ndim == 2 and not name.startswith(("embed", "position"))

    optimizer = torch.optim.AdamW([
        {"params": [parameter for name, parameter in model.named_parameters() if decays(name, parameter)], "weight_decay": 0.05},
        {"params": [parameter for name, parameter in model.named_parameters() if not decays(name, parameter)], "weight_decay": 0.0},
    ], lr=PEAK, betas=(0.9, 0.98))
    scaler = torch.amp.GradScaler("cuda")
    step = 0
    output.mkdir(parents=True, exist_ok=True)
    saved = output / "model.pt"
    if saved.is_file():
        state = torch.load(saved, map_location=device)
        if (state["shape"], state["steps"]) != (shape, steps):
            sys.exit(f"{saved}: 別の条件（{state['shape']}、{state['steps']} ステップ）で学習したもの")
        model.load_state_dict(state["model"])
        optimizer.load_state_dict(state["optimizer"])
        scaler.load_state_dict(state["scaler"])
        step = state["step"]

    def save():
        part = output / "model.part"
        torch.save({"shape": shape, "steps": steps, "step": step, "model": model.state_dict(),
                    "optimizer": optimizer.state_dict(), "scaler": scaler.state_dict()}, part)
        part.replace(saved)

    @torch.no_grad()
    def held():
        offsets = train + torch.linspace(0, HELD - LENGTH - 2, 16 * BATCH).long()
        total = 0.0
        for part in offsets.split(BATCH):
            batch = windows(part)
            with torch.autocast("cuda", dtype=torch.float16):
                total += model(batch[:, :-1], batch[:, 1:]).item()
        return total / 16 / math.log(2)

    def say(text):
        print(text, flush=True)
        with (output / "log.txt").open("a", encoding="utf-8") as file:
            file.write(text + "\n")

    count = sum(parameter.numel() for parameter in model.parameters())
    say(f"{shape}: 重み {count / 1e6:.2f}M 個、{steps} ステップ（{step} から）")
    running = torch.zeros((), device=device)
    since, start = step, time.perf_counter()
    while step < steps:
        generator.manual_seed(step)
        batch = windows(torch.randint(0, train - LENGTH - 1, (BATCH,), generator=generator))
        for group in optimizer.param_groups:
            group["lr"] = rate(step, steps)
        with torch.autocast("cuda", dtype=torch.float16):
            loss = model(batch[:, :-1], batch[:, 1:])
        optimizer.zero_grad(set_to_none=True)
        scaler.scale(loss).backward()
        scaler.unscale_(optimizer)
        nn.utils.clip_grad_norm_(model.parameters(), 1.0)
        scaler.step(optimizer)
        scaler.update()
        running += loss.detach()
        step += 1
        if step % 200 == 0 or step == steps:
            mean = running.item() / (step - since) / math.log(2)
            if not math.isfinite(mean):
                sys.exit(f"{step}: 損失が数でなくなった")
            speed = (step - since) * BATCH * LENGTH / (time.perf_counter() - start)
            text = f"{step}  学習 {mean:.3f}"
            if step % 2000 == 0 or step == steps:
                text += f"  確認 {held():.3f}"
                save()
            say(text + f" ビット/字  毎秒 {speed / 1e3:.0f} 千字")
            running.zero_()
            since, start = step, time.perf_counter()


if __name__ == "__main__":
    try:
        main(Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[3], sys.argv[4])
    finally:
        torch.cuda.empty_cache()  # 確保したままの GPU のメモリがあると、終了に何分もかかる
