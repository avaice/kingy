#!/bin/bash
# 言語モデルの計算の速さを測り、結果を確かめる
#   ./lmbench.sh <mac|x86_64|x86> <計測>     x86_64 と x86 は QEMU の中
#     kern   積和だけ（QEMU のみ）
#     check  計算が assets/ime/lm.check（tools/ime_lm_export.py の値）と同じか
#     type   一字ずつ打ったときの、打鍵ごとの先読みと、変換・次の候補・文節の伸縮の時間
set -e

cd "$(dirname "$0")"
where="${1:-}"
[ "$#" -gt 0 ] && shift

case "$where" in
    mac)
        if [ ! -f build/lm.bin ] || [ assets/ime/lm.bin -nt build/lm.bin ] || [ tools/bake_lm.py -nt build/lm.bin ]; then
            python3 -B tools/bake_lm.py assets/ime/lm.bin build/lm.bin
        fi
        (cd crates/lmbench && cargo build --release --quiet --no-default-features --features host --bin host)
        exec crates/lmbench/target/release/host "$@"
        ;;
    x86_64) out=build ;;
    x86) out=build/x86 ;;
    *) sed -n '2,6p' "$0" >&2; exit 1 ;;
esac

./dev.sh check --arch "$where" >/dev/null
(cd crates/sdk && cargo build --release --quiet)
(cd crates/lmbench && ../sdk/target/release/kingy-sdk build --arch "$where" --profile release --out "target/kingy/$where" >/dev/null)
exec python3 crates/lmbench/run.py "$where" "crates/lmbench/target/kingy/$where/lmbench.bin" "${1:-kern}" assets/ime/lm.check
