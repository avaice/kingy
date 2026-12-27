"""Build signed update packages and serve a private snapshot of those files."""

import argparse
import gzip
from hashlib import sha256
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import os
from pathlib import Path
import shutil
import socket
import struct
import subprocess
import tempfile

from pack_driver import pack


ROOT = Path(__file__).resolve().parent.parent
COMMON = ROOT / "build"
X86 = os.environ.get("KINGY_ARCH") == "x86"
BUILD = COMMON / "x86" if X86 else COMMON
KEY = Path(os.environ.get("KINGY_UPDATE_KEY", Path.home() / ".config/kingy/update-key.pem"))
REPLACE, SEED, DIRECTORY = range(3)
# 前のカーネルが REPLACE を受け付けないファイル。SEED で送り、あれば上書きする
RENEWED = {
    "system/lm.bin": "lm.bin",
    "system/fonts/font18.bin": "font18.bin",
} | {
    f"system/fonts/{name}.ttf": f"fonts/{name}.ttf"
    for name in ("sans", "mono", "emoji", "symbols")
}
# インストーラーが入れたアプリは、appdata/<名前>/ に入れたファイルの一覧を残す（apps/webview/src/unpack.rs）
INSTALLED = "appdata/{}/.kpkg"
# ドライバ（drivers/src/bin/）。前のカーネルが REPLACE を受け付けないので、SEED で送り、あれば上書きする
DRIVERS = "system/drivers/"
DRIVER_NAMES = sorted(
    path.stem for path in (ROOT / "drivers/src/bin").iterdir() if path.is_dir() or path.suffix == ".rs"
)
DRIVER_TARGET = "i586-unknown-linux-musl" if X86 else "x86_64-unknown-none"
DRIVER_PROFILE = os.environ.get("KINGY_PROFILE", "release")  # dev.sh が渡す（release か fast）
AREA_LIMIT = 224 * 1024 * 1024  # shared/remote_update.rs と同じ
APP_LIMIT = 16 << 20  # カーネルが受け付けるアプリの大きさ（kernel の user::APP_SIZE）。2.0-beta1 までは 12 MiB


def openssl():
    candidates = (
        os.environ.get("KINGY_OPENSSL"),
        "/opt/homebrew/opt/openssl@3/bin/openssl",
        "/usr/local/opt/openssl@3/bin/openssl",
        shutil.which("openssl"),
        "/opt/zerobrew/bin/openssl",
    )
    for candidate in filter(None, candidates):
        try:
            version = subprocess.check_output([candidate, "version"], stderr=subprocess.DEVNULL)
        except (OSError, subprocess.CalledProcessError):
            continue
        if version.startswith((b"OpenSSL 3.", b"OpenSSL 4.")):
            return candidate
    raise SystemExit("OpenSSL 3 or later is needed. On macOS: brew install openssl@3")


def prepare_key():
    binary = openssl()
    if not KEY.exists():
        KEY.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
        with tempfile.TemporaryDirectory(dir=KEY.parent) as directory:
            temporary = Path(directory, "key.pem")
            subprocess.run([binary, "genpkey", "-algorithm", "ED25519", "-out", temporary], check=True)
            temporary.chmod(0o600)
            try:
                os.link(temporary, KEY)
            except FileExistsError:
                pass
    der = subprocess.check_output([binary, "pkey", "-in", KEY, "-pubout", "-outform", "DER"])
    if len(der) != 44 or der[:12] != bytes.fromhex("302a300506032b6570032100"):
        raise SystemExit("The update key must be an Ed25519 private key")
    return binary, der[12:]


def sign(binary, message):
    with tempfile.TemporaryDirectory() as directory:
        message_path = Path(directory, "message")
        message_path.write_bytes(message)
        signature = subprocess.check_output(
            [binary, "pkeyutl", "-sign", "-rawin", "-inkey", KEY, "-in", message_path]
        )
    if len(signature) != 64:
        raise SystemExit("Invalid Ed25519 signature")
    return signature


def write_public_key():
    binary, public_key = prepare_key()
    # 同じ鍵なら書かない（書くとカーネルが作り直される）
    public = BUILD / "update-public.bin"
    if not public.exists() or public.read_bytes() != public_key:
        public.write_bytes(public_key)
    return binary, public_key


