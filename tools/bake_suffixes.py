#!/usr/bin/env python3
"""Public Suffix List から apps/webview/src/suffixes.txt を作る

  python3 tools/bake_suffixes.py [public_suffix_list.dat]  ファイルがなければ取ってくる
"""
import sys
import urllib.request
from pathlib import Path

URL = "https://publicsuffix.org/list/public_suffix_list.dat"
OUT = Path(__file__).resolve().parent.parent / "apps/webview/src/suffixes.txt"


def ascii_rule(rule):
    labels = rule.lower().split(".")
    return ".".join(label if label.isascii() else "xn--" + label.encode("punycode").decode() for label in labels)


if len(sys.argv) > 1:
    text = Path(sys.argv[1]).read_text(encoding="utf-8")
else:
    text = urllib.request.urlopen(URL).read().decode("utf-8")
if "===END PRIVATE DOMAINS===" not in text:
    sys.exit("error: Public Suffix List ではありません")
lines = [line.split()[0] for line in text.splitlines() if line.strip() and not line.startswith("//")]
rules = sorted({ascii_rule(line) for line in lines})
notice = text.splitlines()[:3]  # ライセンス
# 最初の空行より後を、バイト順に並べて二分探索する
OUT.write_text("\n".join(notice + [f"// {URL}", "", *rules]), encoding="ascii")
print(f"{len(rules)} rules")
