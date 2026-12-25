#!/bin/bash
# 作業用 VM の中で、GRUB と、設定の層（zz-kingy.squashfs）を作る。~/lab にこのフォルダの中身がある
set -euo pipefail
cd ~
if [ ! -d grub-x86 ]; then
    sudo dpkg --add-architecture amd64
    sudo apt-get update -qq
    mkdir -p debs
    (cd debs && apt-get download -qq grub-pc-bin:amd64 grub-efi-amd64-bin:amd64 grub-efi-ia32-bin:amd64)
    for deb in debs/*.deb; do dpkg -x "$deb" grub-x86.tmp; done
    mv grub-x86.tmp grub-x86
fi
lib=grub-x86/usr/lib/grub
rm -rf out/boot
mkdir -p out/boot/grub out/boot/EFI/BOOT
cat > early.cfg <<'E2'
search --no-floppy --label KINGYLAB --set=root
set prefix=($root)/boot/grub
E2
common="part_msdos fat search search_label configfile normal loadenv linux chain echo test cpuid sleep reboot ls minicmd"
grub-mkimage -O i386-pc -d $lib/i386-pc -p /boot/grub -c early.cfg -o out/boot/core.img biosdisk $common
cp $lib/i386-pc/boot.img out/boot/boot.img
efi="$common all_video efi_gop efi_uga gfxterm part_gpt"
grub-mkimage -O x86_64-efi -d $lib/x86_64-efi -p /boot/grub -c early.cfg -o out/boot/EFI/BOOT/BOOTX64.EFI $efi
grub-mkimage -O i386-efi -d $lib/i386-efi -p /boot/grub -c early.cfg -o out/boot/EFI/BOOT/BOOTIA32.EFI $efi
for target in i386-pc x86_64-efi i386-efi; do
    mkdir -p out/boot/grub/$target
    cp $lib/$target/*.mod $lib/$target/*.lst out/boot/grub/$target/
done
cp lab/grub.cfg out/boot/grub/grub.cfg
grub-editenv out/boot/grub/grubenv create
chmod -R u=rwX,go=rX lab/rootfs
chmod 755 lab/rootfs/usr/local/sbin/*
mksquashfs lab/rootfs out/boot/zz-kingy.squashfs -all-root -noappend -quiet -no-progress
chmod 755 lab/initrd lab/initrd/scripts lab/initrd/scripts/kingy
(cd lab/initrd && find . | cpio -o -H newc -R 0:0 --quiet) > out/boot/kingy.cpio
