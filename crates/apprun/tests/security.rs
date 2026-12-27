//! 別のサイトから守られているか。手元のサーバーを、悪いサイト（127.0.0.1）と相手のサイト（localhost）として開く
use apprun::host;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use kingy::keyboard::Key;
use ui::Point;
use web::net::Credentials;
use fetch::http::Request;
use web::security::{Context, Space, Storage};
use webview::api::WebviewOp;
use webview::cookie::{self, Scope};
use webview::frame::Viewport;
use webview::hsts;
use webview::guard::{self, Guard, Initiator, Visiting};
use webview::net::{Batch, Url};
use webview::wire::Fields;
use webview::files::{self, Desk, Opened};
use webview::page::Page;
use webview::session::{FRAME_SIZE, FRAMES_MAX, LEFT_TOP_SIZE, ORIGINS_MAX, Sessions, TOP_SIZE, TOPS_MAX};
use webview::websocket::{Event, Held, Wires};
use webview::workers::{Op, Workers};

struct Hit {
    line: String, // "GET /path"
    headers: HashMap<String, String>,
}

static TURNS: AtomicUsize = AtomicUsize::new(0);

type Log = Arc<Mutex<Vec<Hit>>>;

const OK: &str = "Content-Type: text/plain";
const JS: &str = "Content-Type: text/javascript";
const HTML: &str = "Content-Type: text/html";

// 押すと、URL をクリップボードに書いてみる。message が来たら、音の出る再生をしてみるか、クリップボードに書けるかを聞く
const SCRIPTED: &str = "<style>* { margin: 0; border: 0 } a, iframe { display: block; height: 50px } @media (scripting: none) { #m { width: 7px } }</style><link rel=modulepreload href=/ran?preload><script>new Image().src = '/ran?inline'</script><script src=/ran?script></script><script type=module src=/ran?module></script><body onload=\"new Image().src='/ran?load'\"><a href=#there onclick=\"new Image().src='/ran?click'\">x</a><iframe src=%other%/inside></iframe><iframe src=/inside sandbox=allow-same-origin></iframe><iframe srcdoc=\"<script>new Image().src='/ran?srcdoc'</script>\"></iframe><noscript><img src=/noscript-image></noscript><div id=m></div><iframe loading=lazy src=/lazy style='margin-top:9999px'></iframe>";
const DELEGATED: &str = "<style>* { margin: 0; border: 0 } iframe { display: block; height: 50px }</style><iframe src=%other%/copy allow='autoplay; clipboard-write'></iframe><iframe src=%other%/tocopy allow='autoplay; clipboard-write'></iframe><iframe src=%other%/copy allow='autoplay %port%; clipboard-write %port%'></iframe><iframe src=/copy sandbox=allow-scripts allow='autoplay; clipboard-write'></iframe><iframe src=/self sandbox=allow-scripts allow='autoplay; clipboard-write'></iframe><iframe src=%own%/copy allow=\"autoplay 'none'; clipboard-write 'none'\"></iframe><script>window.results = []; onmessage = (e) => results.push(e.data)</script>";
const COPY: &str = "<body style='margin:0;height:50px'><p id=p></p><script>p.textContent = location.href; const copy = () => { getSelection().selectAllChildren(p); return document.execCommand('copy'); }; onclick = () => parent.postMessage(copy(), '*'); onmessage = (e) => { if (e.data) navigator.permissions.query({ name: e.data }).then((s) => parent.postMessage(s.state, '*')); else document.createElement('video').play().catch((e) => parent.postMessage(e.name, '*')); };</script>";

// 応答（状態、ヘッダー、本文）。%own%、%other%、%port% は、悪いサイト、相手のサイト、悪いサイトの別のポートになる
fn answer(line: &str) -> (u16, String, &'static str) {
    let (code, headers, body) = match line {
        "GET /attack" => (200, HTML, include_str!("security/attack.html")),
        "GET /frames" => (200, HTML, include_str!("security/frames.html")),
        "GET /websocket" => (200, HTML, include_str!("security/websocket.html")),
        "GET /child" => (200, HTML, "<body style='margin:0'><a target=_top href='/moved' style='display:block;height:100px'>x</a><script>top.location.href = '/hijacked'</script>"),
        "GET /boxed" => (200, HTML, "<form method=post action='/sent'></form><script>document.forms[0].submit(); parent.postMessage('boxed ' + origin, '*')</script>"),
        "GET /family" => (200, HTML, include_str!("security/family.html")),
        "GET /member" => (200, HTML, "<title>member</title><script>var secret = 'secret'</script>"),
        // 中のスクリプトが動いている間に、その iframe を外す
        "GET /leaves" => (200, HTML, "<script>const up = parent; frameElement.remove(); let n = 0; for (let i = 0; i < 1e5; i++) n += [i].length; up.inner.push('leaves ' + n)</script>"),
        "GET /called" => (200, HTML, "<body><script>const up = parent; const said = up.drop(window); document.body.append('x'); up.inner.push('called ' + said)</script>"),
        "GET /bounces" => (200, HTML, "<script>const up = parent; up.last = window; var bounce = (n) => { if (n === 5) up.drop(window); return up.back(n + 1); }; up.inner.push('bounces ' + bounce(0))</script>"),
        "GET /denied" => (200, "Content-Type: text/html\r\nX-Frame-Options: DENY", "<script>parent.postMessage('denied shown', '*')</script>"),
        "GET /focus" => (200, HTML, "<a href=/focused>x</a><script>document.links[0].focus()</script>"),
        "GET /embed" => (200, HTML, "<script>window.results = []; onmessage = e => results.push(e.data)</script><iframe src='%other%/stored'></iframe><iframe src='/shared'></iframe><iframe sandbox=allow-scripts src='/stored'></iframe>"),
        "GET /embed-moved" => (200, HTML, "<script>window.results = []; onmessage = e => results.push(e.data)</script><iframe src='/moves'></iframe>"),
        "GET /embed-form" => (200, HTML, "<script>window.results = []; onmessage = e => results.push(e.data)</script><iframe name=f></iframe><form method=post target=f action='%other%/stored'></form><script>onload = () => document.forms[0].submit()</script>"),
        "GET /moves" => (302, "Location: %other%/stored", ""),
        "GET /stored" | "POST /stored" => (200, HTML, "<script>let had; try { had = sessionStorage.n; sessionStorage.n = 'inner'; localStorage.n = 1 } catch (e) { had = e.name } parent.postMessage(origin + ' ' + had, '*')</script>"),
        "GET /shared" => (200, HTML, "<script>const had = sessionStorage.n; sessionStorage.n = 'shared'; parent.postMessage('own ' + had, '*')</script>"),
        "GET /empty" => (200, HTML, "<script></script>"),
        "GET /csp" => (200, "Content-Type: text/html\r\nContent-Security-Policy: script-src 'nonce-a'; connect-src 'none'", "<script>window.bad = 1</script><script nonce=a>window.results = ['inline ' + window.bad]; fetch('/ok').then(() => results.push('sent'), () => results.push('blocked')).then(() => window.done = 1)</script>"),
        "GET /slow" => {
            std::thread::sleep(Duration::from_millis(1500));
            (200, "Content-Type: text/html\r\nSet-Cookie: slow=1", "slow")
        }
        "GET /login" => (200, "Content-Type: text/plain\r\nSet-Cookie: id=1; SameSite=Strict\r\nSet-Cookie: any=1; SameSite=None; Secure\r\nAccess-Control-Allow-Origin: %own%\r\nAccess-Control-Allow-Credentials: true", "in"),
        "GET /allowed" => (200, "Content-Type: text/plain\r\nAccess-Control-Allow-Origin: *", "allowed"),
        "OPTIONS /allowed" => (204, "Access-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: PUT", ""),
        "PUT /allowed" => (200, "Content-Type: text/plain\r\nAccess-Control-Allow-Origin: *", "put"),
        "GET /shop" => (200, "Content-Type: text/html\r\nSet-Cookie: shop=1\r\nCache-Control: no-store", include_str!("security/shop.html")),
        "GET /ad" => (200, "Content-Type: text/html\r\nSet-Cookie: ad=1; SameSite=None; Secure\r\nCache-Control: no-store", "<script>let r; try { if (location.hostname === 'localhost') localStorage.ad = 1; r = localStorage.length > 0 ? 'on' : 'empty'; } catch (e) { r = e.name; } parent.postMessage(`ad ${r} ${document.cookie}`, '*');</script>"),
        "GET /copies" => (200, HTML, include_str!("security/copies.html")),
        // 新しいウィンドウで開くリンク。下の 2 つは別のサイトの iframe で、一番上のページを移せるのは、あとの方だけ
        "GET /links" => (200, HTML, "<style>* { margin: 0; border: 0 } a, iframe { display: block; height: 50px }</style><a id=a target=_blank href=/shown>x</a><a target=_blank rel=noreferrer href=/shown>x</a><iframe sandbox='allow-scripts allow-popups allow-popups-to-escape-sandbox' src=%other%/link></iframe><iframe sandbox='allow-scripts allow-popups allow-popups-to-escape-sandbox allow-top-navigation-by-user-activation' src=%other%/link></iframe>"),
        "GET /embeds" => (200, HTML, "<style>* { margin: 0; border: 0 } iframe { display: block; height: 50px }</style><iframe src=%other%/next></iframe><script>window.results = []; onmessage = (e) => results.push(e.data)</script>"),
        // 機能を使わせる iframe。src のとおりの別のサイト、別の所へ移すもの、src と違う所を許すもの、sandbox、その中で移ったもの、許さないもの
        "GET /delegated" => (200, HTML, DELEGATED),
        "GET /undelegated" => (200, "Content-Type: text/html\r\nPermissions-Policy: autoplay=(self), clipboard-write=self", DELEGATED),
        "GET /refuses" => (200, "Content-Type: text/html\r\nPermissions-Policy: autoplay=(), clipboard-write=()", COPY),
        "GET /tocopy" => (302, "Location: %own%/copy", ""),
        "GET /self" => (200, HTML, "<script>location.href = '/copy'</script>"),
        // スクリプトを止めると、下の iframe と noscript だけが読まれる
        "GET /scripted" => (200, "Content-Type: text/html\r\nSet-Cookie: seen=1", SCRIPTED),
        "GET /noscript-image" => (200, "Content-Type: image/svg+xml", "<svg xmlns='http://www.w3.org/2000/svg'/>"),
        "GET /lazy" => (200, HTML, ""),
        // allow-scripts のない sandbox の iframe。送信ボタンと、一番上と新しいウィンドウで開くリンク
        "GET /caged" => (200, HTML, "<style>* { margin: 0; border: 0 } iframe { display: block; height: 150px }</style><iframe src=/caged-inside sandbox=allow-same-origin></iframe>"),
        "GET /caged-inside" => (200, HTML, "<style>* { margin: 0 } a, button { display: block; width: 200px; height: 50px }</style><form action=/escaped><button>x</button></form><a target=_top href=/escaped>x</a><a target=_blank href=/escaped>x</a>"),
        "GET /inside" => (200, HTML, "<style>* { margin: 0 }</style><script>new Image().src = '/ran?inside'</script><a href=/inside-next style='display:block;height:50px' onclick=\"new Image().src='/ran?inside-click'\">x</a>"),
        "GET /next" => (200, HTML, "<style>* { margin: 0 }</style><a href=/copy style='display:block;height:50px'>x</a>"),
        "GET /link" => (200, HTML, "<style>* { margin: 0 }</style><a target=_blank href=/shown style='display:block;height:50px'>x</a>"),
        "GET /copy" => (200, HTML, COPY),
        "GET /sandboxed" => (200, "Content-Type: text/html\r\nContent-Security-Policy: sandbox allow-scripts", COPY),
        "GET /home" | "GET /home?q=1" | "POST /home" => (200, HTML, "<title>home</title>home"),
        "GET /asks" => (200, HTML, "<title>asks</title><script>location.href = '%other%/home'</script>"),
        "GET /busy" => (200, HTML, "<script>setInterval(() => { window.moved ??= location.href = '%other%/home'; for (const end = Date.now() + 700; Date.now() < end;); }, 0)</script>"),
        "GET /plain-page" => (200, HTML, "page"),
        // 2 回目からは移す
        "GET /turn" if TURNS.fetch_add(1, Ordering::Relaxed) == 0 => (200, HTML, "turn"),
        "GET /turn" => (302, "Location: %other%/home", ""),
        "GET /jump-home" => (302, "Location: %other%/home", ""),
        "GET /jump" => (302, "Location: %other%/private", ""),
        "GET /worker" => (200, JS, "onmessage = e => fetch(e.data, { mode: 'no-cors' }).then(() => postMessage('ok'), () => postMessage('blocked'))"),
        "GET /script" => (200, JS, "window.ran = 1"),
        "GET /plain" => (200, "Content-Type: text/plain\r\nX-Content-Type-Options: nosniff", "window.ran = 2"),
        _ => (200, OK, "private"),
    };
    (code, headers.into(), body)
}

