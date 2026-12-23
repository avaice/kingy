"""アプリの画面を日本語と英語で撮る。test.json の shot の所を撮り、shot がなければ起動した画面を撮る
python3 tools/shots.py <アプリのフォルダ> [手順...] [--size 640x440] [--argument test/a.txt] [--out dir]
  手順: test.json の代わりに流す
  --test: 別のフォルダの test.json と test/ を使う
  --kingy: 別の Kingy の apprun で撮る
  --no-build: apprun があれば、ビルドしない"""
import argparse
import json
import re
import shutil
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

LANGS = ["ja", "en"]
START = ["wait 1000", "shot start"]


def prepare(kingy, build=True):
    """apprun とフォント、かな漢字変換の辞書を用意する"""
    apprun, fonts = kingy / "crates/apprun/target/fast/apprun", kingy / "build/fonts"
    if build or not apprun.exists():
        subprocess.run(["cargo", "build", "--quiet", "--profile", "fast"], cwd=kingy / "crates/apprun", check=True)
    if not (fonts / "sans.ttf").exists():
        fonts.mkdir(parents=True, exist_ok=True)
        for font in (kingy / "assets/fonts").glob("font*.bin"):
            shutil.copy(font, kingy / "build")
        subprocess.run([sys.executable, "tools/balance_font.py", "tools/fonts/NotoSansJP.ttf", "build/fonts/sans.ttf"], cwd=kingy, check=True)
        shutil.copy(kingy / "tools/fonts/NotoSansMono.ttf", fonts / "mono.ttf")
    # 比べる元のコミットには、ないことがある
    if (kingy / "tools/prepare_ime.sh").exists():
        subprocess.run(["bash", "tools/prepare_ime.sh"], cwd=kingy, check=True)
    return apprun


def is_shot(step):
    return (step["step"] if isinstance(step, dict) else step).startswith("shot ")


def shoot(kingy, app, out, test_from=None, steps=None, size=None, argument=None):
    """(言語, 画像, エラー) を返す。元の test.json は変えない"""
    source = test_from or app
    test = json.loads((source / "test.json").read_text()) if (source / "test.json").exists() else {}
    if steps:
        test = {"steps": steps}
    elif not any(is_shot(step) for step in test.get("steps", [])):
        test["steps"] = START
    if size:
        test["size"] = size
    if argument:
        test["argument"] = argument
    # 期待値は言語で変わるので使わない。ないと skip になるので、タイトルを置く
    title = re.search(r"<title>(.*?)</title>", (app / "index.html").read_text())
    test["expect"] = [{"text": "title", "is": title.group(1).strip() if title else ""}]
    shutil.rmtree(out, ignore_errors=True)

    def run(lang):
        copy = out / "app" / lang / app.name
        shutil.copytree(app, copy)
        if source != app and (source / "test").is_dir():
            shutil.rmtree(copy / "test", ignore_errors=True)
            shutil.copytree(source / "test", copy / "test")
        (copy / "test.json").write_text(json.dumps(test, ensure_ascii=False))
        command = [kingy / "crates/apprun/target/fast/apprun", copy, "--test", "--lang", lang, "--out", out / lang]
        result = subprocess.run(command, cwd=kingy, capture_output=True, text=True, timeout=120)
        # タイトルはアプリが言語に合わせて変えるので、その不一致はエラーに数えない
        errors = [line for line in (result.stdout + result.stderr).splitlines()
                  if "status:" in line and "title is" not in line and "test ok" not in line or "[error]" in line]
        shutil.rmtree(out / lang / "disk", ignore_errors=True)
        return lang, sorted((out / lang).glob("*.png")), errors

    with ThreadPoolExecutor() as pool:
        results = list(pool.map(run, LANGS))
    shutil.rmtree(out / "app")
    return results


def main():
    root = Path(__file__).resolve().parents[1]
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("app", type=Path)
    parser.add_argument("steps", nargs="*")
    parser.add_argument("--size", type=lambda s: [int(n) for n in s.split("x")])
    parser.add_argument("--argument")
    parser.add_argument("--out", type=Path)
    parser.add_argument("--test", type=Path)
    parser.add_argument("--kingy", type=Path, default=root)
    parser.add_argument("--no-build", action="store_true")
    args = parser.parse_intermixed_args()

    kingy, app = args.kingy.resolve(), args.app.resolve()
    prepare(kingy, not args.no_build)
    out = (args.out or root / "build/shots" / app.name).resolve()
    failed = False
    for lang, images, errors in shoot(kingy, app, out, args.test and args.test.resolve(), args.steps, args.size, args.argument):
        failed |= bool(errors) or not images
        print(lang, *images, *errors, sep="\n  ")
    sys.exit(failed)


if __name__ == "__main__":
    main()
