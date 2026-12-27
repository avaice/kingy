//! スクリプトの実行中のスクロール（webview の pulse.rs）
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use apprun::host;
use kingy::Surface;
use kingy::keyboard::Key;
use webview::frame::Viewport;
use webview::guard::Visiting;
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
iframe { position: absolute; left: 100px; top: 50px; width: 50px; height: 50px; border: 0 }
</style><div id=head></div><div id=page></div><div id=inner><div></div></div><iframe id=child srcdoc='<body style=\"margin:0;height:900px\">'></iframe>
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
    surface: Box<Surface>, // pixels を指す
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
        let mut pixels = vec![0; SIZE.0 * SIZE.1];
        let surface = Box::new(Surface::memory(&mut pixels, SIZE.0, SIZE.1, 100));
        let mut b = Browser { page, view, pixels, surface };
        pulse::start(&raw mut *b.surface);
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

const PRESS: u64 = 2 << 48 | 1 << 40 | 1 << 32 | 200 << 16 | 150;
const RELEASE: u64 = 3 << 48 | 1 << 40 | 200 << 16 | 150;
const WHEEL: u64 = 4 << 48 | 1 << 40 | 200 << 16 | 150; // 1 目盛り（60px）下へ回す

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

// 戻る・進むにした動きの残りは、スクリプトの間も後も使わない
fn swipes(b: &mut Browser) {
    let phase = |event: u64, phase: u64| event | phase << 32;
    b.settle();
    host::point([phase(scroll(200, 150, 0) | (-200i64 as u64 & 0xFFF) << 36, 1)]);
    assert!(b.page.take_pointers(100, || ()) == [Key::Left]);
    assert!(!b.during("", &[phase(scroll(200, 150, 100), 2), scroll(200, 150, 100)]).0);
    b.settle();
    assert_eq!(b.eval("scrollY"), "0");
    // 次に動かし始めた分だけ動く
    assert!(b.during("", &[scroll(200, 150, 100), phase(scroll(200, 150, 100), 1), phase(scroll(200, 150, 150), 2)]).0);
    assert_eq!([165, 175].map(|y| b.color(y)), [0xFF0000, 0x00FF00]);
    b.settle();
    assert_eq!(b.eval("scrollY"), "250");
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
    let (ahead, _) = b.during("", &[WHEEL]);
    assert!(ahead);
    b.settle();
    let ahead = b.eval("scrollY");
    b.eval("scrollTo(0, 0)");
    b.settle();
    host::point([WHEEL]);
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
    // 端では外のページが動き、すぐに向きを変えると欄が動く
    b.eval("inner.scrollTop = 400");
    assert!(b.during("", &[scroll(50, 150, 40)]).0);
    assert!(!b.during("", &[scroll(50, 150, -40)]).0);
    b.eval("inner.scrollTop = 0");
    // ボタンを押した後のスクロール
    assert!(!b.during("", &[PRESS, RELEASE, scroll(200, 150, 40)]).0);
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

// wheel のリスナーが長く動く間
fn long_listeners(b: &mut Browser) {
    let busy = "const end = performance.now() + 60; while (performance.now() < end) Math.abs(1);";
    let listen = |passive: bool| format!("window.held = new AbortController(); page.addEventListener('wheel', (e) => {{ log.push('at ' + scrollY); {busy} }}, {{ passive: {passive}, signal: held.signal }})");
    let start = |b: &mut Browser| {
        b.eval("document.documentElement.style.overflow = ''; scrollTo(0, 0)");
        b.settle();
        b.eval("log = []");
    };
    // 渡している途中のスクロールも、続くスクロールも先に動く
    b.eval(&listen(true));
    start(b);
    host::point([scroll(200, 150, 250)]);
    b.page.take_pointers(100, || ());
    assert_eq!([165, 175].map(|y| b.color(y)), [0xFF0000, 0x00FF00]);
    b.settle();
    assert_eq!(b.eval("log.join() + scrollY"), "at 0,wheel 250,scroll 250250");
    // ホイールの目盛りは、なくならず、戻って見えない
    start(b);
    let mut last = 0;
    for _ in 0..4 {
        host::point([WHEEL, WHEEL]);
        b.page.take_pointers(100, || ());
        let now = b.page.frame.scroll;
        assert!(now >= last, "{last} から {now} へ戻った");
        last = now;
        b.tick();
    }
    b.settle();
    assert_eq!(b.eval("scrollY"), "480");
    b.eval("held.abort()");
    // 止めるかもしれないリスナーの上では、動かさない（外したリスナーも数えるので、別の要素で試す）
    b.eval(&listen(false).replace("page.add", "head.add"));
    start(b);
    let before = b.pixels.clone();
    host::point([scroll(200, 10, 250)]);
    b.page.take_pointers(100, || ());
    assert!(b.pixels == before);
    b.settle();
    assert_eq!(b.eval("scrollY"), "250");
    b.eval("held.abort()");
    // 中でスクロールする欄の上でも、動かさない
    b.eval(&listen(true).replace("page.add", "inner.add"));
    start(b);
    b.eval("inner.scrollTop = 0");
    let before = b.pixels.clone();
    host::point([scroll(50, 150, 40)]);
    b.page.take_pointers(100, || ());
    assert!(b.pixels == before);
    b.settle();
    assert_eq!(b.eval("scrollY + ',' + inner.scrollTop"), "0,40");
    b.eval("held.abort(); inner.scrollTop = 0");
}

// iframe のスクリプトの間に動かした分は、外のページが受け取る。スクリプトの scrollTo も消えない
fn child_scripts(b: &mut Browser) {
    let work = "child.contentWindow.setTimeout(child.contentWindow.Function('const end = performance.now() + 80; while (performance.now() < end) Math.abs(1); parent.done = true'))";
    b.eval("scrollTo(0, 0)");
    b.settle();
    b.eval(&format!("done = false; {work}"));
    host::point([WHEEL]);
    let end = Instant::now() + Duration::from_secs(20);
    while b.eval("done") != "true" {
        assert!(Instant::now() < end, "動かない");
        b.tick();
    }
    assert!(b.page.frame.ahead);
    b.settle();
    assert_eq!(b.eval("scrollY + ',' + child.contentWindow.scrollY"), "60,0");
    // なめらかに動いている途中の scrollTo
    host::point([WHEEL]);
    b.page.take_pointers(100, || ());
    b.tick();
    b.eval(&format!("setTimeout(() => {{ scrollTo(0, 1000); {work} }})"));
    b.settle();
    assert_eq!(b.eval("scrollY"), "1000");
}

// 動かす途中でポインタの下に来た iframe は、始めたスクロールを受け取らない。画面も戻らない
fn passes_child(b: &mut Browser) {
    b.eval("child.style.top = '180px'; child.style.left = '180px'; child.style.width = '100px'; scrollTo(0, 0)");
    b.settle();
    let before = b.pixels.clone();
    b.eval("log = []; work()");
    host::point([WHEEL]);
    let end = Instant::now() + Duration::from_secs(20);
    while !b.eval("String(log)").contains("end") {
        assert!(Instant::now() < end, "動かない");
        b.tick();
    }
    assert!(b.page.frame.ahead && b.pixels != before);
    assert_eq!(b.eval("scrollY"), "0");
    // 先に描いた位置から続ける
    b.page.take_pointers(100, || ());
    assert!(b.page.frame.scroll > 30);
    b.settle();
    assert_eq!(b.eval("scrollY + ',' + child.contentWindow.scrollY"), "60,0");
    b.eval("child.style.cssText = ''");
}

// スクリプトの間に動かしてから押すと、画面に見えている所に届く
fn presses_what_is_shown(b: &mut Browser) {
    b.eval("mark = document.createElement('input'); mark.style.cssText = 'position:absolute;left:180px;top:380px;width:100px;height:40px;box-sizing:border-box'; document.body.append(mark); child.style.cssText = 'left:180px;top:130px;width:100px'; onmousedown = (e) => log.push('down ' + e.target.id + e.target.localName + ' ' + e.pageY); child.contentWindow.eval('onmousedown = () => parent.log.push(1)')");
    for (input, by) in [(scroll(350, 150, 250), 250), (WHEEL + (150 << 16), 60)] {
        b.eval("scrollTo(0, 0)");
        b.settle();
        b.eval("log = []; work()");
        host::point([input, PRESS, RELEASE]);
        let end = Instant::now() + Duration::from_secs(20);
        while !b.eval("String(log)").contains("end") {
            assert!(Instant::now() < end, "動かない");
            b.tick();
        }
        assert!(b.page.frame.ahead);
        b.page.take_pointers(100, || ());
        let log = b.eval("log.filter((e) => String(e).startsWith('down') || e == 1).join()");
        if by == 250 {
            assert_eq!(log, "down input 400");
            assert_eq!(b.eval("document.activeElement == mark"), "true");
        } else {
            // なめらかに動いている途中。押した所は、動いた後の位置
            let at = b.page.frame.scroll;
            assert!(at > 30, "{at}");
            assert_eq!(log, format!("down pagediv {}", 150 + at));
        }
        b.eval("mark.blur()");
    }
    b.eval("mark.remove()");
    // 斜めに動かして片方の軸が止まっても、1 回にまとめて届く
    b.eval("scrollTo(0, 0); log = []");
    b.settle();
    host::point([scroll(350, 150, 2) | 1 << 36, scroll(350, 150, 2), scroll(350, 150, 3) | 1 << 36]);
    b.settle();
    assert_eq!(b.eval("String(log)"), "wheel 7,scroll 7");
    // なめらかなスクロールの途中や、トラックパッドとホイールが重なったとき。赤と緑の境（420）で、画面の位置を調べる
    let fine = scroll(350, 150, 130);
    let wheel = WHEEL + (150 << 16);
    let up = scroll(350, 150, -20);
    let back = 4 << 48 | 0xFF << 40 | 350 << 16 | 150;
    let near = "left:180px;top:130px;width:100px;height:140px"; // スクロールしなければ押す所
    let below = "left:300px;top:200px;width:80px;height:140px"; // トラックパッドで動かすと、ポインタの下に来る所
    let cases = [
        (0, true, near, "", vec![fine]),
        (0, true, near, "", vec![wheel, fine]),
        (0, false, near, "", vec![fine, wheel]),
        (0, false, near, "", vec![wheel, fine]),
        (0, false, near, "", vec![wheel, fine, wheel, wheel]),
        (0, false, near, "", vec![fine, up, fine]),
        (0, false, below, "", vec![fine, wheel]),
        (0, false, near, below, vec![fine, up]),
        // 下の端を越えてから戻る
        (2710, false, near, "", vec![scroll(350, 150, 40), back]),
        (2710, false, near, "", vec![scroll(350, 150, 40), up]),
        (2710, true, near, "", vec![back]),
    ];
    for (start, smooth, frame, field, events) in cases {
        let (edge, bottom) = if start == 0 { (420, 200) } else { (2820, 2720) };
        b.eval(&format!("page.style.background = 'linear-gradient(#f00 {0}px, #0f0 {0}px)'; scrollTo(0, {start}); child.style.cssText = '{frame}'; inner.style.cssText = '{field}'; inner.scrollTop = 100", edge - 20));
        b.settle();
        if smooth {
            b.eval(&format!("scrollTo({{ top: {bottom}, behavior: 'smooth' }})"));
            while b.page.frame.scroll == start {
                b.tick();
            }
        }
        b.eval("log = []; work()");
        host::point(events.iter().copied().chain([PRESS]));
        let end = Instant::now() + Duration::from_secs(20);
        while !b.eval("String(log)").contains("end") {
            assert!(Instant::now() < end, "動かない");
            b.tick();
        }
        assert!(b.page.frame.ahead);
        b.page.take_pointers(100, || ());
        let shown = edge - (20..SIZE.1).find(|y| b.pixels[y * SIZE.0 + 290] & 0xFF_FFFF == 0x00FF00).expect("境が見えない");
        let log = b.eval("log.filter((e) => String(e).startsWith('down') || e == 1).join()");
        assert_eq!(log, format!("down pagediv {}", 150 + shown), "{start} {smooth} {frame} {field} {events:x?}");
        host::point([RELEASE]);
        b.settle();
        if !field.is_empty() {
            assert_eq!(b.eval("scrollY + ',' + inner.scrollTop"), "130,80");
        }
    }
    b.eval("page.style.background = inner.style.cssText = ''; inner.scrollTop = 0");
    b.eval("scrollTo(0, 0); child.style.cssText = ''; onmousedown = null");
}

// スタックをほとんど使ったところで長く動いても、続けられる
fn deep_stack(b: &mut Browser) {
    let deep = "() => { const dive = () => { try { [1].forEach(dive) } catch { if (!deep) { deep = true; const end = performance.now() + 60; while (performance.now() < end) Math.abs(1) } } }; window.deep = false; dive(); log.push('end') }";
    b.eval("scrollTo(0, 0)");
    b.settle();
    b.eval(&format!("log = []; setTimeout({deep})"));
    host::point([scroll(200, 150, 100)]);
    let end = Instant::now() + Duration::from_secs(20);
    while !b.eval("String(log)").contains("end") {
        assert!(Instant::now() < end, "動かない");
        b.tick();
    }
    b.settle();
    assert_eq!(b.eval("scrollY"), "100");
}

// webview は状態をプロセスに 1 つしか持たないので、まとめて試す
#[test]
fn scrolls_while_scripts_run() {
    let mut b = Browser::new();
    moves_ahead(&mut b);
    swipes(&mut b);
    old_picture(&mut b);
    wheel(&mut b);
    child_scripts(&mut b);
    passes_child(&mut b);
    presses_what_is_shown(&mut b);
    deep_stack(&mut b);
    long_listeners(&mut b);
    waits(&mut b);
}
