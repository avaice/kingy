#!/bin/bash
# 言語モデルと同じ形の計算（重みは乱数）の速さを測る
#   ./lmbench.sh <mac|x86_64|x86> <計測>     x86_64 と x86 は QEMU の中
#     kern               積和だけ（QEMU のみ）
#     step8 | step16     形ごとの、一文字読む時間（重みが 8・16 ビット）
#     type8 | type16 [形] 一字ずつ打ったときの、打鍵ごとの時間（形の既定は 4x320）
#     count <一覧> [字数] 打鍵ごとに読ませる文字数（mac のみ。一覧は build/ime-eval/ajimee.tsv など）
set -e

cd "$(dirname "$0")"
where="${1:-}"
[ "$#" -gt 0 ] && shift

case "$where" in
    mac)
        (cd crates/lmbench && cargo build --release --quiet --no-default-features --features host --bin host)
        exec crates/lmbench/target/release/host "$@"
        ;;
    x86_64) out=build ;;
    x86) out=build/x86 ;;
    *) sed -n '2,7p' "$0" >&2; exit 1 ;;
esac

./dev.sh check --arch "$where" >/dev/null
(cd crates/sdk && cargo build --release --quiet)
(cd crates/lmbench && ../sdk/target/release/kingy-sdk build --arch "$where" --profile release --out "target/kingy/$where" >/dev/null)
exec python3 crates/lmbench/run.py "$where" "crates/lmbench/target/kingy/$where/lmbench.bin" "$*"
