//! ページの操作（横のスクロール、iframe へのフォーカス、時間がたったら移るページ）
use std::cell::Cell;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use apprun::host;
use kingy::keyboard::Key;
use kingy::{MouseButton, PointerKind, Scroll, ScrollPhase};
use ui::Point;
use webview::api::{DialogRequest, WebviewOp};
use webview::frame::Viewport;
use webview::guard::Visiting;
use webview::net::Url;
use webview::page::Page;
use webview::pulse::Turn;
use webview::swipe::Swipe;

const SIZE: (usize, usize) = (400, 300);
const PAGES: [(&str, &str); 24] = [
    ("/wide", "<body style='margin:0'><div id=a style='width:1000px;height:900px;background:linear-gradient(90deg, red 500px, blue 500px)'></div>"),
    ("/vertical", "<html style='writing-mode:vertical-rl'><body style='margin:0'><div style='width:400px;background:red'></div><div id=a style='width:600px;background:blue'></div>"),
    ("/rtl", "<html dir=rtl><body style='margin:0'><div id=a style='width:1000px;height:10px'></div>"),
    ("/hidden", "<html style='overflow-x:hidden'><body style='margin:0'><div id=a style='width:1000px;height:900px'></div>"),
    ("/narrow", "<body style='margin:0'><div id=a style='height:900px'></div>"),
    ("/inner", "<body style='margin:0'><iframe style='border:0;width:300px;height:200px' srcdoc=\"<body style='margin:0;writing-mode:vertical-rl'><div style='width:900px'></div>\"></iframe>"),
    ("/columns", "<body style='margin:0'><div style='columns:2;column-gap:0;height:100px;width:200px'><div id=a style='height:150px'></div></div>"),
    ("/fields", "<body style='margin:0'><textarea id=t style='width:200px;height:50px'></textarea><div style='width:1000px;height:900px'></div>"),
    ("/scroller", "<style>input { display: block; width: 100px; height: 20px; border: 0; padding: 0; background: white; color: red }</style><body style='margin:0'><div id=a style='position:absolute;top:50px;width:200px;height:100px;overflow:auto'><div style='height:20px'></div><input id=i><input id=f style='position:fixed;left:200px;top:20px'><div style='height:900px'></div></div>"),
    ("/clip", "<html style='overflow-x:hidden'><body style='margin:0'><div style='width:1000px;font-size:20px'>aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa</div>"),
    ("/grow", "<html style='writing-mode:vertical-rl'><body style='margin:0'><div id=a style='width:600px'></div><iframe src=/slow></iframe><script>setTimeout(() => a.style.width = '3000px', 200)</script>"),
    ("/view", "<html dir=rtl><style>@keyframes k { from { opacity: 0 } to { opacity: 1 } }</style><body style='margin:0'><div style='width:1000px;height:10px'></div><div id=a style='position:absolute;left:-300px;width:100px;height:10px;animation:k linear both;animation-timeline:view(x)'></div>"),
    ("/slow", ""),
    ("/focus", "<body style='margin:0'><input id=o><br><iframe src=/field></iframe><iframe sandbox=allow-scripts src=/field></iframe>"),
    ("/field", "<input id=i><script>onmessage = () => i.focus(); i.oninput = () => parent.postMessage(i.value, '*')</script>"),
    ("/tab", "<input id=a><video controls id=v></video><iframe id=f src=/two></iframe><iframe id=g src=/deep></iframe><input id=z>"),
    ("/plain", "<input id=a><iframe id=f src=/two></iframe><input id=z>"),
    ("/deep", "<iframe id=d src=/two></iframe>"),
    ("/meta", "<meta http-equiv=refresh content='0; url=/narrow'>"),
    ("/header", "header"),
    ("/later", "<meta http-equiv=refresh content='2; url=/narrow'>"),
    ("/file", "file"),
    ("/submit", "<form id=f method=post action=/narrow></form><script>f.submit()</script>"),
    ("/two", "<input id=p value=pp><a id=q href=#>q</a>"),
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
                    if path == "/slow" {
                        std::thread::sleep(Duration::from_millis(600));
                    }
                    let body = PAGES.iter().find(|page| page.0 == path).map_or("", |page| page.1);
                    let refresh = if path == "/header" { "Refresh: 0; url=/narrow\r\n" } else { "" };
                    let kind = if path == "/file" { "application/octet-stream" } else { "text/html" };
                    let _ = write!(stream, "HTTP/1.1 200 x\r\n{refresh}Content-Type: {kind}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n<!doctype html>{body}", body.len() + 15);
                });
            }
        });
        let out = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("pages");
        let disk = out.join("disk");
        std::fs::create_dir_all(disk.join("system/storage")).unwrap();
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
        host::start(host::Setup { root, out, disk, usb: None, name: "pages".into(), package: Vec::new(), size: SIZE, scale: 100, lang: 1, steps: Vec::new(), timeout: 0, window: false, test: false, browser: true, wifi: host::Wifi::None, touchpad: false, block: Vec::new(), disk_size: 256 << 20, battery: false, connections: false });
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

