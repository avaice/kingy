#!/bin/bash
set -e

OBJCOPY="$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/host: //p')/bin/rust-objcopy"

cd "$(dirname "$0")"
mode=
arch=x86_64
profile=fast
app=
expects=()
while [ "$#" -gt 0 ]; do
    case "$1" in
        --arch) arch="${2:-}"; shift ;;
        --release) profile=release ;;
        --expect) expects+=(--expect "${2:-}"); shift ;;
        build|artifacts|ehci) mode="$1" ;;
        check)
            mode=check
            if [ -n "${2:-}" ] && [ "${2#-}" = "$2" ]; then
                app="$2"
                shift
            fi
            ;;
        *) echo "unknown option: $1" >&2; exit 1 ;;
    esac
    shift
done
out=build
kernel_target=x86_64-unknown-none
qemu=(qemu-system-x86_64)
stage2_options=()
case "$arch" in
    x86_64) ;;
    x86)
        out=build/x86
        kernel_target=i586-unknown-linux-musl
        qemu=(qemu-system-i386 -cpu pentium3)
        stage2_options=(-D KINGY_X86=1)
        ;;
    *) echo "usage: ./dev.sh [build|artifacts|ehci|check [アプリ名] [--expect 行]] [--arch x86|x86_64] [--release]" >&2; exit 1 ;;
esac
export KINGY_ARCH="$arch"
mkdir -p "$out"

# ./dev.sh check の秒数。CHECK_TIMEOUT: home: ready（アプリ名を付けたら、開く・test.json が通る）までの上限。
# CHECK_HOLD: 通ったあと、悪い行が出ないかを見続ける長さ
CHECK_TIMEOUT=60
CHECK_HOLD=5

# 同じ成果物への同時書き込みを防ぐ。終了時に OS がロックを解放する。
exec 9>"$out/.build.lock"
python3 -c 'import fcntl
try:
    fcntl.flock(9, fcntl.LOCK_EX | fcntl.LOCK_NB)
except BlockingIOError:
    raise SystemExit("このアーキテクチャは既にビルド中です")'

# フォント（KINGY_FONT=TTFのパス、KINGY_LATIN_FONT=半角用のTTFのパス）
FONT="${KINGY_FONT:-tools/fonts/NotoSansJP.ttf}"
LATIN="${KINGY_LATIN_FONT:-tools/fonts/NotoSansMono.ttf}"
for f in "$FONT" "$LATIN"; do
    if [ ! -f "$f" ]; then
        echo "error: $f がありません" >&2
        exit 1
    fi
done

# カーネルが読み込む公開鍵（ドライバの署名は、ドライバができてから prepare がする）
python3 tools/remote_update.py key

# 互いに関係のない部分は同時に作る。cargo の進み具合の表示は重なるので出さない
export CARGO_TERM_PROGRESS_WHEN=never
trap 'kill 0' INT
pids=

# アプリをビルドする
(
    (cd crates/sdk && cargo build --release --quiet)
    (cd apps && ../crates/sdk/target/release/kingy-sdk build --arch "$arch" --profile "$profile" --out "../$out" >/dev/null)
) &
pids="$pids $!"

