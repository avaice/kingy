#![no_std]
#![no_main]

extern crate alloc;

mod env;
mod headless;
mod host;
mod ui;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use env::Live;
use host::{MARGIN, Runner, SCRIPT_MAX, SPEC};
use icecript::{Outcome, RunOptions, compile, render};
use kingy::ui::FontSize;

const RUN: &str = r#"{"type":"object","properties":{"path":{"type":"string"},"steps":{"type":"array","items":{"type":"string"},"description":"Virtual time. wait 500 | key Left 3 | key Enter | text abc"}},"required":["path"]}"#;

const WRITE: &str = r#"{"type":"object","properties":{"path":{"type":"string","description":"scripts/name.ic"},"content":{"type":"string"}},"required":["path","content"]}"#;

kingy::app! {
    type: app,
    permissions: [Read, Write, External],
    visible: false,
    name: { en: "IceScript", ja: "IceScript" },
    connectors: [
        help: {
            permissions: [],
            description: "IceScript language reference. Read it before writing a program for Kingy.",
            parameters: r#"{"type":"object","properties":{}}"#,
            label: { en: "Read the language reference|Read the language reference|Could not read the reference", ja: "言語リファレンスを読みます|言語リファレンスを読みました|言語リファレンスを読めませんでした" }
        },
        write: {
            permissions: [Write],
            description: "Write an IceScript program to scripts/<name>.ic and check its syntax. Read ic_help first.",
            parameters: WRITE,
            label: { en: "Write {path}|Wrote {path}|Could not write {path}", ja: "{path} を書き込みます|{path} を書き込みました|{path} を書き込めませんでした" }
        },
        run: {
            permissions: [Read, Write, External],
            description: "Run an .ic script without a screen. Returns status or errors, screen text, and a screenshot at run/last.png.",
            parameters: RUN,
            label: { en: "Run {path}|Ran {path}|Could not run {path}", ja: "{path} を実行します|{path} を実行しました|{path} を実行できませんでした" }
        },
        last_error: {
            permissions: [Read],
            description: "The error shown when the user last ran a script by hand.",
            parameters: r#"{"type":"object","properties":{}}"#,
            label: { en: "Check the last error|Checked the last error|Could not check the last error", ja: "直前のエラーを調べます|直前のエラーを調べました|直前のエラーを調べられませんでした" }
        },
    ],
}

const REPORT_PATH: &str = "run/last_error.txt";

// コネクタ ic.help。言語リファレンスと、組み込み関数の一覧
fn help(_: &[u8]) -> String {
    let mut text = String::from(include_str!("spec.txt"));
    for usage in host::SPEC.natives.iter().map(|native| native.usage).chain(icecript::core_usages()) {
        text.push_str("  ");
        text.push_str(usage);
        text.push('\n');
    }
    text.push_str("  PI\n");
    text
}

fn field(request: &[u8], key: &str) -> String {
    let arguments = core::str::from_utf8(request).ok().and_then(ai::json::Value::parse);
    arguments.as_ref().and_then(|arguments| arguments.get(key)).and_then(ai::json::Value::as_str).unwrap_or("").to_string()
}

// コネクタ ic.write。scripts/ の中の .ic だけ書ける（下のフォルダも可）。書いたあと、構文を調べて、間違いがあればその報告も返す
fn write(request: &[u8]) -> String {
    let path = field(request, "path");
    let path = path.trim_start_matches('/');
    let content = field(request, "content");
    let name = path.strip_prefix("scripts/").or_else(|| path.strip_prefix("SCRIPTS/")).unwrap_or("");
    if name.is_empty() || !name.ends_with(".ic") || name.split('/').any(|part| part.is_empty() || part == "..") {
        return "error: the path must be scripts/<name>.ic".to_string();
    }
    if content.len() > SCRIPT_MAX {
        return "error: the script is too large".to_string();
    }
    host::make_parents(path);
    if kingy::write_file(path, content.as_bytes()).is_none() {
        return "error: could not write (the disk may be full)".to_string();
    }
    match compile(&content, &SPEC) {
        Ok(_) => "ok".to_string(),
        Err(errors) => format!("saved, but the syntax is wrong. Fix it and write again.\n{}", render(&errors, name.rsplit('/').next().unwrap_or(name), &content, &[])),
    }
}

// コネクタ ic.last_error
fn last_error(_: &[u8]) -> String {
    let size = kingy::read_file(REPORT_PATH, &mut []).unwrap_or(0);
    let mut bytes = alloc::vec![0; size.min(16 * 1024)];
    match kingy::read_file(REPORT_PATH, &mut bytes) {
        Some(_) if size > 0 => String::from_utf8_lossy(&bytes).into_owned(),
        _ => "no error".to_string(),
    }
}

// コネクタ ic.run
fn run(request: &[u8]) -> String {
    headless::run_script(request)
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

// エラーの報告を画面に出して、ファイルにも残す（AI が ic.last_error で読む）
fn show_report(report: &str) -> ! {
    kingy::create_dir("run");
    kingy::write_file(REPORT_PATH, report.as_bytes());
    let (width, height) = kingy::screen_size();
    kingy::rect(0, 0, width, height, 0);
    let line = FontSize::Small.line_height();
    let columns = (width.saturating_sub(2 * MARGIN) / 8).max(20) as usize;
    let mut y = MARGIN;
    'lines: for text in report.lines() {
        let chars: Vec<char> = text.chars().collect();
        let mut chunks: Vec<&[char]> = chars.chunks(columns).collect();
        if chunks.is_empty() {
            chunks.push(&[]);
        }
        for chunk in chunks {
            if y + line > height.saturating_sub(40) {
                break 'lines;
            }
            let shown: String = chunk.iter().collect();
            let color = if text.starts_with("error:") || text.starts_with("status:") { 12 } else if text.starts_with('>') { 14 } else { 15 };
            kingy::print_small(shown.as_bytes(), MARGIN, y, color);
            y += line;
        }
    }
    kingy::pause()
}

#[unsafe(no_mangle)]
fn main() {
    let Some(path) = kingy::argument() else {
        kingy::print(b"ic: no script", MARGIN, MARGIN, 15);
        kingy::pause();
    };
    let file = file_name(path);
    let size = kingy::read_file(path, &mut []).unwrap_or(0);
    let mut bytes = alloc::vec![0; size.min(SCRIPT_MAX)];
    if kingy::read_file(path, &mut bytes).is_none() {
        show_report(&format!("status: error\n\nerror: cannot read {path}\n"));
    }
    let source = String::from_utf8_lossy(&bytes).into_owned();

    let program = match compile(&source, &SPEC) {
        Ok(program) => program,
        Err(errors) => show_report(&render(&errors, file, &source, &[])),
    };
    let graphical = program.uses("frame");
    let mut runner = Runner::new(Live::new(), graphical, false);
    let mut seed = [0u8; 256];
    kingy::entropy(&mut seed);
    let seed = u64::from_le_bytes([seed[0], seed[1], seed[2], seed[3], seed[4], seed[5], seed[6], seed[7]]);
    match icecript::run(&program, &mut runner, &RunOptions { max_steps: u64::MAX, seed }) {
        Ok(Outcome::Halted) => kingy::exit(0),
        Ok(Outcome::Finished) => {
            if graphical {
                kingy::present_frame();
            }
            kingy::pause()
        }
        Err(error) => {
            if graphical {
                kingy::present_frame();
            }
            let output: Vec<String> = runner.output.iter().rev().take(8).rev().cloned().collect();
            show_report(&render(&[error], file, &source, &output))
        }
    }
}