fn serve(stream: TcpStream, own: &str, other: &str, port: &str, log: &Log) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut stream = stream;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let line = line.rsplit_once(" HTTP").map_or("", |(line, _)| line).to_string();
        let mut headers = HashMap::new();
        loop {
            let mut header = String::new();
            reader.read_line(&mut header)?;
            let Some((name, value)) = header.trim_end().split_once(':') else { break };
            headers.insert(name.to_ascii_lowercase(), value.trim().to_string());
        }
        let length = headers.get("content-length").and_then(|n| n.parse().ok()).unwrap_or(0);
        reader.read_exact(&mut vec![0; length])?;
        let key = headers.get("sec-websocket-key").cloned();
        log.lock().unwrap().push(Hit { line: line.clone(), headers });
        if let Some(key) = key {
            write!(stream, "HTTP/1.1 101 x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\nSet-Cookie: hidden=1; HttpOnly\r\n\r\n", web::websocket::accept(&key))?;
            let last = line.contains("/ws-last").then_some(&b"\x81\x03bye\x88\x02\x0F\xA1"[..]);
            return echo(reader, stream, last, line.contains("/ws-quiet"));
        }
        let (code, headers, body) = answer(&line);
        let fill = |text: &str| text.replace("%own%", own).replace("%other%", other).replace("%port%", port);
        let (headers, body) = (fill(&headers), fill(body));
        write!(stream, "HTTP/1.1 {code} x\r\n{headers}\r\nContent-Length: {}\r\n\r\n{body}", body.len())?;
    }
}

// 届いたフレームを、マスクを外して返す。quiet なら close だけに答える
fn echo(mut reader: BufReader<TcpStream>, mut stream: TcpStream, last: Option<&[u8]>, quiet: bool) -> std::io::Result<()> {
    loop {
        let mut head = [0; 2];
        reader.read_exact(&mut head)?;
        assert_eq!(head[1] & 0x80, 0x80);
        head[1] &= 0x7F;
        let mut size = vec![0; match head[1] { 126 => 2, 127 => 8, _ => 0 }];
        reader.read_exact(&mut size)?;
        let len = if size.is_empty() { head[1] as usize } else { size.iter().fold(0, |n, b| n << 8 | *b as usize) };
        let mut mask = [0; 4];
        reader.read_exact(&mut mask)?;
        let mut body = vec![0; len];
        reader.read_exact(&mut body)?;
        body.iter_mut().zip(mask.iter().cycle()).for_each(|(b, m)| *b ^= m);
        if let Some(last) = last {
            return stream.write_all(last);
        }
        if !quiet || head[0] == 0x88 {
            stream.write_all(&[&head[..], &size, &body].concat())?;
        }
        if head[0] == 0x88 {
            return Ok(());
        }
    }
}

struct Browser {
    disk: PathBuf,
    page: Page,
    view: Viewport,
    pixels: Vec<u32>,
    own: String,
    log: Log,
}

impl Browser {
    fn new() -> Browser {
        let listener = TcpListener::bind("0.0.0.0:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (own, other) = (format!("http://127.0.0.1:{port}"), format!("http://localhost:{port}"));
        let second = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = format!("http://{}", second.local_addr().unwrap());
        let log = Log::default();
        for listener in [listener, second] {
            let (own, other, port, log) = (own.clone(), other.clone(), port.clone(), log.clone());
            std::thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    let (own, other, port, log) = (own.clone(), other.clone(), port.clone(), log.clone());
                    std::thread::spawn(move || serve(stream, &own, &other, &port, &log));
                }
            });
        }
        let out = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("security");
        let disk = out.join("disk");
        let keep = disk.clone();
        let _ = std::fs::remove_dir_all(&disk);
        std::fs::create_dir_all(disk.join("system/storage")).unwrap();
        std::fs::create_dir_all(disk.join("system/config")).unwrap();
        std::fs::write(disk.join("secret.txt"), "secret").unwrap();
        std::fs::write(disk.join("secret.js"), "window.ran = 3").unwrap();
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
        let size = (600, 400);
        host::start(host::Setup { root, out, disk, usb: None, name: "security".into(), package: Vec::new(), size, scale: 100, lang: 1, steps: Vec::new(), timeout: 0, window: false, test: false, browser: true, wifi: host::Wifi::None, touchpad: false, battery: false, connections: false, block: Vec::new(), disk_size: 256 << 20 });
        let view = Viewport { screen: (size.0 as u64, size.1 as u64), outer: None };
        let mut page = Page::new(100);
        page.frame.use_host_scrollbar();
        page.frame.place([0, 0, size.0 as i32, size.1 as i32], 100, &view);
        Browser { disk: keep, page, view, pixels: vec![0; size.0 * size.1], own, log }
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
            self.page.frame.draw(&mut self.pixels, 600, 400, 600);
        }
        std::thread::sleep(Duration::from_millis(1));
    }

    fn until(&mut self, what: &str, mut done: impl FnMut(&mut Browser) -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !done(self) {
            assert!(Instant::now() < end, "timeout: {what}: {}", self.eval("String(window.results)"));
            self.step();
        }
    }

    fn wait(&mut self, ms: u64) {
        let end = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < end {
            self.step();
        }
    }

    fn open(&mut self, path: &str) {
        let url = Url::parse(&format!("{}{path}", self.own), None).unwrap();
        self.page.navigate(Visiting::user(url), false);
        self.until(path, |b| !b.page.loading_document());
    }

    fn click(&mut self, x: i32, y: i32) {
        let at = Point { x, y };
        self.page.frame.pointer_move(Some(at), 0);
        self.step();
        self.page.frame.pointer(kingy::PointerKind::Down(kingy::MouseButton::Left), at, (false, false));
        self.step();
        self.page.frame.pointer(kingy::PointerKind::Up(kingy::MouseButton::Left), at, (false, false));
    }

    fn eval(&mut self, js: &str) -> String {
        self.page.frame.live.as_mut().map_or(String::new(), |live| live.evaluate(js).unwrap_or_else(|e| e))
    }

    fn hits(&self, line: &str) -> usize {
        self.log.lock().unwrap().iter().filter(|hit| hit.line == line).count()
    }

    fn header(&self, line: &str, name: &str) -> Option<String> {
        self.log.lock().unwrap().iter().rev().filter(|hit| hit.line == line).find_map(|hit| hit.headers.get(name).cloned())
    }

    // 最後の通信に付いた cookie
    fn cookie(&self, line: &str) -> String {
        self.log.lock().unwrap().iter().rev().find(|hit| hit.line == line).and_then(|hit| hit.headers.get("cookie").cloned()).unwrap_or_default()
    }

    fn results(&mut self) -> Vec<String> {
        self.until("results", |b| b.eval("String(window.done)") == "1");
        self.eval("results.join('\\n')").lines().map(String::from).collect()
    }
}

// Embedder と通信の置き場はプロセスに 1 つなので、1 つの試験で順に確かめる
#[test]
fn security() {
    let mut b = Browser::new();
    attack(&mut b);
    frames(&mut b);
    family(&mut b);
    clipboard(&mut b);
    sites(&mut b);
    autoplay(&mut b);
    scripts(&mut b);
    b.open("/csp");
    assert_eq!(b.results(), ["inline undefined", "blocked"]);
    address(&mut b);
    sessions(&mut b);
    session_limits();
    storage_limits(&b);
    desk();
    opened();
    suffixes();
    cookies();
    cookie_dates();
    onward();
    cookie_limits();
    mixed();
    strict_transport();
    local_network(&mut b);
    websocket(&mut b);
    storage(&mut b);
}

fn attack(b: &mut Browser) {
    b.open("/attack");
    let expected = [
        "read: blocked", "allowed: allowed", "credentials with *: blocked", "put: put", "preflight: blocked", "redirect: blocked", "same-origin: blocked",
        "no-cors: opaque []", "redirect error: blocked", "redirect manual: opaqueredirect 0", "xhr: blocked", "import text: blocked",
        "file fetch: blocked", "file import: blocked", "file script: blocked undefined", "script: loaded 1", "nosniff: blocked undefined", "integrity: blocked undefined",
        "tampered read: blocked", "tampered xhr: blocked", "tampered preflight: blocked",
    ];
    assert_eq!(b.results(), expected);
    assert_eq!(b.hits("PUT /private"), 0);
    assert_eq!(b.header("GET /private", "cookie").as_deref(), Some("any=1"));

    // 別のサイトへの POST
    b.eval("document.forms[0].submit()");
    b.until("form", |b| b.hits("POST /transfer") == 1);
    assert_eq!(b.header("POST /transfer", "cookie").as_deref(), Some("any=1"));
    assert_eq!(b.header("POST /transfer", "origin"), Some(b.own.clone()));
    assert_eq!(b.header("POST /transfer", "sec-fetch-site").as_deref(), Some("cross-site"));
}

fn frames(b: &mut Browser) {
    b.open("/frames");
    b.until("message", |b| b.eval("String(window.results)") == "boxed null");
    b.wait(500);
    assert_eq!(b.eval("String(results)"), "boxed null");
    assert_eq!((b.hits("GET /hijacked"), b.hits("POST /sent")), (0, 0));
    // 利用者が押したリンクは、トップのページを移せる
    b.click(50, 50);
    b.until("click", |b| b.hits("GET /moved") == 1);
    // 何もない所を押しても、フォーカスのあるリンクは開かない
    b.open("/focus");
    b.click(300, 300);
    b.wait(200);
    assert_eq!(b.hits("GET /focused"), 0);
}

fn clip() -> String {
    let mut buf = [0; 256];
    let len = kingy::read_clipboard_as(kingy::ClipFormat::Text, &mut buf).unwrap_or(0);
    String::from_utf8_lossy(&buf[..len]).into_owned()
}

// 中の文書に触れるのは、出どころが同じ iframe だけ
fn family(b: &mut Browser) {
    b.open("/family");
    let expected = [
        "own: member member secret", "other: null SecurityError SecurityError", "port: null SecurityError SecurityError", "boxed: null SecurityError SecurityError",
        "before: secret", "after: SecurityError null SecurityError SecurityError", "tampered: false",
        "left: 0", "bounces done", "called dropped", "leaves 100000",
    ];
    assert_eq!(b.results(), expected);
    b.wait(300);
}

// スクリプトがクリップボードに書けるのは、操作の直後で、フォーカスのある、出どころの同じ文書だけ
fn clipboard(b: &mut Browser) {
    let own = b.own.clone();
    kingy::write_clipboard("before");
    b.open("/copies");
    b.until("load", |b| b.eval("String(window.loaded)") == "true");
    assert_eq!(b.eval("String(copy())"), "false");
    // 別のサイト、別のポート、sandbox の iframe
    for (i, y) in [75, 125, 175].into_iter().enumerate() {
        b.click(50, y);
        b.until("copy", |b| b.eval("String(results.length)") == (i + 1).to_string());
        assert_eq!((b.eval("String(results.at(-1))"), clip()), ("false".into(), "before".into()), "{y}");
    }
    b.click(50, 225);
    b.until("copy", |b| b.eval("String(results.length)") == "4");
    assert_eq!((b.eval("String(results.at(-1))"), clip()), ("true".into(), format!("{own}/copy")));
    b.click(50, 275);
    b.until("copy", |b| b.eval("String(results.length)") == "5");
    assert_eq!((b.eval("String(results.at(-1))"), clip()), ("true".into(), "srcdoc".into()));
    b.click(50, 25);
    b.step();
    assert_eq!((b.eval("String(copy())"), clip()), ("true".into(), "top".into()));
    // ほかの所へ移ったら書けず、戻れば書ける
    kingy::write_clipboard("before");
    b.page.frame.blur();
    assert_eq!((b.eval("String(copy())"), clip()), ("false".into(), "before".into()));
    b.page.frame.refocus();
    assert_eq!(b.eval("String(copy())"), "true");
    b.wait(5100);
    assert_eq!(b.eval("String(copy())"), "false");
    // 一番上の文書は、出どころがなくても書ける。ヘッダーで断れば書けない
    for (path, wrote) in [("/sandboxed", true), ("/refuses", false)] {
        kingy::write_clipboard("before");
        b.open(path);
        b.click(50, 25);
        b.step();
        let want = if wrote { format!("{own}{path}") } else { "before".into() };
        assert_eq!((b.eval("String(copy())"), clip()), (wrote.to_string(), want));
    }
    // allow 属性で使わせた iframe
    for (path, wrote) in [("/delegated", [true, false, false, true, false, false]), ("/undelegated", [false; 6])] {
        b.open(path);
        b.until("load", |b| b.eval("document.readyState") == "complete" && !b.page.state().loading);
        b.wait(300);
        for (i, wrote) in wrote.into_iter().enumerate() {
            kingy::write_clipboard("before");
            b.eval("results.length = 0");
            b.click(50, 25 + 50 * i as i32);
            b.until("copy", |b| b.eval("String(results.length)") == "1");
            assert_eq!((b.eval("String(results[0])"), clip() != "before"), (wrote.to_string(), wrote), "{path} {i}");
        }
    }
}

