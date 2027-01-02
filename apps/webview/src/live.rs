// JS が動くページ。web::Page と、その Embedder（通信・時計・cookie・localStorage・レイアウトの問い合わせ）
use crate::sites::Rules;
use crate::cookie::{self, Scope};
use crate::files;
use crate::guard::{Guard, Visiting};
use crate::passkey;
use crate::websocket::Wires;
use crate::net::{Delivery, Streams, Url};
use crate::session::{self, Sessions};
use crate::styled::Screen;
use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use engine::{Document, NodeId, NodeKind, names};
use fetch::http::Request;
use i3engine_js::Vm;
use kingy::thread::{self, Mutex};
use kingy::keyboard::Key;
use web::Abort;
use web::agent::{Opener, Window};
use web::frames::Packet;
use web::events::{self, KeyInit, MouseInit, Target};
use web::geometry::LayoutBox;
use web::host::Point;
use web::location::{Environment, HistoryEntry, HistoryStep};
use web::media::Autoplay;
use web::net::NetRequest;
use web::permissions::Feature;
use web::security::{Context, Kind};

// JS のヒープの上限。番地を予約するだけでメモリは使わない（さわったページだけが物理メモリになる）ので、空きを見ずに固定にする
pub const HEAP_LIMIT: usize = 256 << 20;
pub const FRAME_MS: f64 = 16.0;        // requestAnimationFrame の間隔
pub(crate) const MEDIA_MS: f64 = 8.0;         // 動画を進める間隔
const PCM_MS: f64 = 10.0;          // 音の機器が空くのを待つ間隔
const CONSOLE_MAX: usize = 64 << 10;

// 起動してからのミリ秒
pub fn now_ms() -> f64 {
    kingy::ticks() as f64 * 1000.0 / kingy::ticks_per_second().max(1) as f64
}

// することがなければ、ms 経つまで眠る。その前に入力や通信があれば起きる
pub(crate) fn sleep(ms: f64) {
    if ms > 0.0 && !crate::wire::take_paused() {
        kingy::wait(ms.min(kingy::IDLE_MS as f64).max(1.0) as u64);
    }
}

// now_ms が at のときの時刻
struct Base {
    wall: f64,
    at: f64,
    revision: u64, // 読んだときの kingy::clock_revision
    checked: f64,  // 時計が変わっていないかを最後に調べた時刻
}

static BASE: Mutex<Option<Base>> = Mutex::new(None);
const CLOCK_CHECK_MS: f64 = 100.0; // 時計が変わったかを調べる間隔

// 次の wall_ms で、時計が変わったかを調べる
pub fn check_clock() {
    if let Some(base) = BASE.lock().as_mut() {
        base.checked = f64::NEG_INFINITY;
    }
}

// Date.now()（1970 年からのミリ秒）。時計が変わったかは、最初のスレッドだけが調べる
pub fn wall_ms() -> f64 {
    let mut base = BASE.lock();
    let now = now_ms();
    if thread::is_first() && base.as_ref().is_none_or(|base| now - base.checked >= CLOCK_CHECK_MS) {
        let revision = kingy::clock_revision();
        match &mut *base {
            Some(base) if base.revision == revision => base.checked = now,
            old => {
                if old.is_some() {
                    crate::api::sync_time_zone();
                }
                *old = Some(Base { wall: kingy::time() as f64 * 1000.0, at: now, revision, checked: now });
            }
        }
    }
    base.as_ref().map_or(0.0, |base| base.wall + now - base.at)
}

// 文書に JS があるか（srcset のある画像を選ぶのも JS の側）
pub(crate) fn has_script(doc: &Document) -> bool {
    let (mut any, mut handlers) = (false, false);
    for n in doc.descendants(doc.root()) {
        if doc.kind(n) != NodeKind::Element {
            continue;
        }
        if doc.attr(n, names::SRCSET).is_some() {
            return true;
        }
        if doc.is_html(n, names::SCRIPT) {
            let ty = doc.attr(n, names::TYPE).unwrap_or("").trim();
            if !(ty.is_empty() || ty.eq_ignore_ascii_case("text/javascript") || ty.eq_ignore_ascii_case("application/javascript") || ty.eq_ignore_ascii_case("module")) {
                continue;
            }
            any = true;
        } else if !handlers {
            handlers = doc.attrs(n).iter().any(|a| doc.atoms().name(a.name).starts_with("on"));
        }
    }
    any || handlers
}

// アプリと Embedder で分け合うもの
struct Shared {
    streams: Streams,
    wires: Wires,
    url: String,
    context: Context,
    sessions: Rc<RefCell<Sessions>>,
    top: String, // 一番上の文書の出どころ
    navigate: Option<(String, bool)>,
    link_dialog: Option<crate::api::DialogRequest>,
    reload: bool,
    traverse: Vec<i32>,
    changes: Vec<HistoryChange>,
    submit: Option<(NodeId, Option<NodeId>, bool)>,
    scroll: (f64, f64),        // CSS px
    scroll_to: Option<(f64, f64)>, // JS が頼んだスクロール位置（CSS px）
    scrolled: Vec<NodeId>,     // 中をスクロールして、まだ scroll を出していない要素
    smooth: Vec<(Option<NodeId>, i32, i32)>, // JS が頼んだ、なめらかなスクロールの行き先（画素。None はページ）
    gliding: Vec<Option<NodeId>>, // なめらかにスクロールしている所
    view: (f64, f64),          // ビューポートの大きさ（CSS px）
    outer: Option<(f64, f64)>, // ウィンドウの外側の大きさ（CSS px）。なければ view
    resize_to: Option<(f64, f64)>, // JS が頼んだウィンドウの外側の大きさ（CSS px）
    used: Rc<Cell<bool>>, // この文書か中の iframe か、同じサイトの前の文書が、操作を受けている
    outer_used: Vec<Rc<Cell<bool>>>, // 外の文書それぞれの used
    site: Rules,     // 利用者がサイトごとに変えた権限
    blocked: bool,   // その設定で、新しいウィンドウを開かなかった
    focused: bool,   // キーを受けている
    screen_size: (f64, f64),
    ratio: f64,                // 1 CSS px の画素数
    posts: Vec<(u32, Packet)>,     // 別のフレームへの知らせ
    opens: Vec<(u32, String)>,     // 別のフレームの移動
    in_place: Option<(String, bool)>, // 新しいウィンドウの代わりに、一番上のページの場所で開く URL と、Referer を送るか
    windows: Vec<(String, bool)>,  // 新しいウィンドウで開く URL と、Referer を送るか
    worker_ops: Vec<crate::workers::Op>, // Worker への頼み
    console: String,
    console_dirty: bool,
    next_frame: Option<f64>, // deadline が調べる間だけの、次に requestAnimationFrame を呼ぶ時刻
}

impl Shared {
    fn log(&mut self, level: u8, message: &str) {
        let console = &mut self.console;
        if console.len() > CONSOLE_MAX {
            let cut = console.len() - CONSOLE_MAX / 2;
            let cut = (cut..console.len()).find(|&i| console.is_char_boundary(i)).unwrap_or(console.len());
            console.drain(..cut);
        }
        console.push_str(["", "[warn] ", "[error] "][level.min(2) as usize]);
        console.push_str(message);
        console.push('\n');
        self.console_dirty = true;
    }

    // 次の tick で受け取る頼みがある
    fn asked(&self) -> bool {
        self.navigate.is_some() || self.link_dialog.is_some() || self.reload || self.submit.is_some() || self.scroll_to.is_some() || self.resize_to.is_some()
            || !(self.traverse.is_empty() && self.changes.is_empty() && self.scrolled.is_empty() && self.smooth.is_empty())
            || !(self.posts.is_empty() && self.opens.is_empty() && self.windows.is_empty() && self.worker_ops.is_empty())
    }

    fn note_scroll(&mut self, node: NodeId) {
        if !self.scrolled.contains(&node) {
            self.scrolled.push(node);
        }
    }
}

struct Host {
    shared: Rc<RefCell<Shared>>,
    screen: Rc<RefCell<Screen>>,
    fonts: font::Fonts, // canvas の字
    absent: Vec<&'static str>, // 読めなかったフォント
}

impl Host {
    // document.cookie で扱うもの
    fn scope(&self) -> Scope {
        if self.shared.try_borrow().is_ok_and(|shared| !shared.context.third_party) { Scope::ALL } else { Scope::CROSS }
    }