def prepare_drivers():
    """Write the public key and the signed drivers."""
    binary, public_key = write_public_key()
    directory = BUILD / "drivers"
    # 同じ鍵で署名した中身と変わらなければ、署名し直さない
    signed_with = directory / ".key"
    same_key = signed_with.exists() and signed_with.read_bytes() == public_key
    if not same_key:
        shutil.rmtree(directory, ignore_errors=True)
    directory.mkdir(exist_ok=True)
    for path in directory.iterdir():
        if path.name not in DRIVER_NAMES and path != signed_with:
            path.unlink()
    for name in DRIVER_NAMES:
        driver = pack((ROOT / "drivers/target" / DRIVER_TARGET / DRIVER_PROFILE / name).read_bytes())
        path = directory / name
        if same_key and path.exists() and path.read_bytes()[:-64] == driver:
            continue
        path.write_bytes(driver + sign(binary, b"KNGYDRV1" + sha256(driver).digest()))
    signed_with.write_bytes(public_key)
    return binary, public_key


def pack_parts(*parts):
    return struct.pack("<" + "I" * len(parts), *(len(part) for part in parts)) + b"".join(parts)


def package(binary, data):
    header = struct.pack("<8sII32s", b"KNGYPKG3", int(X86), len(data), sha256(data).digest())
    return b"".join((header, sign(binary, header), data))


def runs_here(driver):
    """Whether a driver file (crates/driver/src/abi.rs) is for the CPU being built."""
    with driver.open("rb") as file:
        return file.read(12)[8:] == struct.pack("<I", 32 if X86 else 64)


def user_area():
    """Yield (action, destination, source) in installation order."""
    for main in sorted((ROOT / "apps").glob("*/src/main.rs")):
        name = main.parent.parent.name
        yield REPLACE, f"apps/{name}", BUILD / ("driverhost.signed" if name == "driverhost" else f"{name}.bin")
    for manifest in sorted((ROOT / "webapps").glob("*/app.json")):
        name = manifest.parent.name
        yield REPLACE, f"apps/{name}", BUILD / name
    for size in (16, 24):
        yield REPLACE, f"system/fonts/font{size}.bin", COMMON / f"font{size}.bin"
    for name in ("dict.txt", "sentdict.bin", "ime-licenses.txt", "KNGYUPD.SIG"):
        yield REPLACE, f"system/{name}", (BUILD if name == "KNGYUPD.SIG" else COMMON) / name
    for name in ("KingyGM.kgm", "KingyGM-LICENSE.txt"):
        yield REPLACE, f"system/media/{name}", ROOT / "assets/kingygm" / name
    for path, source in RENEWED.items():
        yield SEED, path, COMMON / source
    for source in sorted((COMMON / "fonts").glob("*.txt")):
        yield SEED, f"system/fonts/{source.name}", source
    yield DIRECTORY, DRIVERS.rstrip("/"), None
    for name in DRIVER_NAMES:
        yield SEED, f"{DRIVERS}{name}", BUILD / "drivers" / name
    yield DIRECTORY, "downloads", None
    for space in ("docs", "default_user_space", "custom_user_space"):
        root = ROOT / space
        if not root.is_dir():
            continue
        if space == "docs":
            yield DIRECTORY, "docs", None
        base = ROOT if space == "docs" else root
        for source in sorted(root.rglob("*")):
            if source.name == ".DS_Store":
                continue
            path = source.relative_to(base).as_posix()
            if source.is_symlink():
                raise SystemExit(f"Symbolic links are unsupported in {space}: {path}")
            if source.is_dir():
                yield DIRECTORY, path, None
            elif source.is_file():
                if path.startswith(DRIVERS) and not runs_here(source):
                    continue
                yield SEED, path, source


def area_entries():
    entries = list(user_area())
    for _, path, _ in entries:
        if len(path.encode()) > 256 or any(
            not 1 <= len(part.encode("utf-16-le")) // 2 <= 32
            or part[0] == " " or part[-1] in " ."
            or any(ord(char) < 32 or char in '"*/:<>?\\|' for char in part)
            for part in path.split("/")
        ):
            raise SystemExit(f"Unsupported FAT32 name: {path}")
    return entries


def area_payload():
    payload = bytearray()
    for action, path, source in area_entries():
        name = path.encode()
        data = source.read_bytes() if source else b""
        if DRIVER_PROFILE == "release" and path.startswith("apps/") and len(data) > APP_LIMIT:
            raise SystemExit(f"{path} exceeds {APP_LIMIT >> 20} MiB, the limit of the kernel")
        payload.extend(struct.pack("<BHI", action, len(name), len(data)))
        payload.extend(name)
        payload.extend(data)
    if len(payload) > AREA_LIMIT:
        raise SystemExit(f"The user area update exceeds {AREA_LIMIT >> 20} MiB")
    return payload


