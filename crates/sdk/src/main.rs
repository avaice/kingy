//! kingy-sdk build [--arch x86_64|x86] [--profile <名前>] [--out <フォルダ>] [cargo の引数...]
//!   今いるフォルダの Cargo パッケージ（ワークスペース）を Kingy のアプリとしてビルドし、
//!   実行ファイルごとに <out>/<名前>.bin を作る。out の既定は target/kingy/<arch>
//!
//! kingy-sdk package <アプリ.bin> [--data <フォルダ>] [--name <名前>] [--out <ファイル>]
//!   アプリと、appdata/<名前>/ に置くデータを .kpkg にまとめる（crates/kpkg）。
//!   名前の既定はアプリのファイル名、out の既定はアプリと同じ場所の <名前>.kpkg。
//!   データのフォルダの中で . で始まるものは入れない

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::io::{self, BufRead, BufReader, BufWriter, Write};

const LINKER_SCRIPT: &str = include_str!("../app.ld");

// どちらにも付ける
const COMMON: &[&str] = &[
    // Linux 用の起動コードやライブラリをつなげずに、rust-lld でリンクする
    "-C", "linker=rust-lld",
    "-C", "linker-flavor=ld.lld",
    "-C", "link-self-contained=no",
    "-C", "link-arg=-nostdlib",
    "-C", "link-arg=-static",
    // 乱数は OS がないので、アプリが用意したものを使ってもらう
    "--cfg", "getrandom_backend=\"custom\"",
    // Kingy は AVX を有効にしていないので、SIMD を使わない計算にする
    "--cfg", "curve25519_dalek_backend=\"serial\"",
];

// OS のない環境向けのターゲット（x86_64-unknown-none）は、小数をソフトウェアで計算するので遅い。
// Linux 向けのターゲットを借りて、小数と SSE を CPU の命令で計算させる（標準ライブラリは使わない）。
// 足りない関数（memcpy など）は kingy クレートが持つ
const X86_64: &[&str] = &[
    // アプリは 512GB 番地に置くので、「今の場所からの距離」で番地を計算するコードにしてもらう
    "-C", "relocation-model=pic",
    // 置く番地は決まっているので、どこにでも置ける形（PIE）にはしない
    "-C", "link-arg=--no-pie",
];

const X86: &[&str] = &[
    "-C", "target-cpu=pentium3",
    "-C", "relocation-model=static",
    "-C", "link-arg=--defsym=KINGY_X86=1",
];

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}

const USAGE: &str = "usage: kingy-sdk build [--arch x86_64|x86] [--profile <name>] [--out <dir>] [cargo args...]
       kingy-sdk package <app.bin> [--data <dir>] [--name <name>] [--out <file>]";

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    match args.next().as_deref() {
        Some("build") => build(args),
        Some("package") => package(args),
        _ => Err(USAGE.into()),
    }
}

