"""USB メモリの初期化（webapps/format と kernel/src/format.rs）を QEMU で確かめる。先に ./dev.sh check でビルドしておく
python3 tools/format_check.py [--arch x86_64|x86] [--shots フォルダ]

- いろいろな大きさの USB メモリを、キー操作で初期化する。確認を取り消したら何も変わらず、許したら正しい FAT32 になる
- 起動した USB メモリ（外部の USB メモリとして見つかったときも）と内蔵ドライブは、初期化できない"""

import argparse
import hashlib
import json
import os
import socket
import struct
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
QEMU = {"x86_64": ["qemu-system-x86_64"], "x86": ["qemu-system-i386", "-cpu", "pentium3"]}
MB, GB = 1 << 20, 1 << 30
START = 2048
TIMEOUT = 60


class Machine:
    """boot で起動した QEMU。xHCI の 1 番のポートに boot、2 番から external、AHCI に internal をつなぐ"""

    def __init__(self, work, arch, boot, app, external=(), internal=None):
        self.log, qmp, autorun = work / "serial.txt", work / "qmp", work / "autorun"
        self.log.touch()
        autorun.write_text(app)
        command = [
            *QEMU[arch], "-m", "512M", "-device", "qemu-xhci,id=usb",
            "-blockdev", f"driver=raw,node-name=boot,file.driver=file,file.filename={boot}",
            "-device", "usb-storage,bus=usb.0,port=1,drive=boot,bootindex=0",
            "-vga", "none", "-device", "VGA,vgamem_mb=128", "-display", "none", "-monitor", "none", "-nic", "none",
            "-fw_cfg", "name=opt/kingy/serial,string=1", "-fw_cfg", f"name=opt/kingy/autorun,file={autorun}",
            "-serial", f"file:{self.log}", "-qmp", f"unix:{qmp},server=on,wait=off",
        ]
        # 空にした所はファイルの穴にする（大きな USB メモリでも場所を取らない）
        for i, path in enumerate(external):
            command += ["-blockdev", f"driver=raw,node-name=external{i},discard=unmap,detect-zeroes=unmap,file.driver=file,file.discard=unmap,file.filename={path}",
                        "-device", f"usb-storage,bus=usb.0,port={i + 2},drive=external{i}"]
        if internal:
            command += ["-blockdev", f"driver=raw,node-name=internal,file.driver=file,file.filename={internal}",
                        "-device", "ahci,id=ahci", "-device", "ide-hd,bus=ahci.0,drive=internal"]
        self.process = subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        self.qmp = socket.socket(socket.AF_UNIX)
        self.until(lambda: self.connect(qmp), "QMP")
        self.lines = self.qmp.makefile()
        self.lines.readline()
        self.run("qmp_capabilities")

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.process.terminate()
        self.process.wait(10)

    def connect(self, path):
        try:
            self.qmp.connect(str(path))
            return True
        except OSError:
            return False

    def run(self, command, **arguments):
        self.qmp.sendall(json.dumps({"execute": command, "arguments": arguments}).encode() + b"\n")
        while True:
            reply = json.loads(self.lines.readline())
            if "error" in reply:
                raise AssertionError(f"{command}: {reply['error']['desc']}")
            if "return" in reply:
                return

    def until(self, done, what):
        end = time.monotonic() + TIMEOUT
        while not done():
            if self.process.poll() is not None or time.monotonic() > end:
                raise AssertionError(f"{what} がない\n" + "\n".join(self.log.read_text(errors="replace").splitlines()[-20:]))
            time.sleep(0.1)

    def logged(self, text):
        return text in self.log.read_text(errors="replace")

    def expect(self, text):
        self.until(lambda: self.logged(text), text)

    def key(self, *keys):
        self.run("send-key", keys=[{"type": "qcode", "data": key} for key in keys])
        time.sleep(0.15)

    def type(self, text):
        for c in text:
            self.key({" ": "spc"}.get(c, c))


def digest(path):
    """データのある所（穴でない所）だけのハッシュ"""
    result = hashlib.sha256()
    for offset, data in extents(path):
        # 0 だけの所は、穴と同じに扱う
        for at in range(0, len(data), 4096):
            if any(data[at:at + 4096]):
                result.update(struct.pack("<Q", offset + at) + data[at:at + 4096])
    return result.hexdigest()


