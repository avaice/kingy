#!/bin/bash
# build/disk.img を作って USB メモリに書き込む（macOS 用）
set -e

cd "$(dirname "$0")"

case "$*" in
    ""|"--arch x86_64") arch=x86_64 out=build ;;
    "--arch x86") arch=x86 out=build/x86 ;;
    *) echo "usage: ./flash.sh [--arch x86|x86_64]" >&2; exit 1 ;;
esac

# 外付けのディスクを一覧にする
disks=()
labels=()
for disk in $(diskutil list external physical | awk '/^\/dev\/disk/ {print $1}'); do
    info="$(diskutil info "$disk")"
    name="$(sed -n 's/^ *Device \/ Media Name: *//p' <<< "$info")"
    size="$(sed -n 's/^ *Disk Size: *\([^(]*\).*/\1/p' <<< "$info" | sed 's/ *$//')"
    disks+=("$disk")
    labels+=("$disk  $name ($size)")
done

if [ ${#disks[@]} -eq 0 ]; then
    echo "USBメモリが見つかりません" >&2
    exit 1
fi

echo
echo "書き込み先を選んでください"
PS3="番号: "
select label in "${labels[@]}"; do
    [ -n "$label" ] && break
done
[ -n "$label" ] || exit 1
disk="${disks[$((REPLY - 1))]}"

read -r -p "ユーザー領域を初期化しますか？ [y/N] " initialize
if [ "$initialize" = "y" ] || [ "$initialize" = "Y" ]; then
    echo "ユーザー領域のデータはすべて消去されます。"
else
    echo "既存のKingyのユーザー領域を維持します。"
fi
read -r -p "$label に書き込みます。よろしいですか？ [y/N] " answer
if [ "$answer" != "y" ]; then
    echo "中止しました"
    exit 1
fi

# ビルドの間に離れられるよう、パスワードを先に聞き、終わるまで切らさない
sudo -v
while kill -0 "$$" 2> /dev/null; do sudo -n true 2> /dev/null; sleep 50; done &

./dev.sh build --release "$@"

raw="${disk/disk/rdisk}"
tmpdir="$(mktemp -d "${TMPDIR:-/tmp}/kingy-flash.XXXXXXXX")"
trap 'rm -rf "$tmpdir"' EXIT

# MBR 更新後に Spotlight がボリュームを開くことがある。
unmount_for_user_area() {
    local attempt output status
    for attempt in 1 2 3; do
        if output=$(diskutil unmountDisk "$disk" 2>&1); then
            return 0
        else
            status=$?
        fi
        case "$output" in
            *'/Metadata.framework/'*'/Support/mdsync)'*) ;;
            *)
                echo "$output" >&2
                return "$status"
                ;;
        esac
        if [ "$attempt" -lt 3 ]; then
            echo "Spotlight が使用中のため、アンマウントを再試行します。" >&2
            sleep 1
        fi
    done

    # 強制アンマウントはユーザーが消去を承認した場合に限る。
    if [ "$initialize" = "y" ] || [ "$initialize" = "Y" ]; then
        echo "Spotlight が使用中のため、初期化する USB メモリを強制アンマウントします。" >&2
        diskutil unmountDisk force "$disk" > /dev/null
    else
        echo "$output" >&2
        return "$status"
    fi
}

# macOS は書き込みのたびにボリュームをマウントし直すので、毎回アンマウントしてから実行する。
# それでもデバイスを開けなかった場合だけ再試行する。
run_mtools() {
    local attempt status
    for attempt in 1 2 3; do
        unmount_for_user_area
        if sudo env LC_ALL=C "$@" 2> "$tmpdir/mtools.err"; then
            cat "$tmpdir/mtools.err" >&2
            return 0
        else
            status=$?
        fi
        if [ "$attempt" -eq 3 ] || ! grep -Fq "Can't open $raw: Resource busy" "$tmpdir/mtools.err"; then
            cat "$tmpdir/mtools.err" >&2
            return "$status"
        fi
        sleep 1
    done
}

diskutil info -plist "$disk" > "$tmpdir/info.plist"
sudo -v
diskutil unmountDisk "$disk"
echo "ブート領域を書き込んでいます…"
sudo dd if="$raw" of="$tmpdir/mbr" bs=512 count=1 2>/dev/null

