"""アプリの画面を日本語と英語で撮る（元の test.json は変えない）
python3 shots.py <アプリのフォルダ> [手順...] [--size 640x440] [--argument test/a.txt]
手順は test.json の steps と同じ。省略時は起動直後だけを撮る"""
import argparse
import json
import re
import shutil
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

KINGY = Path(__file__).resolve().parents[3]
APPRUN = KINGY / "crates/apprun/target/fast/apprun"
FONTS = KINGY / "build/fonts"

parser = argparse.ArgumentParser()
parser.add_argument("app", type=Path)
parser.add_argument("steps", nargs="*", default=["wait 500", "shot start"])
parser.add_argument("--size", default="640x440")
parser.add_argument("--argument")
args = parser.parse_intermixed_args()

app = args.app.resolve()
out = KINGY / "build/design-review" / app.name
shutil.rmtree(out, ignore_errors=True)

if not APPRUN.exists():
    subprocess.run(["cargo", "build", "--profile", "fast"], cwd=KINGY / "crates/apprun", check=True)
if not (FONTS / "sans.ttf").exists():
    FONTS.mkdir(parents=True, exist_ok=True)
    for font in (KINGY / "assets/fonts").glob("font*.bin"):
        shutil.copy(font, KINGY / "build")
    subprocess.run([sys.executable, "tools/balance_font.py", "tools/fonts/NotoSansJP.ttf", "build/fonts/sans.ttf"], cwd=KINGY, check=True)
    shutil.copy(KINGY / "tools/fonts/NotoSansMono.ttf", FONTS / "mono.ttf")

# 期待値がないと skip になるので、必ず成り立つものを1つ置く
test = {"size": [int(n) for n in args.size.split("x")], "steps": args.steps, "expect": [{"text": "title", "is": ""}]}
title = re.search(r"<title>(.*?)</title>", (app / "index.html").read_text())
test["expect"][0]["is"] = title.group(1).strip() if title else ""
if args.argument:
    test["argument"] = args.argument


def shoot(lang):
    copy = out / "app" / lang / app.name
    shutil.copytree(app, copy)
    (copy / "test.json").write_text(json.dumps(test, ensure_ascii=False))
    command = [APPRUN, copy, "--test", "--lang", lang, "--out", out / lang]
    return subprocess.run(command, cwd=KINGY, capture_output=True, text=True, timeout=120)


failed = False
with ThreadPoolExecutor() as pool:
    for lang, result in zip(["ja", "en"], pool.map(shoot, ["ja", "en"])):
        log = result.stdout + result.stderr
        # タイトルはアプリが言語に合わせて変えるので、その不一致は失敗に数えない
        errors = [line for line in log.splitlines() if "status:" in line and "title is" not in line and "test ok" not in line or "[error]" in line]
        failed |= bool(errors)
        print(lang, *(sorted(str(p) for p in (out / lang).glob("*.png"))), *errors, sep="\n  ")
sys.exit(failed)
