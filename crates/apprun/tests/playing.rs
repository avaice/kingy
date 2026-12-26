//! スクリプトの実行中の動画（webview の pulse.rs）
use std::path::PathBuf;
use std::time::{Duration, Instant};

use apprun::host;
use kingy::Surface;
use webview::frame::Viewport;
use webview::guard::Visiting;
use webview::net::Url;
use webview::page::Page;
use webview::pulse;

const SIZE: (usize, usize) = (400, 300);
const PAGE: &str = "<!doctype html><style>body { margin: 0 } video { display: block; width: 320px; height: 240px }</style>
<video id=v src=a.mp4 muted loop></video>
<script>
let log = [];
const state = () => [v.currentTime, v.paused, v.videoWidth].join();
function work() {
    const before = state();
    v.ontimeupdate = () => log.push('event');
    const end = performance.now() + 400;
    while (performance.now() < end) Math.abs(1);
    log.push(state() == before ? 'same' : 'changed');
}
</script>";
// ffmpeg の testsrc と sine で作った 1 秒の動画
const VIDEO: &[u8] = include_bytes!("../../../i3engine/crates/web/tests/media/tone.mp4");

fn eval(page: &mut Page, js: &str) -> String {
    page.frame.live.as_mut().map_or(String::new(), |live| live.evaluate(js).unwrap_or_else(|e| e))
}

// スクリプトが続いている間も、フレームを画面に出す。スクリプトからは進んで見えない
#[test]
fn plays_while_scripts_run() {
    let out = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("playing");
    let disk = out.join("disk");
    std::fs::create_dir_all(disk.join("system/storage")).unwrap();
    std::fs::write(disk.join("a.html"), PAGE).unwrap();
    std::fs::write(disk.join("a.mp4"), VIDEO).unwrap();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    host::start(host::Setup { root, out, disk, usb: None, name: "playing".into(), package: Vec::new(), size: SIZE, scale: 100, lang: 1, steps: Vec::new(), timeout: 0, window: false, test: false, browser: true, wifi: host::Wifi::None, touchpad: false, block: Vec::new(), disk_size: 256 << 20, battery: false, connections: false });
    let view = Viewport { screen: (SIZE.0 as u64, SIZE.1 as u64), outer: None };
    let mut page = Page::new(100);
    page.frame.place([0, 0, SIZE.0 as i32, SIZE.1 as i32], 100, &view);
    page.navigate(Visiting::user(Url::parse("file:///a.html", None).unwrap()), false);
    let mut pixels = vec![0u32; SIZE.0 * SIZE.1];
    let mut surface = Surface::memory(&mut pixels, SIZE.0, SIZE.1, 100);
    pulse::start(&raw mut surface);
    let end = Instant::now() + Duration::from_secs(20);
    let mut step = |page: &mut Page, pixels: &mut [u32]| {
        assert!(Instant::now() < end, "進まない");
        page.step(&view);
        page.take_pointers(100, || ());
        if let Some(requests) = page.frame.tick(&view) {
            page.requests(requests);
        }
        page.follow();
        if page.frame.needs_draw() {
            page.frame.draw(pixels, SIZE.0, SIZE.1, SIZE.0);
        }
        std::thread::sleep(Duration::from_millis(1));
    };
    while page.loading_document() || eval(&mut page, "document.readyState") != "complete" {
        step(&mut page, &mut pixels);
    }
    eval(&mut page, "v.play()");
    while eval(&mut page, "v.currentTime > 0.1") != "true" {
        step(&mut page, &mut pixels);
    }
    let before = pixels.clone();
    eval(&mut page, "log = []; setTimeout(work)");
    while eval(&mut page, "log.length") == "0" {
        if let Some(requests) = page.frame.tick(&view) {
            page.requests(requests);
        }
    }
    assert!(eval(&mut page, "String(log)").starts_with("same"));
    let changed = pixels.iter().zip(&before).filter(|(a, b)| a != b).count();
    assert!(changed > 100, "フレームが出ていない: {changed}");
}
