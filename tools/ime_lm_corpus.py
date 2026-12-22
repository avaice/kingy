#!/usr/bin/env python3
"""言語モデルの学習に使う文章を、日本語版ウィキペディア（CC BY-SA 4.0）のダンプから取り出す。

  corpus.txt  句点のある段落だけ。1行が1段落で、記事の区切りは空行

  tools/ime_lm_corpus.py <ダンプを置くフォルダ> <corpus.txt>
"""
import bz2
from collections import deque
from concurrent.futures import ProcessPoolExecutor
import hashlib
import html
import os
from pathlib import Path
import re
import shutil
import sys
import unicodedata
import urllib.request
import xml.etree.ElementTree as ET

DATE = "20261201"
NAME = f"jawiki-{DATE}-pages-articles.xml.bz2"
URL = f"https://dumps.wikimedia.org/jawiki/{DATE}/{NAME}"
SHA1 = "28cc5993d268afe30587f019d213b17035b2d765"

COMMENT = re.compile(r"<!--.*?-->", re.S)
# 中身ごと捨てるタグ
HIDDEN = re.compile(
    r"<(ref|math|chem|gallery|timeline|score|syntaxhighlight|source|pre|code|nowiki|imagemap|graph|mapframe|hiero)\b"
    r"[^>]*?(?:/>|>.*?</\1\s*>)",
    re.S | re.I,
)
# テンプレート・リンク・表の、開く記号と閉じる記号。表の記号は行頭だけ
MARK = re.compile(r"\{\{|\}\}|\[\[|\]\]|^[ :]*\{\||^ *\|\}", re.M)
OPENS = {"}}": "{{", "]]": "[[", "|}": "{|"}
# 1 つ目の引数が本文になるテンプレート
FIRST = {
    "仮リンク", "読み仮名", "読み仮名 ruby不使用", "ルビ", "ruby", "nowrap", "nobr", "small", "smaller", "big", "large",
    "larger", "要出典範囲", "補助漢字フォント", "jis2004フォント", "jis90フォント", "cp932フォント", "拡張漢字", "ill2", "abbr",
}
# 2 つ目の引数が本文になるテンプレート
SECOND = {"lang", "color"}
NAMED = re.compile(r"\s*[^\s=][^=]*=")
NAMESPACE = re.compile(r"\s*(?:ファイル|画像|file|image|category|カテゴリ|media|メディア)\s*:", re.I)
INTERWIKI = re.compile(r"[a-z][a-z-]{1,11}:")
EXTERNAL = re.compile(r"\[(?:https?:|ftp:)?//[^\s\]]*(?:\s+([^\]]*))?\]")
ADDRESS = re.compile(r"(?:https?|ftp)://[!-~]+")
QUOTE = re.compile(r"'{2,}")
TAG = re.compile(r"</?[a-zA-Z][^<>]*>")
MAGIC = re.compile(r"__[A-Z]+__")
CONTROL = re.compile(r"[\x00-\x08\x0b-\x1f\x7f]")
EMPTY = re.compile(r"（[\s、,，;；:：・/／]*）|\([\s,;:/]*\)|「\s*」")
BEFORE = re.compile(r"[、,，]\s*）")
AFTER = re.compile(r"（\s*[、,，]\s*")
COMMAS = re.compile(r"、{2,}")
SPACE = re.compile(r"[\s\u00a0\u200b-\u200f\u2028\u2029\u2060\u3000\ufeff]+")
JAPANESE = re.compile(r"[ぁ-ゖァ-ヺー一-鿿々〆]")


def template(body):
    name, *arguments = body.split("|")
    name = name.strip().lower().replace("_", " ")
    index = 0 if name in FIRST else 1 if name in SECOND else None
    if index is None:
        return ""
    positional = [argument[2:] if argument.startswith("1=") else argument for argument in arguments
                  if argument.startswith("1=") or not NAMED.match(argument)]
    return positional[index].strip() if index < len(positional) else ""


def link(body):
    if NAMESPACE.match(body):
        return ""
    target, bar, label = body.lstrip(":").partition("|")
    if bar:
        return label
    if INTERWIKI.match(target):
        return ""
    page, _, section = target.partition("#")
    return page or section


