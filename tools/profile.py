#!/usr/bin/env python3
# profile.bin（kingy::profile_stop が書いたもの）を、時間を使っている関数の順に表示する
#
#   tools/profile.py <アプリ名> [profile.bin のパス]
#
# パスを省くと、build/disk.img の profile.bin を読む

import bisect
import collections
import pathlib
import struct
import subprocess
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
USER_BASE = 0x80_0000_0000  # これより下の番地はカーネル
TOP = 30
WIDTH = 100  # 関数名を表示する長さ


def run(*args):
    return subprocess.run(args, check=True, capture_output=True, text=True).stdout.strip()


# ELF の関数を、番地の順に並べる
def symbols(elf):
    host = next(line[6:] for line in run("rustc", "-vV").splitlines() if line.startswith("host: "))
    nm = pathlib.Path(run("rustc", "--print", "sysroot")) / "lib/rustlib" / host / "bin/llvm-nm"
    table = []
    for line in run(str(nm), "--defined-only", "--demangle", "--numeric-sort", str(elf)).splitlines():
        addr, kind, name = line.split(" ", 2)
        if kind in "tTwW":
            table.append((int(addr, 16), name))
    return table


def lookup(table, addr):
    i = bisect.bisect_right(table, (addr, "\U0010FFFF")) - 1
    return table[i][1] if i >= 0 else hex(addr)


def read_from_disk():
    with tempfile.TemporaryDirectory() as tmp:
        out = pathlib.Path(tmp) / "profile.bin"
        disk = ROOT / "build/disk.img"
        with disk.open("rb") as image:
            start, = struct.unpack_from("<I", image.read(512), 470)  # MBR のパーティション2の位置
        run("mcopy", "-i", f"{disk}@@{start * 512}", "::/profile.bin", str(out))
        return out.read_bytes()


def main():
    if len(sys.argv) < 2:
        sys.exit("usage: tools/profile.py <app> [profile.bin]")
    data = pathlib.Path(sys.argv[2]).read_bytes() if len(sys.argv) > 2 else read_from_disk()
    app = symbols(ROOT / "apps/target/x86_64-unknown-linux-musl/release" / sys.argv[1])
    kernel = symbols(ROOT / "kernel/target/x86_64-unknown-none/release/kernel")

    counts = collections.Counter()
    for (addr,) in struct.iter_unpack("<Q", data):
        counts[lookup(app, addr) if addr >= USER_BASE else "[kernel] " + lookup(kernel, addr)] += 1
    total = sum(counts.values())
    print(f"{total} ms")
    for name, count in counts.most_common(TOP):
        print(f"{count:7} {count * 100 / total:5.1f}%  {name if len(name) <= WIDTH else name[:WIDTH - 1] + '…'}")


main()
