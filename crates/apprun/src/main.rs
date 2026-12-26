//! HTML アプリを Mac の上で動かし、手順どおりに操作して、画面を PNG に書く
//!   cargo run --profile fast -- <webapps/名前> [手順...] [--size 800x600] [--scale 125] [--lang ja] [--out build/apprun] [--timeout 60] [--usb dir] [--seed dir] [--arg path] [--disk-size MB] [--wifi none|no-firmware|ready] [--block host,host] [--window]
//! --size: 最初の画面の大きさ。アプリが window.resizeTo で変えたら、その大きさになる
//! --scale: 画面の倍率（%。既定は 100）。--size は画素の数
//! --arg: 開くファイル（kingy.argument）
//! --disk-size: ユーザー領域の大きさ（MB。既定は 256）。空き容量は、これから <out>/disk の中身を引いたもの
//!   手順: "wait 500" "key Tab" "key Ctrl+s" "key Down 3" "text abc" "hold Ctrl" "release Ctrl" "click 120 80" "shot 名前"
//! --window: Mac の窓に出して手で操作する（手順・時間切れはない。時刻は実際のもの）
//! --test: アプリの test.json を流す（手順・--size は渡さない）。--wifi の既定は none。期待どおりなら status: test ok で終わる
//! 時刻は仮のもの（アプリが入力を待つたびに進む）。ファイルは <out>/disk（毎回 default_user_space から作り直す）
use apprun::{host, script};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

fn usage() -> ! {
    eprintln!("usage: apprun <webapps/name> [steps...] [--size WxH] [--scale %] [--lang en|ja] [--out dir] [--timeout s] [--usb dir] [--seed dir] [--arg path] [--disk-size MB] [--wifi none|no-firmware|ready] [--block host,host] [--window] [--test]");
    std::process::exit(2);
}

fn collect(root: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) -> std::io::Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.collect::<Result<_, _>>()?;
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let path = e.path();
        if e.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        if path.is_dir() {
            collect(root, &path, out)?;
        } else {
            let rel = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            out.push((rel, std::fs::read(&path)?));
        }
    }
    Ok(())
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    if !from.is_dir() {
        return Ok(());
    }
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        if e.file_name() == ".DS_Store" {
            continue;
        }
        let target = to.join(e.file_name());
        if e.path().is_dir() {
            copy_dir(&e.path(), &target)?;
        } else {
            std::fs::copy(e.path(), target)?;
        }
    }
    Ok(())
}

// コンマで区切ったホスト
fn hosts(list: &str) -> Vec<String> {
    list.split(',').filter(|host| !host.is_empty()).map(String::from).collect()
}

fn fail(message: &str) -> ! {
    eprintln!("{message}");
    std::process::exit(1);
}

// --connector <アプリ> <コネクタ> <パッケージ> <disk> <言語> <ユーザー領域の大きさ（バイト）> <つながせないホスト> [USB メモリのフォルダ]: host.rs の call が起動する。標準入力の要求を渡し、返事を標準出力に書く
fn connector(root: PathBuf, args: &[String]) {
    let [name, connector, package, disk, lang, disk_size, block, usb @ ..] = args else { usage() };
    let bytes = std::fs::read(package).unwrap_or_else(|e| fail(&format!("{package}: {e}")));
    let permissions = package::Package::open(&bytes).and_then(|p| p.connector_permissions(connector)).unwrap_or_else(|| usage());
    let mut request = Vec::new();
    std::io::stdin().read_to_end(&mut request).unwrap_or_else(|e| fail(&e.to_string()));
    let disk = PathBuf::from(disk);
    // browser: 通信に合わせて実際の時刻で動く
    host::start(host::Setup { root, out: disk.clone(), disk, usb: usb.first().map(PathBuf::from), name: name.clone(), package: bytes.clone(), size: (16, 16), scale: 100, lang: lang.parse().unwrap_or_else(|_| usage()), steps: Vec::new(), timeout: 0, window: false, test: false, browser: true, wifi: host::Wifi::None, touchpad: false, battery: false, connections: false, block: hosts(block), disk_size: disk_size.parse().unwrap_or_else(|_| usage()) });
    kingy::drop_permissions(permissions);
    let reply = webview::connector::serve(name, &bytes, connector, &request);
    std::io::stdout().write_all(reply.as_bytes()).unwrap_or_else(|e| fail(&e.to_string()));
}

