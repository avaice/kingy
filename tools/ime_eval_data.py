#!/usr/bin/env python3
"""かな漢字変換の評価データを用意する。

  ajimee.tsv  AJIMEE-Bench（CC BY-SA 3.0）。1行が「読み<TAB>文脈<TAB>正解<TAB>正解…」
  vocab.tsv   Mozc の辞書のうちフォントにある字だけの語。1行が「読み<TAB>表記」

  tools/ime_eval_data.py build/mozc-2b9916 build/ime-eval
"""
import hashlib
import json
from pathlib import Path
import shutil
import sys
import urllib.request

from bake_sentence_dict import fetch, words

REVISION = "401666cd56d1a570c2021798b64b6da4396bfd45"
URL = f"https://raw.githubusercontent.com/azooKey/AJIMEE-Bench/{REVISION}/JWTD_v2/v1/evaluation_items.json"
SHA256 = "e9eb668fd6aa14b1e26436f429b5550108af0a1dfd443b8cea0bcb3ab3028fca"
HIRAGANA = str.maketrans({chr(c): chr(c - 0x60) for c in range(ord("ァ"), ord("ヶ") + 1)})


def main(mozc, output):
    output.mkdir(parents=True, exist_ok=True)
    source = output / "ajimee.json"
    if not source.is_file():
        part = source.with_suffix(".part")
        with urllib.request.urlopen(URL, timeout=60) as stream, part.open("wb") as file:
            shutil.copyfileobj(stream, file)
        part.replace(source)
    data = source.read_bytes()
    if hashlib.sha256(data).hexdigest() != SHA256:
        sys.exit(f"{source}: 固定した版と内容が違う")
    with (output / "ajimee.tsv").open("w", encoding="utf-8") as file:
        for item in json.loads(data):
            fields = [item["input"].translate(HIRAGANA), item["context_text"], *item["expected_output"]]
            file.write("\t".join(fields) + "\n")

    fetch(mozc)
    pairs = sorted({(reading, surface) for reading, surface, *_ in words(mozc)})
    part = output / "vocab.part"
    with part.open("wb") as file:
        for reading, surface in pairs:
            file.write(reading + b"\t" + surface + b"\n")
    part.replace(output / "vocab.tsv")


if __name__ == "__main__":
    main(*map(Path, sys.argv[1:]))