// 利用者がサイトごとに断った権限
fn sites(b: &mut Browser) {
    let own = b.own.clone();
    let write = |text: &str| kingy::write_file("system/config/sites.txt", text.as_bytes()).unwrap();
    let open = "String(window.open('/moved') === null)";
    b.open("/copies");
    b.until("load", |b| b.eval("String(window.loaded)") == "true");
    b.click(50, 25);
    b.step();
    // ほかのサイトの行と、壊れた行は効かない
    write(&format!("{own}0\tclipboard=block\tpopups=block\n{own} clipboard=block\n\t\n{own}\tclipboard\tother=block\n"));
    assert_eq!(b.eval("String(copy())"), "true");
    // 開いているページにも、すぐに効く
    write(&format!("{own}\tclipboard=block\n"));
    kingy::write_clipboard("before");
    assert_eq!((b.eval("String(copy())"), clip()), ("false".into(), "before".into()));
    let query = |b: &mut Browser| {
        b.eval("window.state = ''; navigator.permissions.query({ name: 'clipboard-write' }).then((s) => { state = s.state; })");
        b.until("query", |b| b.eval("state") != "");
        b.eval("state")
    };
    assert_eq!(query(b), "denied");
    write("");
    assert_eq!(query(b), "granted");
    b.eval("frames[1].postMessage('clipboard-write', '*')");
    b.until("query inside", |b| b.eval("String(results.length)") == "1");
    assert_eq!(b.eval("results.pop()"), "denied");
    write(&format!("{own}\tclipboard=block\n"));
    // iframe には、一番外の文書のサイトの設定が効く
    b.click(50, 225);
    b.until("copy", |b| b.eval("String(results.length)") == "1");
    assert_eq!((b.eval("String(results)"), clip()), ("false".into(), "before".into()));
    // 同じサイトの行が続いても、断ったままにする
    write(&format!("{own}\tpopups=block\n{own}\tclipboard=block\n{own}\n"));
    b.click(50, 25);
    b.step();
    assert_eq!((b.eval("String(copy())"), b.eval(open)), ("false".into(), "true".into()));
    b.step();
    assert!(b.page.state().blocked && b.page.popups.is_empty());
    b.open("/copies");
    assert!(!b.page.state().blocked);
    write("");
    b.click(50, 25);
    b.step();
    assert_eq!((b.eval("String(copy())"), b.eval(open)), ("true".into(), "false".into()));
    b.step();
    assert_eq!((b.page.state().blocked, b.page.popups.len()), (false, 1));
    b.page.popups.clear();
    // 1 回の操作で開けるのは 1 つだけ。押す直前に、ポインタの下の要素が入れ替わっていても同じ
    b.open("/copies");
    b.until("load", |b| b.eval("String(window.loaded)") == "true");
    let at = Point { x: 50, y: 25 };
    b.page.frame.pointer_move(Some(at), 0);
    b.step();
    b.eval("const cover = document.createElement('div'); cover.style = 'position:fixed;inset:0'; for (const type of ['pointerover', 'pointerdown', 'click']) cover.addEventListener(type, () => { results.push(type); open('/moved'); }); document.body.append(cover)");
    b.step();
    b.page.frame.pointer(kingy::PointerKind::Down(kingy::MouseButton::Left), at, (false, false));
    b.page.frame.pointer(kingy::PointerKind::Up(kingy::MouseButton::Left), at, (false, false));
    b.step();
    assert_eq!((b.eval("String(results)"), b.page.popups.len()), ("pointerover,pointerdown,click".into(), 1));
    b.page.popups.clear();
    write(&format!("{own}\tpopups=block\n"));
    links(b);
    write("");
}

// 新しいウィンドウを断ったサイトの _blank のリンクは、利用者が押したときだけ、同じ場所で開く
fn links(b: &mut Browser) {
    let shown = |b: &mut Browser, y: i32| {
        b.open("/links");
        b.until("load", |b| b.eval("document.readyState") == "complete");
        b.log.lock().unwrap().clear();
        if y < 0 { drop(b.eval("a.click()")) } else { b.click(50, y) }
        b.wait(300);
        assert!(b.page.popups.is_empty());
        let log = b.log.lock().unwrap();
        log.iter().find(|hit| hit.line == "GET /shown").map(|hit| hit.headers.contains_key("referer"))
    };
    assert_eq!([-1, 25, 75, 125, 175].map(|y| shown(b, y)), [None, Some(true), Some(false), None, Some(true)]);
}

// 音の出る再生は、操作のあとだけ。動画のない要素なので、再生してよければ NotSupportedError になる
fn scripts(b: &mut Browser) {
    let own = b.own.clone();
    let write = |text: &str| kingy::write_file("system/config/sites.txt", text.as_bytes()).unwrap();
    let ran = |b: &mut Browser| ["preload", "inline", "script", "module", "load", "click", "srcdoc", "inside", "inside-click"].into_iter().filter(|name| b.hits(&format!("GET /ran?{name}")) > 0).collect::<Vec<_>>().join(" ");
    let visit = |b: &mut Browser| {
        b.open("/scripted");
        b.until("load", |b| !b.page.state().loading);
        b.wait(500);
        b.click(50, 25);
        b.wait(300);
    };
    write(&format!("{own}\tscripts=block\n"));
    visit(b);
    // リンク、noscript、@media (scripting)、cookie は動く
    assert_eq!((ran(b).as_str(), b.hits("GET /noscript-image") > 0), ("", true));
    assert_eq!(b.hits("GET /lazy"), 1); // 読んだ所を伝えない
    assert_eq!(b.eval("[location.hash, document.scripts.length, m.offsetWidth, document.cookie.includes('seen=1')].join()"), "#there,3,7,true");
    // 別のサイトの iframe でも、sandbox の iframe でも、リンクは開ける
    for y in [75, 125] {
        let before = b.hits("GET /inside-next");
        b.click(50, y);
        b.until("link inside", |b| b.hits("GET /inside-next") > before);
    }
    assert_eq!(ran(b), "");
    // ほかのサイトの設定は、中の iframe に効かない。許せば動き、sandbox の iframe だけが動かない
    write(&format!("{}\tscripts=block\n", own.replace("127.0.0.1", "localhost")));
    visit(b);
    b.click(50, 125);
    b.wait(300);
    assert_eq!((ran(b).as_str(), b.eval("String(m.offsetWidth > 7)")), ("preload inline script module load click srcdoc inside", "true".into()));
    assert_eq!(b.hits("GET /lazy"), 1);
    write("");
    b.open("/caged");
    b.until("load", |b| b.hits("GET /caged-inside") > 0 && !b.page.state().loading);
    b.wait(300);
    for y in [25, 75, 125] {
        b.click(50, y);
        b.wait(300);
        assert_eq!((b.hits("GET /escaped") + b.hits("GET /escaped?"), b.page.popups.len(), b.eval("location.pathname")), (0, 0, "/caged".into()), "{y}");
    }
}

fn autoplay(b: &mut Browser) {
    const NO: &str = "NotAllowedError";
    const YES: &str = "NotSupportedError";
    let own = b.own.clone();
    let write = |text: &str| kingy::write_file("system/config/sites.txt", text.as_bytes()).unwrap();
    let play = |b: &mut Browser| {
        b.eval("window.played = ''; document.createElement('video').play().catch((e) => { played = e.name; })");
        b.until("play", |b| b.eval("played") != "");
        b.eval("played")
    };
    // 上の 4 つの iframe。/copies では、別のサイト、別のポート、sandbox、同じ出どころ
    let inside = |b: &mut Browser| {
        b.eval("results.length = 0");
        (0..4).map(|i| {
            b.eval(&format!("frames[{i}].postMessage('', '*')"));
            b.until("play inside", |b| b.eval("String(results.length)") == (i + 1).to_string());
            b.eval("results.at(-1)")
        }).collect::<Vec<_>>()
    };
    let load = |b: &mut Browser, path: &str| {
        b.open(path);
        b.until("load", |b| b.eval("document.readyState") == "complete");
    };
    let leave = |b: &mut Browser| {
        let other = Url::parse(&own.replace("127.0.0.1", "localhost"), None).unwrap();
        b.page.navigate(Visiting::user(other), false);
        b.until("other", |b| !b.page.loading_document());
    };
    b.open("/ok"); // 前の試験の操作を、残さない
    leave(b);
    load(b, "/copies");
    assert_eq!((play(b).as_str(), inside(b)), (NO, vec![NO.to_string(); 4]));
    // 別のサイトの iframe への操作は、外の文書にも効く。ほかの別の出どころには効かない
    b.click(50, 75);
    b.wait(100);
    assert_eq!((play(b).as_str(), inside(b)), (YES, [YES, NO, NO, YES].map(String::from).to_vec()));
    // 同じサイトの中では引き継ぎ、別のサイトへ移ると消える
    load(b, "/copies");
    assert_eq!((play(b).as_str(), inside(b)), (YES, [NO, NO, NO, YES].map(String::from).to_vec()));
    leave(b);
    load(b, "/copies");
    assert_eq!(play(b), NO);
    // 押した処理の中でも、出どころの同じ iframe に効く
    b.eval("onmousedown = () => { results.length = 0; frames[3].document.createElement('video').play().catch((e) => results.push(e.name)); frames[3].postMessage('', '*'); }");
    b.click(50, 25);
    b.until("play in click", |b| b.eval("String(results.length)") == "2");
    assert_eq!(b.eval("String(results)"), format!("{YES},{YES}"));
    // 別のサイトの iframe の中の移動でも、引き継ぐ
    load(b, "/embeds");
    b.click(50, 25);
    b.until("next", |b| b.hits("GET /copy") > 0 && !b.page.state().loading);
    b.wait(300);
    b.eval("frames[0].postMessage('', '*')");
    b.until("play after next", |b| b.eval("String(results.length)") == "1");
    assert_eq!(b.eval("results[0]"), YES);
    leave(b);
    load(b, "/copies");
    // 許可は、出どころの同じ文書だけに効く
    write(&format!("{own}\tautoplay=allow\n"));
    assert_eq!((play(b).as_str(), inside(b)), (YES, [NO, NO, NO, YES].map(String::from).to_vec()));
    // 使わせた iframe は、外の文書への操作でも、許可でも、鳴らせる
    write("");
    let delegated = [YES, NO, NO, YES].map(String::from).to_vec();
    for (path, want) in [("/delegated", delegated), ("/undelegated", vec![NO.to_string(); 4])] {
        leave(b);
        load(b, path);
        assert_eq!(inside(b), vec![NO.to_string(); 4], "{path}");
        write(&format!("{own}\tautoplay=allow\n"));
        assert_eq!(inside(b), want, "{path}");
        write("");
        b.click(50, 330);
        b.wait(100);
        assert_eq!(inside(b), want, "{path}");
    }
    // ヘッダーで断った文書は、操作を受けてからだけ
    leave(b);
    write(&format!("{own}\tautoplay=allow\n"));
    load(b, "/refuses");
    assert_eq!(play(b), NO);
    b.click(50, 25);
    b.wait(100);
    assert_eq!(play(b), YES);
    leave(b);
    load(b, "/copies");
    // 断ると、操作の直後だけ
    write(&format!("{own}\tautoplay=block\n{own}\tautoplay=allow\n"));
    b.click(50, 25);
    b.step();
    assert_eq!(play(b), YES);
    b.wait(5100);
    assert_eq!((play(b).as_str(), inside(b)), (NO, vec![NO.to_string(); 4]));
    write("");
}

