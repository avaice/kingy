"""変更の前と後の画面を撮り、違うものだけを <out>/<アプリ>--<名前>--<ja か en>--<before か after>.png に置く。変更後には、違う場所に赤い枠を描く
python3 tools/pr_shots.py <比べる元のコミット> <out>"""
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

from mark import mark
from shots import prepare, shoot

ROOT = Path(__file__).resolve().parents[1]
# 変わると、どのアプリの画面も変わりうるもの
RENDER = ["apps/kingy", "apps/webview", "assets/fonts", "crates", "i3engine", "shared", "tools/fonts", "tools/balance_font.py"]


def git(*args, cwd=ROOT):
    return subprocess.run(["git", *args], cwd=cwd, check=True, capture_output=True, text=True).stdout


def main():
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    base, out = git("rev-parse", sys.argv[1]).strip(), Path(sys.argv[2]).resolve()
    out.mkdir(parents=True)
    changed = git("diff", "--name-only", "--no-renames", base, "HEAD").splitlines()
    render = any(path == item or path.startswith(item + "/") for path in changed for item in RENDER)
    apps = {path.split("/")[1] for path in changed if path.startswith("webapps/")}
    if render:
        apps = {path.parent.name for path in ROOT.glob("webapps/*/app.json")}
    apps = sorted(app for app in apps if (ROOT / "webapps" / app / "index.html").exists())
    if not apps:
        return

    with tempfile.TemporaryDirectory() as temp:
        old, work = Path(temp) / "kingy", Path(temp) / "shots"
        git("worktree", "add", "--detach", str(old), base)
        try:
            # 前から CI が用意した apprun があれば、それを使う
            prepare(ROOT, build=False)
            if render:
                git("submodule", "update", "--init", "i3engine", cwd=old)
                prepare(old)
            for app in apps:
                new = ROOT / "webapps" / app
                sides = {"after": (ROOT, new)}
                if (old / "webapps" / app / "index.html").exists():
                    sides["before"] = (old if render else ROOT, old / "webapps" / app)
                images = {}
                for side, (kingy, folder) in sides.items():
                    # 同じ場面を比べられるように、手順はどちらも新しいほうを使う
                    for lang, paths, errors in shoot(kingy, folder, work / side / app, new):
                        for error in errors:
                            print(f"{app} {side} {lang}: {error}")
                        images.update({(path.stem, lang, side): path for path in paths})
                for name, lang in sorted({key[:2] for key in images}):
                    pair = {side: images.get((name, lang, side)) for side in ["before", "after"]}
                    if all(pair.values()) and pair["before"].read_bytes() == pair["after"].read_bytes():
                        continue
                    for side, path in pair.items():
                        if not path:
                            continue
                        target = out / f"{app}--{name}--{lang}--{side}.png"
                        if side == "after" and pair["before"]:
                            mark(pair["before"], path, target)
                        else:
                            shutil.copy(path, target)
                        print(f"{app} {name} {lang} {side}")
        finally:
            git("worktree", "remove", "--force", str(old))


if __name__ == "__main__":
    main()
