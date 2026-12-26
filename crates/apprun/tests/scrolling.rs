//! スクリプトの実行中のスクロール（webview の pulse.rs）
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use apprun::host;
use webview::frame::Viewport;
use webview::guard::Visiting;
use webview::modal::{self, Place};
use webview::net::Url;
use webview::page::Page;
use webview::pulse;

const SIZE: (usize, usize) = (400, 300);
const TALL: &str = "<!doctype html><style>
body { margin: 0 }
#head { position: sticky; top: 0; height: 20px; background: #00f }
#page { height: 3000px; background: linear-gradient(#f00 400px, #0f0 400px) }
#inner { position: absolute; left: 0; top: 100px; width: 100px; height: 100px; overflow: auto }
#inner div { height: 500px }
</style><div id=head></div><div id=page></div><div id=inner><div></div></div>
<script>
let log = [];
onscroll = () => log.push('scroll ' + scrollY);
addEventListener('wheel', (e) => log.push('wheel ' + e.deltaY));
function work(change) {
    setTimeout(() => {
        log = ['start ' + scrollY];
        if (change) change();
        const end = performance.now() + 80;
        while (performance.now() < end) Math.abs(1);
        log.push('end ' + scrollY);
    });
}
</script>";

struct Browser {
    page: Page,
    view: Viewport,
    pixels: Vec<u32>,
}

