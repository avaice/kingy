//! ページの操作（横のスクロール、iframe へのフォーカス）
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use apprun::host;
use kingy::ui::Key;
use ui::Point;
use webview::frame::Viewport;
use webview::guard::Visiting;
use webview::net::Url;
use webview::page::Page;

const SIZE: (usize, usize) = (400, 300);
const PAGES: [(&str, &str); 8] = [
    ("/wide", "<body style='margin:0'><div id=a style='width:1000px;height:900px;background:linear-gradient(90deg, red 500px, blue 500px)'></div>"),
    ("/vertical", "<html style='writing-mode:vertical-rl'><body style='margin:0'><div style='width:400px;background:red'></div><div id=a style='width:600px;background:blue'></div>"),
    ("/rtl", "<html dir=rtl><body style='margin:0'><div id=a style='width:1000px;height:10px'></div>"),
    ("/hidden", "<html style='overflow-x:hidden'><body style='margin:0'><div id=a style='width:1000px;height:900px'></div>"),
    ("/narrow", "<body style='margin:0'><div id=a style='height:900px'></div>"),
    ("/inner", "<body style='margin:0'><iframe style='border:0;width:300px;height:200px' srcdoc=\"<body style='margin:0;writing-mode:vertical-rl'><div style='width:900px'></div>\"></iframe>"),
    ("/focus", "<body style='margin:0'><input id=o><br><iframe src=/field></iframe><iframe sandbox=allow-scripts src=/field></iframe>"),
    ("/field", "<input id=i><script>onmessage = () => i.focus(); i.oninput = () => parent.postMessage(i.value, '*')</script>"),
];

struct Browser {
    page: Page,
    view: Viewport,
    pixels: Vec<u32>,
    site: String,
}

impl Browser {
    fn new() -> Browser {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let site = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                std::thread::spawn(move || {
                    let mut lines = BufReader::new(stream.try_clone().unwrap()).lines().map_while(Result::ok);
                    let line = lines.next().unwrap_or_default();
                    lines.find(|line| line.is_empty());
                    let path = line.split(' ').nth(1).unwrap_or_default();
                    let body = PAGES.iter().find(|page| page.0 == path).map_or("", |page| page.1);
                    let _ = write!(stream, "HTTP/1.1 200 x\r\nContent-Type: text/html\r\nConnection: close\r\nContent-Length: {}\r\n\r\n<!doctype html>{body}", body.len() + 15);
                });
            }
        });
        let out = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("pages");
        let disk = out.join("disk");
        std::fs::create_dir_all(disk.join("system/storage")).unwrap();
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
        host::start(host::Setup { root, out, disk, usb: None, name: "pages".into(), package: Vec::new(), size: SIZE, scale: 100, lang: 1, steps: Vec::new(), timeout: 0, window: false, test: false, browser: true, wifi: host::Wifi::None, touchpad: false, block: Vec::new(), disk_size: 256 << 20 });
        let view = Viewport { screen: (SIZE.0 as u64, SIZE.1 as u64), outer: None };
        let mut page = Page::new(100);
        page.frame.use_host_scrollbar();
        page.frame.place([0, 0, SIZE.0 as i32, SIZE.1 as i32], 100, &view);
        Browser { page, view, pixels: vec![0; SIZE.0 * SIZE.1], site }
    }

    fn step(&mut self) {
        if self.page.loading_document() {
            self.page.step(&self.view);
        }
        if let Some(requests) = self.page.frame.tick(&self.view) {
            self.page.requests(requests);
        }
        self.page.follow();
        if self.page.frame.needs_draw() {
            self.page.frame.draw(&mut self.pixels, SIZE.0, SIZE.1, SIZE.0);
        }
        std::thread::sleep(Duration::from_millis(1));
    }

    fn until(&mut self, js: &str, expected: &str) {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let got = self.eval(js);
            if got == expected && !self.page.loading_document() {
                return;
            }
            assert!(Instant::now() < end, "{js}: {got}, not {expected}");
            self.step();
        }
    }

    fn open(&mut self, path: &str) {
        self.page.navigate(Visiting::user(Url::parse(&format!("{}{path}", self.site), None).unwrap()), false);
        self.until("location.pathname + document.readyState", &format!("{path}complete"));
        self.step();
    }

    fn wait(&mut self) {
        let end = Instant::now() + Duration::from_millis(300);
        while Instant::now() < end {
            self.step();
        }
    }

    fn eval(&mut self, js: &str) -> String {
        self.page.frame.live.as_mut().map_or(String::new(), |live| live.evaluate(js).unwrap_or_else(|e| e))
    }

    fn at(&mut self) -> String {
        self.eval("scrollX + ',' + scrollY")
    }

    fn swipe(&mut self, dx: i32, dy: i32) {
        self.page.frame.scroll_fine(Point { x: 200, y: 100 }, (dx, dy), (false, false));
        self.step();
        self.step();
    }
}

