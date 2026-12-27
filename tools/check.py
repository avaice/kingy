"""./dev.sh check: QEMU を画面なしで起動し、COM1 に出るログの行で合否を決める。

  check.py [--app 名前] [--test] [--expect 行]... [--ready 行] [--keys 行 キー,キー]... [--move 行]... [--timeout 秒] [--hold 秒] -- <QEMU のコマンド>

--keys: その行が出たら、キー（QEMU の qcode）を順に押す

成功: home: ready（--ready で変えられる。インストーラーは installer: ready）と --expect の行が出る。--app なら、そのアプリが開く（--test なら「名前: test ok」が出る）。
      そのあと --hold 秒のあいだ、悪い行が出ない
未検証: 有効な期待値がないときは check: skip（終了コード77）
失敗: 悪い行（パニック・crash・out of memory・ドライバの拒否・アプリの終了など）、「名前: test fail」、時間切れ
"""

import argparse
import json
import os
import re
import signal
import socket
import subprocess
import sys
import tempfile
import time

# ログの行は「[秒.ミリ秒] 文」（パニックの行だけは時刻がない）
LINE = re.compile(r"^\[\d+\.\d+\] (.*)$")
BAD = [
    re.compile(r"^kernel panic: "),
    re.compile(r"^panic \S+: "),
    re.compile(r"^crash "),
    re.compile(r"^exit "),
    re.compile(r"^out of memory "),
    re.compile(r"^process: kernel stack overflow "),
    re.compile(r"^driver: .* rejected$"),
    re.compile(r"^home: (?!ready$)"),  # アプリを開けなかった（launcher.rs の fail）
    re.compile(r"^autorun: "),
]
TAIL = 40


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--app")
    parser.add_argument("--test", action="store_true")
    parser.add_argument("--expect", action="append", default=[])
    parser.add_argument("--ready", default="home: ready")
    parser.add_argument("--move", action="append", default=[], metavar="LINE", help="move the mouse after this log line")
    parser.add_argument("--keys", nargs=2, action="append", default=[], metavar=("LINE", "KEYS"))
    parser.add_argument("--timeout", type=float, required=True)
    parser.add_argument("--hold", type=float, default=0)
    parser.add_argument("qemu", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    qemu = args.qemu[1:] if args.qemu[:1] == ["--"] else args.qemu

    with tempfile.TemporaryDirectory() as directory:
        log = os.path.join(directory, "serial.txt")
        open(log, "w").close()
        args.qmp = os.path.join(directory, "qmp")
        process = subprocess.Popen(
            [*qemu, "-serial", f"file:{log}", *(["-qmp", f"unix:{args.qmp},server=on,wait=off"] if args.keys or args.move else [])],
            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE,
        )
        try:
            ok, reason, lines = watch(process, log, args)
        finally:
            if process.poll() is None:
                process.send_signal(signal.SIGTERM)
                try:
                    process.wait(5)
                except subprocess.TimeoutExpired:
                    process.kill()
            # check.py が止めたときの「terminating on signal」は出さない
            error = "\n".join(line for line in process.stderr.read().decode(errors="replace").splitlines() if "terminating on signal" not in line).strip()
    if ok is None:
        print(f"check: skip ({reason})")
        return 77
    if ok:
        print(f"check: ok ({reason})")
        return 0
    print("\n".join(lines[-TAIL:]))
    if error:
        print(error, file=sys.stderr)
    print(f"check: failed ({reason})", file=sys.stderr)
    return 1


def watch(process, log, args):
    start = time.monotonic()
    expected = list(args.expect)
    keys = list(args.keys)
    ready = False
    opened = args.app is None
    tested = not args.test
    skipped = False
    passed_at = None
    lines = []
    with open(log, errors="replace") as serial:
        pending = ""
        while True:
            chunk = serial.read()
            if chunk:
                pending += chunk
                *complete, pending = pending.split("\n")
                for raw in complete:
                    line = raw.rstrip("\r")
                    lines.append(line)
                    # カーネルのパニックは、時刻を付けずに COM1 に直接書かれる
                    match = LINE.match(line)
                    text = match.group(1) if match else line
                    for bad in BAD:
                        if bad.search(text):
                            return False, text, lines
                    if text == args.ready:
                        ready = True
                    if args.app and text == f"open {args.app}":
                        opened = True
                    if args.app and text.startswith(f"{args.app}: test "):
                        if text == f"{args.app}: test skip: no applicable expectations":
                            skipped = True
                        elif text != f"{args.app}: test ok":
                            return False, text, lines
                        tested = True
                    expected = [e for e in expected if e not in text]
                    if text in args.move:
                        args.move.remove(text)
                        qmp(args.qmp, [{"execute": "input-send-event", "arguments": {"events": [
                            {"type": "rel", "data": {"axis": "x", "value": 12}},
                            {"type": "rel", "data": {"axis": "y", "value": -3}},
                        ]}}])
                    for line_keys in [k for k in keys if k[0] == text]:
                        keys.remove(line_keys)
                        press(args.qmp, line_keys[1].split(","))
            elapsed = time.monotonic() - start
            if passed_at is None and ready and opened and tested and not expected:
                passed_at = elapsed
            if passed_at is not None and elapsed - passed_at >= args.hold:
                if skipped:
                    return None, f"{args.app}: no applicable expectations", lines
                return True, f"passed at {passed_at:.1f}s" + (f", then {args.hold:g}s without errors" if args.hold else ""), lines
            if process.poll() is not None:
                return False, f"QEMU exited ({process.returncode})", lines
            if passed_at is None and elapsed > args.timeout:
                missing = [name for name, done in [(args.ready, ready), (f"open {args.app}", opened), (f"{args.app}: test ok", tested)] if not done]
                return False, f"timeout {args.timeout:g}s, missing: {', '.join(missing + expected)}", lines
            time.sleep(0.05)


# QMP でキーを押す
def press(path, keys):
    qmp(path, [{"execute": "send-key", "arguments": {"keys": [{"type": "qcode", "data": key}]}} for key in keys])


def qmp(path, commands):
    with socket.socket(socket.AF_UNIX) as connection:
        connection.connect(path)
        stream = connection.makefile("rw")
        stream.readline()  # あいさつ
        for command in [{"execute": "qmp_capabilities"}] + commands:
            stream.write(json.dumps(command) + "\n")
            stream.flush()
            while not any(word in json.loads(stream.readline()) for word in ("return", "error")):
                pass
            time.sleep(0.2)


if __name__ == "__main__":
    sys.exit(main())
