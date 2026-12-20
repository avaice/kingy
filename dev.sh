#!/bin/bash
set -e

OBJCOPY="$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/host: //p')/bin/rust-objcopy"

cd "$(dirname "$0")"
mode=
arch=x86_64
profile=fast
while [ "$#" -gt 0 ]; do
    case "$1" in
        --arch) arch="${2:-}"; shift ;;
        --release) profile=release ;;
        build|artifacts|ehci) mode="$1" ;;
        *) echo "unknown option: $1" >&2; exit 1 ;;
    esac
    shift
done
out=build
app_target=x86_64-unknown-linux-musl
kernel_target=x86_64-unknown-none
qemu=(qemu-system-x86_64)
stage2_options=()
case "$arch" in
    x86_64) ;;
    x86)
        out=build/x86
        app_target=i586-unknown-linux-musl
        kernel_target=$app_target
        qemu=(qemu-system-i386 -cpu pentium3)
        stage2_options=(-D KINGY_X86=1)
        ;;
    *) echo "usage: ./dev.sh [build|artifacts|ehci] [--arch x86|x86_64] [--release]" >&2; exit 1 ;;
esac
export KINGY_ARCH="$arch"
mkdir -p "$out"

# 同じ成果物への同時書き込みを防ぐ。終了時に OS がロックを解放する。
exec 9>"$out/.build.lock"
python3 -c 'import fcntl
try:
    fcntl.flock(9, fcntl.LOCK_EX | fcntl.LOCK_NB)
except BlockingIOError:
    raise SystemExit("このアーキテクチャは既にビルド中です")'

# アプリをビルドする
(cd apps && cargo build --profile "$profile" --target "$app_target")
for main in apps/*/src/main.rs; do
    name="$(basename "$(dirname "$(dirname "$main")")")"
    "$OBJCOPY" -O binary "apps/target/$app_target/$profile/$name" "$out/$name.bin"
done

# HTML アプリ（webapps/<名前>/）を 1 ファイルにまとめる
(cd crates/package && cargo build --release --bin pack)
for manifest in webapps/*/app.json; do
    [ -f "$manifest" ] || continue
    name="$(basename "$(dirname "$manifest")")"
    if [ -f "apps/$name/src/main.rs" ]; then
        echo "error: webapps/$name と apps/$name の名前がぶつかっています" >&2
        exit 1
    fi
    crates/package/target/release/pack "webapps/$name" "$out/$name"
done

# ドライバをビルドする（次の prepare が、カーネルの読み込む形にして署名する）
(cd drivers && cargo build --release --target "$kernel_target")
python3 tools/remote_update.py prepare

# フォントを焼く（KINGY_FONT=TTFのパス、KINGY_LATIN_FONT=半角用のTTFのパス）
FONT="${KINGY_FONT:-tools/fonts/NotoSansJP.ttf}"
LATIN="${KINGY_LATIN_FONT:-tools/fonts/NotoSansMono.ttf}"
for f in "$FONT" "$LATIN"; do
    if [ ! -f "$f" ]; then
        echo "error: $f がありません" >&2
        exit 1
    fi
done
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
cmp -s "$FONT" build/fonts/sans.ttf || cp "$FONT" build/fonts/sans.ttf
cmp -s "$LATIN" build/fonts/mono.ttf || cp "$LATIN" build/fonts/mono.ttf

# かな漢字変換の辞書を焼く（SKK-JISYO.L は、なければダウンロードする）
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

(cd kernel && KINGY_BUILD="$(date +%y%m%d%H%M)" KINGY_UPDATE_PUBLIC_KEY="$PWD/../$out/update-public.bin" cargo build --release --target "$kernel_target")
"$OBJCOPY" -O binary kernel/target/$kernel_target/release/kernel $out/kernel.bin

KERNEL_SECTORS=$(sed -n 's/^pub const KERNEL_SECTORS: usize = \([0-9]*\);$/\1/p' shared/remote_update.rs)
BOOT_SECTORS=2048     # ブート領域（MBR・stage2・kernel）のセクタ数（1MiB）
FAT_SECTORS=524288    # ユーザー領域（FAT32）のセクタ数（256MiB）

kernel_size=$(wc -c < $out/kernel.bin)
if [ "$kernel_size" -gt $((KERNEL_SECTORS * 512)) ]; then
    echo "error: $out/kernel.bin が ${kernel_size} バイトあり、boot.asm が読み込める $((KERNEL_SECTORS * 512)) バイトを超えています" >&2
    exit 1
fi

nasm -f bin -D KERNEL_SECTORS=$KERNEL_SECTORS -D BOOT_SECTORS=$BOOT_SECTORS -D FAT_SECTORS=$FAT_SECTORS bootloader/boot.asm -o $out/boot.bin

if [ "$mode" != "artifacts" ] && [ "$mode" != "build" ]; then
    # ゲストは 1400×1050 で起動し、QEMU で縦横比を維持して全画面表示する
    stage2_options+=(-D QEMU_WIDTH=1400 -D QEMU_HEIGHT=1050)
fi
nasm -f bin "${stage2_options[@]}" bootloader/stage2.asm -o $out/stage2.bin

if [ "$mode" = "artifacts" ]; then
    exit 0
fi

# ディスクがなければ、空のディスクを作ってユーザー領域を FAT32 にする。大きさが違えば、作り直してファイルを移す。
# すでにあれば、ユーザー領域のファイルは残す（消すには $out/disk.img を削除する）
disk="$out/disk.img"
if [ -f "$disk" ] && lsof -t "$disk" >/dev/null 2>&1; then
    echo "error: $disk は使用中です。QEMU を終了してからビルドしてください" >&2
    exit 1
fi
# FAT 更新に失敗しても既存イメージはそのまま残す。
image=$(mktemp "$out/disk.img.XXXXXXXX")
files=$(mktemp -d)
trap 'rm -rf "$image" "$files"' EXIT
if [ -f "$disk" ]; then
    cp "$disk" "$image"
fi
fat="$image@@$((BOOT_SECTORS * 512))"
disk_size=$(((BOOT_SECTORS + FAT_SECTORS) * 512))
if [ "$(wc -c < "$image")" -ne $disk_size ]; then
    if [ -f "$disk" ]; then
        # UTF-8 でないと、mtools が名前を壊す
        LC_ALL=en_US.UTF-8 mcopy -s -m -i "$fat" '::*' "$files/"
    fi
    dd if=/dev/zero of=$image bs=512 count=$((BOOT_SECTORS + FAT_SECTORS)) 2>/dev/null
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
dd if=$out/stage2.bin of=$image bs=512 seek=1 conv=notrunc 2>/dev/null # LBA 1~3
dd if=$out/kernel.bin of=$image bs=512 seek=4 conv=notrunc 2>/dev/null # LBA 4~

python3 tools/remote_update.py install-area "$fat"

mv "$image" "$disk"
trap - EXIT
rm -rf "$files"
exec 9>&-

if [ "$mode" = "build" ]; then  # ./dev.sh build ならイメージを作るだけ
    exit 0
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
