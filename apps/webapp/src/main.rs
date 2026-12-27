#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use font::Fonts;
use ui::{Align, Canvas, Look, Rect, skin};
use webview::view::View;

// HTML アプリ（apps/ のパッケージ）を動かす。カーネルはパッケージを開くときに、代わりにこれを起動する
kingy::app! {
    type: app,
    visible: false,
    name: { en: "HTML app", ja: "HTML アプリ" },
    icon: "assets/icon.png",
    small_icon: "assets/small_icon.png",
    connectors: [web],
}

const SELF: &str = "webapp";
const SHELL: &str = "desktop"; // カーネルがシェルとして起動するアプリ

// 動いているパッケージの名前と中身
fn package() -> Result<(String, Vec<u8>), String> {
    let mut buf = [0; 64];
    let name = kingy::app_name(&mut buf).ok_or("no app name")?;
    if name == SELF {
        return Err(String::from("not an app package"));
    }
    let size = kingy::read_self(&mut []).ok_or("cannot read the app")?;
    let mut bytes = alloc::vec![0; size];
    kingy::read_self(&mut bytes).ok_or("cannot read the app")?;
    if !package::is_package(&bytes) {
        return Err(String::from("not an app package"));
    }
    Ok((String::from(name), bytes))
}

// コネクタ web: 「コネクタの名前\n引数」を受けて、パッケージの connectors.ts に渡す
fn web(request: &[u8]) -> String {
    let (name, bytes) = match package() {
        Ok(p) => p,
        Err(e) => return alloc::format!("error: {e}"),
    };
    let at = request.iter().position(|&b| b == b'\n').unwrap_or(request.len());
    let connector = core::str::from_utf8(&request[..at]).unwrap_or("");
    let payload = request.get(at + 1..).unwrap_or(&[]);
    webview::connector::serve(&name, &bytes, connector, payload)
}

fn open() -> Result<View, String> {
    let mut buf = [0; 64];
    if kingy::app_name(&mut buf) == Some(SELF) {
        // 直接開かれたとき: 渡された .html をそのまま動かす（パッケージにする前の確認）
        let path = kingy::argument().filter(|path| path.ends_with(".html")).ok_or("open an .html file")?;
        return View::open(path);
    }
    let (name, bytes) = package()?;
    if name == SHELL {
        // 設定（言語・画面など）はシェルが読んでカーネルに渡す。画面を作る前に渡して、その言語と倍率で並べる
        kingy::apply_settings();
    }
    webview::net::mount(&name, bytes);
    View::open(&alloc::format!("apps/{name}/index.html"))
}

// 開けなかった理由を画面に出す
fn show(message: &str) -> Option<()> {
    let mut surface = kingy::surface()?;
    let mut fonts = Fonts::new();
    let look = loop {
        match Look::new(&mut fonts, surface.scale as i32) {
            Ok(look) => break look,
            Err(missing) => fonts.add(kingy::font(&missing.file())?).ok()?,
        }
    };
    let (width, height, stride) = (surface.width, surface.height, surface.stride);
    let mut canvas = Canvas::with_stride(surface.pixels(), width, height, stride, &mut fonts, look);
    canvas.fill(canvas.bounds(), skin::CONTENT);
    let margin = look.px(12);
    canvas.text(Rect::new(margin, margin, width as i32 - 2 * margin, look.px(16)), Align::Left, skin::INK, message);
    surface.present(0, 0, width, height);
    Some(())
}

#[unsafe(no_mangle)]
fn main() {
    // アプリの <k-webview> の中のページを動かす子のタスク
    if kingy::parent().is_some() {
        if let Ok((name, bytes)) = package() {
            webview::net::mount(&name, bytes);
        }
        webview::page::run();
    }
    // ./dev.sh check <名前> が開いたとき: test.json を流して、結果をシステムログに出す
    if let Some(test) = webview::test::requested() {
        match package() {
            Ok((name, bytes)) => webview::test::main(&name, bytes, test),
            Err(e) => {
                kingy::log(&alloc::format!("test fail: {e}"));
                kingy::exit(1);
            }
        }
    }
    match open() {
        Ok(view) => view.run(),
        Err(message) => {
            kingy::log(&message);
            if show(&message).is_none() {
                kingy::exit(1);
            }
            loop {
                // 開いた直後に届く、キーを離した知らせ（0x80 以上）では閉じない
                if kingy::poll_close_request() || kingy::get_key_code().is_some_and(|code| code as u8 & 0x80 == 0) {
                    kingy::exit(1);
                }
                kingy::wait(kingy::IDLE_MS);
            }
        }
    }
}