def install_area(image):
    def mtools(command, *args, **kwargs):
        return subprocess.run([command, "-i", image, *args], check=True, **kwargs)

    def exists(path):
        result = subprocess.run(
            ["mdir", "-i", image, "-b", f"::/{path}"],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )
        return result.returncode == 0

    entries = area_entries()
    with tempfile.TemporaryDirectory() as directory:
        managed = Path(directory)
        for action, path, source in entries:
            if action == REPLACE:
                destination = managed / path
                destination.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(source, destination)
        mtools("mcopy", "-s", "-o", managed / "system", "::/")
        # インストーラーで入れたアプリは残す（Kingy に同じ名前のアプリがあれば、そちらにする）
        if exists("apps/"):
            names = subprocess.check_output(["mdir", "-b", "-i", image, "::/apps/"], text=True).split("::/apps/")[1:]
            for name in (name.strip() for name in names):
                if not (managed / "apps" / name).exists() and exists(INSTALLED.format(name)):
                    mtools("mcopy", f"::/apps/{name}", managed / "apps" / name)
        if exists("apps"):
            mtools("mdeltree", "::/apps")
        mtools("mcopy", "-s", managed / "apps", "::/")
        for overlay in ("system/media/KNGYMIDI.UPD", "system/KNGYDICT.UPD"):
            if exists(overlay):
                mtools("mdel", f"::/{overlay}")
        # ドライバは入れ直す
        if exists(DRIVERS):
            mtools("mdeltree", f"::/{DRIVERS.rstrip('/')}")
        # 使わなくなったフォントを消す
        names = subprocess.check_output(["mdir", "-b", "-i", image, "::/system/fonts/"], text=True).split("::/system/fonts/")[1:]
        for name in (name.strip() for name in names):
            if name.lower().endswith(".kwf") or name.lower() in ("font32.bin", "font36.bin", "font48.bin"):
                mtools("mdel", f"::/system/fonts/{name}")
        blocked = []
        for action, path, source in entries:
            if action == REPLACE or any(path.startswith(parent + "/") for parent in blocked):
                continue
            if action == DIRECTORY:
                if not exists(path):
                    mtools("mmd", f"::/{path}")
                elif not exists(path + "/"):
                    blocked.append(path)
            elif path.startswith(DRIVERS) or path in RENEWED or not exists(path):
                mtools("mcopy", "-D", "o", source, f"::/{path}")


def local_address():
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sock:
        try:
            sock.connect(("192.0.2.1", 9))
            return sock.getsockname()[0]
        except OSError:
            return "127.0.0.1"


def system_package():
    binary, public_key = prepare_key()
    if (BUILD / "update-public.bin").read_bytes() != public_key:
        raise SystemExit("The signing key changed during the build")
    return package(binary, pack_parts((BUILD / "kernel.bin").read_bytes(), area_payload()))


def serve(bind, port):
    resources = {"/system.upd": system_package()}

    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            data = resources.get(self.path)
            if data is None:
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header("Content-Type", "application/octet-stream")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            try:
                self.wfile.write(data)
            except (BrokenPipeError, ConnectionResetError):
                pass

    with ThreadingHTTPServer((bind, port), Handler) as server:
        address = local_address() if bind == "0.0.0.0" else bind
        print(f"Kingy update server: {address}:{server.server_port}", flush=True)
        try:
            server.serve_forever()
        except KeyboardInterrupt:
            pass


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    subparsers = parser.add_subparsers(dest="action", required=True)
    subparsers.add_parser("key", help="write the public key only")
    subparsers.add_parser("prepare")
    subparsers.add_parser("drivers", help="sign the drivers only")
    install = subparsers.add_parser("install-area")
    install.add_argument("image")
    release = subparsers.add_parser("package", help="write the gzipped update package for a release")
    release.add_argument("output", type=Path)
    server = subparsers.add_parser("serve")
    server.add_argument("--bind", default="0.0.0.0")
    server.add_argument("--port", type=int, default=8080)
    args = parser.parse_args()
    if args.action == "key":
        write_public_key()
    elif args.action == "drivers":
        prepare_drivers()
    elif args.action == "prepare":
        binary, public_key = prepare_drivers()
        host = (BUILD / "driverhost.bin").read_bytes()
        (BUILD / "driverhost.signed").write_bytes(host + sign(binary, b"KNGYJSH1" + sha256(host).digest()))
        # 更新アプリ（システム）のパッケージと、それを動かすランタイムの組に署名する（変わらなければそのまま）
        message = b"KNGYAPP2" + b"".join(
            sha256((BUILD / name).read_bytes()).digest() for name in ("sysinfo", "webapp.bin")
        )
        signature, signed = BUILD / "KNGYUPD.SIG", BUILD / "KNGYUPD.SIG.src"
        if not (signature.exists() and signed.exists() and signed.read_bytes() == public_key + message):
            signature.write_bytes(sign(binary, message))
            signed.write_bytes(public_key + message)
    elif args.action == "install-area":
        install_area(args.image)
    elif args.action == "package":
        args.output.write_bytes(gzip.compress(system_package(), mtime=0))
    else:
        serve(args.bind, args.port)


if __name__ == "__main__":
    main()
