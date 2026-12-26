// Worker と動画の復号のスレッドのテスト。./dev.sh check workers [--cores 数] で動かす（イメージには入れない）
//   test.json のテストは仮の時計で進むので、本当の時間で並べて動かす分をここで確かめる
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use webview::view::View;

kingy::app! {
    type: app,
    permissions: [Read, Write, External],
}

const DIR: &str = "tests/workers";
const PAGE: &[u8] = include_bytes!("index.html");
const VIDEO: &[u8] = include_bytes!("../../../../i3engine/crates/media/tests/data/pattern.mp4");
const TIMEOUT: u64 = 60; // 秒

#[unsafe(no_mangle)]
fn main() {
    let result = run();
    kingy::log(&result.map_or_else(|why| format!("test fail: {why}"), |()| String::from("test ok")));
    kingy::pause();
}

fn run() -> Result<(), String> {
    kingy::create_dir("tests");
    kingy::create_dir(DIR);
    let page = format!("{DIR}/index.html");
    kingy::write_file(&page, PAGE).ok_or("cannot write the page")?;
    kingy::write_file(&format!("{DIR}/pattern.mp4"), VIDEO).ok_or("cannot write the video")?;
    let mut view = View::open_headless(&page, 320, 240)?;
    let end = kingy::ticks() + TIMEOUT * kingy::ticks_per_second();
    let mut shown = String::new();
    loop {
        view.tick();
        let state = view.evaluate("document.title")?;
        if let Some(why) = state.strip_prefix("fail: ") {
            return Err(why.into());
        }
        if state != shown {
            kingy::log(&state);
            shown = state.clone();
        }
        if state == "ok" {
            kingy::log(&view.evaluate("document.querySelector(\"p\").textContent")?);
            return Ok(());
        }
        if kingy::ticks() > end {
            return Err(format!("timeout at {state}: {} {}", view.evaluate("document.querySelector(\"p\").textContent")?, view.console()));
        }
        kingy::wait(1);
    }
}
