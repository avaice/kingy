//! kingy-sdk build [--arch x86_64|x86] [--profile <名前>] [--out <フォルダ>] [cargo の引数...]
//!
//! 今いるフォルダの Cargo パッケージ（ワークスペース）を Kingy のアプリとしてビルドし、
//! 実行ファイルごとに <out>/<名前>.bin を作る。out の既定は target/kingy/<arch>

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::io::{BufRead, BufReader};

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

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    if args.next().as_deref() != Some("build") {
        return Err("usage: kingy-sdk build [--arch x86_64|x86] [--profile <name>] [--out <dir>] [cargo args...]".into());
    }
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