    // origin の文書が、別のサイトの中の iframe なら、一番上の文書のサイト
    fn framed(&self, origin: &str) -> Option<String> {
        let top = session::site(&self.shared.try_borrow().ok()?.top);
        (top != session::site(origin)).then(|| top.unwrap_or_default())
    }

    fn dialog_title(&self) -> String {
        let Ok(shared) = self.shared.try_borrow() else { return String::new() };
        let app = || self.screen.try_borrow().ok().and_then(|screen| screen.doc().map(crate::page::title)).unwrap_or_default();
        crate::modal::title(&shared.url, shared.context.app.then(app))
    }

    // canvas の font の値に合うフォント。text の字も描けるようにする
    fn canvas_font(&mut self, font: &str, text: &str) -> Option<font::Font> {
        let (bold, italic, px) = web::canvas::parse_font(font)?;
        let style = font::Style { mono: font.contains("monospace"), bold, italic };
        let px = (px + 0.5) as u32;
        let found = loop {
            match self.fonts.font(style, px) {
                Ok(found) => break found,
                Err(missing) => self.fonts.add(crate::styled::read_font(&missing.file())?).ok()?,
            }
        };
        crate::styled::fill_fonts(&mut self.fonts, &mut self.absent, found, text);
        Some(found)
    }
}

fn escape(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
}

fn unescape(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some(c) => out.push(c),
            None => {}
        }
    }
    out
}

/// Math.random などの種
pub(crate) fn random_seed() -> u64 {
    let mut buf = [0u8; 256];
    kingy::entropy(&mut buf);
    let mut h: u64 = kingy::ticks() ^ 0x9E37_79B9_7F4A_7C15;
    for chunk in buf.chunks(8) {
        let mut word = [0u8; 8];
        word[..chunk.len()].copy_from_slice(chunk);
        h = (h ^ u64::from_le_bytes(word)).wrapping_mul(0xbf58_476d_1ce4_e5b9).rotate_left(31);
    }
    h | 1
}

// JS の fetch を、通信の層に渡す
pub(crate) fn start_fetch(streams: &mut Streams, id: u32, req: &NetRequest) {
    start_fetch_as(streams, id, req, true);
}

// start_fetch の、cookies でなければ Cookie を送らず受け取らないもの
pub(crate) fn start_fetch_as(streams: &mut Streams, id: u32, req: &NetRequest, cookies: bool) {
    let Ok(url) = Url::parse(&req.url, None) else { return streams.fail(id) };
    let mut request = Request::new(&req.method, url);
    request.headers.set("User-Agent", web::location::DEFAULT_USER_AGENT.as_bytes());
    request.headers.set("Accept-Language", crate::net::accept_language());
    // ページが決められないヘッダーは、web の側で除いてある
    for (name, value) in &req.headers {
        if !name.eq_ignore_ascii_case("user-agent") {
            request.headers.set(name, value.as_bytes());
        }
    }
    request.body = req.body.clone();
    let guard = Guard::script(req);
    streams.start(id, request, if cookies { guard } else { guard.without_cookies() }, req.low, req.keep);
}

/// 組み込みの JS のコンパイル結果（このプロセスのページと Worker で使い回す）
pub(crate) fn code_cache() -> Arc<web::CodeCache> {
    static CACHE: Mutex<Option<Arc<web::CodeCache>>> = Mutex::new(None);
    CACHE.lock().get_or_insert_with(Arc::default).clone()
}

// passkey での、ページの見分け
fn owner(shared: &Rc<RefCell<Shared>>) -> usize {
    Rc::as_ptr(shared) as usize
}

impl web::Embedder for Host {
    fn code_cache(&mut self) -> Option<Arc<web::CodeCache>> {
        Some(code_cache())
    }

    // 利用者の操作の直後かどうかは、エンジンが確かめている。
    // スクリプトが動いている間は、ほかへ移った知らせが届かないので、カーネルにも聞く
    fn clipboard_write(&mut self, text: &str) -> bool {
        self.shared.try_borrow_mut().is_ok_and(|mut shared| shared.focused && shared.site.get().clipboard) && kingy::focused() && kingy::write_clipboard(text)
    }

    fn has_clipboard_write(&mut self) -> Option<bool> {
        Some(self.shared.try_borrow_mut().is_ok_and(|mut shared| shared.site.get().clipboard))
    }

    fn background(&mut self) -> Option<web::media::Background> {
        crate::jobs::background()
    }

    fn autoplay(&mut self) -> Autoplay {
        let Ok(mut shared) = self.shared.try_borrow_mut() else { return Autoplay::Blocked };
        if shared.context.app {
            return Autoplay::Allowed;
        }
        let delegated = shared.context.permissions.allows(Feature::Autoplay);
        match shared.site.get().autoplay {
            Autoplay::Blocked => Autoplay::Blocked,
            Autoplay::Allowed if delegated => Autoplay::Allowed,
            _ if shared.used.get() || delegated && shared.outer_used.iter().any(|used| used.get()) => Autoplay::Allowed,
            _ => Autoplay::AfterActivation,
        }
    }

    fn text_metrics(&mut self, font: &str, text: &str) -> (f64, f64, f64) {
        let Some(found) = self.canvas_font(font, text) else { return (0.0, 0.0, 0.0) };
        let metrics = self.fonts.metrics(found);
        let unit = f64::from(font::UNIT);
        (f64::from(self.fonts.width(found, text)) / unit, f64::from(metrics.ascent) / unit, f64::from(metrics.descent) / unit)
    }

    fn text_coverage(&mut self, font: &str, text: &str, x: f64, y: f64, coverage: &mut [u8], width: usize) {
        let Some(found) = self.canvas_font(font, text) else { return };
        let height = coverage.len() / width.max(1);
        // 黒の上に白で描くと、色がそのまま濃さになる（絵文字は、明るいところほど濃くなる）
        let mut pixels = alloc::vec![0u32; width * height];
        let mut target = font::Target { pixels: &mut pixels, width, height, stride: width, clip: font::Rect::ALL };
        self.fonts.draw(&mut target, found, (x * f64::from(font::UNIT)) as i32, (y + 0.5) as i32, 0xFF_FFFF, text);
        for (cover, pixel) in coverage.iter_mut().zip(&pixels) {
            *cover = pixel.to_le_bytes()[..3].iter().copied().max().unwrap_or(0);
        }
    }

    fn console(&mut self, level: u8, message: &str) {
        let Ok(mut shared) = self.shared.try_borrow_mut() else { return };
        shared.log(level, message);
    }

    fn now(&mut self) -> f64 {
        self.shared.try_borrow().ok().and_then(|shared| shared.next_frame).unwrap_or_else(now_ms)
    }

    fn read_media_file(&mut self, url: &str) -> Option<Vec<u8>> {
        let client = {
            let shared = self.shared.try_borrow().ok()?;
            shared.context.client(&shared.url)
        };
        web::security::check(&client, Kind::Media, None, false, &web::url::Url::parse(url, None)?, false).ok()?;
        crate::net::read_media_file(url)
    }

    fn fetch(&mut self, id: u32, req: &NetRequest) {
        let Ok(mut shared) = self.shared.try_borrow_mut() else { return };
        start_fetch(&mut shared.streams, id, req);
    }

    fn hurry(&mut self, id: u32) {
        if let Ok(mut shared) = self.shared.try_borrow_mut() {
            shared.streams.hurry(id);
        }
    }

    fn abort(&mut self, id: u32) {
        if let Ok(mut shared) = self.shared.try_borrow_mut() {
            shared.streams.abort(id);
        }
    }

    fn has_sockets(&mut self) -> bool {
        true
    }

    fn socket_open(&mut self, id: u32, url: &web::url::Url, client: &web::security::Client) -> bool {
        self.shared.try_borrow_mut().is_ok_and(|mut shared| shared.wires.open(id, url, client, crate::websocket::Held::new(client)))
    }

    fn socket_room(&mut self, id: u32, len: usize) -> bool {
        self.shared.try_borrow_mut().is_ok_and(|mut shared| shared.wires.room(id, len))
    }

    fn socket_send(&mut self, id: u32, data: Vec<u8>) {
        if let Ok(mut shared) = self.shared.try_borrow_mut() {
            shared.wires.send(id, data);
        }
    }

    fn socket_close(&mut self, id: u32) {
        if let Ok(mut shared) = self.shared.try_borrow_mut() {
            shared.wires.close(id);
        }
    }

    fn socket_cookies(&mut self, id: u32, cookies: &[String]) {
        if let Ok(mut shared) = self.shared.try_borrow_mut() {
            shared.wires.store_cookies(id, cookies);
        }
    }

