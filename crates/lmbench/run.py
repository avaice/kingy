"""計測アプリを ./dev.sh check のディスクイメージの複製に入れ、QEMU を画面なしで起動して、アプリのログを出す。

  run.py <x86_64|x86> <アプリのファイル> <引数> [<system に入れるファイル>...]
"""

import os
import re
import signal
import subprocess
import sys
import tempfile
import time

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
LIMIT = 300


def main():
    arch, app, argument = sys.argv[1:4]
    extras = sys.argv[4:]
    out = os.path.join(ROOT, "build" if arch == "x86_64" else "build/x86")
    qemu = ["qemu-system-x86_64"] if arch == "x86_64" else ["qemu-system-i386", "-cpu", "pentium3"]
    layout = open(os.path.join(ROOT, "shared/remote_update.rs")).read()
    boot = int(re.search(r"pub const BOOT_SECTORS: usize = (\d+);", layout).group(1)) * 512
    with tempfile.TemporaryDirectory() as directory:
        disk = os.path.join(directory, "disk.img")
        subprocess.run(["cp", "-c", os.path.join(out, "check.img"), disk], check=True)
        subprocess.run(["mcopy", "-o", "-i", f"{disk}@@{boot}", app, "::/apps/lmbench"], check=True)
        for extra in extras:
            subprocess.run(["mcopy", "-o", "-i", f"{disk}@@{boot}", extra, f"::/system/{os.path.basename(extra)}"], check=True)
        log = os.path.join(directory, "serial.txt")
        open(log, "w").close()
        # 機器の並びは dev.sh の check と同じ
        process = subprocess.Popen(
            [
                *qemu, "-m", "512M",
                "-device", "qemu-xhci,id=usb",
                "-drive", f"if=none,id=usbstick,file={disk},format=raw",
                "-device", "usb-storage,bus=usb.0,drive=usbstick,bootindex=0",
                "-netdev", "user,id=net0", "-device", "e1000,netdev=net0",
                "-audiodev", "none,id=snd", "-device", "intel-hda", "-device", "hda-output,audiodev=snd",
                "-vga", "none", "-device", "VGA,vgamem_mb=128",
                "-display", "none", "-monitor", "none", "-rtc", "base=2026-01-01T00:00:00",
                "-fw_cfg", "name=opt/kingy/serial,string=1",
                "-fw_cfg", f"name=opt/kingy/autorun,string=lmbench {argument}",
                "-serial", f"file:{log}",
            ],
            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE,
        )
        start = time.monotonic()
        shown = 0
        done = False
        try:
            while not done and time.monotonic() - start < LIMIT and process.poll() is None:
                time.sleep(0.2)
                lines = open(log, errors="replace").read().split("\n")[:-1]
                for line in lines[shown:]:
                    text = re.sub(r"^\[\d+\.\d+\] ", "", line.rstrip("\r"))
                    if text.startswith("lmbench: "):
                        print(text[len("lmbench: "):], flush=True)
                        if text == "lmbench: failed":
                            return 1
                        done = done or text == "lmbench: done"
                    elif re.match(r"kernel panic|panic |crash |exit |out of memory |autorun: ", text):
                        print(text, file=sys.stderr)
                        return 1
                shown = len(lines)
        finally:
            if process.poll() is None:
                process.send_signal(signal.SIGTERM)
                try:
                    process.wait(5)
                except subprocess.TimeoutExpired:
                    process.kill()
        return 0 if done else 1


if __name__ == "__main__":
    sys.exit(main())
