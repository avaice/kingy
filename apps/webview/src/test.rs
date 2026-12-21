// test.json: HTML アプリを動かす手順と、期待する結果。apprun --test と ./dev.sh check <名前> が流す
//   {"size": [800, 600], "argument": "test/a.txt", "steps": ["text abc", "shot typed"], "expect": [{"shot": "typed"}]}
//   size: 画面の大きさ（画素。倍率は 100%）。省くと 800×600
//   argument: 開くファイル（kingy.argument）。test.json の隣からの道すじ。どちらで流しても tests/<名前>/ に置かれる
//   steps: apprun と同じ手順（script.rs）。押す所は座標のほか、要素でも書ける（click #save、click text=保存）。
//     要素は 3 秒まで出てくるのを待ち、見つからない・画面の外にあるときは、そこで失敗にする。
//     {"step": "key Enter", "only": "apprun"} は apprun でだけ流す（ユーザーの確認を待つものなど、QEMU では先に進めないもの）
//   expect: {"shot": "名前"} は、手順「shot 名前」の画面が、test.json の隣の test/名前.png と一致すること。
//     {"text": "#status", "is": "保存しました"} は、手順を流し終えたとき、セレクタの要素の文字（前後の空白を除く）がそれであること。
//     {"file": "memo/note.txt", "is": "hello"} は、手順のあとでユーザー領域のファイルがその UTF-8 バイト列と一致すること。
//     "only": "apprun" を付けると、apprun でだけ確かめる（CPU やディスクの中身など、QEMU では違うものが映るとき）
// console にエラー（[error] の行）が出たら、expect によらず失敗にする
// 時刻は、どちらで流しても 2026-01-01 00:00 UTC から始まる仮の時計で、入力を待つたびに 10ms 進む
// （apprun は元から。Kingy の上では kingy::use_virtual_clock）。同じ手順なら同じ画面になる
use crate::preview::{START_MS, play, settle};
use crate::script::{self, Step};
use crate::view::View;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

pub const FILE: &str = "test.json";
// Kingy の上で流すときに、アプリに渡す引数（kingy.argument には出ない）
pub const ARGUMENT: &str = "--test";
// Kingy の上で流すとき、test.json と test/ を置くフォルダ（./dev.sh check が置く）
pub const DIR: &str = "tests";
// 時刻の始まり（2026-01-01 00:00:00 UTC）。dev.sh の -rtc base と同じ
pub const EPOCH: u64 = 1_767_225_600;

const SIZE: (usize, usize) = (800, 600);
// 赤・緑・青のどれかがこれより離れた画素が1つでもあれば、一致しない。
// apprun（Linux）と QEMU（x86_64・x86）では1画素も違わなかった。これは浮動小数点の丸めの違いを許すための幅
const COLOR: u32 = 16;

pub struct Test {
    pub size: (usize, usize),
    argument: Option<String>,
    steps: Vec<(Step, bool)>,   // 手順と、apprun でだけ流すか
    expects: Vec<(Expect, bool)>, // expect と、apprun でだけ確かめるか
}

enum Expect {
    Shot(String),
    Text(String, String), // セレクタ、文字
    File(String, String), // ユーザー領域からの道すじ、内容
}

pub struct Shot {
    pub name: String,
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u32>,
}

pub struct Outcome {
    pub shots: Vec<Shot>,
    pub console: String,
    failures: Vec<String>,
    checked: usize,
}

impl Outcome {
    pub fn summary(&self) -> String {
        match self.exit_code() {
            0 => String::from("ok"),
            77 => String::from("skip: no applicable expectations"),
            _ => format!("fail: {}", self.failures.join("; ")),
        }
    }

    pub fn exit_code(&self) -> i32 {
        if !self.failures.is_empty() { 1 } else if self.checked == 0 { 77 } else { 0 }
    }
}