    // アプリの文書には、QR コードを見せる所がない
    fn has_credentials(&mut self) -> bool {
        self.shared.try_borrow().is_ok_and(|shared| !shared.context.app)
    }

    fn public_suffix(&mut self, domain: &str) -> bool {
        crate::guard::public_suffix(domain)
    }

    fn credential_start(&mut self, id: u32, request: web::credentials::Request) {
        passkey::start(owner(&self.shared), id, request);
    }

    fn credential_abort(&mut self, id: u32) {
        passkey::abort(owner(&self.shared), id);
    }

    fn cookie_get(&mut self, url: &str) -> String {
        Url::parse(url, None).map_or(String::new(), |url| cookie::get(&url, false, self.scope()))
    }

    fn cookie_set(&mut self, url: &str, value: &str) {
        if let Ok(url) = Url::parse(url, None) {
            cookie::set(&url, value, false, self.scope());
        }
    }

    fn session_load(&mut self, origin: &str) -> Vec<(String, String)> {
        self.shared.try_borrow().map_or(Vec::new(), |shared| shared.sessions.borrow().load(&shared.top, origin))
    }

    fn session_save(&mut self, origin: &str, items: &[(String, String)]) {
        if let Ok(shared) = self.shared.try_borrow() {
            shared.sessions.borrow_mut().save(&shared.top, origin, items);
        }
    }

    fn storage_load(&mut self, origin: &str) -> Vec<(String, String)> {
        let data = files::load_storage(origin, self.framed(origin).as_deref());
        let text = String::from_utf8_lossy(&data);
        let mut lines = text.lines();
        if lines.next() != Some(origin) {
            return Vec::new(); // ハッシュがぶつかった
        }
        lines.filter_map(|line| line.split_once('\t')).map(|(k, v)| (unescape(k), unescape(v))).collect()
    }

    fn storage_save(&mut self, origin: &str, items: &[(String, String)]) {
        let mut text = String::from(origin);
        text.push('\n');
        for (k, v) in items {
            escape(&mut text, k);
            text.push('\t');
            escape(&mut text, v);
            text.push('\n');
        }
        let framed = self.framed(origin);
        if !files::save_storage(origin, if items.is_empty() { &[] } else { text.as_bytes() }, framed.as_deref())
            && let Ok(mut shared) = self.shared.try_borrow_mut()
        {
            shared.log(1, "localStorage could not be saved");
        }
    }

    fn handle_link(&mut self, url: &web::url::Url) -> bool {
        let Ok(mut shared) = self.shared.try_borrow_mut() else { return false };
        let Some(dialog) = crate::midi_link::confirm(shared.context.client(&shared.url), url) else { return false };
        shared.link_dialog = Some(dialog);
        true
    }

    fn alert(&mut self, message: &str) -> Result<(), Abort> {
        crate::modal::ask(&self.dialog_title(), message, None, false).map(|_| ())
    }

    fn confirm(&mut self, message: &str) -> Result<bool, Abort> {
        crate::modal::ask(&self.dialog_title(), message, None, true).map(|answer| answer.is_some())
    }

    fn prompt(&mut self, message: &str, default: &str) -> Result<Option<String>, Abort> {
        crate::modal::ask(&self.dialog_title(), message, Some(default), true)
    }

    fn navigate(&mut self, url: &str, replace: bool) {
        if let Ok(mut shared) = self.shared.try_borrow_mut() {
            shared.navigate = Some((String::from(url), replace));
        }
    }

    fn reload(&mut self) {
        if let Ok(mut shared) = self.shared.try_borrow_mut() {
            shared.reload = true;
        }
    }

    fn history_change(&mut self, step: HistoryStep, entry: &HistoryEntry) {
        if let Ok(mut shared) = self.shared.try_borrow_mut() {
            shared.url = entry.url.clone();
            let scroll = shared.scroll;
            shared.changes.push(HistoryChange { step, entry: entry.clone(), scroll });
        }
    }

    fn history_go(&mut self, delta: i32) {
        if let Ok(mut shared) = self.shared.try_borrow_mut() {
            shared.traverse.push(delta);
        }
    }

    fn environment(&mut self) -> Environment {
        let Ok(shared) = self.shared.try_borrow() else { return Environment::default() };
        Environment {
            inner_width: shared.view.0,
            inner_height: shared.view.1,
            outer_width: shared.outer.unwrap_or(shared.view).0,
            outer_height: shared.outer.unwrap_or(shared.view).1,
            screen_width: shared.screen_size.0,
            screen_height: shared.screen_size.1,
            device_pixel_ratio: shared.ratio,
            scroll_x: shared.scroll.0,
            scroll_y: shared.scroll.1,
            dark: false,
            reduced_motion: false,
            language: String::from(if kingy::language() == kingy::Language::Japanese { "ja-JP" } else { "en-US" }),
        }
    }

    fn random(&mut self) -> u64 {
        random_seed()
    }

    fn line_boxes(&mut self, _doc: &Document, node: NodeId) -> Vec<[f64; 4]> {
        let (sx, sy) = self.shared.try_borrow().map_or((0.0, 0.0), |shared| shared.scroll);
        let Ok(mut screen) = self.screen.try_borrow_mut() else { return Vec::new() };
        screen.refresh();
        let ratio = screen.scale64() as f64 / 64.0;
        screen.set_scroll(((sx * ratio) as i32, (sy * ratio) as i32));
        let css = |v: i32| v as f64 / ratio;
        screen.inline_rects(node).into_iter().map(|r| [css(r.x) - sx, css(r.y) - sy, css(r.w), css(r.h)]).collect()
    }

    fn layout_box(&mut self, doc: &Document, node: NodeId) -> Option<LayoutBox> {
        let (sx, sy) = self.shared.try_borrow().map_or((0.0, 0.0), |shared| shared.scroll);
        let mut screen = self.screen.try_borrow_mut().ok()?;
        screen.refresh();
        let ratio = screen.scale64() as f64 / 64.0;
        screen.set_scroll(((sx * ratio) as i32, (sy * ratio) as i32));
        let rect = screen.rect(node)?;
        let ([top, right, bottom, left], (positioned, fixed, holds)) = screen.box_info(node);
        let scroller = screen.scroller(node);
        // 段に分かれた箱の中の大きさは、つないだもの
        let joined = screen.unbroken(node);
        let inline = joined.is_none() && !screen.inline_rects(node).is_empty();
        let whole = joined.unwrap_or((rect.w, rect.h));
        let extent = screen.extent(node).unwrap_or(whole);
        let (root, sides) = (doc.parent(node) == Some(doc.root()), screen.sides());
        let place = screen.placement(node).map(|p| p.seen_from(sx, sy).0);
        drop(screen);
        let css = |v: i32| v as f64 / ratio;
        let (width, height) = (css(rect.w), css(rect.h));
        let inner = if inline { (0.0, 0.0) } else { ((css(whole.0) - left - right).max(0.0), (css(whole.1) - top - bottom).max(0.0)) };
        let (scroll_width, scroll_height) = match scroller {
            None if root => (css(sides.1 - sides.0), css(extent.1)),
            Some(s) => (inner.0 + css(s.max.0 - s.min.0), inner.1 + css(s.max.1 - s.min.1)),
            None => {
                let over = |end: i32, size: i32, inner: f64, border: f64| if end > size { css(end) - border } else { inner };
                (over(extent.0, whole.0, inner.0, left), over(extent.1, whole.1, inner.1, top))
            }
        };
        Some(LayoutBox {
            x: css(rect.x) - sx,
            y: css(rect.y) - sy,
            width,
            height,
            border_top: top,
            border_left: left,
            client_width: inner.0,
            client_height: inner.1,
            scroll_width,
            scroll_height,
            positioned,
            fixed,
            holds,
            place,
        })
    }

    fn svg_shapes(&mut self, _doc: &Document, svg: NodeId) -> Option<(Rc<web::geometry::SvgShapes>, (f64, f64))> {
        let (sx, sy) = self.shared.try_borrow().map_or((0.0, 0.0), |shared| shared.scroll);
        let mut screen = self.screen.try_borrow_mut().ok()?;
        screen.refresh();
        let (shapes, (x, y)) = screen.svg_shapes(svg)?;
        Some((shapes, (x - sx, y - sy)))
    }

    fn computed_style(&mut self, _doc: &Document, node: NodeId, pseudo: &str, name: &str) -> String {
        let Ok(mut screen) = self.screen.try_borrow_mut() else { return String::new() };
        screen.refresh();
        screen.computed(node, pseudo, name)
    }

