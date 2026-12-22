#!/bin/bash
# AI の設定（system/config/ai.ini）を build/disk.img に書き込む
#   KINGY_AI_ENDPOINT / KINGY_AI_MODEL / KINGY_AI_API_KEY  なければ聞く
#   KINGY_AI_API  claude なら Claude の API（なければ OpenAI 互換）
#   KINGY_AI_EFFORT  推論の強さ（low など。なければ送らない）
#   KINGY_AI_GATEWAY_ONLY  Vercel AI Gateway のプロバイダ（対話時は聞く。空なら送らない）
#   KINGY_AI_PROMPT_FILE  AI への指示のファイル（なければ今のまま）
set -e

cd "$(dirname "$0")"

if [ ! -f build/disk.img ]; then
    echo "error: build/disk.img がありません（./dev.sh build で作る）" >&2
    exit 1
fi
if pgrep -qf qemu-system; then
    echo "error: QEMU が動いています。終了してから実行してください" >&2
    exit 1
fi

endpoint="${KINGY_AI_ENDPOINT:-}"
model="${KINGY_AI_MODEL:-}"
api_key="${KINGY_AI_API_KEY-}"
[ -n "$endpoint" ] || read -r -p "endpoint (https://api.openai.com/v1): " endpoint
[ -n "$model" ] || read -r -p "model: " model
if [ -z "${KINGY_AI_API_KEY+x}" ]; then
    read -r -s -p "api_key (なければ空): " api_key
    echo
fi
if [ -z "$endpoint" ] || [ -z "$model" ]; then
    echo "error: endpoint と model は必須です" >&2
    exit 1
fi
gateway_only="${KINGY_AI_GATEWAY_ONLY:-}"
case "$endpoint" in
    https://ai-gateway.vercel.sh|https://ai-gateway.vercel.sh/*|https://ai-gateway.vercel.sh:*)
        if [ -z "${KINGY_AI_GATEWAY_ONLY+x}" ] && [ -t 0 ]; then
            read -r -p "gateway_only (例: bedrock、指定しない場合は空): " gateway_only
        fi
        ;;
esac

tmpdir="$(mktemp -d "${TMPDIR:-/tmp}/kingy-ai.XXXXXXXX")"
trap 'rm -rf "$tmpdir"' EXIT
printf 'api=%s\nendpoint=%s\napi_key=%s\nmodel=%s\neffort=%s\ngateway_only=%s\n' \
    "${KINGY_AI_API:-openai}" "$endpoint" "$api_key" "$model" "${KINGY_AI_EFFORT:-}" "$gateway_only" > "$tmpdir/ai.ini"
files=("$tmpdir/ai.ini")
if [ -n "${KINGY_AI_PROMPT_FILE:-}" ]; then
    cp "$KINGY_AI_PROMPT_FILE" "$tmpdir/ai_prompt.txt"
    files+=("$tmpdir/ai_prompt.txt")
fi

fat="build/disk.img@@$(($(od -An -t u4 -j 470 -N 4 build/disk.img) * 512))" # 位置は MBR のパーティション2から
mmd -D s -i "$fat" ::/system ::/system/config 2>/dev/null || true
mcopy -o -i "$fat" "${files[@]}" ::/system/config/
echo "書き込みました"
