#!/usr/bin/env python3
"""実機テスト用の USB を作り、挿した機械を Mac から操作する。

  image                      USB のイメージを作る（build/lab/usb.img）
  flash                      USB メモリに書き込む
  probe                      機器の情報を集める（build/lab/probe/）
  push                       今のソースの Kingy を送る（32bit か 64bit かは CPU に合わせる）
  run 秒数 [アプリ 引数]       Kingy を1回だけ起動し、ログを出す
  result                     前に起動した Kingy のログを出す
  ssh [コマンド]               Linux に入る
"""
import argparse
import getpass
import hashlib
import os
from pathlib import Path
import plistlib
import re
import shlex
import shutil
import struct
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parent.parent
HERE = ROOT / "lab"
OUT = ROOT / "build/lab"
IMAGE = OUT / "usb.img"
VM = OUT / "vm"
CONFIG = Path(os.environ.get("KINGY_LAB_CONFIG", Path.home() / ".config/kingy/lab"))
HOST = os.environ.get("KINGY_LAB_HOST", "kingy-lab.local")
PORT = os.environ.get("KINGY_LAB_PORT", "22")

SECTOR = 512
LAYOUT = (ROOT / "shared/remote_update.rs").read_text()
BOOT_SECTORS, KERNEL_LBA = (int(re.search(rf"^pub const {name}: usize = (\d+);$", LAYOUT, re.M)[1]) for name in ("BOOT_SECTORS", "KERNEL_LBA"))
KINGY_SECTORS = 1 << 20  # Kingy のユーザー領域（512MiB）
CORE_SECTORS = 2048      # GRUB（BIOS 用）の core.img
ARCHES = {"x86_64": ("x86_64-unknown-none", ROOT / "build"), "x86": ("i586-unknown-linux-musl", ROOT / "build/x86")}


def run(*args, **options):
    return subprocess.run([str(arg) for arg in args], check=True, **options)


# --- Kingy ---------------------------------------------------------------