    fn css_zoom(&mut self, _doc: &Document, node: NodeId) -> f64 {
        let Ok(mut screen) = self.screen.try_borrow_mut() else { return 1.0 };
        screen.refresh();
        screen.zoom(node)
    }

    fn scroll_position(&mut self, _doc: &Document, node: Option<NodeId>) -> (f64, f64) {
        let Some(node) = node else { return self.shared.try_borrow().map_or((0.0, 0.0), |shared| shared.scroll) };
        let Ok(mut screen) = self.screen.try_borrow_mut() else { return (0.0, 0.0) };
        screen.refresh();
        let ratio = screen.scale64() as f64 / 64.0;
        screen.scroller(node).map_or((0.0, 0.0), |s| (s.at.0 as f64 / ratio, s.at.1 as f64 / ratio))
    }

    fn scroll_to(&mut self, _doc: &Document, node: Option<NodeId>, x: f64, y: f64, smooth: bool) -> (f64, f64) {
        let (Ok(mut shared), Ok(mut screen)) = (self.shared.try_borrow_mut(), self.screen.try_borrow_mut()) else { return (0.0, 0.0) };
        screen.refresh();
        let ratio = screen.scale64() as f64 / 64.0;
        let px = |v: f64| (v * ratio + if v < 0.0 { -0.5 } else { 0.5 }) as i32;
        shared.smooth.retain(|to| to.0 != node);
        match node {
            Some(node) if smooth => {
                let Some(s) = screen.scroller(node) else { return (0.0, 0.0) };
                let to = (px(x).clamp(s.min.0, s.max.0), px(y).clamp(s.min.1, s.max.1));
                shared.smooth.push((Some(node), to.0, to.1));
                return (f64::from(to.0 - s.at.0) / ratio, f64::from(to.1 - s.at.1) / ratio);
            }
            Some(node) => {
                if screen.scroll_node(node, px(x), px(y)) {
                    shared.note_scroll(node);
                }
            }
            None => {
                let (left, right) = screen.sides();
                let x = x.min(right as f64 / ratio - shared.view.0).max(0.0) + x.clamp(left as f64 / ratio, 0.0);
                let y = y.min(screen.height() as f64 / ratio - shared.view.1).max(0.0);
                if smooth {
                    shared.smooth.push((None, px(x), px(y)));
                    return (x - shared.scroll.0, y - shared.scroll.1);
                }
                shared.scroll_to = Some((x, y));
                shared.scroll = (x, y);
            }
        }
        (0.0, 0.0)
    }

    fn resize_window(&mut self, width: f64, height: f64) {
        if let Ok(mut shared) = self.shared.try_borrow_mut() {
            shared.resize_to = Some((width, height));
        }
    }

    fn hit_test(&mut self, _doc: &Document, x: f64, y: f64) -> Vec<NodeId> {
        let (sx, sy) = self.shared.try_borrow().map_or((0.0, 0.0), |shared| shared.scroll);
        let Ok(mut screen) = self.screen.try_borrow_mut() else { return Vec::new() };
        screen.refresh();
        let ratio = screen.scale64() as f64 / 64.0;
        screen.set_scroll(((sx * ratio) as i32, (sy * ratio) as i32));
        screen.targets_at(((x + sx) * ratio) as i32, ((y + sy) * ratio) as i32)
    }

    fn has_frames(&mut self) -> bool {
        true
    }

    fn frame_post(&mut self, to: u32, packet: Packet) {
        if let Ok(mut shared) = self.shared.try_borrow_mut() {
            if to >= web::frames::WORKER && to < web::frames::TOP.min(web::frames::WORKER + 0x1000_0000) {
                shared.worker_ops.push(crate::workers::Op::Packet(to - web::frames::WORKER, packet));
            } else {
                shared.posts.push((to, packet));
            }
        }
    }

    fn font_add(&mut self, id: u32, css: &str, data: &[u8]) -> bool {
        self.screen.try_borrow_mut().is_ok_and(|mut screen| screen.font_add(id, css, data))
    }

    fn font_remove(&mut self, id: u32) {
        if let Ok(mut screen) = self.screen.try_borrow_mut() {
            screen.font_remove(id);
        }
    }

    fn font_state(&mut self, family: &str, force: bool) -> u8 {
        self.screen.try_borrow_mut().map_or(1, |mut screen| screen.font_state(family, force))
    }

    fn has_workers(&mut self) -> bool {
        true
    }

    fn worker_start(&mut self, id: u32, url: &str, module: bool, name: &str, source: Option<&str>, context: &Context) {
        if let Ok(mut shared) = self.shared.try_borrow_mut() {
            shared.worker_ops.push(crate::workers::Op::Start { id, url: String::from(url), module, name: String::from(name), source: source.map(String::from), context: context.clone() });
        }
    }

    fn worker_post(&mut self, id: u32, data: &str) {
        if let Ok(mut shared) = self.shared.try_borrow_mut() {
            shared.worker_ops.push(crate::workers::Op::Post(id, String::from(data)));
        }
    }

    fn worker_end(&mut self, id: u32) {
        if let Ok(mut shared) = self.shared.try_borrow_mut() {
            shared.worker_ops.push(crate::workers::Op::End(id));
        }
    }

    fn frame_navigate(&mut self, to: u32, url: &str) {
        if let Ok(mut shared) = self.shared.try_borrow_mut() {
            shared.opens.push((to, String::from(url)));
        }
    }

    // アプリの文書（kingy を使える）は、ウィンドウを開くのに kingy.launch を使う
    fn has_windows(&mut self) -> bool {
        self.shared.try_borrow().is_ok_and(|shared| !shared.context.app)
    }

    // サイトの設定で断っていれば、window.open は null を返し、利用者が押したリンクだけ同じ場所で開く
    fn allows_windows(&mut self) -> bool {
        let Ok(mut shared) = self.shared.try_borrow_mut() else { return false };
        let allowed = shared.site.get().popups;
        shared.blocked |= !allowed;
        allowed
    }

    fn open_window(&mut self, url: &str, referrer: bool) {
        if let Ok(mut shared) = self.shared.try_borrow_mut() {
            shared.windows.push((String::from(url), referrer));
        }
    }

    fn open_in_place(&mut self, url: &str, referrer: bool) {
        if let Ok(mut shared) = self.shared.try_borrow_mut() {
            shared.in_place = Some((String::from(url), referrer));
        }
    }

    fn submit_form(&mut self, _doc: &Document, form: NodeId, submitter: Option<NodeId>, replace: bool) {
        if let Ok(mut shared) = self.shared.try_borrow_mut() {
            shared.submit = Some((form, submitter, replace));
        }
    }
}

// ページが、同じ文書の中で履歴を変えた
pub struct HistoryChange {
    pub step: HistoryStep,
    pub entry: HistoryEntry,
    pub scroll: (f64, f64), // 変える前のスクロール位置（CSS px）
}

// 文書を開くときに渡す履歴。entries はこの文書の項目で、at が今のもの。before と after は、その前後の項目の数
pub struct History {
    pub before: usize,
    pub entries: Vec<HistoryEntry>,
    pub at: usize,
    pub after: usize,
}

// 1 回の tick で、アプリにしてほしいこと
#[derive(Default)]
pub struct Requests {
    pub navigate: Option<(String, bool)>,
    pub link_dialog: Option<crate::api::DialogRequest>,
    pub reload: bool,
    pub traverse: Vec<i32>, // 別の文書まで履歴をたどる
    pub changes: Vec<HistoryChange>,
    pub submit: Option<(NodeId, Option<NodeId>, bool)>, // フォームと、押したボタンと、履歴を置き換えるか
    pub scroll_to: Option<(f64, f64)>,
    pub resize_to: Option<(f64, f64)>, // ウィンドウの外側の大きさ（CSS px）
    pub posts: Vec<(u32, Packet)>,     // 別のフレームへの知らせ
    pub opens: Vec<(u32, String)>,     // 別のフレームの移動
    pub open: Option<Visiting>, // iframe の中から頼まれた、ページの移動
    pub in_place: Option<(String, bool)>, // 新しいウィンドウの代わりに、一番上のページの場所で開く URL と、Referer を送るか
    pub windows: Vec<(String, bool)>, // 新しいウィンドウで開く URL と、Referer を送るか
    pub popups: Vec<Visiting>,        // iframe の中の分も合わせたもの
    pub blocked: bool, // サイトの設定で、新しいウィンドウを開かなかった（iframe の中の分も）
}