pub fn parse(text: &str) -> Result<Test, String> {
    let json = ai::json::Value::parse(text).ok_or(format!("{FILE}: not JSON"))?;
    let size = match json.get("size") {
        None => SIZE,
        Some(v) => match v.items() {
            [w, h] => match (w.as_f64(), h.as_f64()) {
                (Some(w), Some(h)) if (16.0..=4096.0).contains(&w) && (16.0..=4096.0).contains(&h) => (w as usize, h as usize),
                _ => return Err(format!("{FILE}: size must be [width, height] from 16 to 4096")),
            },
            _ => return Err(format!("{FILE}: size must be [width, height]")),
        },
    };
    let argument = match json.get("argument") {
        None => None,
        Some(v) => Some(String::from(v.as_str().filter(|a| !a.is_empty() && !a.split('/').any(|p| p == "..")).ok_or(format!("{FILE}: argument must be a path next to {FILE}"))?)),
    };
    let mut steps = Vec::new();
    let mut taken = Vec::new();
    for item in json.get("steps").map(|v| v.items()).unwrap_or(&[]) {
        let step = item.as_str().or_else(|| item.get("step").and_then(|v| v.as_str())).ok_or(format!("{FILE}: a step must be a string or {{\"step\": ..., \"only\": \"apprun\"}}"))?;
        let parsed = script::parse(step).map_err(|e| format!("{FILE}: {step}: {e}"))?;
        if let Step::Shot(name) = &parsed {
            taken.push(name.clone());
        }
        steps.push((parsed, only_apprun(item)?));
    }
    let mut expects = Vec::new();
    for expect in json.get("expect").map(|v| v.items()).unwrap_or(&[]) {
        let parsed = if let Some(name) = expect.get("shot").and_then(|v| v.as_str()) {
            if !taken.iter().any(|t| t == name) {
                return Err(format!("{FILE}: expect shot {name}, but no step \"shot {name}\""));
            }
            Expect::Shot(String::from(name))
        } else if let (Some(selector), Some(is)) = (expect.get("text").and_then(|v| v.as_str()), expect.get("is").and_then(|v| v.as_str())) {
            Expect::Text(String::from(selector), String::from(is))
        } else if let Some(path) = expect.get("file") {
            let path = path.as_str().filter(|p| user_path(p))
                .ok_or(format!("{FILE}: expect.file must be relative to the user disk"))?;
            let is = expect.get("is").and_then(|v| v.as_str())
                .ok_or(format!("{FILE}: expect.file needs a string in is"))?;
            Expect::File(String::from(path), String::from(is))
        } else {
            return Err(format!("{FILE}: expect needs shot, text+is, or file+is"));
        };
        expects.push((parsed, only_apprun(expect)?));
    }
    Ok(Test { size, argument, steps, expects })
}

