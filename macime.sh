#!/bin/bash
# Kingy の日本語入力を、macOS の入力メソッドとして作る
#   ./macime.sh <build|install|check>
#     build    build/KingyIME.app を作る
#     install  作って ~/Library/Input Methods に入れる
#     check    変換とキー操作を確かめる（macOS でなくてもよい）
set -e

cd "$(dirname "$0")"

build() {
    [ "$(uname)" = Darwin ] || { echo "macOS が必要です" >&2; exit 1; }
    local mac=crates/macime/mac app=build/KingyIME.app
    bash tools/prepare_ime.sh
    export MACOSX_DEPLOYMENT_TARGET=13.0
    (cd crates/macime && cargo build --release --locked --quiet)
    rm -rf "$app"
    mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
    swiftc -O -swift-version 5 -target "$(uname -m)-apple-macos$MACOSX_DEPLOYMENT_TARGET" -module-name KingyIME \
        -import-objc-header "$mac/engine.h" "$mac/main.swift" "$mac/InputController.swift" "$mac/CandidateWindow.swift" \
        crates/macime/target/release/libmacime.a -framework Cocoa -framework Carbon -framework InputMethodKit \
        -o "$app/Contents/MacOS/KingyIME"
    cp "$mac/Info.plist" "$app/Contents/"
    cp -R "$mac/ja.lproj" "$mac/en.lproj" build/sentdict.bin build/lm.bin build/ime-licenses.txt "$app/Contents/Resources/"
    swift "$mac/icon.swift" あ "$app/Contents/Resources/Japanese.tiff"
    swift "$mac/icon.swift" A "$app/Contents/Resources/Roman.tiff"
    codesign --force --sign - "$app"
}

case "${1:-}" in
    build) build ;;
    install)
        build
        target="$HOME/Library/Input Methods/KingyIME.app"
        mkdir -p "$(dirname "$target")"
        rm -rf "$target"
        cp -R build/KingyIME.app "$target"
        killall KingyIME 2>/dev/null || true # 次に使うとき、macOS が新しいものを起動する
        "$target/Contents/MacOS/KingyIME" --register
        ;;
    check)
        bash tools/prepare_ime.sh
        (cd crates/macime && cargo test --release --locked -- --include-ignored)
        ;;
    *) sed -n '2,6p' "$0" >&2; exit 1 ;;
esac
