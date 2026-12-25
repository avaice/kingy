//! ページの操作（iframe へのフォーカス）
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use apprun::host;
use kingy::ui::Key;
use webview::frame::Viewport;
use webview::guard::Visiting;
use webview::net::Url;
use webview::page::Page;

const SIZE: (usize, usize) = (400, 300);
const PAGES: [(&str, &str); 2] = [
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
        host::start(host::Setup { root, out, disk, usb: None, name: "pages".into(), package: Vec::new(), size: SIZE, scale: 100, lang: 1, steps: Vec::new(), timeout: 0, window: false, test: false, browser: true, wifi: host::Wifi::None, touchpad: false, block: Vec::new(), disk_size: 256 << 20, battery: false });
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
}

// ページが iframe の中の欄に focus() すると、打った字はそこへ届く
#[test]
fn focus() {
    let mut b = Browser::new();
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
