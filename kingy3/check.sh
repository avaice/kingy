#!/usr/bin/env bash
# ビルドして QEMU で動かす。シリアルの最後が status: ok なら合格
set -euo pipefail
cd "$(dirname "$0")"

target=i586-unknown-linux-musl
export RUSTFLAGS="-C linker=rust-lld -C linker-flavor=ld.lld -C link-self-contained=no -C link-arg=-nostdlib -C link-arg=-static -C relocation-model=static"
cargo build -q --release --target $target -p user
KINGY3_PROGRAMS="$PWD/target/$target/release" cargo build -q --release --target $target -p kernel
size "target/$target/release/kernel" 2>/dev/null || true

out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT
# -icount: 時計を命令の数で進め、何度動かしても同じ値を測る
timeout 20 qemu-system-i386 -cpu pentium3 -m 256 -display none -no-reboot -icount shift=0 \
    -kernel "target/$target/release/kernel" -serial "file:$out/serial" -debugcon "file:$out/kernel" \
    -device isa-debug-exit,iobase=0xf4,iosize=1 || true
cat "$out/kernel" "$out/serial"
tail -n 1 "$out/serial" | tr -d '\r' | grep -qx 'status: ok'