// 計測
#[derive(Default, Clone, Copy)]
pub struct Stats {
    pub heap: usize,     // JS のヒープ（byte）
    pub frames: u64,     // 出した動画のフレーム
    pub loaded_ms: Option<f64>, // load イベントまで
}

pub struct Live {
    vm: Window, // Screen が、中の Page を Doc::Js で指している
    shared: Rc<RefCell<Shared>>,
    screen: Rc<RefCell<Screen>>,
    pcm: Rc<RefCell<Vec<i16>>>, // まだ音の機器に渡せていない音
    workers: crate::workers::Workers,
    last_frame: f64,
    last_media: f64,
    last_flush: f64,
    started: f64,
    stirred: bool, // この tick で JS を動かした
    parsing: bool,         // opening を前に呼んだとき、文書を解析中だった
    scrolled: (f64, f64),  // JS に伝えたスクロール位置
    pub mods: (bool, bool), // Shift・Ctrl が押されている（イベントに載せる）
    pub alt: bool,          // Alt が押されている（キーのイベントに載せる）
    pub numpad: bool,       // 渡すキーは、テンキーのもの（キーのイベントの code と location に載せる）
    pub stats: Stats,
}

impl Live {
    // doc を JS が動くページにする。JS がなければ doc を返す
    pub fn open(doc: Document, url: &Url, screen: Rc<RefCell<Screen>>) -> Result<Live, Document> {
        if has_script(&doc) { Live::open_sized(doc, url, screen, HEAP_LIMIT, Context::default(), None) } else { Err(doc) }
    }

    // JS のヒープの大きさ（byte）を決めて開く。スクリプトのない文書でも JS を用意する。ヒープの番地が足りなければ doc を返す。
    // outer は、この文書を出す iframe。出どころが同じなら、外の文書の Vm を使う
    pub fn open_sized(doc: Document, url: &Url, screen: Rc<RefCell<Screen>>, heap: usize, context: Context, outer: Option<&Opener>) -> Result<Live, Document> {
        i3engine_js::builtins::date::set_now(wall_ms);
        // Date の地方時と Intl は、今のタイムゾーンで
        let mut zone = [0u8; 64];
        i3engine_js::builtins::tz::set_default(kingy::timezone(&mut zone).filter(|name| !name.is_empty()).unwrap_or("UTC"));
        let shared = Rc::new(RefCell::new(Shared {
            streams: Streams::new(),
            wires: Wires::default(),
            url: String::from(url.as_str()),
            context: context.clone(),
            sessions: Default::default(),
            top: context.origin(url.as_str()),
            navigate: None,
            link_dialog: None,
            reload: false,
            traverse: Vec::new(),
            changes: Vec::new(),
            submit: None,
            scroll: (0.0, 0.0),
            scroll_to: None,
            scrolled: Vec::new(),
            smooth: Vec::new(),
            gliding: Vec::new(),
            view: (1024.0, 768.0),
            outer: None,
            resize_to: None,
            used: Rc::default(),
            outer_used: Vec::new(),
            site: Rules::default(),
            blocked: false,
            focused: false,
            screen_size: (1024.0, 768.0),
            ratio: 1.0,
            posts: Vec::new(),
            opens: Vec::new(),
            in_place: None,
            windows: Vec::new(),
            worker_ops: Vec::new(),
            console: String::new(),
            console_dirty: false,
            next_frame: None,
        }));
        let host = Host { shared: shared.clone(), screen: screen.clone(), fonts: font::Fonts::new(), absent: Vec::new() };
        let new_vm = || {
            let mut vm = Vm::try_new(heap)?;
            crate::memory::prepare(&mut vm);
            Some(vm)
        };
        let vm = match outer {
            Some(outer) => Window::open_inside(outer, new_vm, doc, Box::new(host), url.as_str(), context)?,
            None => match new_vm() {
                Some(vm) => Window::open(vm, doc, Box::new(host), url.as_str(), context),
                None => return Err(doc),
            },
        };
        web::Page::set_charset(&vm, crate::net::encoding());
        // Core2 Duo の 1 コアで間に合う大きさまで
        web::media::set_limits(&vm, web::media::Limits { max_long: 640, max_short: 360, max_fps: 30, max_level: 40 });
        let now = now_ms();
        Ok(Live { vm, shared, screen, pcm: Rc::default(), workers: Default::default(), last_frame: 0.0, last_media: 0.0, last_flush: now, started: now, stirred: false, parsing: true, scrolled: (0.0, 0.0), mods: (false, false), alt: false, numpad: false, stats: Stats { heap, ..Stats::default() } })
    }

    // 文書を出す前に始めた通信（先読み）を、このページの通信にする
    pub fn use_streams(&mut self, streams: Streams) {
        self.shared.borrow_mut().streams = streams;
    }

    // スクリプトを動かす前に、このウィンドウの sessionStorage を渡す。top は、iframe の中なら一番上の文書の出どころ
    pub fn use_sessions(&mut self, sessions: Rc<RefCell<Sessions>>, top: Option<&str>) {
        let mut shared = self.shared.borrow_mut();
        if let Some(top) = top {
            shared.top = top.into();
        } else {
            sessions.borrow_mut().visit(&shared.top);
        }
        shared.sessions = sessions;
    }

    // スクリプトを動かす前に、応答の Refresh ヘッダーを渡す
    pub fn set_refresh(&mut self, headers: &[(String, String)]) {
        if let Some((_, value)) = headers.iter().find(|(name, _)| name.eq_ignore_ascii_case("refresh")) {
            web::Page::set_refresh(&mut self.vm, value);
        }
    }

    // ほかの文書へ移り始めたか、読み込みを中止した
    pub fn cancel_refresh(&mut self) {
        web::Page::cancel_refresh(&mut self.vm);
    }

    // ほかの文書へ移り始めた
    pub fn hold_refresh(&mut self) {
        web::Page::hold_refresh(&mut self.vm);
    }

    // 文書が替わらずに移動が終わった
    pub fn resume_refresh(&mut self) {
        web::Page::resume_refresh(&mut self.vm);
    }

    // スクリプトを動かす前に、前からある履歴を渡す
    pub fn set_history(&mut self, history: &History) {
        web::Page::set_history(&mut self.vm, history.before, &history.entries, history.at, history.after);
    }

    // 同じ文書の中で、履歴をたどる。行き先が別の文書なら false
    pub fn traverse(&mut self, delta: i32) -> bool {
        web::Page::traverse_history(&mut self.vm, delta)
    }

    pub fn take_history(&mut self) -> Vec<HistoryChange> {
        core::mem::take(&mut self.shared.borrow_mut().changes)
    }

    // スクリプトを動かす前に、アプリがグローバルを足すのに使う
    pub fn vm(&mut self) -> &mut Vm {
        &mut self.vm
    }

    // 中の iframe に文書を開くときに渡す
    pub fn opener(&self, node: NodeId) -> Opener {
        self.vm.opener(node)
    }

    // フォーカスのある要素
    pub fn focused(&self) -> Option<NodeId> {
        web::Page::focused(&self.vm)
    }

    // URL の # が指す要素（:target）
    pub fn target(&self) -> Option<NodeId> {
        web::geometry::target(&self.vm)
    }

    // :target を、今の文書と移動の行き先に合わせる
    pub fn update_target(&mut self) {
        web::geometry::update_target(&mut self.vm);
    }

    // URL の # が指すところの、スクロール位置（CSS px）。指すものがなければ None。again は、文書が伸びて合わせ直すとき
    pub fn fragment_position(&mut self, again: bool) -> Option<(f64, f64)> {
        web::geometry::scroll_to_fragment(&mut self.vm, again).then(|| self.shared.borrow_mut().scroll_to.take())?
    }

    // 前に呼んだときは解析中で、そのまま今の URL が移動の行き先になったか
    pub fn opening(&mut self) -> bool {
        let parsing = events::ready_state(&self.vm) == 0;
        core::mem::replace(&mut self.parsing, parsing) && web::geometry::indicates_url(&self.vm)
    }

    // Screen に渡す文書
    pub fn page_ptr(&mut self) -> *mut web::Page {
        self.vm.page_ptr()
    }

    // 文書のスクリプトを動かし始める
    pub fn start(&mut self) {
        web::Page::start(&mut self.vm);
    }

    // ビューポート（CSS px）・画面の大きさ・倍率・スクロール位置（CSS px）を伝える
    pub fn set_view(&mut self, view: (f64, f64), screen: (f64, f64), ratio: f64, scroll: (f64, f64)) {
        if let Ok(mut shared) = self.shared.try_borrow_mut() {
            shared.view = view;
            shared.screen_size = screen;
            shared.ratio = ratio;
        }
        self.set_scroll(scroll);
    }