impl Browser {
    fn new() -> Browser {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let site = format!("http://{}/", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                BufReader::new(stream.try_clone().unwrap()).lines().map_while(Result::ok).find(|line| line.is_empty());
                let _ = write!(stream, "HTTP/1.1 200 x\r\nContent-Type: text/html\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{TALL}", TALL.len());
            }
        });
        let out = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("scrolling");
        let disk = out.join("disk");
        std::fs::create_dir_all(disk.join("system/storage")).unwrap();
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
        host::start(host::Setup { root, out, disk, usb: None, name: "scrolling".into(), package: Vec::new(), size: SIZE, scale: 100, lang: 1, steps: Vec::new(), timeout: 0, window: false, test: false, browser: true, wifi: host::Wifi::None, touchpad: false, block: Vec::new(), disk_size: 256 << 20, battery: false, connections: false });
        let view = Viewport { screen: (SIZE.0 as u64, SIZE.1 as u64), outer: None };
        let mut page = Page::new(100);
        page.frame.place([0, 0, SIZE.0 as i32, SIZE.1 as i32], 100, &view);
        page.navigate(Visiting::user(Url::parse(&site, None).unwrap()), false);
        let mut b = Browser { page, view, pixels: vec![0; SIZE.0 * SIZE.1] };
        modal::set_place(Place::Memory(b.pixels.as_mut_ptr(), SIZE.0, SIZE.1));
        pulse::start();
        let end = Instant::now() + Duration::from_secs(20);
        while b.page.loading_document() || b.eval("document.readyState") != "complete" {
            assert!(Instant::now() < end, "開けない");
            b.page.step(&b.view);
            b.settle();
        }
        b
    }

    fn eval(&mut self, js: &str) -> String {
        self.page.frame.live.as_mut().map_or(String::new(), |live| live.evaluate(js).unwrap_or_else(|e| e))
    }

    fn tick(&mut self) {
        if let Some(requests) = self.page.frame.tick(&self.view) {
            self.page.requests(requests);
        }
        self.page.follow();
    }

    // 落ち着くまで進めて、描く
    fn settle(&mut self) {
        let end = Instant::now() + Duration::from_millis(200);
        while Instant::now() < end {
            self.page.take_pointers(100, || ());
            self.tick();
            if self.page.frame.needs_draw() {
                self.page.frame.draw(&mut self.pixels, SIZE.0, SIZE.1, SIZE.0);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    // 一番上に戻し、event の届いている長いスクリプトを動かす。止まったところの (先に描いたか, 画面)
    fn during(&mut self, change: &str, events: &[u64]) -> (bool, Vec<u32>) {
        self.eval("scrollTo(0, 0)");
        self.settle();
        let before = self.pixels.clone();
        self.eval(&format!("log = []; work({change})"));
        host::point(events.iter().copied());
        let end = Instant::now() + Duration::from_secs(20);
        while !self.eval("String(log)").contains("end") {
            assert!(Instant::now() < end, "動かない");
            self.tick();
        }
        assert_eq!(self.eval("log.slice(0, 2)"), "start 0,end 0", "スクリプトから動いて見えた");
        assert_eq!(self.page.frame.ahead, self.pixels != before);
        (self.page.frame.ahead, self.pixels.clone())
    }

    // 位置 y での色
    fn color(&self, y: usize) -> u32 {
        self.pixels[y * SIZE.0 + 200] & 0xFF_FFFF
    }
}

// (x, y) での、トラックパッドのスクロール
fn scroll(x: u64, y: u64, dy: i64) -> u64 {
    6 << 48 | (dy as u64 & 0xFFF) << 52 | x << 16 | y
}

fn moves_ahead(b: &mut Browser) {
    let (ahead, shown) = b.during("", &[scroll(200, 150, 100), scroll(200, 150, 150)]);
    assert!(ahead);
    // 赤と緑の境は 420 にある。上に残る箱は動かない
    assert_eq!([10, 30, 165, 175].map(|y| b.color(y)), [0x0000FF, 0xFF0000, 0xFF0000, 0x00FF00]);
    // ページには、スクリプトの後で 1 回にまとめて届く
    b.settle();
    assert_eq!(b.eval("String(log)"), "start 0,end 0,wheel 250,scroll 250");
    assert!(shown == b.pixels, "先に描いたものと、後で描いたものが違う");
}

// 文書を書き換えている途中でも、前に描いたものを動かす
fn old_picture(b: &mut Browser) {
    let (ahead, _) = b.during("() => { page.style.background = '#fff'; page.offsetHeight; window.kept = inner; inner.remove(); for (let i = 0; i < 500; i++) page.append(document.createElement('p')) }", &[scroll(200, 150, 250)]);
    assert!(ahead);
    assert_eq!([10, 165, 175].map(|y| b.color(y)), [0x0000FF, 0xFF0000, 0x00FF00]);
    b.settle();
    assert_eq!([10, 165, 175].map(|y| b.color(y)), [0x0000FF, 0xFFFFFF, 0xFFFFFF]);
    b.eval("page.style.background = page.innerHTML = ''; document.body.append(kept)");
}

// ホイールは、目盛りごとになめらかに動く
fn wheel(b: &mut Browser) {
    let (ahead, _) = b.during("", &[4 << 48 | 1 << 40 | 200 << 16 | 150]);
    assert!(ahead);
    b.settle();
    let ahead = b.eval("scrollY");
    b.eval("scrollTo(0, 0)");
    b.settle();
    host::point([4 << 48 | 1 << 40 | 200 << 16 | 150]);
    b.settle();
    assert_eq!(ahead, b.eval("scrollY"));
    assert_ne!(ahead, "0");
}

// ページが受け取るまで分からないものは、先に動かさない
fn waits(b: &mut Browser) {
    // 中でスクロールする欄
    assert!(!b.during("", &[scroll(50, 150, 40)]).0);
    b.settle();
    assert_eq!(b.eval("scrollY + ',' + inner.scrollTop"), "0,40");
    // ボタンを押した後のスクロール
    assert!(!b.during("", &[2 << 48 | 1 << 40 | 1 << 32 | 200 << 16 | 150, 3 << 48 | 1 << 40 | 200 << 16 | 150, scroll(200, 150, 40)]).0);
    b.settle();
    assert_eq!(b.eval("scrollY"), "40");
    // 止めるリスナー
    b.eval("page.addEventListener('wheel', (e) => e.preventDefault(), { passive: false })");
    assert!(!b.during("", &[scroll(200, 150, 40)]).0);
    b.settle();
    assert_eq!(b.eval("scrollY"), "0");
    // スクロールできないページ
    b.eval("document.documentElement.style.overflow = 'hidden'");
    assert!(!b.during("", &[scroll(200, 10, 40)]).0);
    b.settle();
    assert_eq!(b.eval("scrollY"), "0");
}

// webview は状態をプロセスに 1 つしか持たないので、まとめて試す
#[test]
fn scrolls_while_scripts_run() {
    let mut b = Browser::new();
    moves_ahead(&mut b);
    old_picture(&mut b);
    wheel(&mut b);
    waits(&mut b);
}
