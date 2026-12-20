# Kingy

自作OSを、、作るぞ

![718803380-7ce48c3a-f5cc-4a49-adb6-b73233d1d874](https://github.com/user-attachments/assets/12f7b088-0a3a-46af-820e-2daddba1c705)

## target hardware

Tested on ThinkPad X61 (Core 2 Duo T9300 @ 2.93GHz / 8GB)

- Pentium III
- RAM 256MB
- USB Memory 256MB

## requires

```bash
brew install nasm qemu mtools

curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
rustup target add x86_64-unknown-none x86_64-unknown-linux-musl i586-unknown-linux-musl
rustup component add llvm-tools
```

## build & run

```bash
./dev.sh
./dev.sh --arch x86  # 32bit
```

## AI settings

```bash
./ai.sh
```

## flash to usb disk

```bash
./flash.sh
./flash.sh --arch x86  # 32bit
```

## VARM

別リポジトリの VARM で `./kingy.sh` を実行後、Kingy で `VARM_DIR=../varm ./dev.sh` を実行すると同梱できる。
32bit は `./kingy.sh x86` と `--arch x86` を使う。USB 書き込みやリモート更新も同じ環境変数で指定できる。