fn user_path(path: &str) -> bool {
    !path.chars().any(|c| c.is_control() || c == ':' || c == '\\')
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

fn only_apprun(item: &ai::json::Value) -> Result<bool, String> {
    match item.get("only").map(|v| v.as_str()) {
        None => Ok(false),
        Some(Some("apprun")) => Ok(true),
        Some(_) => Err(format!("{FILE}: only must be \"apprun\"")),
    }
}

// net::mount したアプリ（apps/<name>/index.html）を画面に出さずに開いて、手順を流し、結果を確かめる。
// load は test.json と同じフォルダのファイル（"test/名前.png"）を読む。apprun は apprun で流しているとき。
// View は続けて動かせるように返す
pub fn run(name: &str, test: Test, load: &dyn Fn(&str) -> Option<Vec<u8>>, apprun: bool) -> Result<(Outcome, View), String> {
    let (width, height) = test.size;
    kingy::use_virtual_clock(EPOCH);
    let argument = test.argument.map_or("", |a| String::leak(format!("{DIR}/{name}/{a}")));
    kingy::set_argument(argument);
    let mut view = View::open_headless(&format!("apps/{name}/index.html"), width, height)?;
    settle(&mut view, START_MS);
    let mut shots = Vec::new();
    let mut failures = Vec::new();
    for (step, only_apprun) in test.steps {
        if only_apprun && !apprun {
            continue;
        }
        match step {
            Step::Shot(name) => {
                if let Some((width, height, pixels)) = view.pixels() {
                    shots.push(Shot { name, width, height, pixels: Vec::from(pixels) });
                }
            }
            step => {
                if let Err(e) = play(&mut view, step) {
                    failures.push(e);
                    break;
                }
            }
        }
    }
    let mut checked = 0;
    for (expect, only_apprun) in &test.expects {
        if *only_apprun && !apprun || !failures.is_empty() {
            continue;
        }
        checked += 1;
        let result = match expect {
            Expect::Shot(name) => {
                let path = format!("test/{name}.png");
                match shots.iter().rev().find(|s| &s.name == name) {
                    Some(shot) => match load(&path) {
                        Some(png) => compare(shot, &png),
                        None => Err(String::from("reference missing")),
                    },
                    None => Err(String::from("shot not taken")),
                }
                .map_err(|e| format!("{path}: {e}"))
            }
            Expect::Text(selector, is) => text(&mut view, selector).and_then(|got| match got {
                None => Err(format!("{selector} is not found")),
                Some(got) if &got == is => Ok(()),
                Some(got) => Err(format!("{selector} is \"{got}\", not \"{is}\"")),
            }),
            Expect::File(path, is) => check_file(path, is.as_bytes()),
        };
        if let Err(e) = result {
            failures.push(e);
        }
    }
    let console = view.console();
    if let Some(line) = console.lines().find(|line| line.starts_with("[error] ")) {
        failures.push(format!("console: {line}"));
    }
    Ok((Outcome { shots, console, failures, checked }, view))
}

fn check_file(path: &str, expected: &[u8]) -> Result<(), String> {
    let mut got = alloc::vec![0; expected.len()];
    match kingy::read_file(path, &mut got) {
        None => Err(format!("{path}: missing or unreadable")),
        Some(size) if size != expected.len() => Err(format!("{path}: {size} bytes, expected {}", expected.len())),
        Some(_) if got != expected => Err(format!("{path}: contents differ")),
        Some(_) => Ok(()),
    }
}

// セレクタの要素の文字（前後の空白を除く）。なければ None
fn text(view: &mut View, selector: &str) -> Result<Option<String>, String> {
    let mut quoted = String::new();
    ai::json::quote(&mut quoted, selector);
    let script = format!("(() => {{ const e = document.querySelector({quoted}); return e === null ? '\\u0000' : e.textContent.trim(); }})()");
    let got = view.evaluate(&script).map_err(|e| format!("{selector}: {e}"))?;
    Ok((got != "\u{0}").then_some(got))
}

fn compare(shot: &Shot, png: &[u8]) -> Result<(), String> {
    let image = image::decode(png, None).map_err(|_| String::from("cannot read the image"))?;
    let (width, height) = (image.width as usize, image.height as usize);
    if (width, height) != (shot.width, shot.height) {
        return Err(format!("the screen is {}x{}, the image is {width}x{height}", shot.width, shot.height));
    }
    let differ = |a: u32, b: u32| [16, 8, 0].iter().any(|&s| (a >> s & 255).abs_diff(b >> s & 255) > COLOR);
    let (mut count, mut left, mut top, mut right, mut bottom) = (0, usize::MAX, usize::MAX, 0, 0);
    for (i, (&a, &b)) in shot.pixels.iter().zip(&image.pixels).enumerate() {
        if differ(a, b) {
            let (x, y) = (i % width, i / width);
            (count, left, top, right, bottom) = (count + 1, left.min(x), top.min(y), right.max(x), bottom.max(y));
        }
    }
    if count > 0 {
        return Err(format!("{count} pixels differ in x {left}-{right}, y {top}-{bottom}"));
    }
    Ok(())
}

// Kingy の上で、引数が ARGUMENT のときに HTML アプリのランタイムが呼ぶ。
// tests/<name>/test.json を流して「test ok」「test fail: …」「test skip: …」をシステムログに出し、そのあとは閉じられるまで動かし続ける
pub fn main(name: &str, package: Vec<u8>) -> ! {
    let dir = format!("{DIR}/{name}");
    let read = |path: &str| {
        let path = format!("{dir}/{path}");
        let size = kingy::read_file(&path, &mut [])?;
        let mut bytes = alloc::vec![0; size];
        kingy::read_file(&path, &mut bytes)?;
        Some(bytes)
    };
    crate::net::mount(name, package);
    let result = read(FILE)
        .ok_or(format!("cannot read {dir}/{FILE}"))
        .and_then(|bytes| String::from_utf8(bytes).map_err(|_| format!("{FILE}: not UTF-8")))
        .and_then(|text| parse(&text))
        .and_then(|test| run(name, test, &read, false));
    let mut view = match result {
        Ok((outcome, view)) => {
            // 撮った画面を tests/<name>/out/ に置く（./dev.sh check が取り出す）
            let out = format!("{dir}/out");
            kingy::create_dir(&out);
            for shot in &outcome.shots {
                kingy::write_file(&format!("{out}/{}.png", shot.name), &canvas::encode_png(shot.width, shot.height, &shot.pixels));
            }
            kingy::log(&format!("test {}", outcome.summary()));
            view
        }
        Err(e) => {
            kingy::log(&format!("test fail: {e}"));
            kingy::exit(1);
        }
    };
    loop {
        if kingy::poll_close_request() {
            drop(view);
            kingy::exit(0);
        }
        settle(&mut view, 100);
    }
}
