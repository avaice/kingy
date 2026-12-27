#!/bin/bash
# ./dev.sh check drivertest が作った検査用ディスクの複製を再起動する。
set -eu
cd "$(dirname "$0")/.."
case "${1:-x86_64}" in
    x86_64) out=build; qemu=(qemu-system-x86_64) ;;
    x86) out=build/x86; qemu=(qemu-system-i386 -cpu pentium3) ;;
    *) exit 2 ;;
esac
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
disk="$work/boot.img"
cp "$out/check.img" "$disk"
sectors=$(awk '/pub const BOOT_SECTORS:/{gsub(";", "", $6); print $6}' shared/remote_update.rs)
fat="$disk@@$((sectors * 512))"
dir=::/appdata/driverhost
state() {
    local actual
    actual=$(mtype -i "$fat" "$dir/0s.json")
    if [ "$actual" != "$1" ]; then
        echo "driver state '$actual', expected '$1'" >&2
        exit 1
    fi
}
put() {
    printf %s "$2" > "$work/data"
    mcopy -o -i "$fat" "$work/data" "$dir/$1"
}
expected=(--expect 'js: configured' --expect 'js: activated slot 0')
boot() {
    python3 tools/check.py --timeout 60 --hold 5 "${expected[@]}"  "$@" -- "${qemu[@]}" \
        -m 512M -device qemu-xhci,id=usb \
        -drive "if=none,id=bootdisk,file=$disk,format=raw" -device usb-storage,bus=usb.0,drive=bootdisk,bootindex=0 \
        -device usb-mouse,bus=usb.0,port=2 -netdev user,id=net0 -device e1000,netdev=net0 \
        -audiodev none,id=snd -device intel-hda -device hda-output,audiodev=snd \
        -vga none -device VGA,vgamem_mb=128 -display none -monitor none -rtc base=2026-01-01T00:00:00 \
        -fw_cfg name=opt/kingy/serial,string=1
}
state --a0
boot --expect 'js: USB mouse layout'
state a--0
put 0b.json '{"slot":0,"source":"while(true){}"}'
put 0s.json a-b0
boot --expect 'js: rejected slot 0'
state a--2
put 0s.json a-b1
boot --expect 'js: recovered interrupted driver'
state a--2
put 0b.json '{"slot":0,"source":"return hid.pointer(0x627,1,0,0,b=>({buttons:b[0]&7,dx:b[1]<<24>>24,dy:b[2]<<24>>24}))"}'
put 0s.json a-b0
boot --move 'home: ready' --expect 'js: pointer report'
state ba-0
put 0a.json '{"slot":0,"source":"let count=0;return hid.pointer(0x627,1,0,0,b=>{if(++count>1)while(true){}return {buttons:1,dx:0,dy:0}})"}'
put 0s.json b-a0
boot --move 'home: ready' --move 'js: pointer report' --expect 'js: pointer report' --expect 'js: pointer fallback'
state b--2

# 署名のないホストはカーネルから呼ばれず、保留中の版にも触れない。
put 0s.json b-a0
mcopy -o -i "$fat" "$out/driverhost.bin" ::/apps/driverhost
expected=(--expect 'js: setup failed')
boot
state b-a0
