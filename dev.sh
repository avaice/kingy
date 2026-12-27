#!/bin/bash
set -e

OBJCOPY="$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/host: //p')/bin/rust-objcopy"

cd "$(dirname "$0")"
mode=
arch=x86_64
profile=fast
check_apps=()
check_all=
expects=()
uefi=
ahci=
nvme=
no_pit=
arat=
gpt=
installer=
cores=1
dual=
replace=
while [ "$#" -gt 0 ]; do
    case "$1" in
        --arch) arch="${2:-}"; shift ;;
        --release) profile=release ;;
        --expect) expects+=(--expect "${2:-}"); shift ;;
        --uefi) uefi=1 ;;
        --ahci) ahci=1 ;;
        --nvme) nvme=1 ;;
        --no-pit) no_pit=1 ;;
        --arat) arat=1 ;;
        --gpt) gpt=1 ;;
        --installer) installer=1 ;;
        --cores) cores="${2:-}"; shift ;;
        --dual) dual=1 ;;
        --replace) dual=1; replace=1 ;;
        build|artifacts|ehci) mode="$1" ;;
        check)
            mode=check
            while [ -n "${2:-}" ] && [ "${2#-}" = "$2" ]; do
                check_apps+=("$2")
                shift
            done
            ;;
        --all) check_all=1 ;;
        *) echo "unknown option: $1" >&2; exit 1 ;;
    esac
    shift
done
out=build
kernel_target=x86_64-unknown-none
qemu=(qemu-system-x86_64)
stage2_options=()
case "$arch" in
    x86_64) [ -z "$arat" ] || qemu+=(-cpu max,+arat) ;;
    x86)
        out=build/x86
        kernel_target=i586-unknown-linux-musl
        qemu=(qemu-system-i386 -cpu pentium3)
        [ -z "$arat" ] || qemu=(qemu-system-i386 -cpu max,+arat)
        stage2_options=(-D KINGY_X86=1)
        ;;
    *) echo "usage: ./dev.sh [build|artifacts|ehci|check [アプリ名... | --all] [--expect 行]] [--arch x86|x86_64] [--release] [--uefi [--gpt]] [--ahci | --nvme] [--no-pit] [--arat] [--cores 数] [--installer [--dual | --replace]]" >&2; exit 1 ;;
esac
if [ -n "$uefi" ] && [ "$arch" != x86_64 ]; then
    echo "error: --uefi は x86_64 だけです" >&2
    exit 1
fi
if [ -n "$gpt" ] && [ -z "$uefi" ]; then
    echo "error: --gpt は --uefi と一緒に使います" >&2
    exit 1
fi
# QEMU で動かすときの解像度（stage2.asm と UEFI のローダーに渡す）
qemu_size=()
if [ "$mode" != "artifacts" ] && [ "$mode" != "build" ]; then
    qemu_size=(1400 1050)
fi
export KINGY_ARCH="$arch"
mkdir -p "$out"

# ./dev.sh check の秒数。CHECK_TIMEOUT: home: ready（アプリ名を付けたら、開く・test.json が通る）までの上限。
# CHECK_HOLD: 通ったあと、悪い行が出ないかを見続ける長さ
CHECK_TIMEOUT=120
CHECK_HOLD=5
# アプリを2つ以上確かめるときに、同時に動かす QEMU の数
CHECK_JOBS=4

# 同じ成果物への同時書き込みを防ぐ。終了時に OS がロックを解放する。
exec 9>"$out/.build.lock"
python3 -c 'import fcntl
try:
    fcntl.flock(9, fcntl.LOCK_EX | fcntl.LOCK_NB)
except BlockingIOError:
    raise SystemExit("このアーキテクチャは既にビルド中です")'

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