// host はプロセスに 1 つなので、1 つの試験で順に確かめる
#[test]
fn pages() {
    let mut b = Browser::new();
    sideways(&mut b);
    focus(&mut b);
}

fn sideways(b: &mut Browser) {
    b.open("/wide");
    b.eval("window.n = 0; onscroll = () => n++; onclick = (e) => window.hit = [e.pageX, e.clientX]");
    b.swipe(350, 20);
    assert_eq!(b.at(), "350,20");
    assert_eq!(b.eval("a.getBoundingClientRect().x + ',' + (n > 0)"), "-350,true");
    assert_eq!((b.pixels[149], b.pixels[150]), (0xFF0000, 0x0000FF));
    b.page.frame.pointer(kingy::PointerKind::Down(kingy::MouseButton::Left), Point { x: 30, y: 40 }, (false, false));
    b.page.frame.pointer(kingy::PointerKind::Up(kingy::MouseButton::Left), Point { x: 30, y: 40 }, (false, false));
    assert_eq!(b.eval("String(hit)"), "380,30");
    b.swipe(5000, 0);
    assert_eq!(b.at(), "600,20");
    // Shift を押したホイールと、左右のキー
    b.page.frame.pointer(kingy::PointerKind::Wheel(-2), Point { x: 30, y: 40 }, (true, false));
    b.wait();
    assert_eq!(b.at(), "480,20");
    assert!(b.page.frame.key(Key::Right, (false, false, false), false));
    b.until("scrollX", "540");
    // 戻ると、横の位置も戻る
    b.eval("scrollTo(120, 30)");
    b.wait();
    b.open("/narrow");
    assert_eq!(b.at(), "0,0");
    b.swipe(100, 0);
    assert_eq!(b.at(), "0,0");
    assert!(!b.page.frame.key(Key::Right, (false, false, false), false));
    b.eval("history.back()");
    b.until("location.pathname + ' ' + scrollX + ' ' + scrollY", "/wide 120 30");

    b.open("/vertical");
    assert_eq!(b.at(), "0,0");
    assert_eq!(b.pixels[0], 0xFF0000);
    b.swipe(-450, 0);
    assert_eq!(b.at(), "-450,0");
    assert_eq!((b.pixels[0], b.pixels[399]), (0x0000FF, 0x0000FF));
    assert_eq!(b.eval("a.getBoundingClientRect().right + ',' + document.documentElement.scrollWidth"), "450,1000");
    b.swipe(-5000, 0);
    assert_eq!(b.at(), "-600,0");
    b.eval("scrollTo(100, 0)");
    assert_eq!(b.at(), "0,0");
    b.eval("a.scrollIntoView()");
    assert_eq!(b.at(), "-400,0");

    b.open("/rtl");
    b.swipe(-5000, 0);
    assert_eq!(b.at(), "-600,0");

    // 利用者には動かせないが、ページからは動かせる
    b.open("/hidden");
    b.swipe(50, 40);
    assert_eq!(b.at(), "0,40");
    b.eval("scrollTo(50, 0)");
    assert_eq!(b.at(), "50,0");

    b.open("/inner");
    b.until("String(frames[0].document.readyState)", "complete");
    b.wait();
    b.swipe(-120, 0);
    assert_eq!(b.eval("frames[0].scrollX + ',' + scrollX"), "-120,0");
}

// ページが iframe の中の欄に focus() すると、打った字はそこへ届く
fn focus(b: &mut Browser) {
    b.open("/focus");
    b.eval("window.said = []; onmessage = (e) => said.push(e.data); frames[1].postMessage(0, '*')");
    b.wait();
    b.eval("o.focus()");
    b.step();
    b.page.frame.key(Key::Character(b'a'), (false, false, false), false);
    b.eval("frames[0].document.getElementById('i').focus()");
    // 描く前に打った字も届く
    b.page.frame.key(Key::Character(b'b'), (false, false, false), false);
    b.step();
    b.page.frame.key(Key::Character(b'c'), (false, false, false), false);
    b.wait();
    assert_eq!(b.eval("[o.value, frames[0].i.value, said].join()"), "a,bc,b,bc");
    b.eval("o.focus()");
    b.page.frame.key(Key::Character(b'd'), (false, false, false), false);
    b.wait();
    // 出どころの違う iframe は、自分で focus() しても外のフォーカスを取れない
    b.eval("frames[1].postMessage(0, '*')");
    b.wait();
    b.page.frame.key(Key::Character(b'e'), (false, false, false), false);
    b.wait();
    assert_eq!(b.eval("[o.value, document.activeElement.id, said].join()"), "ade,o,b,bc");
    // 外のページが iframe そのものに focus() したら、中へ届く
    b.eval("document.querySelectorAll('iframe')[1].focus()");
    b.page.frame.key(Key::Character(b'f'), (false, false, false), false);
    b.wait();
    assert_eq!(b.eval("[o.value, said].join()"), "ade,b,bc,f");
}