// cookie と localStorage を、サイトごとに断る
fn storage(b: &mut Browser) {
    let own = b.own.clone();
    let write = |text: &str| kingy::write_file("system/config/sites.txt", text.as_bytes()).unwrap();
    let files = {
        let dir = b.disk.join("system/storage");
        move || std::fs::read_dir(&dir).unwrap().map(|file| file.unwrap().path()).filter(|path| !path.ends_with("index.txt")).map(|path| std::fs::read_to_string(path).unwrap()).collect::<Vec<_>>()
    };
    // ページの結果（自分の localStorage・cookie、別のサイトの iframe、同じサイトの iframe）と、2 回目の通信に付いた cookie
    let shop = |b: &mut Browser| {
        for _ in 0..2 {
            b.open("/shop");
            b.until("shop", |b| b.eval("String(results.length)") == "3");
        }
        (b.eval("results.sort().join('|')"), ["GET /shop", "GET /own-image", "GET /ad-image"].map(|line| b.cookie(line)))
    };
    write("");
    // 前のテストの cookie を消す
    b.open("/ok");
    b.page.op(WebviewOp::ClearData(own.clone()));
    b.until("clear", |b| !b.page.loading_document() && b.eval("document.cookie") == "");
    let (page, sent) = shop(b);
    assert_eq!(page, "ad on any=1; ad=1|ad on shop=1; ad=1|shop 2 shop=1; ad=1");
    assert_eq!(sent, ["shop=1; ad=1", "shop=1; ad=1", "any=1; ad=1"].map(String::from));
    write(&format!("{own}\tstorage=first-party\n"));
    let (page, sent) = shop(b);
    assert_eq!(page, "ad SecurityError |ad on shop=1; ad=1|shop 2 shop=1; ad=1");
    assert_eq!(sent, ["shop=1; ad=1", "shop=1; ad=1", ""].map(String::from));
    // 何行もあれば、厳しいほう
    write(&format!("{own}\tstorage=block\n{own}\tstorage=first-party\n"));
    let (page, sent) = shop(b);
    assert_eq!(page, "ad SecurityError |ad SecurityError |shop SecurityError ");
    assert_eq!(sent, ["", "", ""].map(String::from));
    // 断っても、前のデータは残る
    write("");
    assert_eq!(shop(b).0, "ad on any=1; ad=1|ad on shop=1; ad=1|shop 2 shop=1; ad=1");
    b.eval("sessionStorage.kept = 1");
    b.open("/ok");
    b.open("/shop");
    assert_eq!(b.eval("String(sessionStorage.kept)"), "1");
    b.until("shop", |b| b.eval("String(results.length)") == "3"); // 途中の通信が、消したあとに cookie を足さないように
    let other = own.replace("127.0.0.1", "localhost");
    let origins = |list: Vec<String>| {
        let mut list: Vec<_> = list.iter().map(|text| text.split(['\n', ' ']).next().unwrap_or("").to_string()).filter(|origin| origin.ends_with(own.rsplit(':').next().unwrap())).collect();
        list.sort();
        list
    };
    assert_eq!(origins(files()), [own.clone(), other.clone()]);
    // 消すのは、出しているサイトの分と、その中の iframe の分。http と https は分けない
    files::save_storage(&other, format!("{other}\n").as_bytes(), None);
    kingy::write_file("system/storage/https.txt", format!("{}\n", own.replace("http:", "https:")).as_bytes()).unwrap();
    b.page.op(WebviewOp::ClearData(own.clone()));
    assert_eq!(origins(files()), [other.clone()]);
    assert_eq!(kingy::read_file("system/storage/https.txt", &mut []), None);
    let count = b.hits("GET /shop");
    b.until("reload", |b| b.hits("GET /shop") == count + 1);
    assert_eq!(b.cookie("GET /shop"), "");
    b.until("shop", |b| !b.page.loading_document() && b.eval("String(results.length)") == "3");
    // 出どころの同じ iframe には、外の文書が書き直した count が見える
    assert_eq!(b.eval("results.sort().join('|')"), "ad on any=1; ad=1|ad on shop=1; ad=1|shop 1 shop=1");
    assert_eq!(b.eval("String(sessionStorage.kept)"), "undefined");
    // 前の文書は、消したあとに書き戻せない
    b.open("/ok");
    b.eval("setInterval(() => { document.cookie = 'back=1'; localStorage.back = sessionStorage.back = 1; }, 0)");
    b.until("write", |b| b.eval("document.cookie").contains("back=1"));
    let count = b.hits("GET /ok");
    b.page.op(WebviewOp::ClearData(own.clone()));
    b.until("reload", |b| b.hits("GET /ok") > count && !b.page.loading_document());
    assert_eq!(b.eval("document.cookie + localStorage.length + sessionStorage.length"), "00");
    // ほかのサイトへ移っている途中なら、行き先のデータを消して、行き先を読み込み直す
    b.eval("document.cookie = 'mine=1'");
    let slow = format!("{other}/slow");
    for op in [WebviewOp::Reload, WebviewOp::ClearData(other.clone())] {
        b.open("/ok");
        let count = b.hits("GET /slow");
        b.page.navigate(Visiting::user(Url::parse(&slow, None).unwrap()), false);
        b.until("request", |b| b.hits("GET /slow") == count + 1);
        b.page.op(op);
        b.until("slow", |b| !b.page.loading_document());
        assert_eq!((b.page.state().url, b.hits("GET /slow")), (slow.clone(), count + 2));
    }
    assert_eq!(b.cookie("GET /slow"), "");
    b.open("/ok");
    assert_eq!(b.eval("document.cookie"), "mine=1");
    // 新しいウィンドウの最初の読み込みの途中で断ると、読み込み直し、前の通信の cookie も残さない
    b.page.op(WebviewOp::ClearData(other.clone()));
    let count = b.hits("GET /slow");
    b.page = Page::new(100);
    b.page.navigate(Visiting::decode(&format!("{slow}\n0 {own}/ok\n\n")).unwrap(), false);
    b.until("request", |b| b.hits("GET /slow") == count + 1);
    write(&format!("{other}\tstorage=block\n"));
    b.page.op(WebviewOp::Reload);
    b.until("slow", |b| !b.page.loading_document());
    assert_eq!((b.page.state().url, b.hits("GET /slow"), b.cookie("GET /slow")), (slow.clone(), count + 2, String::new()));
    write("");
    b.open("/ok");
    b.page.navigate(Visiting::user(Url::parse(&slow, None).unwrap()), false);
    b.until("slow", |b| !b.page.loading_document());
    assert_eq!(b.cookie("GET /slow"), "");
    b.page.op(WebviewOp::ClearData(other.clone()));
    // MIDI のリンク
    for (storage, from, sent) in [(Storage::Allowed, &own, "mine=1"), (Storage::FirstParty, &own, "mine=1"), (Storage::FirstParty, &other, ""), (Storage::Blocked, &own, "")] {
        let client = Context { storage, space: Space::Loopback, ..Context::default() }.client(from);
        let url = Url::parse(&format!("{own}/ok"), None).unwrap();
        webview::net::request(webview::net::page_request("GET", url), 1000, client).unwrap();
        assert_eq!(b.cookie("GET /ok"), sent, "{storage:?} {from}");
    }
    // リダイレクトの先でも確かめる
    let get = |storage, url: String| {
        let client = Context { storage, space: Space::Loopback, ..Context::default() }.client(&own);
        webview::net::request(webview::net::page_request("GET", Url::parse(&url, None).unwrap()), 1000, client).unwrap();
    };
    get(Storage::Allowed, format!("{other}/login"));
    for (storage, sent) in [(Storage::Allowed, "id=1; any=1"), (Storage::FirstParty, "")] {
        get(storage, format!("{own}/jump"));
        assert_eq!(b.cookie("GET /private"), sent, "{storage:?}");
    }
}

fn address(b: &mut Browser) {
    let own = b.own.clone();
    b.open("/frames");
    // file: へは移らない
    b.eval("location.href = 'file:///secret.txt'");
    b.wait(200);
    assert_eq!(b.page.state().url, format!("{own}/frames"));
    // 応答が来るまでは、出ているページの URL のまま
    let slow = format!("{}/slow", own.replace("127.0.0.1", "localhost"));
    b.eval(&format!("location.href = '{slow}'"));
    b.until("request", |b| b.hits("GET /slow") == 1);
    assert!(b.page.state().loading);
    assert_eq!(b.page.state().url, format!("{own}/frames"));
    b.until("slow", |b| !b.page.loading_document());
    assert_eq!(b.page.state().url, slow);
}

// sessionStorage は、ページを移っても残り、別のウィンドウや、別のサイトの中の iframe とは分かれる
fn sessions(b: &mut Browser) {
    let other = b.own.replace("127.0.0.1", "localhost");
    let read = "String(sessionStorage.n)";
    b.open("/empty");
    b.eval("sessionStorage.n = 'mine'");
    b.open("/csp");
    assert_eq!(b.eval(read), "mine");
    for had in ["undefined", "inner"] {
        b.open("/embed");
        b.until("frames", |b| b.eval("String(results.length)") == "3");
        let results = b.eval("results.sort().join()");
        assert!(results.contains(&format!("{other} {had}")) && results.contains("null ") && !results.contains("null inner"), "{results}");
        // 同じ出どころの iframe とは、同じ中身を使う
        assert!(results.contains("own mine") && results.matches("mine").count() == 1, "{results}");
        assert_eq!(b.eval(read), "shared");
        b.eval("sessionStorage.n = 'mine'");
    }
    let go = |b: &mut Browser, url: String| {
        b.page.navigate(Visiting::user(Url::parse(&url, None).unwrap()), false);
        b.until(&url, |b| !b.page.loading_document());
    };
    // 別のサイトの中の iframe だけが使った localStorage は、一番上の文書のサイトごとに分け、開いたページからは見えない
    let index = b.disk.join("system/storage/index.txt");
    let listed = |b: &mut Browser, end: &str| b.until(end, |_| std::fs::read_to_string(&index).is_ok_and(|text| text.lines().any(|line| line.ends_with(end))));
    listed(b, " 1 http://localhost http://127.0.0.1");
    go(b, format!("{other}/empty"));
    assert_eq!(b.eval("String(localStorage.n)"), "undefined");
    b.eval("localStorage.n = 'top'");
    listed(b, " 0 http://localhost");
    assert_eq!(b.eval(read), "undefined");
    b.eval("sessionStorage.n = 'top'");
    b.open("/empty");
    assert_eq!(b.eval(read), "mine");
    b.page = Page::new(100);
    b.page.frame.place([0, 0, 600, 400], 100, &b.view);
    b.open("/empty");
    assert_eq!(b.eval(read), "undefined");
    // リダイレクトで着いた別のサイトの iframe は、使えるが覚えない
    for _ in 0..2 {
        b.open("/embed-moved");
        b.until("frames", |b| b.eval("String(results.length)") == "1");
        assert_eq!(b.eval("results.join()"), format!("{other} undefined"));
    }
    // フォームで開いたものは覚える
    for had in ["undefined", "inner"] {
        b.open("/embed-form");
        b.until("frames", |b| b.eval("String(results.length)") == "1");
        assert_eq!(b.eval("results.join()"), format!("{other} {had}"));
    }
}

fn session_limits() {
    let items = |size: usize| vec![("k".to_string(), "x".repeat(size))];
    let has = |sessions: &Sessions, top: &str, origin: &str| !sessions.load(top, origin).is_empty();
    let (top, other) = ("https://www.a.test", "https://pay.test");
    let sub = |n: usize| format!("https://{n}.a.test");
    let frame = |n: usize| format!("https://ad{n}.test");
    let page = |n: usize| format!("https://page{n}.test");
    let left = |sessions: &Sessions| (0..ORIGINS_MAX + 5).filter(|&n| has(sessions, top, &sub(n))).collect::<Vec<_>>();
    let mut sessions = Sessions::default();
    sessions.visit(top);
    sessions.embed(top, top, other);
    sessions.save(top, other, &items(1000));
    // 1 つのサイトの、数と大きさ
    for n in 0..ORIGINS_MAX + 5 {
        sessions.save(top, &sub(n), &items(10));
    }
    assert_eq!(left(&sessions), (5..ORIGINS_MAX + 5).collect::<Vec<_>>());
    for n in 0..5 {
        sessions.save(top, &sub(n), &items(TOP_SIZE / 4));
    }
    assert_eq!(left(&sessions), [2, 3, 4]);
    sessions.save(top, &sub(4), &[]);
    assert_eq!(left(&sessions), [2, 3]);
    sessions.save(top, &sub(3), &items(TOP_SIZE));
    assert_eq!(left(&sessions), [2]);
    // 短いキーは、使うメモリで数える
    let short: Vec<_> = (0..TOP_SIZE / 40).map(|n| (n.to_string(), String::new())).collect();
    sessions.save(top, &sub(2), &short);
    assert!(left(&sessions).is_empty());

    // iframe のサイトが多すぎれば、後から開いたものを覚えない。書いたかどうかは関係ない
    for n in 1..FRAMES_MAX + 5 {
        sessions.embed(top, top, &frame(n));
    }
    for n in 1..FRAMES_MAX + 5 {
        sessions.save(top, &frame(n), &items(FRAME_SIZE / 2));
    }
    assert_eq!((1..FRAMES_MAX + 5).filter(|&n| has(&sessions, top, &frame(n))).collect::<Vec<_>>(), (1..FRAMES_MAX).collect::<Vec<_>>());
    sessions.save(top, &frame(1), &items(FRAME_SIZE));
    assert!(!has(&sessions, top, &frame(1)) && has(&sessions, top, &frame(2)) && has(&sessions, top, other));

    // iframe が中で開いたものは、その iframe のサイトごとに数える。開かずに着いたサイトは覚えず、数にも入れない
    for (by, inner) in [(2, "https://x1.test"), (2, "https://x2.test"), (2, "https://x3.test"), (3, "https://y1.test")] {
        sessions.save(top, "https://moved.test", &items(10));
        sessions.embed(top, &frame(by), inner);
        sessions.embed(top, inner, "https://deep.test");
        sessions.save(top, inner, &items(10));
    }
    let inner = ["https://x1.test", "https://x2.test", "https://x3.test", "https://y1.test", "https://moved.test", "https://deep.test"].map(|name| has(&sessions, top, name));
    assert_eq!(inner, [true, true, false, true, false, false]);

    // ほかのサイトへ移ると、小さいものだけを残す
    sessions.save(top, &sub(0), &items(LEFT_TOP_SIZE));
    sessions.save(top, &sub(1), &items(LEFT_TOP_SIZE / 2));
    sessions.visit(&sub(9));
    assert_eq!(left(&sessions), [0, 1]);
    sessions.visit(&page(0));
    assert!(left(&sessions) == [1] && !has(&sessions, top, &frame(2)) && has(&sessions, top, other));
    sessions.save(top, &sub(1), &items(LEFT_TOP_SIZE));
    sessions.save(top, top, &items(10));
    assert!(left(&sessions).is_empty());
    for n in 1..TOPS_MAX - 1 {
        sessions.visit(&page(n));
    }
    assert!(has(&sessions, top, top) && has(&sessions, top, other));
    sessions.visit(&page(TOPS_MAX));
    assert!(!has(&sessions, top, top) && !has(&sessions, top, other));

    // つなげない長さのホスト名と、出どころのない文書の中では、覚えない
    let host = |len: usize| format!("{}.test", "x".repeat(len - 5));
    for (host, kept) in [(host(253), true), (host(253) + ".", true), (host(255), false), (format!("1{}", ".".repeat(1000)), false)] {
        let long = format!("https://{host}");
        sessions.visit(top);
        sessions.embed(top, top, &long);
        sessions.save(top, &long, &items(10));
        assert_eq!(has(&sessions, top, &long), kept, "{host}");
    }
    sessions.visit("null");
    sessions.embed("null", "null", top);
    sessions.save("null", top, &items(10));
    assert!(!has(&sessions, "null", top));

    // データを消すときは、同じサイトの http と https をまとめて消す
    let mut sessions = Sessions::default();
    sessions.visit(top);
    sessions.embed(top, top, other);
    for origin in [top, other] {
        sessions.save(top, origin, &items(10));
    }
    sessions.forget("http://a.test:8080/");
    assert_eq!([top, other].map(|origin| has(&sessions, top, origin)), [false, true]);
}

