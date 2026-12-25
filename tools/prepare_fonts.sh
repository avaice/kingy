#!/bin/bash
# build/ にフォントを用意する（dev.sh と apprun.sh が使う）
#   KINGY_FONT=TTFのパス、KINGY_LATIN_FONT=半角用のTTFのパス
set -e

cd "$(dirname "$0")/.."
FONT="${KINGY_FONT:-tools/fonts/NotoSansJP.ttf}"
LATIN="${KINGY_LATIN_FONT:-tools/fonts/NotoSansMono.ttf}"
for f in "$FONT" "$LATIN"; do
    if [ ! -f "$f" ]; then
        echo "error: $f がありません" >&2
        exit 1
    fi
done
mkdir -p build/fonts

# カーネルが描く字。18 は 150% に拡大したとき用（2倍にして 36 にする）
# 既定のフォントは焼いたもの（assets/fonts/）を使う。フォントを指定したときだけ焼く（macOS のみ）
if [ -z "${KINGY_FONT:-}${KINGY_LATIN_FONT:-}" ]; then
    for n in 16 18 24; do
        cmp -s assets/fonts/font$n.bin build/font$n.bin || cp assets/fonts/font$n.bin build/font$n.bin
    done
    rm -f build/font.src
elif [ "$(cat build/font.src 2>/dev/null)" != "$FONT $LATIN" ] || [ "$FONT" -nt build/font18.bin ] || [ "$LATIN" -nt build/font18.bin ] || [ tools/bake_font.swift -nt build/font18.bin ]; then
    swiftc -O tools/bake_font.swift -o build/bake_font
    build/bake_font build 16,18,24 "$FONT" "$LATIN"
    echo "$FONT $LATIN" > build/font.src
fi

# ブラウザ用のフォント
if [ "$(cat build/sans.src 2>/dev/null)" != "$FONT" ] || [ "$FONT" -nt build/fonts/sans.ttf ] || [ tools/balance_font.py -nt build/fonts/sans.ttf ]; then
    python3 tools/balance_font.py "$FONT" build/fonts/sans.ttf
    touch build/fonts/sans.ttf
    echo "$FONT" > build/sans.src
fi
cmp -s "$LATIN" build/fonts/mono.ttf || cp "$LATIN" build/fonts/mono.ttf

# 絵文字と記号のフォントと、入れるフォントのライセンス
for name in emoji.ttf symbols.ttf LICENSE-Twemoji.txt OFL-NotoSansSymbols2.txt OFL-NotoSansJP.txt OFL-NotoSansMono.txt; do
    cmp -s i3engine/fonts/$name build/fonts/$name || cp i3engine/fonts/$name build/fonts/$name
done
