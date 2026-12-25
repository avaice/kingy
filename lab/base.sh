#!/bin/bash
# 作業用 VM の中で、USB に入れる Linux（filesystem.squashfs・vmlinuz・initrd）を作る
#   base.sh i386|amd64 <出力先>
set -euo pipefail
arch="$1" out="$2"
export TMPDIR=/var/tmp # /tmp はメモリの上にあり、足りなくなる

packages=(
    systemd-sysv systemd-resolved udev dbus kmod live-boot initramfs-tools zstd
    openssh-server wpasupplicant iw wireless-regdb avahi-daemon iproute2 iputils-ping ca-certificates
    firmware-realtek firmware-atheros firmware-misc-nonfree firmware-iwlwifi firmware-brcm80211 firmware-zd1211 firmware-libertas
    pciutils usbutils acpica-tools dmidecode alsa-utils i2c-tools ethtool tcpdump evtest msr-tools
    dosfstools mtools grub-common kexec-tools python3-minimal less nano rsync
)
case "$arch" in
    i386)  suite=bookworm packages+=(linux-image-686) ;; # Debian 13 には 32bit のカーネルがない
    amd64) suite=trixie packages+=(linux-image-amd64 firmware-mediatek qemu-system-x86 ovmf) ;;
    *) exit 1 ;;
esac

rm -rf "$out"
mkdir -p "$out"
mmdebstrap --mode=root --arch="$arch" --variant=minbase \
    --components="main contrib non-free non-free-firmware" \
    --include="$(IFS=,; echo "${packages[*]}")" \
    --aptopt='APT::Install-Recommends "false"' \
    --dpkgopt='path-exclude=/usr/share/doc/*' --dpkgopt='path-exclude=/usr/share/man/*' \
    --dpkgopt='path-exclude=/usr/share/locale/*' \
    --customize-hook='rm -f "$1"/etc/ssh/ssh_host_* "$1"/etc/machine-id; : > "$1"/etc/machine-id' \
    --customize-hook='cp -L "$1"/boot/vmlinuz-* '"$out"'/vmlinuz; cp -L "$1"/boot/initrd.img-* '"$out"'/initrd' \
    --customize-hook='rm -rf "$1"/boot/*' \
    "$suite" "$out/root.tar" https://deb.debian.org/debian
mkdir "$out/root"
tar -C "$out/root" -xf "$out/root.tar" --exclude='./dev/*'
mksquashfs "$out/root" "$out/filesystem.squashfs" -comp zstd -Xcompression-level 15 -noappend -quiet -no-progress
rm -rf "$out/root" "$out/root.tar"
ls -l "$out"