fn build(mut args: impl Iterator<Item = String>) -> Result<(), String> {
    let mut arch = "x86_64".to_string();
    let mut profile = "release".to_string();
    let mut out = None;
    let mut cargo_args = Vec::new();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--arch" => arch = args.next().ok_or("--arch needs a value")?,
            "--profile" => profile = args.next().ok_or("--profile needs a value")?,
            "--out" => out = Some(PathBuf::from(args.next().ok_or("--out needs a value")?)),
            _ => cargo_args.push(arg),
        }
    }
    let (target, flags) = match arch.as_str() {
        "x86_64" => ("x86_64-unknown-linux-musl", X86_64),
        "x86" => ("i586-unknown-linux-musl", X86),
        _ => return Err(format!("unknown arch: {arch}")),
    };

    let script = linker_script()?;
    let mut rustflags: Vec<String> = COMMON.iter().chain(flags).map(|flag| flag.to_string()).collect();
    rustflags.push("-C".into());
    rustflags.push(format!("link-arg=-T{}", script.display()));

    let mut child = Command::new(env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
        .args(["build", "--target", target, "--profile", &profile, "--message-format=json-render-diagnostics"])
        .args(&cargo_args)
        .env("CARGO_ENCODED_RUSTFLAGS", rustflags.join("\x1f"))
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|error| format!("cargo: {error}"))?;
    let mut executables = Vec::new();
    for line in BufReader::new(child.stdout.take().unwrap()).lines() {
        let line = line.map_err(|error| error.to_string())?;
        if line.contains("\"reason\":\"compiler-artifact\"") && line.contains("\"kind\":[\"bin\"]") {
            executables.extend(string_field(&line, "executable").map(PathBuf::from));
        }
    }
    if !child.wait().map_err(|error| error.to_string())?.success() {
        return Err("cargo build failed".into());
    }
    if executables.is_empty() {
        return Err("no executable was built".into());
    }

    let out = match out {
        Some(out) => out,
        None => target_dir()?.join("kingy").join(&arch),
    };
    fs::create_dir_all(&out).map_err(|error| format!("{}: {error}", out.display()))?;
    let objcopy = objcopy()?;
    for executable in executables {
        let name = executable.file_stem().unwrap().to_string_lossy().into_owned();
        let bin = out.join(format!("{name}.bin"));
        let status = Command::new(&objcopy).args(["-O", "binary"]).arg(&executable).arg(&bin).status()
            .map_err(|error| format!("{}: {error}", objcopy.display()))?;
        if !status.success() {
            return Err(format!("objcopy failed: {}", executable.display()));
        }
        println!("{}", bin.display());
    }
    Ok(())
}

fn package(mut args: impl Iterator<Item = String>) -> Result<(), String> {
    let mut app = None;
    let mut data = None;
    let mut name = None;
    let mut out = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--data" => data = Some(PathBuf::from(args.next().ok_or("--data needs a value")?)),
            "--name" => name = Some(args.next().ok_or("--name needs a value")?),
            "--out" => out = Some(PathBuf::from(args.next().ok_or("--out needs a value")?)),
            _ if app.is_none() && !arg.starts_with('-') => app = Some(PathBuf::from(arg)),
            _ => return Err(USAGE.into()),
        }
    }
    let app = app.ok_or(USAGE)?;
    let name = match name {
        Some(name) => name,
        None => app.file_stem().and_then(|stem| stem.to_str()).ok_or("--name is needed")?.to_string(),
    };
    let out = out.unwrap_or_else(|| app.with_file_name(format!("{name}.kpkg")));

    let mut head = [0; 4];
    fs::File::open(&app).and_then(|mut file| io::Read::read_exact(&mut file, &mut head)).map_err(|error| format!("{}: {error}", app.display()))?;
    if !kpkg::is_app(&head) {
        return Err(format!("{}: not a Kingy app", app.display()));
    }
    let mut files = Vec::new();
    if let Some(data) = &data {
        collect(data, "", &mut files)?;
    }
    let size = |path: &Path| -> Result<u32, String> {
        let len = fs::metadata(path).map_err(|error| format!("{}: {error}", path.display()))?.len();
        u32::try_from(len).map_err(|_| format!("{}: too large", path.display()))
    };
    let sizes = files.iter().map(|(path, source)| Ok((path.as_str(), size(source)?))).collect::<Result<Vec<_>, String>>()?;
    let table = kpkg::table(&name, size(&app)?, &sizes).map_err(|error| match error {
        kpkg::Error::Name => format!("invalid name: {name} (letters, digits, _ and -, up to {} bytes)", kpkg::NAME_MAX),
        kpkg::Error::Path => "invalid or duplicate data path (names differing only in case are the same)".into(),
        kpkg::Error::App => format!("{}: larger than {} bytes", app.display(), kpkg::APP_MAX),
        kpkg::Error::TooLarge => "the package is larger than 4GB".into(),
        kpkg::Error::Format | kpkg::Error::Version => format!("{error:?}"),
    })?;

    // 途中で失敗したとき壊れたパッケージを残さないように、別の名前で書いてから置き換える
    let partial = out.with_extension("kpkg.partial");
    let write = || -> io::Result<()> {
        let mut writer = BufWriter::new(fs::File::create(&partial)?);
        writer.write_all(&table)?;
        for source in std::iter::once(&app).chain(files.iter().map(|(_, source)| source)) {
            io::copy(&mut fs::File::open(source)?, &mut writer)?;
        }
        writer.into_inner().map_err(|error| error.into_error())?.sync_all()
    };
    if let Err(error) = write().and_then(|()| fs::rename(&partial, &out)) {
        let _ = fs::remove_file(&partial);
        return Err(format!("{}: {error}", out.display()));
    }
    println!("{}", out.display());
    Ok(())
}

