#!/bin/bash
# HTML アプリ（webapps/）を Mac の窓で動かす
#   ./apprun.sh [名前] [apprun のオプション...]  名前がなければ一覧から選ぶ
set -e

cd "$(dirname "$0")"

if ! log="$(cd crates/apprun && cargo build --profile fast 2>&1)"; then
    echo "$log" >&2
    exit 1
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
