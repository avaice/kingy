#!/bin/bash
# HTML アプリ（webapps/）を Mac の窓で動かす
#   ./apprun.sh [名前] [apprun のオプション...]  名前がなければ一覧から選ぶ
#   ./apprun.sh check <名前> [apprun のオプション...]
set -e

cd "$(dirname "$0")"

check=
if [ "${1:-}" = "check" ]; then
    shift
    case "${1:-}" in
        ""|-*|*/*|.|..) echo "usage: ./apprun.sh check <名前> [apprun のオプション...]" >&2; exit 2 ;;
    esac
    check="$1"
    shift
    if [ ! -f "webapps/$check/test.json" ]; then
        echo "error: webapps/$check/test.json がありません" >&2
        exit 2
    fi
fi

tools/prepare_fonts.sh
bash tools/prepare_ime.sh

if ! log="$(cd crates/apprun && cargo build --profile fast 2>&1)"; then
    echo "$log" >&2
    exit 1
fi

if [ -n "$check" ]; then
    exec crates/apprun/target/fast/apprun "webapps/$check" --test "$@"
fi

name="$1"
if [ -z "$name" ]; then
    apps=()
    for manifest in webapps/*/app.json; do
        apps+=("$(basename "$(dirname "$manifest")")")
    done
    PS3="> "
    select name in "${apps[@]}"; do
        [ -n "$name" ] && break
    done
    [ -n "$name" ] || exit 1
else
    shift
fi

exec crates/apprun/target/fast/apprun "webapps/$name" --window --size 1024x700 --lang ja "$@"