    // スクロール位置（CSS px）を伝える
    pub fn set_scroll(&mut self, scroll: (f64, f64)) {
        if let Ok(mut shared) = self.shared.try_borrow_mut()
            && shared.scroll_to.is_none()
        {
            shared.scroll = scroll;
        }
    }

    // ウィンドウの外側の大きさ（CSS px）を伝える
    pub fn set_outer(&mut self, outer: (f64, f64)) {
        if let Ok(mut shared) = self.shared.try_borrow_mut() {
            shared.outer = Some(outer);
        }
    }

    // 時間を進める: 通信の結果を渡し、タイマー・requestAnimationFrame・動画を動かす
    pub fn tick(&mut self) -> Requests {
        let deliveries = self.shared.borrow_mut().streams.poll();
        self.stirred = !deliveries.is_empty() || self.deadline() <= now_ms();
        let vm = &mut *self.vm;
        for (id, delivery) in deliveries {
            match delivery {
                Delivery::Head { status, text, headers, url, tainting, .. } => web::net::net_response(vm, id, status, &text, &headers, &url, tainting),
                Delivery::Data(bytes) => web::net::net_data(vm, id, &bytes),
                Delivery::Done(error) => web::net::net_done(vm, id, error.as_deref()),
            }
        }
        let events = self.shared.borrow_mut().wires.poll();
        for (id, event) in events {
            crate::websocket::deliver(vm, id, event);
        }
        crate::ai::pump(vm);
        crate::update::pump(vm);
        crate::unpack::pump(vm);
        crate::socket::pump(vm);
        for (id, result) in passkey::poll(owner(&self.shared)) {
            web::credentials::finished(vm, id, result);
            self.stirred = true;
        }
        let ops = core::mem::take(&mut self.shared.borrow_mut().worker_ops);
        for op in ops {
            self.workers.apply(op);
        }
        if !self.workers.is_empty() {
            let logs = self.workers.tick(vm);
            let mut shared = self.shared.borrow_mut();
            for (level, message) in logs {
                shared.log(level, &message);
            }
        }
        web::Page::run_timers(vm);
        let now = now_ms();
        let scroll = self.shared.borrow().scroll;
        if scroll != self.scrolled {
            self.scrolled = scroll;
            let done = !self.shared.borrow().gliding.contains(&None);
            web::host::scrolled(vm, None, done);
        }
        let nodes = core::mem::take(&mut self.shared.borrow_mut().scrolled);
        for node in nodes {
            let done = !self.shared.borrow().gliding.contains(&Some(node));
            web::host::scrolled(vm, Some(node), done);
        }
        // アニメーションを今の時刻に進めて、始まりや終わりを伝える
        let moved = match self.screen.try_borrow_mut() {
            Ok(mut screen) => {
                screen.advance();
                screen.refresh();
                screen.take_motion_events()
            }
            Err(_) => Vec::new(),
        };
        for event in moved {
            web::host::motion(vm, &event);
        }
        if now - self.last_frame >= FRAME_MS && web::Page::next_deadline(vm).is_some_and(|t| t <= now_ms()) {
            self.last_frame = now;
            web::Page::run_animation_frames(vm);
        }
        let media_active = web::media::active(vm);
        if media_active && now - self.last_media >= MEDIA_MS {
            self.last_media = now;
            self.media(now);
        } else {
            if !media_active {
                self.screen.borrow_mut().set_media_states(Vec::new());
                crate::pulse::play(self.vm.page_ptr(), None);
            }
            feed_audio(&mut self.pcm.borrow_mut());
        }
        for (node, width, height, pixels) in web::canvas::take_changes(&mut self.vm) {
            if let Ok(mut screen) = self.screen.try_borrow_mut() {
                screen.set_canvas(node, width, height, pixels);
            }
        }
        if now - self.last_flush >= 1000.0 {
            self.last_flush = now;
            web::Page::flush_storage(&mut self.vm);
            self.flush_console();
        }
        if self.stats.loaded_ms.is_none() && events::ready_state(&self.vm) == 2 {
            self.stats.loaded_ms = Some(now - self.started);
            self.update_target(); // スクリプトが作った要素も指せるように
        }
        let mut shared = self.shared.borrow_mut();
        Requests {
            navigate: shared.navigate.take(),
            link_dialog: shared.link_dialog.take(),
            reload: core::mem::take(&mut shared.reload),
            traverse: core::mem::take(&mut shared.traverse),
            changes: core::mem::take(&mut shared.changes),
            submit: shared.submit.take(),
            scroll_to: shared.scroll_to.take(),
            resize_to: shared.resize_to.take(),
            posts: core::mem::take(&mut shared.posts),
            opens: core::mem::take(&mut shared.opens),
            open: None,
            in_place: shared.in_place.take(),
            windows: core::mem::take(&mut shared.windows),
            popups: Vec::new(),
            blocked: core::mem::take(&mut shared.blocked),
        }
    }

    // 次のタイマーか requestAnimationFrame の時刻
    fn deadline(&self) -> f64 {
        // requestAnimationFrame を待っているとき、next_deadline は Embedder の now を返す
        self.shared.borrow_mut().next_frame = Some(self.last_frame + FRAME_MS);
        let due = web::Page::next_deadline(&self.vm);
        self.shared.borrow_mut().next_frame = None;
        due.unwrap_or(f64::INFINITY)
    }

    // 次に tick が要るまでの時間（ms）。JS を動かした後は、頼まれたことをするためにもう一度動かす
    pub fn rest(&self) -> f64 {
        let due = self.deadline();
        let shared = self.shared.borrow();
        if self.stirred || shared.asked() {
            return 0.0;
        }
        let now = now_ms();
        let media = if web::media::active(&self.vm) { self.last_media + MEDIA_MS - now } else { f64::INFINITY };
        let pcm = if self.pcm.borrow().is_empty() { f64::INFINITY } else { PCM_MS };
        [due - now, media, pcm, shared.streams.rest(), self.workers.rest(), passkey::rest(owner(&self.shared))].into_iter().fold(f64::INFINITY, f64::min)
    }

    // 動画を進めて、フレームを Screen に、音を音の機器に渡す。イベントの処理の間からは、pulse が続きを進める
    fn media(&mut self, now: f64) {
        crate::pulse::play(self.vm.page_ptr(), Some((self.screen.clone(), self.pcm.clone())));
        let queued = queued(&self.pcm.borrow());
        let Live { vm, screen, pcm, stats, .. } = self;
        web::media::tick(vm, now as u64, queued, |output| {
            stats.frames += u64::from(output.frame.is_some());
            deliver(output, queued.is_some(), screen, &mut pcm.borrow_mut());
        });
        self.screen.borrow_mut().set_media_states(web::media::control_states(&self.vm));
        feed_audio(&mut self.pcm.borrow_mut());
    }

    // console に出た文
    // ページの中でスクリプトを動かし、値を文字列にして返す（test.rs が要素を探すのに使う）
    pub fn evaluate(&mut self, script: &str) -> Result<String, String> {
        let value = self.vm.eval_script(script, "test")?;
        let text = self.vm.to_string(value).map_err(|_| String::from("cannot convert the result"))?;
        Ok(self.vm.to_rust(text))
    }

    pub fn console_text(&self) -> String {
        self.shared.borrow().console.clone()
    }

    fn flush_console(&mut self) {
        let mut shared = self.shared.borrow_mut();
        if core::mem::take(&mut shared.console_dirty) {
            files::save_console(&shared.console);
        }
    }

    fn focus_target(&self) -> NodeId {
        if let Some(n) = web::Page::focused(&self.vm) {
            return n;
        }
        let doc = &self.vm.page().doc;
        doc.descendants(doc.root()).find(|&n| doc.is_html(n, names::BODY)).unwrap_or(doc.root())
    }