const TOP: Option<&str> = Some("https://top.test");

// localStorage のファイルがあるか。iframe のものは、origin の後に、一番上の文書のサイトを付ける。読まずに確かめる（読むと、新しいものになる）
fn kept(key: &str) -> bool {
    let hash = key.bytes().fold(0xcbf2_9ce4_8422_2325u64, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3));
    kingy::read_file(&format!("system/storage/{hash:016x}.txt"), &mut []).is_some()
}

// localStorage の上限。1 つのサイトは 16MB と 50 個、全体は 256MB
fn storage_limits(b: &Browser) {
    let data = |origin: &str| format!("{origin}\n{}", "x".repeat(5 << 20)).into_bytes();
    let files = || std::fs::read_dir(b.disk.join("system/storage")).unwrap().count() - 1; // index.txt を除く
    files::save_storage("https://old.test", &data("https://old.test"), None);
    for n in 0..9 {
        let origin = format!("https://{n}.noisy.example");
        files::save_storage(&origin, &data(&origin), None);
    }
    assert!(kept("https://old.test") && !kept("https://5.noisy.example") && kept("https://6.noisy.example"));
    // 数だけ多くても、同じサイトの古いものから消す
    for n in 0..60 {
        let origin = format!("https://{n}.many.example");
        files::save_storage(&origin, format!("{origin}\na\tb\n").as_bytes(), None);
    }
    assert!(kept("https://old.test") && !kept("https://9.many.example") && kept("https://10.many.example"));
    // 一覧から消えたものは、サイトをファイルから読んで、新しいものとする
    let index = b.disk.join("system/storage/index.txt");
    let lines = std::fs::read_to_string(&index).unwrap();
    std::fs::write(&index, lines.lines().filter(|line| !line.ends_with("//old.test")).map(|line| format!("{line}\n")).collect::<String>()).unwrap();
    files::save_storage("https://60.many.example", b"https://60.many.example\n", None);
    let lines = std::fs::read_to_string(&index).unwrap();
    assert!(lines.lines().rev().take(2).any(|line| line.ends_with(" 0 https://old.test")), "{lines}");
    // iframe は、数と 1 つの大きさが決まっていて、開いたページのものを消さない
    assert!(!files::save_storage("https://big.frame.example", &data("https://big.frame.example"), TOP) && !kept("https://big.frame.example https://top.test"));
    // 直に開いて書いたものは、iframe の中からは見えず、書き換えられない
    assert!(files::load_storage("https://old.test", TOP).is_empty() && files::save_storage("https://old.test", b"https://old.test\nframe", TOP));
    assert_eq!(files::load_storage("https://old.test", TOP), b"https://old.test\nframe");
    assert!(files::load_storage("https://old.test", Some("https://top2.test")).is_empty() && files::load_storage("https://old.test", None).len() > 5 << 20);
    for n in 0..210 {
        files::save_storage(&format!("https://frame{n}.test"), format!("https://frame{n}.test\nx").as_bytes(), TOP);
    }
    assert!(kept("https://old.test") && !kept("https://frame9.test https://top.test") && kept("https://frame10.test https://top.test") && kept("https://frame209.test https://top.test"));
    // 開いたページが読んだものは、新しいものとする
    for n in 0..30 {
        let origin = format!("https://site{n}.test");
        files::save_storage(&origin, &data(&origin), None);
    }
    assert!(!files::load_storage("https://old.test", None).is_empty());
    for n in 30..60 {
        let origin = format!("https://site{n}.test");
        files::save_storage(&origin, &data(&origin), None);
    }
    assert!(kept("https://old.test") && !kept("https://site9.test") && kept("https://site10.test") && kept("https://site59.test") && kept("https://frame10.test https://top.test"));
    let count = files();
    files::save_storage("https://site59.test", &[], None);
    assert_eq!(files(), count - 1);
}

// 子のタスクが頼めるのは、決まった用だけ
fn desk() {
    let mut desk = Desk::new(Default::default());
    let ask = |kind: u64, id: Option<u64>, text: &str| {
        let mut fields = Fields::default();
        fields.number(kind);
        if let Some(id) = id {
            fields.number(id);
        }
        fields.text(text);
        fields.0
    };
    let (create, append, finish, play, check) = (4, 5, 6, 8, 10);
    // 名前に入れた道すじでは、downloads/ の外に書けない
    let path = String::from_utf8(desk.serve(&ask(create, Some(1), "../../system/evil.txt")).unwrap()).unwrap();
    assert!(path.starts_with("downloads/") && !path.contains(".."), "{path}");
    assert!(desk.serve(&ask(create, Some(1), "again.txt")).unwrap().is_empty());
    desk.serve(&ask(append, Some(1), "body"));
    assert_eq!(desk.serve(&ask(check, Some(1), "")).unwrap(), [1]);
    assert!(desk.serve(&ask(check, Some(2), "")).unwrap().is_empty());
    // 書き終えたもの以外は開けない
    assert!(desk.serve(&ask(play, None, "secret.txt")).unwrap().is_empty());
    assert!(desk.serve(&ask(play, None, &path)).unwrap().is_empty());
    assert_eq!(desk.serve(&ask(finish, Some(1), "")).unwrap(), [1]);
    assert_eq!(kingy::read_file(&path, &mut []), Some(4));
    // 同時に書けるのは 4 つまで。捨てれば消える
    let paths: Vec<Vec<u8>> = (10..15).map(|id| desk.serve(&ask(create, Some(id), "many.txt")).unwrap()).collect();
    assert_eq!(paths.iter().filter(|path| !path.is_empty()).count(), 4);
    drop(desk);
    assert_eq!(kingy::read_file(std::str::from_utf8(&paths[0]).unwrap(), &mut []), None);
    // サイトの設定は、変えた権限だけを答える
    kingy::write_file("system/config/sites.txt", b"https://a.example\tpopups=block\tautoplay=allow\tstorage=first-party\nhttps://c.example\tautoplay=block\tstorage=block\tscripts=block\n").unwrap();
    let mut desk = Desk::new(Default::default());
    for (name, site) in [("https://a.example", [1, 0, 2, 1, 1]), ("https://b.example", [1, 1, 1, 2, 1]), ("https://c.example", [1, 1, 0, 0, 0])] {
        assert_eq!(desk.serve(&ask(9, None, name)).unwrap(), site);
    }
    kingy::write_file("system/config/sites.txt", b"").unwrap();
    // localStorage を消すサイトは、子には選べない。子が頼まずに終わっても、消す
    for origin in ["https://a.example", "https://b.example", "https://c.example"] {
        files::save_storage(origin, format!("{origin}\na\tb\n").as_bytes(), None);
    }
    desk.serve(&ask(11, None, "https://c.example/"));
    assert!(kept("https://a.example") && kept("https://c.example"));
    desk.forget(Url::parse("https://a.example/", None).unwrap());
    desk.serve(&ask(11, None, "https://c.example/"));
    assert!(!kept("https://a.example") && kept("https://b.example") && kept("https://c.example"));
    desk.forget(Url::parse("http://b.example/", None).unwrap());
    drop(desk);
    assert!(!kept("https://b.example") && kept("https://c.example"));
    // cookie、sessionStorage、HSTS は親が持ち、別の子にも見える。サイトのデータを消すと、cookie と sessionStorage も消える
    let sessions = std::rc::Rc::<std::cell::RefCell<webview::session::Sessions>>::default();
    let (mut desk, mut other) = (Desk::new(sessions.clone()), Desk::new(sessions.clone()));
    for desk in [&mut desk, &mut other] {
        desk.settle(&Url::parse("https://desk.example/", None).unwrap());
    }
    let order = |kind: u64, texts: &[&str], numbers: &[u64]| {
        let mut fields = Fields::default();
        fields.number(kind);
        for text in texts {
            fields.text(text);
        }
        for &number in numbers {
            fields.number(number);
        }
        fields.0
    };
    let origin = "https://desk.example";
    desk.serve(&order(13, &[origin, "a=1; Secure"], &[0, 7]));
    desk.serve(&order(13, &[origin, "b=2; Secure; HttpOnly"], &[1, 7]));
    let session = order(18, &[origin, origin], &[]);
    desk.serve(&order(16, &[origin], &[]));
    desk.serve(&order(19, &[origin, origin, "key", "value"], &[]));
    assert_eq!(other.serve(&order(12, &[origin], &[0, 7])).unwrap(), b"a=1");
    assert_eq!(other.serve(&order(12, &[origin], &[1, 7])).unwrap(), b"a=1; b=2");
    assert_eq!(other.serve(&session).unwrap(), order(0, &["key", "value"], &[])[8..]);
    desk.serve(&order(15, &["https://sub.desk.example/", "max-age=1000"], &[]));
    assert_eq!(other.serve(&order(14, &["sub.desk.example"], &[])).unwrap(), [1]);
    assert!(other.serve(&order(14, &["desk.example"], &[])).unwrap().is_empty());
    let mut local = Desk::new(sessions);
    local.settle(&Url::parse("file:///q/a.html", None).unwrap());
    // 親に渡す URL は、どんなに長くてもホスト名が変わらない
    let long = "a".repeat(100_000);
    let place = |url: String| files::place(&Url::parse(&url, None).unwrap());
    for (url, sent) in [
        (format!("https://desk.example{long}:{long}@evil.example:8443/x/y?q#f"), Some("https://evil.example:8443/x/y")),
        (format!("https://evil.example/x/{long}/y"), Some("https://evil.example/x/")),
        (format!("https://u:p@[::1]/{long}"), Some("https://[::1]/")),
        (format!("https://desk.example.{long}/"), None),
    ] {
        assert_eq!(place(url).as_deref(), sent);
    }
    // 範囲（strict、lax、keep）。手元のファイルの子には、SameSite=None のものだけを渡す
    for scope in (0..8).map(webview::cookie::Scope::from_bits) {
        assert_eq!(webview::cookie::Scope::from_bits(scope.bits()), scope);
    }
    assert_eq!((webview::cookie::Scope::ALL.bits(), webview::cookie::Scope::CROSS.bits()), (7, 0));
    for (name, scope) in [("Strict", 7), ("Lax", 7), ("None", 0), ("Strict", 0), ("Lax", 0)] {
        let value = if scope == 0 { "x" } else { "" };
        desk.serve(&order(13, &["https://scope.desk.example", &format!("{name}{value}=1; Secure; SameSite={name}")], &[1, scope]));
    }
    for (own, scope, sent) in [(true, 7, "Strict=1; Lax=1; Nonex=1"), (true, 6, "Lax=1; Nonex=1"), (true, 0, "Nonex=1"), (false, 7, "Nonex=1")] {
        let desk = if own { &mut other } else { &mut local };
        assert_eq!(desk.serve(&order(12, &["https://scope.desk.example"], &[1, scope])).unwrap(), sent.as_bytes());
    }
    // 手元のファイルを開いて戻っても、大きい sessionStorage が残る。大きすぎるものは展開しない
    let long = "v".repeat(1 << 20);
    desk.serve(&order(19, &[origin, origin, "key", &long], &[]));
    local.serve(&order(16, &["null"], &[]));
    assert!(desk.serve(&session).unwrap().len() > 1 << 20);
    assert!(local.serve(&session).unwrap().is_empty());
    let many: Vec<&str> = std::iter::repeat_n(["k", ""], 300_000).flatten().collect();
    desk.serve(&order(19, &[&[origin, origin], &many[..]].concat(), &[]));
    assert!(desk.serve(&session).unwrap().is_empty());
    desk.serve(&order(19, &[origin, origin, "key", "value"], &[]));
    other.forget(Url::parse(origin, None).unwrap());
    other.serve(&ask(11, None, ""));
    assert!(desk.serve(&order(12, &[origin], &[1, 7])).unwrap().is_empty() && desk.serve(&session).unwrap().is_empty());
    // 子に渡すのは、その子のサイトの分だけ。別のサイトの iframe には、分けたものと、SameSite=None の cookie を渡す
    let (a, b) = ("https://a.example", "https://b.example");
    let mut desk = Desk::new(Default::default());
    desk.serve(&order(20, &[a], &[]));
    desk.serve(&order(20, &[b], &[])); // 後からは変えられない
    assert_eq!(desk.owner(), Some(a));
    files::save_storage(a, b"https://a.example\nown", None);
    files::save_storage(b, b"https://b.example\nsecret", None);
    let load = |desk: &mut Desk, origin: &str| desk.serve(&order(0, &[origin], &[])).unwrap();
    assert!(load(&mut desk, a).ends_with(b"own") && load(&mut desk, b).is_empty());
    desk.serve(&order(1, &[b, "https://b.example\nframe"], &[0]));
    assert!(load(&mut desk, b).ends_with(b"frame") && files::load_storage(b, None).ends_with(b"secret"));
    let jar = |url: &str, text: &str| webview::cookie::set(&Url::parse(url, None).unwrap(), text, true, webview::cookie::Scope::ALL);
    jar(b, "lax=1; Secure");
    jar(b, "none=1; Secure; SameSite=None");
    let cookie = |desk: &mut Desk| desk.serve(&order(12, &[b], &[1, 7])).unwrap();
    assert_eq!(cookie(&mut desk), b"none=1");
    desk.serve(&order(13, &[b, "lax=2; Secure"], &[1, 7]));
    // sessionStorage は、一番上の文書のサイトがその子のものだけ
    desk.serve(&order(16, &[b], &[]));
    desk.serve(&order(19, &[b, b, "key", "value"], &[]));
    assert!(desk.serve(&order(18, &[b, b], &[])).unwrap().is_empty());
    let mut own = Desk::new(Default::default());
    own.settle(&Url::parse(b, None).unwrap());
    assert!(load(&mut own, b).ends_with(b"secret"));
    assert_eq!(cookie(&mut own), b"lax=1; none=1");
    // 出どころの形でないものと、名前が同じになった、ほかの出どころのものは渡さない
    for origin in ["https://b.example/", "https://B.example", "https://b.example:443", "https://u@b.example", "x y", "x\ny"] {
        desk.serve(&order(1, &[origin, &format!("{origin}\nbad")], &[0]));
        assert!(load(&mut own, origin).is_empty() && !kept(origin) && !kept(&format!("{origin} {a}")), "{origin}");
    }
    let hash = b"https://b.example".iter().fold(0xcbf2_9ce4_8422_2325u64, |hash, &byte| (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3));
    let path = format!("system/storage/{hash:016x}.txt");
    kingy::write_file(&path, b"https://c.example\nother").unwrap();
    assert!(load(&mut own, b).is_empty() && !files::save_storage(b, b"https://b.example\nnew", None) && !files::save_storage(b, b"", None));
    assert!(kingy::read_file(&path, &mut []).is_some());
    kingy::delete(&path);
    // 一覧から行が消えても、一番上のサイトのデータと一緒に消える
    assert!(load(&mut desk, b).starts_with(b"https://b.example\n") && kept(&format!("{b} {a}")));
    kingy::delete("system/storage/index.txt");
    files::forget(&Url::parse(a, None).unwrap(), &Default::default());
    assert!(!kept(&format!("{b} {a}")));
    // 読み込んでいる間は、前のサイトの sessionStorage を小さくしない
    let sessions = std::rc::Rc::<std::cell::RefCell<webview::session::Sessions>>::default();
    let big = "v".repeat(1 << 20);
    let put = |desk: &mut Desk, site: &str, value: &str| desk.serve(&order(19, &[site, site, "key", value], &[]));
    let has = |site: &str| !sessions.borrow().load(site, site).is_empty();
    let mut front = Desk::new(sessions.clone());
    front.serve(&order(20, &[a], &[]));
    front.serve(&order(16, &[a], &[]));
    for shown in [false, true] {
        let mut coming = Desk::new(sessions.clone());
        coming.arrive(&Url::parse(b, None).unwrap());
        put(&mut front, a, &big);
        coming.serve(&order(16, &[b], &[]));
        put(&mut coming, b, &big);
        put(&mut front, a, &big);
        assert!(has(a) && has(b));
        if shown {
            coming.show();
            front.leave();
            front.serve(&order(16, &[a], &[]));
        }
        drop(coming);
        assert_eq!((has(a), has(b)), (!shown, shown));
    }
    // 壊れた頼み
    for order in [&b""[..], &[1, 0, 0], &[0xFF; 40], &ask(create, None, "x")[..9]] {
        assert!(Desk::new(Default::default()).serve(order).is_none_or(|answer| answer.is_empty()));
    }
}

