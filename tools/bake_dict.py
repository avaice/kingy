#!/usr/bin/env python3
# SKK の辞書（EUC-JP）から、カーネルが二分探索で引く dict.txt を作る
#   1行が「よみ<TAB>候補/候補/…」で、よみのバイト列（UTF-8）の順に並べる
#   送りがなのある語のよみは、SKK と同じく送りがなの子音で終わる（おくr → 送/贈）
#
#   tools/bake_dict.py SKK-JISYO.L build/dict.txt
import sys


# フォント（tools/bake_font.swift）にある字だけでできているか
def drawable(text):
    try:
        return all(c.isprintable() and len(c.encode("euc_jp")) <= 2 for c in text)
    except UnicodeEncodeError:
        return False


def main(source, target):
    entries = {}
    with open(source, encoding="euc_jp", errors="replace") as f:
        for line in f:
            reading, _, rest = line.rstrip("\n").partition(" /")
            if not rest or reading[0].isascii() or "#" in reading:
                continue  # かなで始まらない語（kai → χ）と、数を埋め込む語（だい# → 第#1）は引けない
            candidates = entries.setdefault(reading, [])
            for candidate in rest.split("/"):
                word = candidate.split(";")[0]  # ; の後ろは注釈
                if word and not word.startswith("(") and drawable(word) and word not in candidates:
                    candidates.append(word)

    with open(target, "wb") as f:
        for reading in sorted(entries, key=str.encode):
            if entries[reading]:
                f.write(f"{reading}\t{'/'.join(entries[reading])}\n".encode())


if __name__ == "__main__":
    main(*sys.argv[1:])