def extents(path):
    size = path.stat().st_size
    with open(path, "rb") as file:
        at = 0
        while at < size:
            try:
                at = os.lseek(file.fileno(), at, os.SEEK_DATA)
            except OSError:
                return
            end = os.lseek(file.fileno(), at, os.SEEK_HOLE)
            while at < min(end, size):
                file.seek(at)
                data = file.read(min(end, size, at + MB) - at)
                yield at, data
                at += len(data)


def verify(work, stick, sectors, label):
    """label の付いた空の FAT32 になっているか"""
    with open(stick, "rb") as file:
        def sector(lba):
            file.seek(lba * 512)
            return file.read(512)

        mbr, boot = sector(0), sector(START)
        status, kind, start, total = struct.unpack("<B3xB3xII", mbr[446:462])
        assert mbr[510:] == b"\x55\xaa" and mbr[440:444] != b"KNGY" and not any(mbr[462:510]), "MBR"
        assert (status, kind, start) == (0, 0x0C, START) and START + total <= sectors < START + total + 2 * START, "パーティション"
        assert not any(sector(1)) and not any(sector(sectors - 1)), "前の GPT が残っている"
        cluster, reserved = boot[13], struct.unpack("<H", boot[14:16])[0]
        hidden, size, fat = struct.unpack("<III", boot[28:40])
        assert (hidden, size) == (START, total) and (reserved + 2 * fat) % START == 0, "BPB"
        clusters = (total - reserved - 2 * fat) // cluster
        assert 65525 <= clusters and (clusters + 2) * 4 <= fat * 512, "クラスタの数"
        assert boot == sector(START + 6) and sector(START + 1) == sector(START + 7), "控え"
        assert struct.unpack("<II", sector(START + 1)[488:496]) == (clusters - 1, 3), "FSInfo"
        assert sector(START + reserved)[:12] == sector(START + reserved + fat)[:12] == bytes.fromhex("f8ffff0fffffff0fffffff0f"), "FAT"
    # ほかの実装でも読み書きできるか
    image = f"{stick}@@{START * 512}"
    note = work / "note.txt"
    note.write_text("hello")
    subprocess.run(["mcopy", "-i", image, note, "::/note.txt"], check=True)
    assert subprocess.run(["mtype", "-i", image, "::/note.txt"], check=True, capture_output=True).stdout == b"hello"
    shown = subprocess.run(["mlabel", "-s", "-i", image, "::"], check=True, capture_output=True, text=True).stdout
    assert f"is {label}" in shown if label else "has no label" in shown, shown
    if total * 512 <= 64 * GB:
        partition = work / "partition.img"
        with open(partition, "wb") as out:
            out.truncate(total * 512)
            for offset, data in extents(stick):
                skip = max(START * 512 - offset, 0)
                if skip < len(data) and offset + skip < (START + total) * 512:
                    out.seek(offset + skip - START * 512)
                    out.write(data[skip:])
            out.truncate(total * 512)
        result = subprocess.run(["fsck.vfat", "-n", partition], capture_output=True, text=True)
        assert result.returncode == 0, result.stdout


def formats(work, arch, boot, size, text, label, shots):
    """前のデータがある size の USB メモリを、確認を一度取り消してから初期化する"""
    stick, sectors = work / "stick.img", size // 512
    with open(stick, "wb") as file:
        file.truncate(size)
        for lba in [0, 1, 64, 2048, 2048 + 32, 10000, sectors - 1]:
            file.seek(lba * 512)
            file.write(b"EFI PART" + b"old data" * 63)
    before = digest(stick)
    with Machine(work, arch, boot, "format", external=[stick]) as machine:
        machine.expect("glass open")  # ウィンドウが出た
        time.sleep(1)
        machine.type(text)
        machine.key("ret")
        time.sleep(1)
        if shots:
            machine.run("screendump", filename=str(shots / f"confirm-{arch}-{size // MB}.png"), format="png")
        assert digest(stick) == before, "許す前に書いた"
        machine.key("esc")
        machine.expect("format: usb1 cancelled")
        assert digest(stick) == before, "取り消したのに書いた"
        time.sleep(0.5)
        machine.key("ret")
        time.sleep(0.5)
        machine.key("y")
        machine.expect("format: usb1 ok")
        time.sleep(0.5)
        if shots:
            machine.run("screendump", filename=str(shots / f"done-{arch}-{size // MB}.png"), format="png")
    verify(work, stick, sectors, label)