// ページのタスクが、開いてよい手元のファイルを増やせない
fn opened() {
    let url = |text: &str| Url::parse(text, None).unwrap();
    let (web, secret) = (url("https://a.example/"), url("file:///secret.txt"));
    let (first, second) = (url("file:///a.html"), url("file:///b.html"));
    const WEB: Option<&str> = Some("https://a.example");
    const LOCAL: Option<&str> = Some("file:");
    let mut opened = Opened::default();
    opened.add(&first);
    // Web のページのタスク
    assert!(opened.shows(false, &web) && opened.shows(false, &url("file:///a.html#x")) && !opened.shows(false, &secret));
    assert!(opened.hands_over(WEB, &first, &[&web]));
    assert!(!opened.hands_over(WEB, &secret, &[&web]) && !opened.hands_over(WEB, &first, &[&secret]));
    // 同じサイトの移動と、どの子でも開けるものは引き継げない
    assert!(!opened.hands_over(WEB, &web, &[]) && !opened.hands_over(LOCAL, &first, &[]) && !opened.hands_over(WEB, &url("data:text/html,x"), &[]));
    assert!(opened.hands_over(WEB, &url("http://a.example/"), &[]) && opened.hands_over(WEB, &url("https://b.example/"), &[&web]));
    assert!(!opened.shows(false, &second));
    // 手元のファイルのタスクがたどったものには、数が多くても戻れる
    let many: Vec<Url> = (0..300).map(|n| url(&format!("file:///{n}.html"))).collect();
    let history: Vec<&Url> = many.iter().chain([&second]).collect();
    assert!(opened.hands_over(LOCAL, &web, &history));
    assert!(opened.hands_over(WEB, &second, &history) && !opened.shows(false, &secret));
}

// https://github.com/publicsuffix/list の tests/test_psl.txt から
fn suffixes() {
    for shared in ["com", "biz", "uk.com", "mm", "c.mm", "jp", "ac.jp", "kyoto.jp", "ide.kyoto.jp", "c.kobe.jp", "ck", "test.ck", "k12.ak.us", "xn--55qx5d.cn", "xn--fiqs8s", "example", "github.io", "com."] {
        assert!(guard::public_suffix(shared), "{shared}");
        assert_eq!(guard::site(shared), shared);
    }
    for (host, site) in [
        ("a.b.example.com", "example.com"), ("a.b.example.uk.com", "example.uk.com"), ("test.ac", "test.ac"), ("a.b.c.mm", "b.c.mm"), ("www.test.jp", "test.jp"),
        ("www.test.ac.jp", "test.ac.jp"), ("a.b.ide.kyoto.jp", "b.ide.kyoto.jp"), ("a.b.c.kobe.jp", "b.c.kobe.jp"), ("www.city.kobe.jp", "city.kobe.jp"),
        ("a.b.test.ck", "b.test.ck"), ("www.www.ck", "www.ck"), ("www.test.k12.ak.us", "test.k12.ak.us"), ("www.xn--85x722f.xn--55qx5d.cn", "xn--85x722f.xn--55qx5d.cn"),
        ("a.b.example.example", "example.example"), ("a.b.github.io", "b.github.io"), ("www.example.com.", "example.com."), ("192.168.0.1", "192.168.0.1"),
    ] {
        assert_eq!(guard::site(host), site);
        assert!(!guard::public_suffix(site), "{site}");
    }
}

// 別の子へ引き継ぐ、転送された移動
fn onward() {
    let url = |text: &str| Url::parse(text, None).unwrap();
    let (a, b, c) = (Some("https://a.test"), Some("https://b.test"), Some("https://c.test"));
    let client = |origin: &str, csp: &str| {
        let mut policies = web::security::Policies::default();
        policies.add(csp, &format!("{origin}/secret"), false);
        web::security::Client { csp: std::sync::Arc::new(policies), ..Context { space: Space::Public, ..Context::default() }.client(&format!("{origin}/page")) }
    };
    let form = |origin: &str| Visiting::form(Initiator::new(client(origin, "form-action 'self' https://b.test https://c.test/x"), ""), url("https://b.test/go"), Some("x=1".into()));
    let pass = |visiting: &Visiting| {
        let mut fields = Fields::default();
        visiting.pack(&mut fields);
        Visiting::unpack(&mut webview::wire::Reader(&fields.0)).unwrap()
    };
    let open = |visiting: &Visiting| {
        let mut guard = Guard::page(visiting.from.clone().unwrap(), visiting.form);
        if let Some(onward) = &visiting.onward {
            guard.resume(onward, visiting.limit());
        }
        let mut request = Request::new("POST", visiting.url.clone());
        guard.admit(&mut request).map(|()| (guard, request))
    };
    // a から b、b から a や c へ転送される
    let first = pass(&form("https://a.test"));
    let (guard, request) = open(&first).unwrap();
    let header = |request: &Request, name: &str| request.headers.get(name).map(|value| String::from_utf8_lossy(value).into_owned()).unwrap_or_default();
    let cookies = guard.cookies(&request).unwrap();
    assert!(!cookies.strict && !cookies.lax && header(&request, "Origin") == "https://a.test" && header(&request, "Sec-Fetch-Site") == "cross-site");
    assert!(guard.forwards(&url("https://c.test/y")) && guard.forwards(&url("https://a.test/")) && !guard.forwards(&url("https://d.test/")));
    let lan = Context { space: Space::Local, ..Context::default() }.client("https://b.test/");
    let to = |text: &str| guard.onward(url("https://b.test/go"), 3, Visiting { body: Some("x=1".into()), ..Visiting::again(url(text), Some(lan.clone())) });
    let mut back = pass(&to("https://a.test/back"));
    assert!(back.vet(b, a, Some(&first)) && back.onward.as_ref().is_some_and(|onward| onward.count == 3));
    let (guard, request) = open(&back).unwrap();
    assert!(header(&request, "Origin") == "null" && header(&request, "Sec-Fetch-Site") == "cross-site");
    assert!(guard.connector().space == Space::Local && !guard.forwards(&url("https://d.test/")));
    assert!(open(&pass(&to("https://d.test/"))).is_err());
    // 子は、頼んだ文書、通った所、転送された数、中身を偽れない
    let mut forged = to("https://c.test/");
    forged.from = form("https://c.test").from;
    assert!(forged.vet(b, a, Some(&first)));
    let (guard, request) = open(&pass(&forged)).unwrap();
    assert!(!guard.cookies(&request).unwrap().strict && header(&request, "Origin") == "null");
    assert!(!to("https://c.test/").vet(c, a, Some(&first)) && !to("https://c.test/").vet(b, a, Some(&back)));
    assert!(!to("https://c.test/").vet(b, a, Some(&Visiting { body: None, ..first.clone() })));
    let mut forged = Visiting { url: url("https://c.test/"), ..form("https://c.test") };
    assert!(forged.vet(a, a, None));
    let (guard, request) = open(&pass(&forged)).unwrap_or_else(|message| panic!("{message}"));
    assert!(!guard.cookies(&request).unwrap().strict && header(&request, "Origin") == "null" && header(&request, "Referer").is_empty());
    assert!(!Visiting { from: None, ..form("https://a.test") }.vet(a, a, None));
}

fn cookie_dates() {
    let url = Url::parse("https://dates.example.org/", None).unwrap();
    let kept = |attributes: &str| {
        cookie::set(&url, &format!("a=1; {attributes}"), true, Scope::ALL);
        let kept = !cookie::get(&url, true, Scope::ALL).is_empty();
        cookie::set(&url, "a=1; Max-Age=0", true, Scope::ALL);
        kept
    };
    for alive in [
        "Expires=Wed, 21 Oct 2099 07:28:00 GMT", "Expires=Wednesday, 21-Oct-2099 07:28:00 GMT", "Expires=Wed Oct 21 07:28:00 2099", "Max-Age=60", "Max-Age=99999999999999999999999",
        "Max-Age=60; Expires=Thu, 01 Jan 1970 00:00:00 GMT", "Expires=Thu, 01 Jan 1970 00:00:00 GMT; Max-Age=60", "Max-Age=+0", "Max-Age=x",
        // 日付として読めないものは、ないのと同じ
        "Expires=0", "Expires=aあい 1 1 1", "Expires=0 Jan 1970 00:00:00", "Expires=30 Feb 1980 00:00:00", "Expires=1 Jan 1980 24:00:00", "Expires=1 Jan 1980",
        "Expires=1 Jan 18446744073709551615 00:00:00", "Expires=1 Jan 1980 18446744073709551615:00:00", "Expires=1 Jan 1600 00:00:00",
    ] {
        assert!(kept(alive), "{alive}");
    }
    for gone in ["Expires=Thu, 01 Jan 1970 00:00:00 GMT", "Expires=Mon, 01 Jan 1601 00:00:00 GMT", "Expires=Sun, 06-Nov-94 08:49:37 GMT", "Expires=29 Feb 2000 00:00:00", "Max-Age=0", "Max-Age=-1", "Max-Age=-99999999999999999999999"] {
        assert!(!kept(gone), "{gone}");
    }
}

