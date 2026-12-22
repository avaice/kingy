"""Cargo は、ソースの更新時刻がビルド結果より新しいと作り直す。CI では checkout のたびに全部新しくなるので、
保存してあるビルドのときから中身が変わっていないファイルだけ、時刻を古くする
python3 tools/source_times.py save <一覧>     今のソースの一覧を書く
python3 tools/source_times.py restore <一覧>  一覧と同じ中身のファイルの時刻を古くする。一覧がなければ何もしない"""
import json
import os
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
OLD = 946684800  # 2000-01-01


def sources():
    """パスと中身のハッシュ。checkout したままのファイルだけを入れる"""
    found = {}
    for folder in ["", "i3engine"]:
        git = ["git", "-C", ROOT / folder]
        changed = set(subprocess.check_output([*git, "diff", "--name-only", "-z"], text=True).split("\0"))
        for line in subprocess.check_output([*git, "ls-files", "-s", "-z"], text=True).split("\0")[:-1]:
            info, path = line.split("\t", 1)
            mode, digest, _ = info.split(" ")
            if mode in ("100644", "100755") and path not in changed:
                found[os.path.join(folder, path)] = digest
    return found


def main():
    mode, file = sys.argv[1], Path(sys.argv[2])
    if mode == "save":
        file.write_text(json.dumps(sources()))
    elif mode == "restore":
        if not file.exists():
            return
        saved = json.loads(file.read_text())
        same = [path for path, digest in sources().items() if saved.get(path) == digest]
        for path in same:
            os.utime(ROOT / path, (OLD, OLD))
        print(f"{len(same)} files unchanged")
    else:
        sys.exit(__doc__)


if __name__ == "__main__":
    main()
