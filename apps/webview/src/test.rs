// test.json: HTML アプリを動かす手順と、期待する結果。apprun --test と ./dev.sh check <名前> が流す
//   {"size": [800, 600], "argument": "test/a.txt", "steps": ["text abc", "shot typed"], "expect": [{"text": "#status", "is": "abc"}]}
//   size: 画面の大きさ（画素。倍率は 100%）。省くと 800×600
//   argument: 開くファイル（kingy.argument）。test.json の隣からの道すじ。どちらで流しても tests/<名前>/ に置かれる
//   usb: true なら、64 MB の USB メモリ（usb1:）をつないでおく
//   touchpad: true なら、apprun ではトラックパッドがあることにする（QEMU にはない）
//   battery: true なら、apprun ではバッテリーで動いていることにする（残り 62%、204 分。QEMU にはない）
//   connections: true なら、apprun では TCP の接続があることにする（QEMU では、アプリが実際につないだものだけ）
//   steps: apprun と同じ手順（script.rs）。押す所は座標のほか、要素でも書ける（click #save、click text=保存）。
//     要素は 3 秒まで出てくるのを待ち、見つからない・画面の外にあるときは、そこで失敗にする。
//     {"step": "key Enter", "only": "apprun"} は apprun でだけ流す（ユーザーの確認を待つものなど、QEMU では先に進めないもの）
//   shot <名前> は確認用の画像を出力する（合否には使わない）。
//   expect: {"text": "#status", "is": "保存しました"} は、手順のあとで要素の文字（前後の空白を除く）が一致すること。
//     {"file": "memo/note.txt", "is": "hello"} は、ユーザー領域のファイルがその UTF-8 バイト列と一致すること。
//     "only": "apprun" を付けると、apprun でだけ確かめる（CPU やディスクの中身など、QEMU では違うものが映るとき）
// console にエラー（[error] の行）が出たら、expect によらず失敗にする
// 時刻は、どちらで流しても 2026-01-01 00:00 UTC から始まる仮の時計で、入力を待つたびに 10ms 進む
// （apprun は元から。Kingy の上では kingy::use_virtual_clock）。同じ手順なら同じ画面になる
use crate::modal;
use crate::preview::{START_MS, play, settle};
use crate::script::{self, Step};
use crate::view::View;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

pub const FILE: &str = "test.json";
// Kingy の上で流すときに、アプリに渡す引数の頭。後ろに test.json の中身が続く（ファイルを読む権限のないアプリでも流せるように）
const ARGUMENT: &str = "--test ";
// Kingy の上で流すとき、test/ を置くフォルダ（./dev.sh check が置く）
pub const DIR: &str = "tests";
// 時刻の始まり（2026-01-01 00:00:00 UTC）。dev.sh の -rtc base と同じ
pub const EPOCH: u64 = 1_767_225_600;

const SIZE: (usize, usize) = (800, 600);
pub struct Test {
    pub size: (usize, usize),
    argument: Option<String>,
    pub usb: bool,
    pub touchpad: bool,
    pub battery: bool,
    pub connections: bool,
    steps: Vec<(Step, bool)>,   // 手順と、apprun でだけ流すか
    expects: Vec<(Expect, bool)>, // expect と、apprun でだけ確かめるか
}

enum Expect {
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
    let flag = |name: &str| match json.get(name) {
        None => Ok(false),
        Some(ai::json::Value::Bool(on)) => Ok(*on),
        Some(_) => Err(format!("{FILE}: {name} must be true or false")),
    };
    let (usb, touchpad, battery, connections) = (flag("usb")?, flag("touchpad")?, flag("battery")?, flag("connections")?);
    let mut steps = Vec::new();
    for item in json.get("steps").map(|v| v.items()).unwrap_or(&[]) {
        let step = item.as_str().or_else(|| item.get("step").and_then(|v| v.as_str())).ok_or(format!("{FILE}: a step must be a string or {{\"step\": ..., \"only\": \"apprun\"}}"))?;
        let parsed = script::parse(step).map_err(|e| format!("{FILE}: {step}: {e}"))?;
        steps.push((parsed, only_apprun(item)?));
    }
    let mut expects = Vec::new();
    for expect in json.get("expect").map(|v| v.items()).unwrap_or(&[]) {
        let parsed = if let (Some(selector), Some(is)) = (expect.get("text").and_then(|v| v.as_str()), expect.get("is").and_then(|v| v.as_str())) {
            Expect::Text(String::from(selector), String::from(is))
        } else if let Some(path) = expect.get("file") {
            let path = path.as_str().filter(|p| user_path(p))
                .ok_or(format!("{FILE}: expect.file must be relative to the user disk"))?;
            let is = expect.get("is").and_then(|v| v.as_str())
                .ok_or(format!("{FILE}: expect.file needs a string in is"))?;
            Expect::File(String::from(path), String::from(is))
        } else {
            return Err(format!("{FILE}: expect needs text+is or file+is"));
        };
        expects.push((parsed, only_apprun(expect)?));
    }
    Ok(Test { size, argument, usb, touchpad, battery, connections, steps, expects })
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
// apprun はホスト側で流しているとき。
// View は続けて動かせるように返す
pub fn run(name: &str, test: Test, apprun: bool) -> Result<(Outcome, View), String> {
    let (width, height) = test.size;
    kingy::use_virtual_clock(EPOCH);
    let argument = test.argument.map_or("", |a| String::leak(format!("{DIR}/{name}/{a}")));
    kingy::set_argument(argument);
    modal::set_steps(test.steps.into_iter().filter(|(_, only_apprun)| apprun || !only_apprun).map(|(step, _)| step));
    let mut view = View::open_headless(&format!("apps/{name}/index.html"), width, height)?;
    settle(&mut view, START_MS);
    let mut shots = modal::take_shots();
    let mut failures = Vec::new();
    while let Some(step) = modal::next_step() {
        match step {
            Step::Shot(name) => {
                if let Some((width, height, pixels)) = view.pixels() {
                    shots.push(Shot { name, width, height, pixels: Vec::from(pixels) });
                }
            }
            step => {
                let played = play(&mut view, step);
                shots.append(&mut modal::take_shots());
                if let Err(e) = played {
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

// Kingy の上で開いたアプリに渡された test.json の中身。普通に開いたときは None
pub fn requested() -> Option<&'static str> {
    kingy::argument()?.strip_prefix(ARGUMENT)
}

// requested があるときに HTML アプリのランタイムが呼ぶ。
// test.json の中身（text）を流して「test ok」「test fail: …」「test skip: …」をシステムログに出し、そのあとは閉じられるまで動かし続ける
pub fn main(name: &str, package: Vec<u8>, text: &str) -> ! {
    crate::net::mount(name, package);
    let mut view = match parse(text).and_then(|test| run(name, test, false)) {
        Ok((outcome, view)) => {
            // 撮った画面を tests/<name>/out/ に置く（./dev.sh check が取り出す）。書く権限のないアプリでは置けない
            if kingy::has(kingy::Permission::Write) {
                let out = format!("{DIR}/{name}/out");
                kingy::create_dir(&out);
                for shot in &outcome.shots {
                    kingy::write_file(&format!("{out}/{}.png", shot.name), &canvas::encode_png(shot.width, shot.height, &shot.pixels));
                }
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