fn cookie_limits() {
    let url = |text: &str| Url::parse(text, None).unwrap();
    let count = |url: &Url| cookie::get(url, true, Scope::ALL).split("; ").filter(|pair| !pair.is_empty()).count();
    let (quiet, noisy) = (url("https://quiet.example.net/"), url("https://a.noisy.example/"));
    let login = url("https://login.noisy.example/");
    cookie::set(&quiet, "keep=1", true, Scope::ALL);
    cookie::set(&login, "id=1", true, Scope::ALL);
    for n in 0..4000 {
        cookie::set(&noisy, &format!("n{n}=1"), true, Scope::ALL);
        cookie::get(&login, true, Scope::ALL);
    }
    // 使い続けているものは残る
    assert_eq!(count(&login), 1);
    assert_eq!((count(&noisy), count(&quiet)), (179, 1));
    let long = url("https://long.example.net/dir/page");
    cookie::set(&long, &format!("big={}", "x".repeat(4094)), true, Scope::ALL);
    assert_eq!(count(&long), 0);
    cookie::set(&long, "a=1; Path=/", true, Scope::ALL);
    cookie::set(&long, "b=1; Path=/dir", true, Scope::ALL);
    cookie::set(&long, "c=1; Path=/", true, Scope::ALL);
    cookie::set(&long, "a=2; Path=/", true, Scope::ALL);
    assert_eq!(cookie::get(&long, true, Scope::ALL), "b=1; a=2; c=1");
}

fn cookies() {
    let url = |text: &str| Url::parse(text, None).unwrap();
    let get = |text: &str| cookie::get(&url(text), true, Scope::ALL);
    let set = |text: &str, header: &str| cookie::set(&url(text), header, true, Scope::ALL);
    set("https://a.example.co.jp/", "wide=1; Domain=co.jp");
    set("https://a.example.co.jp/", "wide=1; Domain=jp");
    set("https://a.city.shibuya.tokyo.jp/", "wide=1; Domain=shibuya.tokyo.jp");
    assert_eq!(get("https://b.shibuya.tokyo.jp/"), "");
    set("https://a.example.co.jp/", "__Host-a=1; Secure; Path=/; Domain=example.co.jp");
    set("https://a.example.co.jp/", "__Secure-a=1");
    set("http://a.example.co.jp/", "plain=1; Secure");
    assert_eq!(get("https://a.example.co.jp/"), "");
    set("https://a.example.co.jp/", "site=1; Domain=example.co.jp; Secure");
    set("http://a.example.co.jp/", "site=2; Domain=example.co.jp");
    set("https://a.example.co.jp/", "__Host-b=1; Secure; Path=/");
    assert_eq!(get("https://a.example.co.jp/"), "site=1; __Host-b=1");
    assert_eq!(get("https://b.example.co.jp/"), "site=1");
    assert_eq!(get("http://a.example.co.jp/"), "");
}

// 公開サイトの文書から、手元のサーバーへ
fn local_network(b: &mut Browser) {
    let url = |path: &str| format!("{}{path}", b.own);
    let fetch = |context: Context, from: &str, dest, to: String| {
        let mut batch = Batch::new(Initiator::new(context.client(from), ""));
        batch.start(0, Url::parse(&to, None).unwrap(), dest);
        loop {
            if let Some(fetched) = batch.poll().pop() {
                return fetched.body.map(|_| ()).map_err(|message| message.contains("LOCAL_NETWORK"));
            }
        }
    };
    let context = |space| Context { space, ..Default::default() };
    let public = "http://public.example/";
    webview::net::release();
    assert_eq!(fetch(context(Space::Public), public, "image", url("/lna1")), Err(true));
    assert_eq!(fetch(context(Space::Public), public, "font", url("/lna1")), Err(true)); // CORS
    assert_eq!(fetch(context(Space::Local), public, "image", url("/lna1")), Err(true));
    assert_eq!(b.hits("GET /lna1"), 0);
    // 空いている接続があっても使わない
    assert_eq!(fetch(context(Space::Loopback), public, "image", url("/lna2")), Ok(()));
    assert_eq!(fetch(context(Space::Public), public, "image", url("/lna3")), Err(true));
    assert_eq!(b.hits("GET /lna3"), 0);
    // 同じ出どころで、途中で書き換えられないもの
    assert_eq!(fetch(context(Space::Public), &url("/"), "image", url("/lna4")), Ok(()));
    public_page(b);
    navigations(b);
    // 文書の場所は、取ってきた相手から決まる
    b.open("/frames");
    assert_eq!(b.page.frame.initiator().client.space, Space::Loopback);
}

// 公開サイトの文書の JS から。文書の出どころは手元のサーバーなので、そこへはつながり、別の名前（localhost）へは断る
fn public_page(b: &mut Browser) {
    let other = b.own.replace("127.0.0.1", "localhost");
    let html = include_str!("security/public.html").replace("%other%", &other);
    let url = Url::parse(&format!("{}/public", b.own), None).unwrap();
    let mut page = Page::new(100); // 取ってきた相手の場所は、初めは public
    page.frame.use_host_scrollbar();
    page.frame.place([0, 0, 600, 400], 100, &b.view);
    page.frame.show(url, &[], html.as_bytes(), webview::live::HEAP_LIMIT, &b.view).unwrap();
    assert_eq!(page.frame.initiator().client.space, Space::Public);
    b.page = page;
    let count = |b: &Browser| ["GET /allowed", "PUT /allowed", "OPTIONS /allowed", "GET /private", "GET /boxed", "GET /script"].map(|line| b.hits(line));
    let (before, jumps) = (count(b), b.hits("GET /jump"));
    assert_eq!(b.results(), ["own: ok", "fetch: blocked", "no-cors: blocked", "preflight: blocked", "redirect: blocked", "xhr: blocked", "websocket: blocked", "script: blocked", "worker: blocked"]);
    b.wait(500);
    assert_eq!(b.eval("String(window.framed)"), "undefined");
    assert_eq!(b.hits("GET /jump"), jumps + 1);
    assert_eq!(count(b), before);
}

// ページ全体の移動。公開サイトの文書やサーバーが LAN などへ移そうとしたら、利用者が選ぶまで何も送らない
fn navigations(b: &mut Browser) {
    let (own, other) = (b.own.clone(), b.own.replace("127.0.0.1", "localhost"));
    let home = format!("{other}/home");
    let url = |text: &str| Url::parse(text, None).unwrap();
    let hits = |b: &Browser| ["GET /home", "GET /home?q=1", "POST /home"].map(|line| b.hits(line)).iter().sum::<usize>();
    let public = |b: &mut Browser, body: &str| {
        b.page = Page::new(100);
        b.page.frame.use_host_scrollbar();
        b.page.frame.place([0, 0, 600, 400], 100, &b.view);
        b.page.frame.show(url(&format!("{own}/public")), &[], body.as_bytes(), webview::live::HEAP_LIMIT, &b.view).unwrap();
        assert_eq!(b.page.frame.initiator().client.space, Space::Public);
    };
    let settle = |b: &mut Browser| b.until("navigation", |b| !b.page.loading_document());
    let asked = |b: &mut Browser| b.until("dialog", |b| b.page.frame.dialog_rect().is_some());
    // 出てすぐの答えは受け付けないので、待ってから選ぶ。初めは「やめる」が選ばれている
    let choose = |b: &mut Browser, open: bool| {
        b.wait(600);
        if open {
            b.page.frame.key(Key::BackTab, (true, false, false), false);
        }
        b.page.frame.key(Key::Enter, (false, false, false), false);
        b.step();
    };
    let jump = format!("<script>location.href = '{home}'</script>");
    let form = |method: &str| format!("<form method={method} action='{home}'><input name=q value=1></form><script>document.forms[0].submit()</script>");
    webview::net::release();
    for (body, line) in [
        (format!("<a href='{home}'>x</a><script>document.links[0].click()</script>"), "GET /home"),
        (jump.clone(), "GET /home"),
        (format!("<script>location.replace('{home}')</script>"), "GET /home"),
        ("<script>location.href = '/jump-home'</script>".into(), "GET /home"),
        (form("get"), "GET /home?q=1"),
        (form("post"), "POST /home"),
        (format!("<a target=_top href='{home}'>x</a><script>document.links[0].click()</script>"), "GET /home"),
    ] {
        for open in [false, true] {
            let (before, sent) = (hits(b), b.hits(line));
            public(b, &body);
            asked(b);
            choose(b, open);
            settle(b);
            assert_eq!((hits(b), b.hits(line)), (before + open as usize, sent + open as usize), "{body}");
            assert_eq!(b.eval("document.title") == "home", open, "{body}");
            assert!(b.page.frame.dialog_rect().is_none());
        }
    }

    // 新しいウィンドウで開くものは、開いた文書の制限を引き継ぐ
    for (space, asks) in [(Space::Public, true), (Space::Loopback, false)] {
        let before = hits(b);
        let from = Initiator::new(Context { space, ..Default::default() }.client(&format!("{own}/public")), "");
        let text = Visiting::asked(from, url(&home)).encode(1024).unwrap();
        b.page = Page::new(100);
        b.page.frame.use_host_scrollbar();
        b.page.frame.place([0, 0, 600, 400], 100, &b.view);
        b.page.navigate(Visiting::decode(&text).unwrap(), false);
        if asks {
            asked(b);
            choose(b, false);
            assert_eq!((hits(b), b.page.state().url), (before, home.clone()));
            b.page.op(WebviewOp::Reload);
            asked(b);
            choose(b, true);
        }
        settle(b);
        assert_eq!(hits(b), before + 1);
    }

    // 出た直後の答え、答えを待つ間のページの移動、やめたあとの繰り返し
    let before = hits(b);
    public(b, &format!("<script>setInterval(() => location.href = '{home}', 50)</script>"));
    asked(b);
    b.page.frame.key(Key::BackTab, (true, false, false), false);
    b.page.frame.key(Key::Enter, (false, false, false), false);
    b.step();
    asked(b);
    b.wait(300);
    choose(b, false);
    b.wait(500);
    assert!(b.page.frame.dialog_rect().is_none());
    assert_eq!(hits(b), before);

    // 読み直し、戻る、落ちたページの開き直しでも聞く。利用者がほかへ移れば、質問も閉じる
    public(b, &jump);
    asked(b);
    choose(b, true);
    settle(b);
    assert_eq!(hits(b), before + 1);
    let limit = b.page.state().limit;
    assert!(!limit.is_empty());
    b.page.navigate(Visiting::user(url(&format!("{own}/frames"))), false);
    settle(b);
    b.page.op(WebviewOp::Back);
    asked(b);
    b.page.op(WebviewOp::Stop);
    b.until("closed", |b| b.page.frame.dialog_rect().is_none());
    assert_eq!(b.page.state().url, format!("{own}/frames"));
    b.page.navigate(Visiting::again(url(&home), guard::decode_limit(&limit)), false);
    asked(b);
    b.page.op(WebviewOp::Navigate(format!("{own}/frames")));
    settle(b);
    assert!(b.page.frame.dialog_rect().is_none());
    // 行き先が決まる前にやめて、読み直す
    public(b, &jump);
    b.until("asked", |b| b.page.loading_document());
    b.page.op(WebviewOp::Stop);
    b.page.op(WebviewOp::Reload);
    asked(b);
    choose(b, false);
    assert_eq!(hits(b), before + 1);

    // 利用者が開いたもの、手元のページからの移動、出ているページの読み直しは、聞かない
    b.page.op(WebviewOp::Navigate(home.clone()));
    settle(b);
    b.open("/frames");
    b.eval(&format!("location.href = '{home}'"));
    b.until("local", |b| hits(b) == before + 3);
    settle(b);
    b.page.op(WebviewOp::Reload);
    b.until("reload", |b| hits(b) == before + 4);
    settle(b);

    // 利用者が開いても、外側のサーバーのリダイレクトなら聞く。許した機器から別の機器へ移るときも、また聞く
    let socket = UdpSocket::bind("0.0.0.0:0").unwrap();
    socket.connect("192.0.2.1:9").unwrap();
    let outside = own.replace("127.0.0.1", &socket.local_addr().unwrap().ip().to_string());
    b.page.op(WebviewOp::Navigate(format!("{outside}/jump-home")));
    asked(b);
    choose(b, false);
    settle(b);
    assert_eq!(hits(b), before + 4);
    // 答えるまで、アドレスは出ているページのまま
    b.page.op(WebviewOp::Navigate(format!("{outside}/frames")));
    settle(b);
    b.eval(&format!("location.href = '{home}'"));
    asked(b);
    assert_eq!(b.page.state().url, format!("{outside}/frames"));
    choose(b, false);
    settle(b);
    assert_eq!(b.page.state().url, format!("{outside}/frames"));
    // 新しいウィンドウで開けないリンクは、やめたあとも、押すたびに聞く
    b.eval(&format!("document.body.innerHTML = `<a target=_blank href='{home}#{}' style='position:fixed;inset:0'>x</a>`", "x".repeat(1100)));
    for _ in 0..2 {
        b.click(50, 50);
        asked(b);
        choose(b, false);
        settle(b);
    }
    history(b, &outside, &home);
    let before = hits(b) - 4;
    let device = own.replace("127.0.0.1", "127.0.0.2");
    public(b, &format!("<script>location.href = '{device}/jump-home'</script>"));
    let jumps = b.hits("GET /jump-home");
    asked(b);
    choose(b, true);
    b.until("jump", |b| b.hits("GET /jump-home") == jumps + 1);
    asked(b);
    assert_eq!(hits(b), before + 4);
    choose(b, true);
    settle(b);
    assert_eq!(hits(b), before + 5);
}

