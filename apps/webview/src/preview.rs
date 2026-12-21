// kingy.preview: フォルダーのアプリを、画面に出さずに動かして絵を撮る（コネクタ用）
//
// preview(dir, steps, width, height) → { image, console, permissions } の JSON（失敗は { error }）
//   steps は apprun と同じ手順（script.rs）の JSON の配列。image は PNG の data URL
//   アプリの権限は、app.json の権限のうち、このタスクが持ち、AI に禁止していないものにする。
//   このタスクの権限も同じだけに減らすので、アプリはそれより多くのことができない（戻せない）
use crate::api::{self, require};
use crate::script::{self, Step};
use crate::view::View;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use i3engine_js::{R, Value, Vm, builtins};
use web::binding::str_arg;

const MAX_IMAGE: usize = 256 * 1024; // AI に送れる画像の大きさ（ai.rs と同じ）
const MAX_SIDE: usize = 1600;
const SETTLE_MS: u64 = 150; // 入力のあと、描き終えるまで待つ時間
const START_MS: u64 = 500; // 開いてから、最初の手順まで待つ時間
const MAX_WAIT_MS: u64 = 30_000; // 手順で待つ時間の合計の上限

fn json(out: &mut String, key: &str, value: &str) {
    if out.len() > 1 {
        out.push(',');
    }
    ai::json::quote(out, key);
    out.push(':');
    ai::json::quote(out, value);
}

fn failure(vm: &mut Vm, message: &str) -> Value {
    let mut out = String::from("{");
    json(&mut out, "error", message);
    out.push('}');
    vm.new_str(&out)
}

fn now_ms() -> u64 {
    kingy::ticks() * 1000 / kingy::ticks_per_second().max(1)
}

// ms のあいだ、入力を渡して進める
fn settle(view: &mut View, ms: u64) {
    let end = now_ms() + ms;
    loop {
        view.input();
        view.tick();
        if now_ms() >= end {
            break;
        }
        let _ = kingy::get_key_code(); // 他のタスクに順番を譲る
    }
}

// 大きすぎる絵は、縦横を半分にしていく
fn png(width: usize, height: usize, pixels: &[u32]) -> Vec<u8> {
    let (mut w, mut h, mut data) = (width, height, Vec::from(pixels));
    loop {
        let png = canvas::encode_png(w, h, &data);
        if png.len() <= MAX_IMAGE || w < 2 || h < 2 {
            return png;
        }
        let (nw, nh) = (w / 2, h / 2);
        let mut half = Vec::with_capacity(nw * nh);
        for y in 0..nh {
            for x in 0..nw {
                let at = |dx: usize, dy: usize| data[(y * 2 + dy) * w + x * 2 + dx];
                let mix = |shift: u32| ((at(0, 0) >> shift & 255) + (at(1, 0) >> shift & 255) + (at(0, 1) >> shift & 255) + (at(1, 1) >> shift & 255)) / 4;
                half.push(mix(16) << 16 | mix(8) << 8 | mix(0));
            }
        }
        (w, h, data) = (nw, nh, half);
    }
}

fn preview(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::Read)?;
    if api::previewing() {
        return Ok(failure(vm, "a preview has already run in this task"));
    }
    let dir = String::from(str_arg(vm, args, 0)?.trim().trim_matches('/'));
    let steps_json = str_arg(vm, args, 1)?;
    let width = vm.to_number(builtins::arg(args, 2))?;
    let height = vm.to_number(builtins::arg(args, 3))?;
    let side = |v: f64| (v.is_finite() && v >= 100.0 && v <= MAX_SIDE as f64).then_some(v as usize);
    let (Some(width), Some(height)) = (side(width), side(height)) else {
        return Ok(failure(vm, &format!("width and height must be 100 to {MAX_SIDE}")));
    };
    let mut steps = Vec::new();
    for step in ai::json::Value::parse(&steps_json).map(|v| v.items().iter().filter_map(|s| s.as_str().map(String::from)).collect::<Vec<_>>()).unwrap_or_default() {
        match script::parse(&step) {
            Ok(step) => steps.push(step),
            Err(e) => return Ok(failure(vm, &format!("{step}: {e}"))),
        }
    }
    // パッケージと同じ検証をして、中身をこのタスクの中に置く
    let mut files = Vec::new();
    let checked = api::collect(&dir, "", &mut files).and_then(|()| package::pack(&files));
    let bytes = match checked {
        Ok(bytes) => bytes,
        Err(e) => return Ok(failure(vm, &e)),
    };
    let name = String::from(dir.rsplit('/').next().unwrap_or("app"));
    let declared = package::app_permissions(&bytes);
    let mut keep = 0;
    let mut names = Vec::new();
    for p in kingy::Permission::ALL {
        if declared & p as u8 != 0 && api::allowed(p) && kingy::access(p) != kingy::Access::Restrict {
            keep |= p as u8;
            names.push(format!("\"{}\"", api::permission_name(p)));
        }
    }
    crate::net::mount(&name, bytes);
    api::drop_permissions(keep);
    api::set_previewing();
    let mut view = match View::open_headless(&format!("apps/{name}/index.html"), width, height) {
        Ok(view) => view,
        Err(e) => return Ok(failure(vm, &e)),
    };
    settle(&mut view, START_MS);
    let mut waited = 0;
    let mut shot = None;
    for step in steps {
        match step {
            Step::Wait(ms) => {
                let ms = ms.min(MAX_WAIT_MS.saturating_sub(waited));
                waited += ms;
                settle(&mut view, ms);
            }
            Step::Keys(codes) => {
                view.feed_keys(&codes);
                settle(&mut view, SETTLE_MS);
            }
            Step::Pointer(events) => {
                for event in events {
                    view.feed_pointer(event);
                    view.input();
                    view.tick();
                }
                settle(&mut view, SETTLE_MS);
            }
            Step::Shot(_) => shot = view.pixels().map(|(w, h, pixels)| png(w, h, pixels)),
        }
    }
    let image = match shot {
        Some(image) => image,
        None => {
            settle(&mut view, SETTLE_MS);
            view.pixels().map(|(w, h, pixels)| png(w, h, pixels)).unwrap_or_default()
        }
    };
    let mut data = String::from("data:image/png;base64,");
    ai::base64(&mut data, &image);
    let mut out = String::from("{");
    json(&mut out, "image", &data);
    json(&mut out, "console", &view.console());
    out.push_str(&format!(",\"permissions\":[{}]}}", names.join(",")));
    drop(view);
    Ok(vm.new_str(&out))
}

pub fn install(vm: &mut Vm, natives: Value) {
    builtins::method(vm, natives, "preview", 4, preview);
}