    // キーを押して離した。キャンセルされなければ true（アプリの操作に使ってよい）
    // ime は、日本語入力が使うキーのとき Some（変換中なら true）。key を "Process" にして送る（UI Events）
    pub fn key(&mut self, key: Key, shift: bool, ime: Option<bool>) -> bool {
        let (name, code, key_code): (String, String, i32) = match key {
            Key::Character(c) => {
                let ch = c as char;
                let code = match ch {
                    '0'..='9' if self.numpad => format!("Numpad{ch}"),
                    '.' if self.numpad => String::from("NumpadDecimal"),
                    '+' if self.numpad => String::from("NumpadAdd"),
                    '-' if self.numpad => String::from("NumpadSubtract"),
                    '*' if self.numpad => String::from("NumpadMultiply"),
                    '/' if self.numpad => String::from("NumpadDivide"),
                    'a'..='z' | 'A'..='Z' => format!("Key{}", ch.to_ascii_uppercase()),
                    '0'..='9' => format!("Digit{ch}"),
                    ' ' => String::from("Space"),
                    _ => String::new(),
                };
                let key_code = if ch.is_ascii_alphanumeric() { ch.to_ascii_uppercase() as i32 } else { c as i32 };
                (String::from(ch), code, key_code)
            }
            Key::Enter if self.numpad => ("Enter".into(), "NumpadEnter".into(), 13),
            Key::Enter => ("Enter".into(), "Enter".into(), 13),
            Key::Backspace => ("Backspace".into(), "Backspace".into(), 8),
            Key::Delete => ("Delete".into(), "Delete".into(), 46),
            Key::Tab | Key::BackTab => ("Tab".into(), "Tab".into(), 9),
            Key::Escape => ("Escape".into(), "Escape".into(), 27),
            Key::Up => ("ArrowUp".into(), "ArrowUp".into(), 38),
            Key::Down => ("ArrowDown".into(), "ArrowDown".into(), 40),
            Key::Left | Key::ShiftLeft => ("ArrowLeft".into(), "ArrowLeft".into(), 37),
            Key::Right | Key::ShiftRight => ("ArrowRight".into(), "ArrowRight".into(), 39),
            Key::Home => ("Home".into(), "Home".into(), 36),
            Key::End => ("End".into(), "End".into(), 35),
            Key::PageUp => ("PageUp".into(), "PageUp".into(), 33),
            Key::PageDown => ("PageDown".into(), "PageDown".into(), 34),
            Key::Meta => ("Meta".into(), "MetaLeft".into(), 91),
            Key::F1 | Key::F2 | Key::F3 | Key::F4 | Key::F5 | Key::F6 | Key::F7 | Key::F8 | Key::F9 | Key::F10 | Key::F11 | Key::F12 => {
                let n = [Key::F1, Key::F2, Key::F3, Key::F4, Key::F5, Key::F6, Key::F7, Key::F8, Key::F9, Key::F10, Key::F11, Key::F12].iter().position(|&f| f == key).unwrap_or(0) + 1;
                (format!("F{n}"), format!("F{n}"), 111 + n as i32)
            }
            _ => return true,
        };
        let shift = shift || matches!(key, Key::BackTab | Key::ShiftLeft | Key::ShiftRight);
        let target = Target::Node(self.focus_target());
        let (name, key_code) = if ime.is_some() { (String::from("Process"), 229) } else { (name, key_code) };
        let composing = ime == Some(true);
        let location = if self.numpad { 3 } else { 0 }; // DOM_KEY_LOCATION_NUMPAD
        let init = KeyInit { key: &name, code: &code, key_code, location, composing, shift, ctrl: self.mods.1, alt: self.alt, ..KeyInit::default() };
        if key != Key::Escape {
            self.acted();
            web::input::activate(&mut self.vm);
        }
        let vm = &mut *self.vm;
        let ok = events::fire_key(vm, target, "keydown", &init);
        if ok && ime.is_none() && matches!(key, Key::Character(_) | Key::Enter) {
            events::fire_key(vm, target, "keypress", &init);
        }
        let closed = ok && key == Key::Escape && web::host::escape(vm);
        events::fire_key(vm, target, "keyup", &init);
        ok && !closed
    }

    // ビューポートの (x, y)（CSS px）をクリックした。既定の動作をした要素を返す（キャンセルされたら None）
    pub fn click(&mut self, x: f64, y: f64) -> Option<NodeId> {
        let target = self.hit(x, y);
        self.press(target, x, y)
    }

    // 要素をクリックしたことにする（キーボードで選んだリンクなど）
    pub fn activate(&mut self, node: NodeId) -> Option<NodeId> {
        self.press(node, 0.0, 0.0)
    }

    fn press(&mut self, target: NodeId, x: f64, y: f64) -> Option<NodeId> {
        let m = self.input_mods();
        self.acted();
        web::host::pointer_down(&mut self.vm, target, x, y, 0, 1, &m);
        web::host::pointer_up(&mut self.vm, target, x, y, 0, 1, &m)
    }

    fn input_mods(&self) -> web::host::Mods {
        web::host::Mods { shift: self.mods.0, ctrl: self.mods.1, alt: self.alt, meta: false }
    }

    pub fn hit(&self, x: f64, y: f64) -> NodeId {
        let (sx, sy) = self.shared.borrow().scroll;
        let target = {
            let mut screen = self.screen.borrow_mut();
            screen.refresh();
            let ratio = screen.scale64() as f64 / 64.0;
            screen.set_scroll(((sx * ratio) as i32, (sy * ratio) as i32));
            screen.target_at(((x + sx) * ratio) as i32, ((y + sy) * ratio) as i32)
        };
        // 何もない所は、ルート要素
        target.unwrap_or_else(|| {
            let doc = &self.vm.page().doc;
            doc.children(doc.root()).find(|&n| doc.kind(n) == NodeKind::Element).unwrap_or(doc.root())
        })
    }

    // ポインタがビューポートの (x, y)（CSS px）へ動いた（None は外へ出た）。buttons は押しているボタン（1 左、2 右）。
    // 乗っている要素を返す
    pub fn pointer_move(&mut self, at: Option<(f64, f64)>, buttons: i32) -> Option<NodeId> {
        let target = at.map(|(x, y)| self.hit(x, y));
        let (x, y) = at.unwrap_or((0.0, 0.0));
        let m = self.input_mods();
        web::host::pointer_move(&mut self.vm, target, x, y, Some(buttons), &m)
    }

    // ボタンを押した（button は 0 左、2 右）。clicks は続けて押した回数。
    // 押した要素と、mousedown がキャンセルされなかったかを返す
    pub fn pointer_down(&mut self, x: f64, y: f64, button: i32, clicks: i32) -> (NodeId, bool) {
        let target = self.hit(x, y);
        let m = self.input_mods();
        self.acted();
        web::host::pointer_down(&mut self.vm, target, x, y, button, clicks, &m)
    }

    // ボタンを離した。左なら click と dblclick（押した要素の上で離したとき）、右なら contextmenu は押したときに出ている。
    // click の既定の動作をした要素を返す
    pub fn pointer_up(&mut self, x: f64, y: f64, button: i32, clicks: i32) -> Option<NodeId> {
        let target = self.hit(x, y);
        let m = self.input_mods();
        web::host::pointer_up(&mut self.vm, target, x, y, button, clicks, &m)
    }

    // 文書の選択（始まり, 終わり, 後ろ向きか）
    pub fn selection(&mut self) -> Option<(Point, Point, bool)> {
        web::host::selection(&mut self.vm)
    }

    // 文書の選択が変わるたびに増える数
    pub fn selection_version(&self) -> u32 {
        web::host::selection_version(&self.vm)
    }

    // 利用者の操作で、文書の選択を anchor から focus までにする（None は外す）
    pub fn select(&mut self, range: Option<(Point, Point)>) {
        web::host::select(&mut self.vm, range);
    }

    // 利用者が node から選び始める（selectstart）。キャンセルされたら false
    pub fn select_start(&mut self, node: NodeId) -> bool {
        web::host::select_start(&mut self.vm, node)
    }

    // ホイールを回した（dx・dy は CSS px。右・下へ回すと正）。キャンセルされなければ true
    pub fn wheel(&mut self, x: f64, y: f64, dx: f64, dy: f64) -> bool {
        let target = self.hit(x, y);
        let m = self.input_mods();
        web::host::wheel(&mut self.vm, target, x, y, dx, dy, &m)
    }

    // (x, y)（CSS px）から、中でスクロールできる要素を (dx, dy)（CSS px）動かす。動けば true
    pub fn take_smooth(&mut self) -> Vec<(Option<NodeId>, i32, i32)> {
        core::mem::take(&mut self.shared.borrow_mut().smooth)
    }

    // url: 一番外の文書の URL
    pub fn set_site(&mut self, url: &str) {
        self.shared.borrow_mut().site = Rules::new(url);
    }

    // before: 同じサイトの前の文書が、操作を受けている。outer: 外の文書それぞれの used
    pub fn set_used(&mut self, before: bool, outer: &[Rc<Cell<bool>>]) {
        let mut shared = self.shared.borrow_mut();
        shared.used.set(before);
        shared.outer_used = outer.to_vec();
    }