// 履歴の項目ごとに、開き直すときの制限が残るか
fn history(b: &mut Browser, outside: &str, home: &str) {
    let settle = |b: &mut Browser| b.until("navigation", |b| !b.page.loading_document() && !b.page.state().loading);
    let open = |b: &mut Browser, op: WebviewOp, asks: bool| {
        let before = b.hits("GET /home");
        b.page.op(op);
        if asks {
            b.until("dialog", |b| b.page.frame.dialog_rect().is_some());
            b.wait(600);
            assert_eq!(b.hits("GET /home"), before);
            b.page.frame.key(Key::BackTab, (true, false, false), false);
            b.page.frame.key(Key::Enter, (false, false, false), false);
        }
        settle(b);
        assert!(b.page.frame.dialog_rect().is_none());
    };
    let page = format!("{outside}/plain-page");
    open(b, WebviewOp::Navigate(format!("{outside}/ok")), false);
    open(b, WebviewOp::Navigate(page.clone()), false);
    assert_eq!(b.page.state().limit, "");
    b.eval(&format!("location.href = '{home}'"));
    b.until("dialog", |b| b.page.frame.dialog_rect().is_some());
    b.wait(600);
    b.page.frame.key(Key::BackTab, (true, false, false), false);
    b.page.frame.key(Key::Enter, (false, false, false), false);
    settle(b);
    assert_eq!(b.page.state().url, home);
    open(b, WebviewOp::Reload, false);
    open(b, WebviewOp::Back, false);
    open(b, WebviewOp::Forward, true); // 読み直しても、項目の制限は残る
    open(b, WebviewOp::Back, false);
    assert_eq!(b.page.state().url, page);

    // 同じ文書の中の項目。ページが決めた URL には、ページの制限が付く
    let limited = |b: &Browser| b.page.state().limit.contains(outside);
    b.eval("history.pushState(1, '', '/pushed')");
    b.until("push", |b| b.page.state().url.ends_with("/pushed"));
    assert!(limited(b));
    open(b, WebviewOp::Back, false);
    assert_eq!((b.page.state().url, b.page.state().limit), (page.clone(), String::new()));
    b.eval("history.replaceState(1, '', '/replaced')");
    b.until("replace", |b| b.page.state().url.ends_with("/replaced"));
    assert!(limited(b));
    open(b, WebviewOp::Forward, false);
    assert!(b.page.state().url.ends_with("/pushed") && limited(b));

    // LAN などの文書から移った公開サイトが決めた URL にも、公開サイトの制限が付く
    let own = b.own.clone();
    open(b, WebviewOp::Navigate(format!("{own}/frames")), false);
    b.eval(&format!("location.href = '{page}'"));
    b.until("page", |b| b.page.state().url == page);
    settle(b);
    assert!(b.page.state().limit.contains(&own));
    b.eval("history.pushState(1, '', '/pushed')");
    b.until("push", |b| b.page.state().url.ends_with("/pushed"));
    assert!(limited(b));

    // ページが戻るときは、利用者が開いた項目でも聞く
    open(b, WebviewOp::Navigate(home.into()), false);
    open(b, WebviewOp::Navigate(page.clone()), false);
    let before = b.hits("GET /home");
    b.eval("history.back()");
    b.until("dialog", |b| b.page.frame.dialog_rect().is_some());
    b.page.op(WebviewOp::Stop);
    b.wait(100);
    assert_eq!((b.page.state().url, b.hits("GET /home")), (page.clone(), before));
    open(b, WebviewOp::Back, false);

    // やめたあと、操作なしで読み直しても聞かない
    b.page.op(WebviewOp::Navigate(format!("{outside}/asks")));
    b.until("dialog", |b| b.page.frame.dialog_rect().is_some());
    b.page.frame.key(Key::Enter, (false, false, false), false);
    settle(b);
    let count = b.hits("GET /asks");
    b.eval("location.reload()");
    b.until("reload", |b| b.hits("GET /asks") == count + 1);
    b.wait(500);
    assert!(b.page.frame.dialog_rect().is_none() && b.eval("document.title") == "asks");

    // 描く前と、JS が動いていて描き直せない間の操作は、答えにならない
    let before = b.hits("GET /home");
    b.page.op(WebviewOp::Navigate(format!("{outside}/busy")));
    for drawn in [false, true] {
        b.until("dialog", |b| b.page.frame.dialog_rect().is_some());
        if drawn {
            b.step();
        }
        b.page.frame.key(Key::BackTab, (true, false, false), false);
        b.page.frame.key(Key::Enter, (false, false, false), false);
        b.step();
        assert!(b.page.frame.dialog_rect().is_some());
    }
    b.page.op(WebviewOp::Stop);
    b.wait(100);
    assert_eq!(b.hits("GET /home"), before);

    // 戻った先で転送される
    open(b, WebviewOp::Navigate(format!("{outside}/turn")), false);
    open(b, WebviewOp::Navigate(page), false);
    open(b, WebviewOp::Back, true);
    assert_eq!(b.page.state().url, home);
    open(b, WebviewOp::Forward, false);
    open(b, WebviewOp::Back, true);
}

fn websocket(b: &mut Browser) {
    b.open("/websocket");
    let expected = ["own: やあ 1005 true", "cookie: seen=1", "again: 1005 true", "other: 1005 true", "big: 3000000 1005 true true", "refused: 1006 false", "many: 1", "large: 1005 true", "full: 1006 false 60 1", "small: true", "last: bye 4001 true", "worker: w"];
    assert_eq!(b.results(), expected);
    assert_eq!(b.header("GET /ws-own", "origin"), Some(b.own.clone()));
    assert_eq!(b.header("GET /ws-own", "cookie").as_deref(), Some("seen=1"));
    assert_eq!(b.header("GET /ws-again", "cookie").as_deref(), Some("seen=1; hidden=1"));
    // 別のサイトへは、SameSite=None のものだけ
    assert_eq!(b.header("GET /ws-other", "cookie").as_deref(), Some("any=1"));
    // サイトの設定で断った cookie は、送らず、受け取らない
    for (n, value, sent) in [(0, "first-party", ["seen=1; hidden=1", ""]), (1, "block", ["", ""])] {
        kingy::write_file("system/config/sites.txt", format!("{}\tstorage={value}\n", b.own).as_bytes()).unwrap();
        b.open("/ok");
        let other = b.own.replace("127.0.0.1", "localhost");
        b.eval(&format!("window.closed = 0; for (const url of ['{}/ws-kept{n}', '{other}/ws-far{n}']) new WebSocket(url).onopen = (event) => {{ event.target.close(); closed++; }}", b.own));
        b.until("sockets", |b| b.eval("String(closed)") == "2");
        assert_eq!([format!("GET /ws-kept{n}"), format!("GET /ws-far{n}")].map(|line| b.cookie(&line)), sent, "{value}");
    }
    kingy::write_file("system/config/sites.txt", b"").unwrap();
    b.open("/csp");
    b.eval("new WebSocket(location.origin + '/ws-csp').onclose = (event) => window.closed = event.code");
    b.until("closed", |b| b.eval("String(window.closed)") == "1006");
    assert_eq!(b.hits("GET /ws-csp"), 0);

    // 別のサイトの文書だけでは、枠を使い切れない
    let url = web::url::Url::parse(&format!("{}/ws-many", b.own.replace("http", "ws")), None).unwrap();
    let client = |third_party| Context { space: Space::Loopback, third_party, ..Default::default() }.client(&b.own);
    let open = |wires: &mut Wires, id, third| wires.open(id, &url, &client(third), Held::new(&client(third)));
    let opened = |wires: &mut Wires| {
        let mut count = 0;
        for _ in 0..50 {
            count += wires.poll().iter().filter(|event| matches!(event.1, Event::Open(_))).count();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        count
    };
    let (mut third, mut first) = (Wires::default(), Wires::default());
    (0..6).for_each(|id| assert!(open(&mut third, id, true) && open(&mut first, id, false)));
    assert_eq!(opened(&mut third), 4);
    assert_eq!(opened(&mut first), 2);
    drop(third);
    assert_eq!(opened(&mut first), 4);

    // ためられる量は、合計で決まる。ほかがためていても少しはためられる。別のサイトの接続は 1 本ごとに決まり、互いに影響しない
    let mut third = Wires::default();
    (0..4).for_each(|id| assert!(open(&mut third, id, true)));
    let mb = |n: usize| vec![0; n << 20];
    for id in 0..3 {
        assert!(third.room(id, 8 << 20));
        third.send(id, mb(8));
    }
    assert!(!third.room(0, 1) && !third.room(3, 9 << 20));
    assert!(first.room(0, 48 << 20));
    first.send(0, mb(48));
    assert!(first.room(1, 4 << 20));
    first.send(1, mb(4));
    assert!(!first.room(1, 1));
    assert!(!first.room(2, 5 << 20));
    drop((third, first));
    // Worker が親に渡す前の分も、合計に入る
    let (far, own, more) = (Held::new(&client(true)), Held::new(&client(false)), Held::new(&client(false)));
    far.add(8 << 20);
    own.add(48 << 20);
    assert!(more.room(4 << 20) && !more.room(5 << 20));
    drop(own);
    assert!(more.room(48 << 20));

    // Worker が開いた接続は、次の tick を待たずにつなぐ
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let source = format!("new WebSocket('ws://{}')", listener.local_addr().unwrap());
    let mut parent = i3engine_js::Vm::new(16 << 20);
    let mut workers = Workers::default();
    let context = Context { space: Space::Loopback, ..Default::default() };
    workers.apply(Op::Start { id: 1, url: b.own.clone(), module: false, name: String::new(), source: Some(source), context });
    workers.tick(&mut parent);
    std::thread::sleep(Duration::from_millis(100));
    listener.set_nonblocking(true).unwrap();
    assert!(listener.accept().is_ok());

    // 公開サイトの文書から、手元のサーバーへ
    let mut wires = Wires::default();
    let url = web::url::Url::parse(&format!("{}/ws-lna", b.own.replace("http", "ws")), None).unwrap();
    let client = Context { space: Space::Public, ..Default::default() }.client("http://public.example/");
    assert!(wires.open(1, &url, &client, Held::new(&client)));
    let events = wires.poll();
    assert!(matches!(&events[..], [(1, Event::Closed(why))] if why.contains("LOCAL_NETWORK")));
}

fn strict_transport() {
    let url = |text: &str| Url::parse(text, None).unwrap();
    let answer = |at: &str, values: &[&str]| {
        let mut headers = fetch::http::Headers::new();
        for value in values {
            headers.append("Strict-Transport-Security", value.as_bytes());
        }
        hsts::store(&url(at), &headers);
    };
    let to = |text: &str| {
        let mut url = url(text);
        hsts::upgrade(&mut url);
        url.as_str().to_string()
    };
    // 受け取らないもの
    for (at, values) in [
        ("http://strict.example/", ["max-age=60"].as_slice()), ("https://192.0.2.1/", &["max-age=60"]), ("https://strict.example/", &["includeSubDomains"]), ("https://strict.example/", &["max-age=x"]),
        ("https://strict.example/", &["max-age=60; max-age=60"]), ("https://strict.example/", &["x", "max-age=60"]),
    ] {
        answer(at, values);
    }
    assert_eq!(to("http://strict.example/"), "http://strict.example/");
    assert_eq!(to("http://192.0.2.1/"), "http://192.0.2.1/");
    answer("https://strict.example/", &["Max-Age=\"60\"; future"]);
    assert_eq!(to("http://strict.example/a?b#c"), "https://strict.example/a?b#c");
    assert_eq!(to("http://strict.example:8080/"), "https://strict.example:8080/");
    assert_eq!(to("http://strict.example:80/"), "https://strict.example/");
    assert_eq!(to("http://a.strict.example/"), "http://a.strict.example/");
    answer("https://strict.example/", &["max-age=60; includeSubDomains"]);
    assert_eq!(to("http://a.b.strict.example/"), "https://a.b.strict.example/");
    assert_eq!(to("http://unstrict.example/"), "http://unstrict.example/");
    // ページが頼んだ通信も変わり、行き先は変えた後の URL で見分ける
    let from = Initiator::new(Context::default().client("http://strict.example/"), "");
    let mut request = fetch::http::Request::get(url("http://strict.example/a"));
    let mut guard = Guard::new(from, "", "cors", Credentials::SameOrigin);
    guard.admit(&mut request).unwrap();
    assert_eq!(request.url.as_str(), "https://strict.example/a");
    assert_eq!(guard.tainting, web::net::Tainting::Cors);
    answer("https://strict.example/", &["max-age=0"]);
    assert_eq!(to("http://strict.example/"), "http://strict.example/");
}

fn mixed() {
    let from = Initiator::new(Context::default().client("https://example.com/"), "");
    let admit = |dest, url: &str| {
        let mut request = fetch::http::Request::get(Url::parse(url, None).unwrap());
        let mut guard = Guard::new(from.clone(), dest, "no-cors", Credentials::Include);
        guard.admit(&mut request).map(|()| request.url.as_str().to_string())
    };
    assert!(admit("script", "http://example.com/a.js").is_err());
    assert_eq!(admit("image", "http://example.com/a.png").unwrap(), "https://example.com/a.png");
    assert_eq!(admit("script", "https://example.org/a.js").unwrap(), "https://example.org/a.js");
}