fn main() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|arg| arg == "--connector") {
        return connector(root, &args[1..]);
    }
    let mut args = args.into_iter();
    let (mut app, mut steps) = (None, Vec::new());
    let (mut size, mut lang, mut out, mut timeout) = ((800, 600), 0, root.join("build/apprun"), 60);
    let mut window = false;
    let mut test = false;
    let mut wifi = None;
    let mut block = Vec::new();
    let mut usb = None; // 外部の USB メモリ（usb1:）にするフォルダ
    let mut seed: Option<PathBuf> = None; // ファイルに足すフォルダ
    let mut argument = None;
    let mut disk_size: u64 = 256;
    let mut scale: u64 = 100;
    while let Some(arg) = args.next() {
        let mut value = || args.next().unwrap_or_else(|| usage());
        match arg.as_str() {
            "--size" => {
                let v = value();
                let (w, h) = v.split_once('x').unwrap_or_else(|| usage());
                size = (w.parse().unwrap_or_else(|_| usage()), h.parse().unwrap_or_else(|_| usage()));
            }
            "--scale" => scale = value().parse().unwrap_or_else(|_| usage()),
            "--lang" => lang = (value() == "ja") as u64,
            "--out" => out = PathBuf::from(value()),
            "--timeout" => timeout = value().parse().unwrap_or_else(|_| usage()),
            "--usb" => usb = Some(PathBuf::from(value())),
            "--seed" => seed = Some(PathBuf::from(value())),
            "--arg" => argument = Some(value()),
            "--disk-size" => disk_size = value().parse().unwrap_or_else(|_| usage()),
            "--wifi" => wifi = Some(match value().as_str() {
                "none" => host::Wifi::None,
                "no-firmware" => host::Wifi::NoFirmware,
                "ready" => host::Wifi::Ready,
                _ => usage(),
            }),
            "--block" => block = hosts(&value()),
            "--window" => window = true,
            "--test" => test = true,
            _ if arg.starts_with("--") => usage(),
            _ if app.is_none() => app = Some(PathBuf::from(arg)),
            _ => steps.push(script::parse(&arg).unwrap_or_else(|e| fail(&format!("{arg}: {e}")))),
        }
    }
    let app = app.unwrap_or_else(|| usage());
    if test && (window || !steps.is_empty()) {
        usage();
    }
    let test = test.then(|| {
        let path = app.join(webview::test::FILE);
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| fail(&format!("{}: {e}", path.display())));
        webview::test::parse(&text).unwrap_or_else(|e| fail(&e))
    });
    if let Some(test) = &test {
        size = test.size;
    }
    // test.json は、Wi-Fi のない QEMU（./dev.sh check）と同じ画面になるように、既定を none にする
    // （トラックパッドも同じ。test.json の touchpad でつなぐ）
    let touchpad = test.as_ref().is_none_or(|test| test.touchpad);
    let battery = test.as_ref().is_some_and(|test| test.battery);
    let connections = test.as_ref().is_some_and(|test| test.connections);
    let wifi = wifi.unwrap_or(if test.is_some() { host::Wifi::None } else { host::Wifi::Ready });
    let name = app.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| usage());

    let mut files = Vec::new();
    if let Err(e) = collect(&app, &app, &mut files) {
        fail(&format!("{}: {e}", app.display()));
    }
    let bytes = package::pack(&files).unwrap_or_else(|e| fail(&format!("{}:\n{e}", app.display())));

    let disk = out.join("disk");
    let _ = std::fs::remove_dir_all(&disk);
    if let Err(e) = copy_dir(&root.join("docs"), &disk.join("docs")) {
        fail(&format!("docs: {e}"));
    }
    for space in ["default_user_space", "custom_user_space"] {
        if let Err(e) = copy_dir(&root.join(space), &disk) {
            fail(&format!("{space}: {e}"));
        }
    }
    // Kingy の上（./dev.sh check）と同じく、test/ を tests/<名前>/ に置く
    if test.is_some() {
        let dir = disk.join(webview::test::DIR).join(&name);
        let copied = std::fs::create_dir_all(&dir).and_then(|()| copy_dir(&app.join("test"), &dir.join("test")));
        if let Err(e) = copied {
            fail(&format!("{}: {e}", dir.display()));
        }
    }
    if let Some(seed) = &seed {
        if let Err(e) = copy_dir(seed, &disk) {
            fail(&format!("{}: {e}", seed.display()));
        }
    }
    std::fs::create_dir_all(disk.join("apps")).unwrap();
    std::fs::create_dir_all(disk.join("downloads")).unwrap();
    if test.as_ref().is_some_and(|test| test.usb) {
        let dir = out.join("usb");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        usb = Some(dir);
    }

    host::start(host::Setup { root, out, disk, usb, name: name.clone(), package: bytes.clone(), size, scale, lang, steps, timeout, window, test: test.is_some(), browser: false, wifi, touchpad, battery, connections, block, disk_size: disk_size << 20 });
    if name == "desktop" {
        kingy::apply_settings(); // apps/webapp と同じく、シェルは画面を作る前に設定を渡す
    }
    if let Some(argument) = argument {
        kingy::set_argument(argument.leak());
    }
    webview::net::mount(&name, bytes);
    if let Some(test) = test {
        let (outcome, _view) = webview::test::run(&name, test, true).unwrap_or_else(|e| host::finish(&format!("error: {e}"), 1));
        let shots: Vec<_> = outcome.shots.iter().map(|s| (s.name.clone(), (s.width, s.height), &s.pixels[..])).collect();
        host::test_result(&shots, outcome.console.clone());
        let code = outcome.exit_code();
        host::finish(&format!("test {}", outcome.summary()), code);
    }
    match webview::view::View::open(&format!("apps/{name}/index.html")) {
        Ok(view) => view.run(),
        Err(e) => host::finish(&format!("error: {e}"), 1),
    }
}