# HTML アプリ（webapps/<名前>/）を 1 ファイルにまとめる
(
    (cd crates/package && cargo build --release --bin pack)
    for manifest in webapps/*/app.json; do
        [ -f "$manifest" ] || continue
        name="$(basename "$(dirname "$manifest")")"
        if [ -f "apps/$name/src/main.rs" ]; then
            echo "error: webapps/$name と apps/$name の名前がぶつかっています" >&2
            exit 1
        fi
        # 中身か pack が新しいときだけまとめ直す
        if [ ! -f "$out/$name" ] || [ -n "$(find -L "webapps/$name" crates/package/target/release/pack -newer "$out/$name" -print -quit)" ]; then
            crates/package/target/release/pack "webapps/$name" "$out/$name"
        fi
    done
) &
pids="$pids $!"

# ドライバをビルドする（あとの prepare が、カーネルの読み込む形にして署名する）
(cd drivers && cargo build --profile "$profile" --target "$kernel_target") &
pids="$pids $!"

# フォントを焼く
(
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
    mkdir -p build/fonts
    if [ "$(cat build/sans.src 2>/dev/null)" != "$FONT" ] || [ "$FONT" -nt build/fonts/sans.ttf ] || [ tools/balance_font.py -nt build/fonts/sans.ttf ]; then
        python3 tools/balance_font.py "$FONT" build/fonts/sans.ttf
        touch build/fonts/sans.ttf
        echo "$FONT" > build/sans.src
    fi
    cmp -s "$LATIN" build/fonts/mono.ttf || cp "$LATIN" build/fonts/mono.ttf
) &
pids="$pids $!"

# かな漢字変換の辞書を焼く（SKK-JISYO.L は、なければダウンロードする）
(
    if [ ! -f build/SKK-JISYO.L ]; then
        curl -fL -o build/SKK-JISYO.L.part https://raw.githubusercontent.com/skk-dev/dict/master/SKK-JISYO.L
        mv build/SKK-JISYO.L.part build/SKK-JISYO.L
    fi
    if [ ! -f build/dict.txt ] || [ tools/bake_dict.py -nt build/dict.txt ]; then
        python3 tools/bake_dict.py build/SKK-JISYO.L build/dict.txt
    fi
    if [ ! -f build/sentdict.bin ] || [ ! -f build/ime-licenses.txt ] || [ tools/bake_sentence_dict.py -nt build/sentdict.bin ] || [ tools/bake_dict.py -nt build/sentdict.bin ]; then
        python3 -B tools/bake_sentence_dict.py build/mozc-2b9916 build/sentdict.bin build/ime-licenses.txt
    fi
    if [ ! -f build/lm.bin ] || [ assets/ime/lm.bin -nt build/lm.bin ] || [ tools/bake_lm.py -nt build/lm.bin ]; then
        python3 -B tools/bake_lm.py assets/ime/lm.bin build/lm.bin
    fi
) &
pids="$pids $!"

# カーネルをビルドする。ビルドした時刻は --release のときだけ入れる（変わるとカーネルが作り直される）
stamp=()
if [ "$profile" = release ]; then
    stamp=(KINGY_BUILD="$(date +%y%m%d%H%M)")
fi
(
    (cd kernel && env "${stamp[@]}" KINGY_UPDATE_PUBLIC_KEY="$PWD/../$out/update-public.bin" cargo build --profile "$profile" --target "$kernel_target")
    "$OBJCOPY" -O binary kernel/target/$kernel_target/$profile/kernel $out/kernel.bin
) &
pids="$pids $!"

failed=
for pid in $pids; do
    wait "$pid" || failed=1
done
trap - INT
[ -z "$failed" ] || exit 1

KINGY_PROFILE="$profile" python3 tools/remote_update.py prepare

layout() { sed -n "s/^pub const $1: usize = \([0-9]*\);\$/\1/p" shared/remote_update.rs; }
BOOT_SECTORS=$(layout BOOT_SECTORS)
KERNEL_LBA=$(layout KERNEL_LBA)
KERNEL_SECTORS=$((BOOT_SECTORS - 1 - KERNEL_LBA)) # kernel を置ける大きさ
FAT_SECTORS=524288    # ユーザー領域（FAT32）のセクタ数（256MiB）

kernel_size=$(wc -c < $out/kernel.bin)
if [ "$kernel_size" -gt $((KERNEL_SECTORS * 512)) ]; then
    echo "error: $out/kernel.bin が ${kernel_size} バイトあり、ブート領域に入る $((KERNEL_SECTORS * 512)) バイトを超えています" >&2
    exit 1
fi

nasm -f bin -D KERNEL_LBA=$KERNEL_LBA -D BOOT_SECTORS=$BOOT_SECTORS -D FAT_SECTORS=$FAT_SECTORS bootloader/boot.asm -o $out/boot.bin

if [ "$mode" != "artifacts" ] && [ "$mode" != "build" ]; then
    # ゲストは 1400×1050 で起動し、QEMU で縦横比を維持して全画面表示する
    stage2_options+=(-D QEMU_WIDTH=1400 -D QEMU_HEIGHT=1050)
fi
stage2_options+=(-D KERNEL_LBA=$KERNEL_LBA -D BOOT_SECTORS=$BOOT_SECTORS)
nasm -f bin "${stage2_options[@]}" bootloader/stage2.asm -o $out/stage2.bin

if [ "$mode" = "artifacts" ]; then
    exit 0
fi

# ディスクがなければ、空のディスクを作ってユーザー領域を FAT32 にする。大きさが違えば、作り直してファイルを移す。
# すでにあれば、ユーザー領域のファイルは残す（消すには $out/disk.img を削除する）
disk="$out/disk.img"
if [ "$mode" = "check" ]; then
    # check は毎回まっさらなディスクで動かす（ユーザー領域のファイルや設定に左右されない）
    disk="$out/check.img"
    rm -f "$disk"
fi
if [ -f "$disk" ] && lsof -t "$disk" >/dev/null 2>&1; then
    echo "error: $disk は使用中です。QEMU を終了してからビルドしてください" >&2
    exit 1
fi
# FAT 更新に失敗しても既存イメージはそのまま残す。
image=$(mktemp "$out/disk.img.XXXXXXXX")
files=$(mktemp -d)
trap 'rm -rf "$image" "$files"' EXIT
# できればクローンで複製する（APFS・Btrfs など）
if [ -f "$disk" ]; then
    if [ "$(uname)" = Darwin ]; then
        cp -c "$disk" "$image" 2>/dev/null || cp "$disk" "$image"
    else
        cp --reflink=auto --sparse=always "$disk" "$image"
    fi
fi
fat="$image@@$((BOOT_SECTORS * 512))"
disk_size=$(((BOOT_SECTORS + FAT_SECTORS) * 512))
if [ "$(wc -c < "$image")" -ne $disk_size ]; then
    if [ -f "$disk" ]; then
        # UTF-8 でないと、mtools が名前を壊す
        old_fat="$image@@$(($(od -An -t u4 -j 470 -N 4 "$image") * 512))" # 位置は MBR のパーティション2から
        LC_ALL=en_US.UTF-8 mcopy -s -m -i "$old_fat" '::*' "$files/"
    fi
    : > "$image"
    dd if=/dev/zero of=$image bs=512 count=0 seek=$((BOOT_SECTORS + FAT_SECTORS)) 2>/dev/null
    mformat -i "$fat" -F -T $FAT_SECTORS -H $BOOT_SECTORS -c 1 -v KINGY ::
    if [ -f "$disk" ]; then
        (shopt -s dotglob && LC_ALL=en_US.UTF-8 mcopy -s -m -i "$fat" "$files"/* ::/)
    else
        mmd -i "$fat" ::/apps
    fi
fi

# ブート領域を書き換える
python3 - "$BOOT_SECTORS" "$image" <<'PYBOOT'
import os
import sys

sectors = int(sys.argv[1])
with open(sys.argv[2], "r+b") as image:
    marker_offset = (sectors - 1) * 512
    image.seek(marker_offset)
    marker = image.read(24)
    if not marker.startswith(b"KNGYUP1!"):
        marker = b"KNGYUP1!" + os.urandom(16)
    image.seek(0)
    image.write(bytes(sectors * 512))
    image.seek(marker_offset)
    image.write(marker)
PYBOOT
dd if=$out/boot.bin of=$image bs=512 seek=0 conv=notrunc 2>/dev/null   # LBA 0
dd if=$out/stage2.bin of=$image bs=512 seek=1 conv=notrunc 2>/dev/null # LBA 1~
dd if=$out/kernel.bin of=$image bs=512 seek=$KERNEL_LBA conv=notrunc 2>/dev/null

python3 tools/remote_update.py install-area "$fat"

mv "$image" "$disk"
trap - EXIT
rm -rf "$files"
exec 9>&-

if [ "$mode" = "build" ]; then  # ./dev.sh build ならイメージを作るだけ
    exit 0
fi

# ./dev.sh check [アプリ名]: QEMU を画面なしで起動し、COM1 に出るログで合否を決める（tools/check.py）
if [ "$mode" = "check" ]; then
    check=(--timeout "$CHECK_TIMEOUT" --hold "$CHECK_HOLD")
    autorun=()
    argument=
    if [ -n "$app" ]; then
        check+=(--app "$app")
        # HTML アプリに test.json があれば、tests/<名前>/ に置いて、--test で開く（webview の test.rs が流す）
        if [ -f "webapps/$app/test.json" ]; then
            fat="$disk@@$((BOOT_SECTORS * 512))"
            mmd -i "$fat" ::/tests "::/tests/$app"
            mcopy -i "$fat" "webapps/$app/test.json" "::/tests/$app/"
            if [ -d "webapps/$app/test" ]; then
                mcopy -s -i "$fat" "webapps/$app/test" "::/tests/$app/"
            fi
            argument=" --test"
            check+=(--test)
        fi
        autorun=(-fw_cfg "name=opt/kingy/autorun,string=$app$argument")
    fi
    result=0
    python3 tools/check.py "${check[@]}" "${expects[@]}" -- "${qemu[@]}" \
        -m 512M \
        -device qemu-xhci,id=usb \
        -drive if=none,id=usbstick,file="$disk",format=raw \
        -device usb-storage,bus=usb.0,drive=usbstick,bootindex=0 \
        -netdev user,id=net0 -device e1000,netdev=net0 \
        -audiodev none,id=snd -device intel-hda -device hda-output,audiodev=snd \
        -vga none -device VGA,vgamem_mb=128 \
        -display none -monitor none -rtc base=2026-01-01T00:00:00 \
        -fw_cfg name=opt/kingy/serial,string=1 "${autorun[@]}" || result=$?
    # test.json で撮った画面を取り出す
    if [ -n "$argument" ]; then
        rm -rf "$out/check/$app"
        mkdir -p "$out/check/$app"
        if mcopy -n -i "$fat" "::/tests/$app/out/*" "$out/check/$app/" 2>/dev/null; then
            echo "画面: $out/check/$app/"
        fi
    fi
    exit $result
fi

# ./dev.sh ehci なら、USB 2.0（EHCI）につないで起動する
usb_host=qemu-xhci
if [ "$mode" = "ehci" ]; then
    usb_host=usb-ehci
fi

# Cocoa の全画面表示でゲストの縦横比を維持する
fullscreen_helper="$PWD/build/qemu_fullscreen.dylib"
if [ ! -f "$fullscreen_helper" ] || [ tools/qemu_fullscreen.m -nt "$fullscreen_helper" ]; then
    clang -fobjc-arc -dynamiclib -framework Cocoa tools/qemu_fullscreen.m -o "$fullscreen_helper"
fi

# USBメモリとして挿した状態で起動する
DYLD_INSERT_LIBRARIES="$fullscreen_helper${DYLD_INSERT_LIBRARIES:+:$DYLD_INSERT_LIBRARIES}" "${qemu[@]}" \
    -m 512M \
    -device $usb_host,id=usb \
    -drive if=none,id=usbstick,file=$out/disk.img,format=raw \
    -device usb-storage,bus=usb.0,drive=usbstick,bootindex=0 \
    -netdev user,id=net0 -device e1000,netdev=net0 \
    -audiodev coreaudio,id=snd -device intel-hda -device hda-output,audiodev=snd \
    -vga none -device VGA,vgamem_mb=128 \
    -display cocoa,full-screen=on,zoom-to-fit=on -monitor stdio
