#!/bin/bash
# かな漢字変換の正解率を Mac で測る
#   ./imeeval.sh [--detail] [--words] [--paths <出力>] [--typing <出力>] [--model <lm.bin>]
#     --detail  誤りを1行ずつ出す（原因・読み・出力・正解・正解の経路の順位）
#     --words   辞書に全語彙がそのまま入っているかも確かめる
#     --paths   上位の経路を書き出す（tools/ime_lm_score.py が読む）
#     --typing  読みを一字ずつ打っていったときの上位の経路を書き出す
#     --model   上位の経路を言語モデルで並べ直したときの正解と、モデルが読む文字の数も出す（build/lm.bin）
set -e

cd "$(dirname "$0")"

mkdir -p build
if [ ! -f build/sentdict.bin ] || [ ! -f build/ime-licenses.txt ] || [ tools/bake_sentence_dict.py -nt build/sentdict.bin ] || [ tools/bake_dict.py -nt build/sentdict.bin ]; then
    python3 -B tools/bake_sentence_dict.py build/mozc-2b9916 build/sentdict.bin build/ime-licenses.txt
fi
if [ ! -f build/lm.bin ] || [ assets/ime/lm.bin -nt build/lm.bin ] || [ tools/bake_lm.py -nt build/lm.bin ]; then
    python3 -B tools/bake_lm.py assets/ime/lm.bin build/lm.bin
fi
if [ ! -f build/ime-eval/vocab.tsv ] || [ tools/ime_eval_data.py -nt build/ime-eval/vocab.tsv ] || [ tools/bake_sentence_dict.py -nt build/ime-eval/vocab.tsv ] || [ tools/bake_dict.py -nt build/ime-eval/vocab.tsv ]; then
    python3 -B tools/ime_eval_data.py build/mozc-2b9916 build/ime-eval
fi

if ! log="$(cd crates/imeeval && cargo build --release 2>&1)"; then
    echo "$log" >&2
    exit 1
fi

exec crates/imeeval/target/release/imeeval build/sentdict.bin build/ime-eval/vocab.tsv crates/imeeval/cases.tsv build/ime-eval/ajimee.tsv "$@"