fn sideways(b: &mut Browser) {
    b.open("/wide");
    b.eval("window.n = 0; onscroll = () => n++; onclick = (e) => window.hit = [e.pageX, e.clientX]");
    b.swipe(350, 20);
    assert_eq!(b.at(), "350,20");
    assert_eq!(b.eval("a.getBoundingClientRect().x + ',' + (n > 0)"), "-350,true");
    assert_eq!((b.pixels[149], b.pixels[150]), (0xFF0000, 0x0000FF));
    b.page.frame.pointer(PointerKind::Down(MouseButton::Left), Point { x: 30, y: 40 }, (false, false));
    b.page.frame.pointer(PointerKind::Up(MouseButton::Left), Point { x: 30, y: 40 }, (false, false));
    assert_eq!(b.eval("String(hit)"), "380,30");
    b.swipe(5000, 0);
    assert_eq!(b.at(), "600,20");
    // Shift を押したホイールと、左右のキー
    b.page.frame.pointer(PointerKind::Wheel(-2), Point { x: 30, y: 40 }, (true, false));
    b.wait();
    assert_eq!(b.at(), "480,20");
    assert!(b.page.frame.key(Key::Right, (false, false, false), false));
    b.until("scrollX", "540");
    // 広い要素へは、行の始まりが見えるように移る
    b.eval("scrollTo(0, 0); a.scrollIntoView()");
    b.wait();
    assert_eq!(b.at(), "0,0");
    b.eval("location.hash = 'a'");
    b.wait();
    assert_eq!(b.at(), "0,0");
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
    b.eval("scrollTo(0, 0)");
    b.step();
    assert!(b.page.frame.key(Key::Character(b' '), (false, false, false), false));
    b.until("scrollX", "-360");

    // 読み込みの途中で幅が広がっても、戻る
    b.open("/grow");
    b.until("a.offsetWidth", "3000");
    b.eval("scrollTo(-2000, 0)");
    b.wait();
    b.open("/narrow");
    b.eval("history.back()");
    b.until("location.pathname + ' ' + scrollX", "/grow -2000");

    b.open("/view");
    b.swipe(-300, 0);
    assert_eq!(b.eval("scrollX + ' ' + Number(getComputedStyle(a).opacity).toFixed(2)"), "-300 0.20");

    b.open("/rtl");
    b.swipe(-5000, 0);
    assert_eq!(b.at(), "-600,0");

    // 利用者には動かせないが、ページからは動かせる
    b.open("/hidden");
    b.swipe(50, 40);
    assert_eq!(b.at(), "0,40");
    b.eval("scrollTo(50, 0)");
    assert_eq!(b.at(), "50,0");

    b.open("/clip");
    b.page.frame.pointer(PointerKind::Down(MouseButton::Left), Point { x: 20, y: 10 }, (false, false));
    b.page.frame.pointer_move(Some(Point { x: 460, y: 10 }), 1);
    b.step();
    assert_eq!(b.eval("(String(getSelection()).length > 10) + ' ' + scrollX"), "true 0");
    b.page.frame.pointer(PointerKind::Up(MouseButton::Left), Point { x: 460, y: 10 }, (false, false));

    b.open("/fields");
    b.page.frame.pointer(PointerKind::Wheel(2), Point { x: 30, y: 20 }, (true, false));
    b.until("scrollX + ',' + scrollY", "120,0");

    b.open("/inner");
    b.until("String(frames[0].document.readyState)", "complete");
    b.wait();
    b.swipe(-120, 0);
    assert_eq!(b.eval("frames[0].scrollX + ',' + scrollX"), "-120,0");

    // 段に分かれた箱の中の大きさは、つないだもの
    b.open("/columns");
    assert_eq!(b.eval("[a.clientWidth, a.clientHeight, a.scrollHeight].join()"), "100,150,150");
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

const AT: &str = "(function at(d) { const e = d.activeElement; return e.id + (e.contentDocument ? '>' + at(e.contentDocument) : ''); })(document)";

// Tab は、iframe の中の端を越えたら外の文書へ戻る
fn tab(b: &mut Browser) {
    b.open("/tab");
    b.wait();
    b.eval("a.focus()");
    let order = ["a", "v", "f>", "f>p", "f>q", "g>", "g>d>", "g>d>p", "g>d>q", "z"];
    for (key, order) in [(Key::Tab, order.to_vec()), (Key::BackTab, vec!["z", "g>", "g>d>", "g>d>q", "g>d>p", "f>", "f>q", "f>p", "v", "a"])] {
        for (i, at) in order.iter().enumerate() {
            if i > 0 {
                b.page.frame.key(key, (key == Key::BackTab, false, false), false);
                b.step();
            }
            assert_eq!(b.eval(AT), *at, "{key:?} {i}");
        }
    }
    // 動画のないページでも戻る。入った欄の字は、全部選んである
    b.open("/plain");
    b.wait();
    b.eval("f.focus()");
    for (key, at) in [(Key::Tab, "f>p"), (Key::Character(b'x'), "f>p"), (Key::Tab, "f>q"), (Key::Tab, "z")] {
        b.page.frame.key(key, (false, false, false), false);
        b.step();
        assert_eq!(b.eval(AT), at);
    }
    assert_eq!(b.eval("f.contentWindow.p.value"), "x");
}

// 外の欄へ移ってから iframe に戻ると、中の欄のフォーカスも戻る
fn focus_returns(b: &mut Browser) {
    b.open("/plain");
    b.wait();
    b.eval("f.contentWindow.p.focus()");
    b.step();
    b.eval("a.focus()");
    b.step();
    assert_eq!(b.eval(AT), "a");
    b.eval("f.focus()");
    b.step();
    assert_eq!(b.eval(AT), "f>p");
    // 中のほかの所を押したときは、戻さない
    b.eval("a.focus()");
    b.step();
    b.eval("window.said = 0; f.contentWindow.p.onfocus = () => said++");
    let mut at = |js: &str| b.eval(js).parse::<f64>().unwrap() as i32;
    let to = Point { x: at("f.getBoundingClientRect().right - 20"), y: at("f.getBoundingClientRect().bottom - 20") };
    b.page.frame.pointer(PointerKind::Down(MouseButton::Left), to, (false, false));
    b.page.frame.pointer(PointerKind::Up(MouseButton::Left), to, (false, false));
    b.step();
    assert_eq!(b.eval(&format!("{AT} + said")), "f>0");
    b.eval("f.contentWindow.p.focus()");
    b.step();
    // 中の blur のリスナーが動かした先に従う
    b.eval("f.contentWindow.p.onblur = () => z.focus(); a.focus()");
    b.step();
    b.page.frame.key(Key::Character(b'k'), (false, false, false), false);
    b.step();
    assert_eq!(b.eval(AT), "z");
    assert_eq!(b.eval("a.value + ',' + z.value"), ",k");
}

// 2本指の横の動きは、ページが使わないときだけ、戻る・進むになる
fn swipes(b: &mut Browser) {
    use ScrollPhase::{Inertia, Move, Start};
    let mut swipe = Swipe::default();
    let mut go = |b: &mut Browser, phase, dx, dy| swipe.scroll(&mut b.page.frame, &Turn::fine(Point { x: 200, y: 100 }, &Scroll { dx, dy, x: 200, y: 100, phase }), (false, false));

    b.open("/wide");
    // 端まで動いても、同じ動きの続きでは進まない
    assert_eq!(go(b, Start, 500, 0), None);
    assert_eq!(go(b, Move, 500, 0), None);
    assert_eq!(go(b, Move, 500, 0), None);
    // もう一度動かすと進む。残りの動きと慣性は使わない
    assert_eq!(go(b, Start, 100, 0), None);
    assert_eq!(go(b, Move, 100, 0), Some(Key::Right));
    b.step();
    b.step();
    assert_eq!(b.at(), "600,0");
    assert_eq!(go(b, Move, -300, 0), None);
    assert_eq!(go(b, Inertia, -300, 0), None);
    b.step();
    b.step();
    assert_eq!(b.at(), "600,0");

    b.open("/narrow");
    assert_eq!(go(b, Start, -200, 0), Some(Key::Left));
    // 慣性、縦の動き、短い動きでは戻らない
    assert_eq!(go(b, Start, -100, 0), None);
    assert_eq!(go(b, Inertia, -200, 0), None);
    assert_eq!(go(b, Start, -200, 5), None);
    assert_eq!(go(b, Move, -200, 0), None);
    assert_eq!(go(b, Start, -100, 0), None);
    assert_eq!(go(b, Move, 100, 0), None);
    // ページが wheel を取り消したら戻らない
    b.eval("addEventListener('wheel', e => e.preventDefault(), { passive: false })");
    assert_eq!(go(b, Start, -200, 0), None);

    // 前のページを離れた動きの残りでは、開いたページを動かさない
    b.open("/wide");
    let mut left = Swipe::done();
    let mut rest = |b: &mut Browser, phase| left.scroll(&mut b.page.frame, &Turn::fine(Point { x: 200, y: 100 }, &Scroll { dx: 100, dy: 0, x: 200, y: 100, phase }), (false, false));
    rest(b, Move);
    rest(b, Inertia);
    b.step();
    b.step();
    assert_eq!(b.at(), "0,0");
    rest(b, Start);
    b.step();
    b.step();
    assert_eq!(b.at(), "100,0");

    // ダイアログの選択は変えない
    b.eval("window.keys = 0; onkeydown = () => keys++");
    let answer = Rc::new(Cell::new(None));
    let told = answer.clone();
    b.page.frame.dialogs(vec![DialogRequest {
        title: String::new(), text: "?".into(), warning: false, buttons: vec!["a".into(), "b".into()], default: 0, cancel: 0, field: None,
        callback: Box::new(move |_, button, _| told.set(Some(button))),
    }]);
    b.step();
    b.page.frame.swiped(Key::Right);
    assert_eq!(b.eval("keys"), "0");
    b.page.frame.key(Key::Enter, (false, false, false), false);
    b.step();
    assert_eq!(answer.get(), Some(0));
    b.page.frame.swiped(Key::Right);
    assert_eq!(b.eval("keys"), "1");
}

// 自動で移るページは履歴に残らず、戻ると、その前のページに出る
fn passing(b: &mut Browser) {
    for path in ["/meta", "/header", "/submit"] {
        b.open("/plain");
        b.eval(&format!("location = '{path}'"));
        b.until("location.pathname + document.readyState", "/narrowcomplete");
        b.eval("history.back()");
        b.until("location.pathname + document.readyState", "/plaincomplete");
        b.wait();
        assert_eq!(b.eval("location.pathname"), "/plain", "{path}");
    }
    // 移る時刻の前に別のページを読み始めたら、そちらに出る
    b.open("/later");
    b.until("performance.now() > 1800", "true");
    b.open("/slow");
    b.wait();
    assert_eq!(b.eval("location.pathname"), "/slow");
    // ファイルを保存するだけなら、続きを待って移る
    b.open("/later");
    b.eval("location = '/file'");
    b.until("location.pathname", "/later");
    b.until("location.pathname + document.readyState", "/narrowcomplete");
    // 中止したら移らない
    b.open("/later");
    b.page.op(WebviewOp::Stop);
    b.until("performance.now() > 2500", "true");
    b.wait();
    assert_eq!(b.eval("location.pathname"), "/later");
}

// スクロールする箱の中の入力欄のカーソルは、箱の外に描かない（箱に切り抜かれない fixed は描く）
fn scroller(b: &mut Browser) {
    b.open("/scroller");
    for (field, top, shown) in [("i", 0, true), ("i", 45, false), ("i", 0, true), ("f", 45, true)] {
        b.eval(&format!("{field}.focus(); a.scrollTop = {top}"));
        b.wait();
        // カーソルは点滅する
        let end = Instant::now() + Duration::from_millis(1200);
        let mut seen = false;
        while Instant::now() < end {
            b.step();
            seen |= b.pixels.iter().any(|pixel| pixel & 0xFF_FFFF == 0xFF_0000);
        }
        assert_eq!(seen, shown, "{field} {top}");
    }
}

// ページを動かす部分は、プロセスに 1 つ
#[test]
fn pages() {
    let mut b = Browser::new();
    sideways(&mut b);
    focus(&mut b);
    tab(&mut b);
    focus_returns(&mut b);
    swipes(&mut b);
    passing(&mut b);
    scroller(&mut b);
}
