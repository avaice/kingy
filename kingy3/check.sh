#!/usr/bin/env bash
# ビルドして QEMU で動かす。シリアルの最後が status: ok なら合格。引数があれば、画面をその名前の画像に撮る
set -euo pipefail
shot=${1:+$(realpath -m "$1")}
cd "$(dirname "$0")"

target=i586-unknown-linux-musl
export RUSTFLAGS="-C linker=rust-lld -C linker-flavor=ld.lld -C link-self-contained=no -C link-arg=-nostdlib -C link-arg=-static -C relocation-model=static"
cargo build -q --release --target $target -p user
KINGY3_PROGRAMS="$PWD/target/$target/release" cargo build -q --release --target $target -p kernel

out=$(mktemp -d)
trap 'kill $qemu 2>/dev/null || true; rm -rf "$out"' EXIT
# -icount: 時計を命令の数で進め、何度動かしても同じ値を測る
timeout 60 qemu-system-i386 -cpu pentium3 -m 256 -display none -no-reboot -icount shift=0 \
    -kernel "target/$target/release/kernel" -serial "file:$out/serial" -debugcon "file:$out/kernel" \
    -monitor "unix:$out/monitor,server,nowait" &
qemu=$!
until tail -n 1 "$out/serial" 2>/dev/null | grep -q '^status:'; do
    kill -0 $qemu 2>/dev/null || break
    sleep 0.1
done
[ -z "$shot" ] || python3 - "$out/monitor" "$shot" <<'PY'
import socket, sys
with socket.socket(socket.AF_UNIX) as s:
    s.connect(sys.argv[1])
    s.recv(4096)
    s.sendall(f"screendump {sys.argv[2]} -f png\n".encode())
    text = b""
    while text.count(b"(qemu)") < 1:
        text += s.recv(4096)
PY
cat "$out/kernel" "$out/serial"
tail -n 1 "$out/serial" | tr -d '\r' | grep -qx 'status: ok'