def build_kingy(arch):
    """arch の Kingy を作り、送るファイルを build/lab/kingy-<arch>/ にそろえる"""
    target, build = ARCHES[arch]
    run("./dev.sh", "artifacts", "--release", "--arch", arch, cwd=ROOT)
    env = os.environ | {"KINGY_UPDATE_PUBLIC_KEY": str(build / "update-public.bin")}
    run("cargo", "build", "--profile", "fast", "--target", target, "--features", "lab", "--target-dir", "target/lab", cwd=ROOT / "kernel", env=env)
    sysroot = subprocess.check_output(["rustc", "--print", "sysroot"], text=True).strip()
    objcopy = next(Path(sysroot).glob("lib/rustlib/*/bin/rust-objcopy"))
    out = OUT / f"kingy-{arch}"
    shutil.rmtree(out, ignore_errors=True)
    (out / "boot").mkdir(parents=True)
    run(objcopy, "-O", "binary", ROOT / "kernel/target/lab" / target / "fast/kernel", out / "boot/kernel.bin")
    shutil.copy(build / "stage2.bin", out / "boot")
    shutil.copy(build / "boot.bin", out / "boot")
    (out / "boot/arch").write_text(arch)
    if arch == "x86_64":
        shutil.copy(build / "BOOTX64.EFI", out / "boot")
    listing = subprocess.check_output(
        [sys.executable, "-c", "import remote_update as r\nfor a, p, s in r.user_area(): print(a, p, s or '', sep='\\t')"],
        cwd=ROOT / "tools", env=os.environ | {"KINGY_ARCH": arch}, text=True,
    )
    for line in listing.splitlines():
        action, path, source = line.split("\t")
        destination = out / "area" / path
        if source:
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(source, destination)
        else:
            destination.mkdir(parents=True, exist_ok=True)
    (out / "area/lab").mkdir()
    if (out / "boot/kernel.bin").stat().st_size > (BOOT_SECTORS // 2 - KERNEL_LBA) * SECTOR:
        raise SystemExit("kernel is too large")
    return out


# --- イメージ --------------------------------------------------------------

def vm_ssh(*command, **options):
    return run("ssh", "-q", "-i", VM / "key", "-p", "22922", "-o", f"UserKnownHostsFile={VM / 'known_hosts'}",
               "-o", "StrictHostKeyChecking=accept-new", "-o", "ConnectTimeout=3", "debian@127.0.0.1", *command, **options)


def start_vm():
    """GRUB と Linux を作る Debian の VM。起動していればそのまま使う"""
    def alive():
        try:
            vm_ssh("true", stderr=subprocess.DEVNULL)
            return True
        except subprocess.CalledProcessError:
            return False

    if alive():
        return
    name = "debian-13-genericcloud-arm64.qcow2"
    base = "https://cloud.debian.org/images/cloud/trixie/latest"
    VM.mkdir(parents=True, exist_ok=True)
    if not (VM / "disk.qcow2").exists():
        run("curl", "-fsSL", f"{base}/{name}", "-o", VM / name)
        sums = subprocess.check_output(["curl", "-fsSL", f"{base}/SHA512SUMS"], text=True)
        expected = next(line.split()[0] for line in sums.splitlines() if line.endswith(f" {name}"))
        if hashlib.sha512((VM / name).read_bytes()).hexdigest() != expected:
            raise SystemExit(f"checksum mismatch: {name}")
        if not (VM / "key").exists():
            run("ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "kingy-lab-builder", "-f", VM / "key")
        seed = VM / "seed"
        seed.mkdir(exist_ok=True)
        (seed / "meta-data").write_text("instance-id: kingy-lab\nlocal-hostname: builder\n")
        (seed / "user-data").write_text(f"#cloud-config\nssh_authorized_keys:\n  - {(VM / 'key.pub').read_text()}")
        (VM / "seed.iso").unlink(missing_ok=True)
        run("hdiutil", "makehybrid", "-quiet", "-iso", "-joliet", "-default-volume-name", "cidata", "-o", VM / "seed.iso", seed)
        run("qemu-img", "create", "-q", "-f", "qcow2", "-b", name, "-F", "qcow2", "disk.qcow2", "24G", cwd=VM)
    qemu = Path(shutil.which("qemu-system-aarch64")).resolve()
    subprocess.Popen([
        qemu, "-M", "virt", "-accel", "hvf", "-cpu", "host", "-smp", "6", "-m", "4096", "-display", "none",
        "-serial", "file:serial.log", "-bios", qemu.parent.parent / "share/qemu/edk2-aarch64-code.fd",
        "-drive", "if=virtio,file=disk.qcow2,format=qcow2", "-drive", "if=virtio,file=seed.iso,format=raw,readonly=on",
        "-netdev", "user,id=n,hostfwd=tcp:127.0.0.1:22922-:22", "-device", "virtio-net-pci,netdev=n",
    ], cwd=VM, start_new_session=True, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    for _ in range(60):
        if alive():
            break
        time.sleep(1)
    tools = "mmdebstrap arch-test qemu-user-static binfmt-support squashfs-tools grub-common grub2-common debian-archive-keyring"
    vm_ssh(f"cloud-init status --wait >/dev/null; sudo apt-get update -qq && sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends {tools} >/dev/null")


def build_linux():
    """build/lab/linux/ に、Linux と GRUB をそろえる"""
    start_vm()
    archive = subprocess.run(["tar", "--no-xattrs", "--no-mac-metadata", "-C", HERE, "-cf", "-", "."], check=True, stdout=subprocess.PIPE).stdout
    vm_ssh("rm -rf lab && mkdir lab && tar -C lab -xf - && bash lab/boot.sh", input=archive)
    digest = hashlib.sha256((HERE / "base.sh").read_bytes()).hexdigest()
    linux = OUT / "linux"
    stamp = linux / ".base"
    names = ["boot"]
    if not stamp.exists() or stamp.read_text() != digest:
        vm_ssh(f"""if [ "$(cat out/.base 2>/dev/null)" != {digest} ]; then
            sudo bash lab/base.sh i386 ~/out/i386 >i386.log 2>&1 & a=$!
            sudo bash lab/base.sh amd64 ~/out/amd64 >amd64.log 2>&1 & b=$!
            wait $a && wait $b && echo {digest} > out/.base || {{ tail -n 5 i386.log amd64.log; exit 1; }}
        fi""")
        names += ["i386", "amd64"]
    linux.mkdir(parents=True, exist_ok=True)
    for name in names:
        shutil.rmtree(linux / name, ignore_errors=True)
    with subprocess.Popen(["tar", "-C", linux, "-xf", "-"], stdin=subprocess.PIPE) as tar:
        vm_ssh("tar -C out -cf - " + " ".join(names), stdout=tar.stdin)
        tar.stdin.close()
    stamp.write_text(digest)
    return linux


def grub_mbr(boot, core, core_lba, partitions):
    """GRUB の boot.img と core.img を、core_lba に置く形に直す（grub-bios-setup と同じ）"""
    mbr = bytearray(boot[:SECTOR])
    struct.pack_into("<Q", mbr, 0x5C, core_lba)  # core.img の場所
    mbr[0x66:0x68] = b"\x90\x90"                 # 起動ドライブの番号がおかしい BIOS への対策を有効にする
    mbr[0x1B8:0x1BE] = b"KNGY\0\0"               # Kingy が起動ディスクを見分ける印
    mbr[0x1BE:0x1FE] = bytes(64)
    for index, (active, kind, start, count) in partitions.items():
        struct.pack_into("<B3sB3sII", mbr, 0x1BE + 16 * (index - 1), active, b"\xFE\xFF\xFF", kind, b"\xFE\xFF\xFF", start, count)
    mbr[510:512] = b"\x55\xAA"
    core = bytearray(core)
    struct.pack_into("<Q", core, 0x1F4, core_lba + 1)  # core.img の続きの場所
    return bytes(mbr), bytes(core)


def mtools(command, image, start, *args):
    run(command, "-i", f"{image}@@{start * SECTOR}", *args, env=os.environ | {"MTOOLS_SKIP_CHECK": "1", "LC_ALL": "en_US.UTF-8"})


def config_files():
    """この Mac だけがつなげるように、SSH の鍵を作る"""
    CONFIG.mkdir(parents=True, exist_ok=True, mode=0o700)
    for name in ("key", "host_key"):
        if not (CONFIG / name).exists():
            run("ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", f"kingy-lab-{name}", "-f", CONFIG / name)
    public = " ".join((CONFIG / "host_key.pub").read_text().split()[:2])
    (CONFIG / "known_hosts").write_text(f"kingy-lab {public}\n")


def image():
    kingy = build_kingy("x86_64")
    linux = build_linux()
    config_files()
    assemble(kingy, linux, IMAGE)
    print(f"{IMAGE.relative_to(ROOT)}  {IMAGE.stat().st_size >> 20} MiB")


def assemble(kingy, linux, target):
    lab_start = BOOT_SECTORS + KINGY_SECTORS
    core_start = lab_start  # core.img・Linux の順に置く
    lab_start += CORE_SECTORS
    size = sum(path.stat().st_size for path in linux.rglob("*") if path.is_file())
    lab_sectors = (size * 11 // 10 + (256 << 20)) // SECTOR // 2048 * 2048
    mbr, core = grub_mbr((linux / "boot/boot.img").read_bytes(), (linux / "boot/core.img").read_bytes(), core_start, {
        2: (0x80, 0x0C, BOOT_SECTORS, KINGY_SECTORS),
        3: (0x00, 0x0C, lab_start, lab_sectors),
        4: (0x00, 0xDA, core_start, CORE_SECTORS),
    })
    if len(core) > CORE_SECTORS * SECTOR:
        raise SystemExit("core.img is too large")
    temporary = target.with_suffix(".tmp")
    with temporary.open("wb") as file:
        file.truncate((lab_start + lab_sectors) * SECTOR)
        file.write(mbr)
        file.write((kingy / "boot/stage2.bin").read_bytes())
        file.seek(KERNEL_LBA * SECTOR)
        file.write((kingy / "boot/kernel.bin").read_bytes())
        file.seek((BOOT_SECTORS - 1) * SECTOR)
        file.write(b"KNGYUP1!" + os.urandom(16))
        file.seek(core_start * SECTOR)
        file.write(core)
    mtools("mformat", temporary, BOOT_SECTORS, "-F", "-T", KINGY_SECTORS, "-H", BOOT_SECTORS, "-v", "KINGY", "::")
    mtools("mcopy", temporary, BOOT_SECTORS, "-s", *(kingy / "area").iterdir(), "::/")
    with tempfile.TemporaryDirectory(dir=OUT) as directory:
        lab = Path(directory)
        shutil.copytree(linux / "boot/EFI", lab / "EFI")
        shutil.copytree(linux / "boot/grub", lab / "boot/grub")
        (lab / "EFI/kingy").mkdir()
        shutil.copy(kingy / "boot/BOOTX64.EFI", lab / "EFI/kingy")
        (lab / "kingy").mkdir()
        shutil.copy(kingy / "boot/boot.bin", lab / "kingy")
        shutil.copy(kingy / "boot/arch", lab / "kingy")
        for arch in ("i386", "amd64"):
            (lab / "live" / arch).mkdir(parents=True)
            for name in ("vmlinuz", "initrd", "filesystem.squashfs"):
                os.link(linux / arch / name, lab / "live" / arch / name)
            shutil.copy(linux / "boot/zz-kingy.squashfs", lab / "live" / arch)
        shutil.copy(linux / "boot/kingy.cpio", lab / "live")
        (lab / "config").mkdir()
        shutil.copy(CONFIG / "host_key", lab / "config")
        shutil.copy(CONFIG / "key.pub", lab / "config/authorized_keys")
        mtools("mformat", temporary, lab_start, "-F", "-T", lab_sectors, "-H", lab_start, "-v", "KINGYLAB", "::")
        mtools("mcopy", temporary, lab_start, "-s", *lab.iterdir(), "::/")
    temporary.rename(target)


# --- 書き込み ---------------------------------------------------------------

def wifi_config():
    ssid = input("Wi-Fi の名前: ")
    password = getpass.getpass("パスワード: ")
    if not 1 <= len(ssid.encode()) <= 32 or not 8 <= len(password.encode()) <= 63:
        raise SystemExit("Wi-Fi の名前かパスワードの長さが正しくありません")
    # パスワードそのものは USB に残さない
    psk = hashlib.pbkdf2_hmac("sha1", password.encode(), ssid.encode(), 4096, 32).hex()
    return (f"ctrl_interface=/run/wpa_supplicant\ncountry=JP\nnetwork={{\n    ssid={ssid.encode().hex()}\n    scan_ssid=1\n"
            f"    key_mgmt=WPA-PSK WPA-PSK-SHA256\n    ieee80211w=1\n    psk={psk}\n}}\n")


def flash():
    if not IMAGE.exists():
        raise SystemExit("先に image を実行してください")
    names = plistlib.loads(subprocess.check_output(["diskutil", "list", "-plist", "external", "physical"]))["WholeDisks"]
    disks = [plistlib.loads(subprocess.check_output(["diskutil", "info", "-plist", name])) for name in names]
    if not disks:
        raise SystemExit("USBメモリが見つかりません")
    for number, info in enumerate(disks, 1):
        print(f"{number}) {info['DeviceIdentifier']}  {info['MediaName']} ({info['TotalSize'] / 1e9:.1f} GB)")
    choice = input("番号: ")
    if not choice.isdigit() or not 1 <= int(choice) <= len(disks):
        raise SystemExit(1)
    info = disks[int(choice) - 1]
    if info["TotalSize"] < IMAGE.stat().st_size:
        raise SystemExit("USBメモリの容量が足りません")
    config = wifi_config()
    if input(f"{info['MediaName']} の中身はすべて消えます。続けますか？ [y/N] ").lower() != "y":
        raise SystemExit(1)
    with tempfile.TemporaryDirectory(dir=OUT) as directory:
        copy = Path(directory, "usb.img")
        run("cp", "-c", IMAGE, copy)
        wifi = Path(directory, "wifi.conf")
        wifi.write_text(config)
        with copy.open("rb") as file:
            start = struct.unpack_from("<I", file.read(SECTOR), 0x1CE + 16 + 8)[0]
        mtools("mcopy", copy, start, "-o", wifi, "::/config/wifi.conf")
        run("sudo", "-v")
        # 選んでからここまでの間に、別のディスクに入れ替わっていないか
        now = plistlib.loads(subprocess.check_output(["diskutil", "info", "-plist", info["DeviceIdentifier"]]))
        if any(now.get(key) != info.get(key) for key in ("DeviceTreePath", "MediaName", "TotalSize", "Internal")):
            raise SystemExit("USBメモリが入れ替わりました")
        run("diskutil", "unmountDisk", info["DeviceIdentifier"])
        run("sudo", "dd", f"if={copy}", f"of=/dev/r{info['DeviceIdentifier']}", "bs=4m", "status=progress")
    run("diskutil", "eject", info["DeviceIdentifier"])


# --- 実機の操作 --------------------------------------------------------------

def ssh_command():
    return ["ssh", "-q", "-i", str(CONFIG / "key"), "-p", PORT, "-o", "HostKeyAlias=kingy-lab", "-o", f"UserKnownHostsFile={CONFIG / 'known_hosts'}",
            "-o", "StrictHostKeyChecking=yes", "-o", "BatchMode=yes", "-o", "ConnectTimeout=5", "-o", "ServerAliveInterval=5"]


def remote(*command, **options):
    return subprocess.run([*ssh_command(), f"root@{HOST}", *command], **options)


def boot_id():
    try:
        done = remote("cat /proc/sys/kernel/random/boot_id", stdout=subprocess.PIPE, timeout=15)
    except subprocess.TimeoutExpired:
        return None
    return done.stdout.strip() if done.returncode == 0 else None


def push(arch):
    if boot_id() is None:
        raise SystemExit(f"{HOST} につながりません")
    if arch is None:
        arch = "x86" if remote("grep -qw lm /proc/cpuinfo").returncode else "x86_64"
    kingy = build_kingy(arch)
    # 変わったファイルだけを送る。前に送ったドライバは、残っていると読み込まれるので消す
    (kingy / "area/system/drivers").mkdir(parents=True, exist_ok=True)
    for source, target, options in (
        ("area", "/kingy", ["--checksum", "--inplace"]),
        ("area/system/drivers", "/kingy/system/drivers", ["--checksum", "--inplace", "--delete"]),
        ("boot", "/run/kingy-boot", ["--delete"]),
    ):
        run("rsync", "-r", *options, "-e", shlex.join(ssh_command()), f"{kingy / source}/", f"root@{HOST}:{target}/")
    if remote("kingy-lab install").returncode:
        raise SystemExit("送れませんでした")


def run_kingy(seconds, autorun):
    before = boot_id()
    if before is None:
        raise SystemExit(f"{HOST} につながりません")
    if remote(shlex.join(["kingy-lab", "boot", str(seconds), *autorun])).returncode:
        raise SystemExit(1)
    end = time.time() + seconds + 300  # Linux の起動2回分と、固まったときの再起動を待つ
    while time.time() < end:
        time.sleep(5)
        now = boot_id()
        if now and now != before:
            raise SystemExit(remote("kingy-lab result").returncode)
    raise SystemExit("Linux に戻りませんでした")


def probe():
    done = remote("kingy-lab probe", stdout=subprocess.PIPE)
    if done.returncode:
        raise SystemExit(1)
    model = remote("cat /sys/class/dmi/id/sys_vendor /sys/class/dmi/id/product_name 2>/dev/null", stdout=subprocess.PIPE, text=True).stdout
    name = re.sub(r"[^A-Za-z0-9]+", "-", model).strip("-") or "unknown"
    out = OUT / "probe" / name
    shutil.rmtree(out, ignore_errors=True)
    out.mkdir(parents=True)
    run("tar", "-C", out, "--strip-components", "1", "-xzf", "-", input=done.stdout)
    print(out.relative_to(ROOT))


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    for name in ("image", "flash", "probe", "result"):
        commands.add_parser(name)
    commands.add_parser("push").add_argument("--arch", choices=ARCHES)
    runner = commands.add_parser("run")
    runner.add_argument("seconds", type=int)
    runner.add_argument("autorun", nargs=argparse.REMAINDER)
    commands.add_parser("ssh").add_argument("args", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    if args.command == "push":
        push(args.arch)
    elif args.command == "run":
        run_kingy(args.seconds, args.autorun)
    elif args.command == "ssh":
        raise SystemExit(remote(*args.args).returncode)
    elif args.command == "result":
        raise SystemExit(remote("kingy-lab result").returncode)
    else:
        {"image": image, "flash": flash, "probe": probe}[args.command]()


main()