def unwrap(text):
    """テンプレートと表を外し、リンクを表示される文字に置き換える。"""
    out = []    # 残す文字列
    stack = []  # 開いたままの記号と、そのときの out の長さ
    position = 0
    while True:
        match = MARK.search(text, position)
        if match is None:
            break
        out.append(text[position:match.start()])
        position = match.end()
        mark = match.group().lstrip(" :")
        if mark in ("{{", "[[", "{|"):
            stack.append((mark, len(out)))
            continue
        if mark == "|}" and stack and stack[-1][0] == "{{" and text.startswith("}", position):
            position -= 1  # テンプレートの最後の引数が空の「|}}」。「}}」として読み直す
            continue
        depth = next((depth for depth in range(len(stack) - 1, -1, -1) if stack[depth][0] == OPENS[mark]), None)
        if depth is None:
            continue  # 対応する開く記号がない
        start = stack[depth][1]
        del stack[depth:]
        body = "".join(out[start:])
        del out[start:]
        if mark == "}}":
            out.append(template(body))
        elif mark == "]]":
            out.append(link(body))
    out.append(text[position:])
    for mark, start in stack:
        if mark != "[[":  # 閉じていないテンプレートと表から後ろは捨てる
            del out[start:]
            break
    return "".join(out)


def clean(text):
    """記事のウィキテキストから、本文の段落を取り出す。"""
    text = HIDDEN.sub("", COMMENT.sub("", text))
    text = unwrap(text)
    text = EXTERNAL.sub(lambda match: match.group(1) or "", text)
    text = MAGIC.sub("", TAG.sub("", QUOTE.sub("", ADDRESS.sub("", text))))
    text = CONTROL.sub("", unicodedata.normalize("NFC", html.unescape(text)))
    text = COMMAS.sub("、", AFTER.sub("（", BEFORE.sub("）", EMPTY.sub("", text))))
    paragraphs = []
    for line in text.split("\n"):
        line = SPACE.sub(" ", line).strip()
        if not line or line[0] in "=*#:;|!{}" or line.startswith("----") or "。" not in line:
            continue
        if len(JAPANESE.findall(line)) * 4 < len(line):
            continue
        paragraphs.append(line)
    return paragraphs


def clean_all(texts):
    return [clean(text) for text in texts]


def fetch(folder):
    folder.mkdir(parents=True, exist_ok=True)
    source = folder / NAME
    if not source.is_file():
        part = folder / (NAME + ".part")
        with urllib.request.urlopen(URL, timeout=60) as stream, part.open("wb") as file:
            shutil.copyfileobj(stream, file, 1 << 20)
        part.replace(source)
    digest = hashlib.sha1()
    with source.open("rb") as file:
        while True:
            block = file.read(1 << 20)
            if not block:
                break
            digest.update(block)
    if digest.hexdigest() != SHA1:
        sys.exit(f"{source}: 固定した版と内容が違う")
    return source


def pages(stream):
    """ダンプから、記事（転送ページを除く）のウィキテキストを順に取り出す。"""
    events = ET.iterparse(stream, events=("start", "end"))
    _, root = next(events)
    space = root.tag[:root.tag.index("}") + 1]
    for event, element in events:
        if event == "end" and element.tag == space + "page":
            if element.findtext(space + "ns") == "0" and element.find(space + "redirect") is None:
                yield element.findtext(f"{space}revision/{space}text") or ""
            root.clear()


def batches(texts, size=1 << 20):
    batch, total = [], 0
    for text in texts:
        batch.append(text)
        total += len(text)
        if total >= size:
            yield batch
            batch, total = [], 0
    if batch:
        yield batch


def main(folder, output):
    source = fetch(folder)
    workers = max(1, (os.cpu_count() or 2) - 1)
    articles = paragraphs = characters = 0
    part = output.with_suffix(".part")
    with bz2.open(source, "rb") as stream, part.open("w", encoding="utf-8", newline="\n") as file, \
            ProcessPoolExecutor(workers) as pool:
        pending = deque()

        def write(limit):
            nonlocal articles, paragraphs, characters
            while len(pending) > limit:
                for article in pending.popleft().result():
                    if article:
                        file.write("\n".join(article) + "\n\n")
                        articles += 1
                        paragraphs += len(article)
                        characters += sum(map(len, article))

        for batch in batches(pages(stream)):
            pending.append(pool.submit(clean_all, batch))
            write(workers * 4)
        write(0)
    part.replace(output)
    print(f"{output}: 記事 {articles}、段落 {paragraphs}、{characters} 字")


if __name__ == "__main__":
    main(*map(Path, sys.argv[1:]))