def refused(work, arch, boot, size, count=1):
    """size の USB メモリを count 本つなぐ。確認を出さずに断る"""
    sticks = [work / f"stick{i}.img" for i in range(count)]
    for stick in sticks:
        with open(stick, "wb") as file:
            file.write(b"old data" * 1024)
            file.truncate(size)
    before = [digest(stick) for stick in sticks]
    with Machine(work, arch, boot, "format", external=sticks) as machine:
        machine.expect("glass open")
        time.sleep(1)
        machine.key("ret")
        time.sleep(1)
        machine.key("y")
        time.sleep(1)
        assert not machine.logged("format: usb1"), "断らずに確認が出た"
    assert [digest(stick) for stick in sticks] == before, "断ったのに書いた"


def protected(work, arch, boot):
    """起動した USB メモリと内蔵ドライブ"""
    internal = work / "internal.img"
    internal.write_bytes(b"old data" * (64 * MB // 8))
    fat = f"{boot}@@{struct.unpack('<I', boot.read_bytes()[470:474])[0] * 512}"
    guard = work / "guard"
    subprocess.run([ROOT / "crates/package/target/release/pack", ROOT / "tools/format_check/guard", guard], check=True, stdout=subprocess.DEVNULL)
    subprocess.run(["mcopy", "-o", "-i", fat, guard, "::/apps/guard"], check=True)
    # 起動した USB メモリは、別のポートに挿し直すと外部の USB メモリとして見つかることがある。同じ中身のものをつないで、同じ状態にする
    same = work / "same.img"
    subprocess.run(["cp", "--sparse=always", boot, same], check=True)
    system, inside = digest(same), digest(internal)
    result = work / "guard.txt"
    with Machine(work, arch, boot, "guard", external=[same], internal=internal) as machine:
        machine.expect("open guard")
        machine.until(lambda: subprocess.run(["mcopy", "-n", "-o", "-i", fat, "::/guard.txt", result], capture_output=True).returncode == 0
                      and result.read_text().endswith("}"), "guard.txt")
        assert json.loads(result.read_text()) == {"disks": [], "results": ["drive"] * 6}, result.read_text()
        machine.expect("format: usb1 refused: boot drive")
        time.sleep(1)
        machine.key("y")
        time.sleep(1)
        assert not machine.logged("format: usb1 cancelled") and not machine.logged("format: usb1 ok"), "起動した USB メモリで確認が出た"
    assert digest(same) == system, "起動した USB メモリに書いた"
    assert digest(internal) == inside, "内蔵ドライブに書いた"


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--arch", choices=QEMU, default="x86_64")
    parser.add_argument("--shots", type=Path)
    args = parser.parse_args()
    source = ROOT / ("build/check.img" if args.arch == "x86_64" else "build/x86/check.img")
    if args.shots:
        args.shots.mkdir(parents=True, exist_ok=True)
    cases = {
        "40 MB": lambda *a: formats(*a, 40 * MB, "kingy 2", "KINGY 2", args.shots),
        "300 MB": lambda *a: formats(*a, 300 * MB, "", "", args.shots),
        "64 GB": lambda *a: formats(*a, 64 * 10**9 // 512 * 512, "photo", "PHOTO", args.shots),
        "2 TB": lambda *a: formats(*a, 2 * 10**12 // 512 * 512, "big", "BIG", args.shots),
        "too small": lambda *a: refused(*a, 16 * MB),
        "too large": lambda *a: refused(*a, 3 * 1024 * GB),
        "same": lambda *a: refused(*a, 100 * MB, 2),
        "protected": protected,
    }

    def run(name):
        with tempfile.TemporaryDirectory(dir=source.parent) as directory:
            work = Path(directory)
            boot = work / "boot.img"
            subprocess.run(["cp", "--sparse=always", source, boot], check=True)
            start = time.monotonic()
            try:
                cases[name](work, args.arch, boot)
                return f"{name}: ok ({time.monotonic() - start:.0f}s)", True
            except (AssertionError, subprocess.CalledProcessError) as error:
                return f"{name}: failed: {error}", False

    with ThreadPoolExecutor(3) as pool:
        results = list(pool.map(run, cases))
    for line, _ in results:
        print(line)
    sys.exit(not all(ok for _, ok in results))


if __name__ == "__main__":
    main()