    // 利用者が、この文書を操作した。イベントを出す前に呼ぶ（その中で、ほかのフレームの動画を再生できるように）。
    // エンジンの記録（web::input::activate）は別に付ける。1 回の操作に 2 度付けると、ウィンドウを 2 つ開ける
    pub fn acted(&self) {
        let shared = self.shared.borrow();
        if !shared.context.app {
            passkey::acted();
        }
        shared.used.set(true);
        shared.outer_used.iter().for_each(|used| used.set(true));
    }

    pub fn used(&self) -> bool {
        self.shared.borrow().used.get()
    }

    // この文書と、外の文書それぞれの used
    pub fn all_used(&self) -> Vec<Rc<Cell<bool>>> {
        let shared = self.shared.borrow();
        core::iter::once(&shared.used).chain(&shared.outer_used).cloned().collect()
    }

    pub fn set_focused(&mut self, focused: bool) {
        self.shared.borrow_mut().focused = focused;
    }

    pub fn set_gliding(&mut self, nodes: Vec<Option<NodeId>>) {
        self.shared.borrow_mut().gliding = nodes;
    }

    // (x, y)（CSS px）にある、中でスクロールできる要素を、画素の数で動かす
    pub fn scroll_inner_pixels(&mut self, x: f64, y: f64, dx: i32, dy: i32) -> bool {
        let target = self.hit(x, y);
        self.scroll_pixels(dx, dy, target)
    }

    fn scroll_pixels(&mut self, dx: i32, dy: i32, target: NodeId) -> bool {
        let mut screen = self.screen.borrow_mut();
        let Some(node) = screen.scroller_from(target, dx, dy) else { return false };
        let Some(s) = screen.scroller(node) else { return false };
        let moved = screen.scroll_node(node, s.at.0.saturating_add(dx), s.at.1.saturating_add(dy));
        drop(screen);
        self.shared.borrow_mut().note_scroll(node);
        moved
    }

    // 箱の中を (x, y)（画素）までスクロールする（つまみを引いた）
    pub fn scroll_node(&mut self, node: NodeId, x: i32, y: i32) {
        if self.screen.borrow_mut().scroll_node(node, x, y) {
            self.shared.borrow_mut().note_scroll(node);
        }
    }

    // 要素にイベントを出す（k- 部品で起きたことを伝える）
    pub fn fire(&mut self, node: NodeId, event_type: &str) {
        let vm = &mut *self.vm;
        vm.note_stack();
        if web::page(vm).doc.is_alive(node) {
            events::fire(vm, Target::Node(node), event_type, true, false);
        }
        events::checkpoint(vm);
    }

    // 要素をクリックしたことにする（k-button）
    pub fn fire_click(&mut self, node: NodeId) {
        let vm = &mut *self.vm;
        vm.note_stack();
        if web::page(vm).doc.is_alive(node) {
            let init = MouseInit { detail: 1, ..MouseInit::default() };
            events::fire_mouse(vm, Target::Node(node), "click", &init);
        }
        events::checkpoint(vm);
    }

    // フォーカスを移す（None は body）
    pub fn set_focus(&mut self, node: Option<NodeId>) {
        web::Page::set_focus(&mut self.vm, node);
    }

    // 入力欄の値を書き換えた（input と change を出す）
    pub fn edited(&mut self, node: NodeId, text: &str) {
        web::host::edited(&mut self.vm, node, text);
    }

    // select の選択肢を選んだ
    pub fn choose(&mut self, option: NodeId) {
        web::host::choose(&mut self.vm, option);
    }

    // 入力欄の値を書き換える前（beforeinput）。キャンセルされたら false
    pub fn before_input(&mut self, node: NodeId, data: Option<&str>, kind: &str) -> bool {
        web::host::before_input(&mut self.vm, node, data, kind)
    }

    // 入力欄に打った（値は先に文書に入れておく）
    pub fn typed(&mut self, node: NodeId, data: Option<&str>, kind: &str, selection: (u32, u32, bool)) {
        web::host::typed(&mut self.vm, node, data, kind, selection);
    }

    // 入力欄のカーソルと選択（UTF-16 の始まり, 終わり, 後ろ向きか）
    pub fn field_selection(&self, node: NodeId) -> (u32, u32, bool) {
        web::host::field_selection(&self.vm, node)
    }

    // 入力欄のカーソルと選択が動いた
    pub fn selected(&mut self, node: NodeId, start: u32, end: u32, backward: bool) {
        web::host::selected(&mut self.vm, node, start, end, backward);
    }

    // ウィンドウが前面になった・外れた（focus・blur）
    pub fn window_focus(&mut self, focused: bool) {
        let vm = &mut *self.vm;
        vm.note_stack();
        events::fire_focus(vm, Target::Window, if focused { "focus" } else { "blur" }, None);
        events::checkpoint(vm);
    }

    // ウィンドウの大きさが変わった（resize）
    pub fn resized(&mut self) {
        let vm = &mut *self.vm;
        vm.note_stack();
        events::fire(vm, Target::Window, "resize", false, false);
        events::checkpoint(vm);
    }

    // 閉じるか、ページに聞く（beforeunload）。キャンセルされたら false
    pub fn before_unload(&mut self) -> bool {
        let vm = &mut *self.vm;
        vm.note_stack();
        let ok = crate::modal::quietly(|| events::fire(vm, Target::Window, "beforeunload", false, true));
        events::checkpoint(vm);
        ok
    }

    // 入力欄で Enter を押した（フォームを送る）
    pub fn submit(&mut self, node: NodeId) {
        web::host::submit(&mut self.vm, node);
    }

    // 計測の結果（ファイルに書く用）
    pub fn report(&self) -> String {
        let (used, total) = kingy::memory();
        let (heap_used, heap_grown) = kingy::heap_usage();
        format!(
            "js heap {} MB  memory {}/{} MB  app heap {}/{} MB  load {} ms  frames {}  js live {}/{} MB  discarded {} MB  {}\n",
            self.stats.heap >> 20,
            used >> 20,
            total >> 20,
            heap_used >> 20,
            heap_grown >> 20,
            self.stats.loaded_ms.map_or(-1, |ms| ms as i64),
            self.stats.frames,
            self.vm.heap.live_after_gc >> 20,
            self.vm.heap.used() >> 20,
            self.vm.discarded_bytes() >> 20,
            self.screen.try_borrow().map(|screen| screen.memory_report()).unwrap_or_default(),
        )
    }
}

// 音の機器とその手前で待っている標本の数。機器がなければ None
fn queued(pcm: &[i16]) -> Option<usize> {
    kingy::audio_queued().map(|bytes| bytes / 4 + pcm.len() / 2)
}

fn deliver(output: web::media::Output, audible: bool, screen: &RefCell<Screen>, pcm: &mut Vec<i16>) {
    if output.stop_audio {
        kingy::audio_stop();
        pcm.clear();
    }
    if audible {
        pcm.extend_from_slice(&output.pcm);
    }
    if let Some(frame) = output.frame
        && let Ok(mut screen) = screen.try_borrow_mut()
    {
        screen.set_frame(output.node, frame);
    }
}

// 書けるだけ書いて、残りは次に回す
fn feed_audio(pcm: &mut Vec<i16>) {
    if pcm.is_empty() {
        return;
    }
    let bytes = unsafe { core::slice::from_raw_parts(pcm.as_ptr() as *const u8, pcm.len() * 2) };
    match kingy::audio_write(&bytes[..bytes.len() & !3]) {
        Some(written) => {
            pcm.drain(..(written / 2).min(pcm.len()));
        }
        None => pcm.clear(),
    }
}

// スクリプトの途中で、音とフレームだけを進める
pub(crate) fn play_on(page: &mut web::Page, screen: &RefCell<Screen>, pcm: &RefCell<Vec<i16>>, now: f64) {
    let Ok(mut pcm) = pcm.try_borrow_mut() else { return };
    let queued = queued(&pcm);
    for output in web::media::advance(page, now as u64, queued) {
        deliver(output, queued.is_some(), screen, &mut pcm);
    }
    feed_audio(&mut pcm);
}

impl Drop for Live {
    fn drop(&mut self) {
        crate::pulse::forget(self.vm.page_ptr());
        if !self.pcm.borrow().is_empty() || web::media::active(&self.vm) {
            kingy::audio_stop();
        }
        crate::socket::leave(&self.vm);
        passkey::leave(owner(&self.shared));
        web::Page::flush_storage(&mut self.vm);
        self.flush_console();
    }
}