# UEFI で起動するときのローダー（64bit のみ）
if [ "$arch" = x86_64 ]; then
    (
        size=()
        if [ ${#qemu_size[@]} -gt 0 ]; then
            size=(KINGY_QEMU_WIDTH="${qemu_size[0]}" KINGY_QEMU_HEIGHT="${qemu_size[1]}")
        fi
        (cd bootloader/uefi && env "${size[@]}" cargo build --profile "$profile" --target x86_64-unknown-uefi)
        cp bootloader/uefi/target/x86_64-unknown-uefi/$profile/uefi.efi $out/BOOTX64.EFI
    ) &
    pids="$pids $!"
fi

# フォントを焼く
tools/prepare_fonts.sh &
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
    bash tools/prepare_ime.sh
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
    # インストーラー（同じカーネルを feature installer でビルドしたもの）
    (cd kernel && env "${stamp[@]}" KINGY_UPDATE_PUBLIC_KEY="$PWD/../$out/update-public.bin" cargo build --profile "$profile" --target "$kernel_target" --features installer --target-dir target/installer)
    "$OBJCOPY" -O binary kernel/target/installer/$kernel_target/$profile/kernel $out/installer.bin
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
INSTALLER_LBA=$((BOOT_SECTORS / 2))       # shared/remote_update.rs の INSTALLER_LBA
INSTALL_FLAG_LBA=$((BOOT_SECTORS - 2))    # shared/remote_update.rs の INSTALL_FLAG_LBA
KERNEL_SECTORS=$((INSTALLER_LBA - KERNEL_LBA)) # kernel を置ける大きさ
FAT_SECTORS=524288    # ユーザー領域（FAT32）のセクタ数（256MiB）

kernel_size=$(wc -c < $out/kernel.bin)
if [ "$kernel_size" -gt $((KERNEL_SECTORS * 512)) ]; then
    echo "error: $out/kernel.bin が ${kernel_size} バイトあり、ブート領域に入る $((KERNEL_SECTORS * 512)) バイトを超えています" >&2
    exit 1
fi
installer_size=$(wc -c < $out/installer.bin)
if [ "$installer_size" -gt $(((INSTALL_FLAG_LBA - INSTALLER_LBA) * 512)) ]; then
    echo "error: $out/installer.bin が ${installer_size} バイトあり、ブート領域に入る $(((INSTALL_FLAG_LBA - INSTALLER_LBA) * 512)) バイトを超えています" >&2
    exit 1
fi

nasm -f bin -D KERNEL_LBA=$KERNEL_LBA -D BOOT_SECTORS=$BOOT_SECTORS -D FAT_SECTORS=$FAT_SECTORS bootloader/boot.asm -o $out/boot.bin

if [ ${#qemu_size[@]} -gt 0 ]; then
    # ゲストは 1400×1050 で起動し、QEMU で縦横比を維持して全画面表示する
    stage2_options+=(-D QEMU_WIDTH="${qemu_size[0]}" -D QEMU_HEIGHT="${qemu_size[1]}")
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
# できればクローンで複製する（APFS・Btrfs など）
clone() {
    if [ "$(uname)" = Darwin ]; then
        cp -c "$1" "$2" 2>/dev/null || cp "$1" "$2"
    else
        cp --reflink=auto --sparse=always "$1" "$2"
    fi
}
# FAT 更新に失敗しても既存イメージはそのまま残す。
image=$(mktemp "$out/disk.img.XXXXXXXX")
files=$(mktemp -d)
trap 'rm -rf "$image" "$files"' EXIT
if [ -f "$disk" ]; then
    clone "$disk" "$image"
fi
fat="$image@@$((BOOT_SECTORS * 512))"
# --gpt なら、最後に GPT の控え（33セクタ）を置く
gpt_sectors=0
[ -z "$gpt" ] || gpt_sectors=33
disk_size=$(((BOOT_SECTORS + FAT_SECTORS + gpt_sectors) * 512))
if [ "$(wc -c < "$image")" -ne $disk_size ]; then
    if [ -f "$disk" ]; then
        # UTF-8 でないと、mtools が名前を壊す
        old_start=$(od -An -t u4 -j 470 -N 4 "$image" | tr -d ' ') # 位置は MBR のパーティション2から
        [ "$old_start" != 0 ] || old_start=$(od -An -t u4 -j 1056 -N 4 "$image" | tr -d ' ') # --gpt で作ったなら、GPT の最初のパーティション
        old_fat="$image@@$((old_start * 512))"
        LC_ALL=en_US.UTF-8 mcopy -s -m -i "$old_fat" '::*' "$files/"
    fi
    : > "$image"
    dd if=/dev/zero of=$image bs=512 count=0 seek=$((BOOT_SECTORS + FAT_SECTORS + gpt_sectors)) 2>/dev/null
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
dd if=$out/installer.bin of=$image bs=512 seek=$INSTALLER_LBA conv=notrunc 2>/dev/null
# --installer: 次の起動をインストーラーにする印を書く
if [ -n "$installer" ]; then
    printf 'KNGYINST' | dd of=$image bs=512 seek=$INSTALL_FLAG_LBA conv=notrunc 2>/dev/null
fi

python3 tools/remote_update.py install-area "$fat"
if [ "$arch" = x86_64 ]; then
    mmd -D s -i "$fat" ::/EFI ::/EFI/BOOT 2>/dev/null || true
    mcopy -o -i "$fat" $out/BOOTX64.EFI ::/EFI/BOOT/BOOTX64.EFI
fi

# --gpt: 内蔵 SSD に入れたときの並び。先頭を GPT にして、ユーザー領域をそのまま GPT のパーティションにする。
# カーネルは、UEFI のローダーがパーティションのファイルから読む
if [ -n "$gpt" ]; then
    mcopy -o -i "$fat" $out/kernel.bin ::/system/kernel.bin
    python3 tools/make_gpt.py "$image" "basic:$BOOT_SECTORS:$FAT_SECTORS:KINGY"
fi

mv "$image" "$disk"
trap - EXIT
rm -rf "$files"
exec 9>&-

if [ "$mode" = "build" ]; then  # ./dev.sh build ならイメージを作るだけ
    exit 0
fi

# --uefi なら、QEMU に入っている UEFI（OVMF）で起動する
if [ -n "$uefi" ]; then
    firmware="$(dirname "$(readlink -f "$(command -v qemu-system-x86_64)")")/../share/qemu/edk2-x86_64-code.fd"
    if [ ! -f "$firmware" ]; then
        echo "error: $firmware がありません" >&2
        exit 1
    fi
    qemu+=(-drive "if=pflash,format=raw,readonly=on,file=$firmware")
fi

qemu+=(-smp "$cores")

# --no-pit: PIT のない機種に似せる。--arat も付けると省電力時も動く APIC タイマーを使える
[ -z "$no_pit" ] || qemu+=(-machine pc,pit=off)

# 起動ディスクをつなぐ先。--ahci なら SATA（AHCI）、--nvme なら NVMe（--installer のときは、インストール先が NVMe になる）
boot_disk=(-device usb-storage,bus=usb.0,drive=bootdisk,bootindex=0)
if [ -n "$ahci" ]; then
    boot_disk=(-device ahci,id=ahci -device ide-hd,bus=ahci.0,drive=bootdisk,bootindex=0)
elif [ -n "$nvme" ] && [ -z "$installer" ]; then
    boot_disk=(-device nvme,serial=boot,drive=bootdisk,bootindex=0)
fi

# QEMU を画面なしで起動し、COM1 に出るログで合否を決める（tools/check.py）。app が空なら起動だけを確かめる
check_app() {
    local app="${1%%:*}" argument= disk="$2" result=0 fat="$2@@$((BOOT_SECTORS * 512))" test=
    [ "$1" = "$app" ] || argument="${1#*:}"
    local check=(--timeout "$CHECK_TIMEOUT" --hold "$CHECK_HOLD") autorun=() usb=()
    # QEMU につなぐ、ディスク以外のもの
    local devices=(
        -device usb-hub,bus=usb.0,port=2 -device usb-kbd,bus=usb.0,port=2.1
        -netdev user,id=net0 -device e1000,netdev=net0
        -audiodev none,id=snd -device intel-hda -device hda-output,audiodev=snd
        -vga none -device VGA,vgamem_mb=128
        -display none -monitor none -rtc base=2026-01-01T00:00:00
        -fw_cfg name=opt/kingy/serial,string=1
    )
    # --installer: 空の SATA のディスク（2GiB。--nvme なら、1 ブロックが 4096 バイトの NVMe）に入れてから、そのディスクだけで起動する
    local target_disk=() target_device=() boots="ahci: boot disk on port 0" block=512 target installed_at partitions last replaced keys
    if [ -n "$installer" ]; then
        target="$disk.target"
        rm -f "$target"
        dd if=/dev/zero of="$target" bs=1048576 count=0 seek=2048 2>/dev/null
        installed_at=2048
        if [ -n "$nvme" ]; then
            block=4096
            boots="nvme: boot disk on namespace 1"
        fi
        # --dual: macOS が入ったディスクに似せる（EFI システムパーティションと、もう1つのパーティションのあとが空いている）
        # --replace: そのあとを、ディスクユーティリティで作った FAT のパーティションが埋めている（Kingy はそこに上書きする）
        if [ -n "$dual" ]; then
            installed_at=1050624
            partitions=(efi:2048:204800:EFI apfs:206848:843776:Macintosh)
            if [ -n "$replace" ]; then
                last=$(( $(wc -c < "$target") / 512 - 1 ))
                replaced=$(( (last - 33) / 2048 * 2048 - installed_at ))
                partitions+=("basic:$installed_at:$replaced:UNTITLED")
            fi
            python3 tools/make_gpt.py --block $block "$target" "${partitions[@]}"
            local format=(-F -M $block)
            mformat -i "$target@@$((2048 * 512))" "${format[@]}" -T $((204800 * 512 / block)) -v EFI ::
            [ -z "$replace" ] || mformat -i "$target@@$((installed_at * 512))" "${format[@]}" -T $((replaced * 512 / block)) -v UNTITLED ::
        fi
        target_disk=(-drive if=none,id=target,file="$target",format=raw)
        if [ -n "$nvme" ]; then
            target_device=(-device nvme,serial=target,drive=target,logical_block_size=$block,physical_block_size=$block)
        else
            target_disk+=(-device ahci,id=sata)
            target_device=(-device ide-hd,bus=sata.0,drive=target)
        fi
        # はじめ → インストール先 → 方法。--dual なら未割り当て領域が選ばれている。
        # ほかは ↓ で選び（空のディスクなら「消去」、--replace なら上書き）、確認で Tab を押して進む
        keys=ret,ret,down,ret,tab,ret
        [ -z "$dual" ] || [ -n "$replace" ] || keys=ret,ret,ret
        check+=(--ready "installer: ready" --keys "installer: ready" "$keys" --expect "installer: done")
    fi
    if [ -n "$app" ]; then
        check+=(--app "$app")
        # HTML アプリに test.json があれば、その中身を引数にして --test で開く（webview の test.rs が流す）。test/ は tests/<名前>/ に置く
        if [ -f "webapps/$app/test.json" ]; then
            mmd -i "$fat" ::/tests "::/tests/$app" || return 1
            if [ -d "webapps/$app/test" ]; then
                mcopy -s -i "$fat" "webapps/$app/test" "::/tests/$app/" || return 1
            fi
            test=1
            # "usb": true なら、2 本目の USB メモリをつなぐ
            if python3 -c 'import json, sys; sys.exit(not json.load(open(sys.argv[1])).get("usb"))' "webapps/$app/test.json"; then
                rm -f "$disk.usb"
                truncate -s 64M "$disk.usb"
                mformat -i "$disk.usb" -F -v KINGY :: || return 1
                usb=(-drive "if=none,id=external,file=$disk.usb,format=raw" -device usb-storage,bus=usb.0,port=3,drive=external)
            fi
            check+=(--test)
        fi
        # apps/tests/ のアプリは、確かめるときだけ入れる
        if [ -d "apps/tests/$app" ]; then
            mcopy -o -i "$fat" "$out/$app.bin" "::/apps/$app" || return 1
            [ -n "$argument" ] && check+=(--crash) || check+=(--test)
        fi
        { printf %s "$app${argument:+ $argument}"; [ -z "$test" ] || { printf ' --test '; cat "webapps/$app/test.json"; }; } > "$disk.autorun"
        autorun=(-fw_cfg "name=opt/kingy/autorun,file=$disk.autorun")
    fi
    python3 tools/check.py "${check[@]}" "${expects[@]}" -- "${qemu[@]}" \
        -m 512M \
        -device qemu-xhci,id=usb \
        -drive if=none,id=bootdisk,file="$disk",format=raw \
        "${boot_disk[@]}" "${usb[@]}" \
        "${target_disk[@]}" "${target_device[@]}" \
        "${devices[@]}" "${autorun[@]}" || result=$?
    if [ -n "$installer" ] && [ "$result" = 0 ]; then
        local installed=(--expect "$boots")
        [ -z "$uefi" ] || installed+=(--expect "disk: boot partition at LBA $installed_at")
        # UEFI なら、USB メモリのローダーが起動項目を登録して、入れた Kingy で起動し直す。
        # bootindex を付けると、QEMU の UEFI が登録した項目を消すので、付けない（USB が先に起動する）
        if [ -n "$uefi" ]; then
            cp "$(dirname "$firmware")/edk2-i386-vars.fd" "$disk.vars" || return 1 # UEFI の変数を、起動し直しても残す
            chmod u+w "$disk.vars"
            python3 tools/check.py --timeout "$CHECK_TIMEOUT" --hold "$CHECK_HOLD" "${installed[@]}" --expect '"Kingy" from HD(' -- "${qemu[@]}" \
                -m 512M \
                -drive if=pflash,format=raw,file="$disk.vars" \
                -device qemu-xhci,id=usb \
                -drive if=none,id=bootdisk,file="$disk",format=raw -device usb-storage,bus=usb.0,drive=bootdisk \
                "${target_disk[@]}" "${target_device[@]}" \
                "${devices[@]}" || return $?
        fi
        python3 tools/check.py --timeout "$CHECK_TIMEOUT" --hold "$CHECK_HOLD" "${installed[@]}" -- "${qemu[@]}" \
            -m 512M \
            -device qemu-xhci,id=usb \
            "${target_disk[@]}" "${target_device[@]},bootindex=0" \
            "${devices[@]}" || result=$?
    fi
    # test.json で撮った画面を取り出す
    if [ -n "$test" ]; then
        rm -rf "$out/check/$app"
        mkdir -p "$out/check/$app"
        if mcopy -n -i "$fat" "::/tests/$app/out/*" "$out/check/$app/" 2>/dev/null; then
            echo "画面: $out/check/$app/"
        fi
    fi
    return $result
}

# ./dev.sh check [アプリ名...]。「アプリ名:引数」なら、引数を渡して開き、アプリが止められることを確かめる（apps/tests/ だけ）。--all なら、HTML アプリと、単体で開くネイティブアプリのすべて
if [ "$mode" = "check" ]; then
    if [ -n "$check_all" ]; then
        check_apps=(taskmgr ttt permissions protect protect:code protect:shared threads workers)
        if [ "$arch" = x86_64 ] || [ -n "$arat" ]; then  # Pentium III には、実行を禁じる機能がない
            check_apps+=(protect:heap protect:stack protect:reserved)
        fi
        for manifest in webapps/*/app.json; do
            check_apps+=("$(basename "$(dirname "$manifest")")")
        done
    fi
    if [ "${#check_apps[@]}" -le 1 ]; then
        result=0
        check_app "${check_apps[0]:-}" "$disk" || result=$?
        exit $result
    fi

    # アプリごとにディスクを複製して、同時に動かす
    work=$(mktemp -d "$out/check.XXXXXXXX")
    trap 'rm -rf "$work"' EXIT
    trap 'trap - INT; rm -rf "$work"; kill 0' INT
    for app in "${check_apps[@]}"; do
        while [ "$(jobs -rp | wc -l)" -ge "$CHECK_JOBS" ]; do
            sleep 0.2
        done
        (
            result=0
            { clone "$disk" "$work/${app/:/-}.img" && check_app "$app" "$work/${app/:/-}.img"; } > "$work/${app/:/-}.log" 2>&1 || result=$?
            rm -f "$work/${app/:/-}.img" "$work/${app/:/-}.img.usb"
            [ "$result" -eq 0 ] || touch "$work/${app/:/-}.failed"
            sed "s/^/$app: /" "$work/${app/:/-}.log"
        ) &
    done
    wait
    failed=
    for app in "${check_apps[@]}"; do
        [ ! -e "$work/${app/:/-}.failed" ] || failed="$failed $app"
    done
    if [ -n "$failed" ]; then
        echo "check: failed:$failed" >&2
        exit 1
    fi
    echo "check: ok (${#check_apps[@]})"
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
    -drive if=none,id=bootdisk,file=$out/disk.img,format=raw \
    "${boot_disk[@]}" \
    -netdev user,id=net0 -device e1000,netdev=net0 \
    -audiodev coreaudio,id=snd -device intel-hda -device hda-output,audiodev=snd \
    -vga none -device VGA,vgamem_mb=128 \
    -display cocoa,full-screen=on,zoom-to-fit=on -monitor stdio