// dir の中のファイルを、パスの順に (データのパス, 元のファイル) で集める
fn collect(dir: &Path, prefix: &str, files: &mut Vec<(String, PathBuf)>) -> Result<(), String> {
    let mut entries = fs::read_dir(dir)
        .and_then(|entries| entries.collect::<io::Result<Vec<_>>>())
        .map_err(|error| format!("{}: {error}", dir.display()))?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let name = entry.file_name();
        let name = name.to_str().ok_or_else(|| format!("{}: name is not UTF-8", entry.path().display()))?;
        if name.starts_with('.') {
            continue;
        }
        let path = format!("{prefix}{name}");
        if entry.path().is_dir() {
            collect(&entry.path(), &format!("{path}/"), files)?;
        } else {
            files.push((path, entry.path()));
        }
    }
    Ok(())
}

// リンカスクリプトを一時フォルダに書く。中身が変わればパスも変わるので、cargo がリンクし直す
fn linker_script() -> Result<PathBuf, String> {
    let hash = LINKER_SCRIPT.bytes().fold(0xcbf2_9ce4_8422_2325u64, |hash, byte| (hash ^ byte as u64).wrapping_mul(0x100_0000_01b3));
    let dir = env::temp_dir().join("kingy-sdk").join(format!("{hash:016x}"));
    let path = dir.join("app.ld");
    if fs::read_to_string(&path).ok().as_deref() != Some(LINKER_SCRIPT) {
        fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        fs::write(&path, LINKER_SCRIPT).map_err(|error| format!("{}: {error}", path.display()))?;
    }
    Ok(path)
}

fn target_dir() -> Result<PathBuf, String> {
    let output = Command::new(env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
        .args(["metadata", "--format-version", "1", "--no-deps"])
        .stderr(Stdio::inherit())
        .output()
        .map_err(|error| format!("cargo: {error}"))?;
    let text = String::from_utf8_lossy(&output.stdout);
    string_field(&text, "target_directory").map(PathBuf::from).ok_or_else(|| "cargo metadata failed".into())
}

// rustup の llvm-tools にある rust-objcopy
fn objcopy() -> Result<PathBuf, String> {
    let rustc = |args: &[&str]| -> Result<String, String> {
        let output = Command::new("rustc").args(args).output().map_err(|error| format!("rustc: {error}"))?;
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    };
    let sysroot = rustc(&["--print", "sysroot"])?;
    let version = rustc(&["-vV"])?;
    let host = version.lines().find_map(|line| line.strip_prefix("host: ")).ok_or("rustc -vV has no host")?;
    let path = Path::new(sysroot.trim()).join("lib/rustlib").join(host).join("bin/rust-objcopy");
    if !path.is_file() {
        return Err("rust-objcopy not found: rustup component add llvm-tools".into());
    }
    Ok(path)
}

// JSON の行から "key":"値" の値を取り出す
fn string_field(json: &str, key: &str) -> Option<String> {
    let start = json.find(&format!("\"{key}\":\""))? + key.len() + 4;
    let mut value = String::new();
    let mut chars = json[start..].chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(value),
            '\\' => match chars.next()? {
                'n' => value.push('\n'),
                't' => value.push('\t'),
                other => value.push(other),
            },
            _ => value.push(c),
        }
    }
    None
}