# ブート領域だけを更新し、既存のパーティション表を維持する。
# 初期化する場合は、パーティション2をディスク末尾まで広げる。
start=$(od -An -t u4 -j 470 -N 4 "$out/disk.img" | tr -d ' ') # ユーザー領域の位置（MBR のパーティション2）
sectors=$(python3 - "$tmpdir" "$initialize" "$out" "$start" <<'PY'
import os, plistlib, struct, sys
from pathlib import Path

tmp = Path(sys.argv[1])
initialize = sys.argv[2].lower() == 'y'
with (tmp / 'info.plist').open('rb') as f:
    info = plistlib.load(f)
size = info['TotalSize']
if info.get('DeviceBlockSize', 512) != 512:
    sys.exit('error: 512バイトセクタのディスクが必要です')
sectors = size // 512
start = int(sys.argv[4])
if sectors <= start or sectors - start > 0xffffffff:
    sys.exit('error: USBメモリの容量がMBRの対応範囲外です')
with (Path(sys.argv[3]) / 'disk.img').open('rb') as f:
    boot = bytearray(f.read(start * 512))
old = (tmp / 'mbr').read_bytes()
if initialize:
    struct.pack_into('<I', boot, 0x1ce + 12, sectors - start)
else:
    if (len(old) != 512 or old[510:512] != b'\x55\xaa'
            or old[0x1b8:0x1bc] != b'KNGY'
            or old[0x1ce + 4] not in (0x0b, 0x0c)
            or struct.unpack_from('<I', old, 0x1ce + 8)[0] != start
            or sum(struct.unpack_from('<II', old, 0x1ce + 8)) > sectors):
        sys.exit('error: 既存のKingyユーザー領域が見つかりません。初期化してから書き込んでください')
    boot[0x1b8:512] = old[0x1b8:512]
boot[-512:-488] = b'KNGYUP1!' + os.urandom(16)
(tmp / 'boot').write_bytes(boot)
print(sectors - start)
PY
)

sudo dd if="$tmpdir/boot" of="$raw" bs=1m 2>/dev/null
fat="$raw@@$((start * 512))"
# MBR の更新直後は macOS がボリュームを検出し直すことがある。
echo "ユーザー領域への書き込みを準備しています…"
if [ "$initialize" = "y" ] || [ "$initialize" = "Y" ]; then
    echo "ユーザー領域を初期化しています…"
    run_mtools mformat -i "$fat" -F -T "$sectors" -H $start -v KINGY ::
fi
echo "フォント、辞書、音色バンク、ドライバ、アプリを書き込んでいます…"
# system/drivers/ は入れ直す。system/ のほかのファイルは残す
if run_mtools mdir -b -i "$fat" ::/system/drivers > /dev/null 2>&1; then
    run_mtools mdeltree -i "$fat" ::/system/drivers
fi
mkdir -p "$tmpdir/system/fonts" "$tmpdir/system/media"
cp -R "$out/drivers" "$tmpdir/system/drivers"
cp build/font16.bin build/font18.bin build/font24.bin build/fonts/*.ttf "$tmpdir/system/fonts/"
cp build/dict.txt build/sentdict.bin build/lm.bin build/ime-licenses.txt "$out/KNGYUPD.SIG" "$tmpdir/system/"
cp assets/kingygm/KingyGM.kgm assets/kingygm/KingyGM-LICENSE.txt "$tmpdir/system/media/"
run_mtools mcopy -s -o -D o -i "$fat" "$tmpdir/system" ::/
mkdir "$tmpdir/apps"
for main in apps/*/src/main.rs; do
    name="$(basename "$(dirname "$(dirname "$main")")")"
    cp "$out/$name.bin" "$tmpdir/apps/$name"
done
for manifest in webapps/*/app.json; do
    name="$(basename "$(dirname "$manifest")")"
    cp "$out/$name" "$tmpdir/apps/$name"
done
# インストーラーで入れたアプリ（appdata/<名前>/.kpkg があるもの）は残す。Kingy に同じ名前のアプリがあれば、そちらにする
if run_mtools mdir -b -i "$fat" ::/apps > /dev/null 2>&1; then
    while IFS= read -r name; do
        [ -e "$tmpdir/apps/$name" ] && continue
        if run_mtools mdir -b -i "$fat" "::/appdata/$name/.kpkg" > /dev/null 2>&1; then
            run_mtools mcopy -i "$fat" "::/apps/$name" "$tmpdir/apps/$name"
        fi
    done < <(run_mtools mdir -b -i "$fat" ::/apps/ | sed -n 's|^::/apps/||; s/[[:space:]]*$//; /./p')
fi
# apps/ は入れ直す
if run_mtools mdir -b -i "$fat" ::/apps > /dev/null 2>&1; then
    run_mtools mdeltree -i "$fat" ::/apps
fi
run_mtools mcopy -s -i "$fat" "$tmpdir/apps" ::/
# はじめから入れておくファイルを入れる（すでにあるファイルは残す）
run_mtools mcopy -s -D s -i "$fat" docs default_user_space/* ::/ || true
if [ -n "$(ls -A custom_user_space 2>/dev/null)" ]; then
    run_mtools mcopy -s -D s -i "$fat" custom_user_space/* ::/ || true
fi
echo "USBメモリを取り出しています…"
diskutil eject "$disk"

echo "書き込みました"
