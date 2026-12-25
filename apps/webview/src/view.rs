// アプリの文書を画面いっぱいに出して動かす。文書の中の <k-webview> には、Web のページを出して動かす。
// ページは子のタスク（page::run）で動かす。子を作れなければ（apprun など）、同じプロセスで動かす
use crate::api::{self, Find, WebviewOp};
use crate::frame::{Frame, Viewport, inside, union};
use crate::guard::{self, Visiting};
use crate::live::HEAP_LIMIT;
use crate::modal;
use crate::net::{self, Url};
use crate::page::{self, LAUNCH_MAX, Page, State, message};
use crate::wire::Joiner;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::collections::VecDeque;
use alloc::vec;
use alloc::vec::Vec;
use engine::{NodeId, NodeKind, names};
use kingy::ui::Key;
use kingy::{PointerKind, Received, Surface};
use ui::Point;

const POPUP_APP: &str = "webtraveler"; // ページに頼まれたものを開くアプリ
const MEMORY_MIN: u64 = 64 << 20; // 新しいウィンドウを開くのに要る空き（byte）
const WINDOWS: usize = 4; // ページが開けるのは、このウィンドウの数まで（カーネルの子のタスクの数に合わせる）

// 子のタスクで動いているページ
struct Remote {
    child: Option<u64>,    // None = 落ちた
    placed: Vec<[u32; 4]>, // 最後に伝えた場所と、手前に出すもの
    size: (i32, i32, u32), // 最後に伝えた大きさと倍率
    state: State,          // 子から届いた状態
    history: String,
    joiner: Joiner,
}

enum Kind {
    Local(Page),
    Remote(Remote),
}

// <k-webview> 1 つ
struct Embed {
    node: NodeId,
    src: Option<String>, // 最後に見た src 属性
    rect: [i32; 4],      // アプリの画面の中（画素）
    covers: Vec<[i32; 4]>, // アプリの文書のうち、このページより手前に出るもの（画素）
    told: State,         // 属性に書いた状態
    kind: Kind,
}

pub struct View {
    surface: Surface,
    size: (u64, u64), // surface を借りたときの画面の大きさ（論理）
    outer: Option<(u64, u64)>,
    app: Frame,
    pages: Vec<Embed>,
    asked: Option<Visiting>,     // ほかのウィンドウのページに頼まれて起動したときの、最初の行き先
    focus: Option<usize>,        // キーを渡すページ（None ならアプリ）
    app_focus: Option<NodeId>,   // 最後に見た、アプリの文書のフォーカス
    hover: Option<usize>,        // ポインタの下のページ（同じプロセスのもの）
    held: Option<Option<usize>>, // ボタンを押した所（離すまでそこへ渡す）
    buf: Vec<u8>,                // 子からの知らせを受け取る所
    focused: bool,               // 最後に見た、ウィンドウが前面かどうか
    overlays: (Vec<[u32; 4]>, u8), // 最後にカーネルに渡した、最前面の矩形と透かすもの
    headless: Option<Headless>,    // 画面に出さずに動かしている（kingy.preview）
}

// 画面に出さずに動かすときの、描く場所と入力。surface は pixels を指す
pub struct Headless {
    pixels: Vec<u32>,
    keys: VecDeque<u8>,     // スキャンコード
    pointers: VecDeque<u64>, // ポインタのイベント（POLL_POINTER と同じ形）
}

fn send(child: u64, kind: u8, body: &[u8]) -> bool {
    let mut data = Vec::with_capacity(1 + body.len());
    data.push(kind);
    data.extend_from_slice(body);
    kingy::send(child, &data)
}

impl Remote {
    fn spawn() -> Option<Remote> {
        let child = kingy::spawn_child("")?;
        Some(Remote { child: Some(child), placed: Vec::new(), size: (0, 0, 0), state: State::default(), history: String::from("[]"), joiner: Joiner::default() })
    }

    fn send(&self, kind: u8, body: &[u8]) {
        if let Some(child) = self.child {
            send(child, kind, body);
        }
    }

    // 落ちていたら起こし直す
    fn revive(&mut self) {
        if self.child.is_none() {
            if let Some(fresh) = Remote::spawn() {
                *self = Remote { state: core::mem::take(&mut self.state), ..fresh };
            }
        }
    }

    fn op(&mut self, op: WebviewOp) {
        match op {
            WebviewOp::Navigate(text) => {
                let target = net::parse(&self.state.url).and_then(|base| net::join(&base, &text)).map_or(text, |url| String::from(url.as_str()));
                self.revive();
                self.send(message::NAVIGATE, target.as_bytes());
            }
            WebviewOp::Back => self.send(message::BACK, &[]),
            WebviewOp::Forward => self.send(message::FORWARD, &[]),
            WebviewOp::Reload if self.child.is_none() => {
                let body = format!("{}\0{}", self.state.limit, self.state.url);
                self.revive();
                self.send(message::REOPEN, body.as_bytes());
            }
            WebviewOp::Reload => self.send(message::RELOAD, &[]),
            WebviewOp::Stop => self.send(message::STOP, &[]),
            WebviewOp::CancelDownload => self.send(message::CANCEL_DOWNLOAD, &[]),
            WebviewOp::ClearData(url) => {
                let crashed = self.child.is_none();
                let body = format!("{}\0{}", self.state.limit, self.state.url);
                self.revive();
                self.send(message::CLEAR_DATA, url.as_bytes());
                if crashed {
                    self.send(message::REOPEN, body.as_bytes());
                }
            }
            WebviewOp::Edit(command) => self.send(message::EDIT, command.as_bytes()),
            WebviewOp::Find(to, text) => self.send(
                match to {
                    Find::Here => message::FIND,
                    Find::Next => message::FIND_NEXT,
                    Find::Previous => message::FIND_PREVIOUS,
                },
                text.as_bytes(),
            ),
        }
    }
}

impl Embed {
    fn local(&mut self) -> Option<&mut Page> {
        match &mut self.kind {
            Kind::Local(page) => Some(page),
            Kind::Remote(_) => None,
        }
    }

    fn state(&self) -> State {
        match &self.kind {
            Kind::Local(page) => page.state(),
            Kind::Remote(remote) => remote.state.clone(),
        }
    }

    fn history(&self) -> String {
        match &self.kind {
            Kind::Local(page) => page.history_json(),
            Kind::Remote(remote) => remote.history.clone(),
        }
    }

    fn op(&mut self, op: WebviewOp) {
        match &mut self.kind {
            Kind::Local(page) => page.op(op),
            Kind::Remote(remote) => remote.op(op),
        }
    }

    fn navigate(&mut self, to: Visiting) {
        match &mut self.kind {
            Kind::Local(page) => page.open_here(to),
            Kind::Remote(remote) => {
                remote.revive();
                match to.encode(usize::MAX) {
                    Some(text) => remote.send(message::VISIT, text.as_bytes()),
                    None => remote.send(message::NAVIGATE, to.url.as_str().as_bytes()),
                }
            }
        }
    }

    // 子に場所と大きさを伝える
    fn place(&mut self, scale: u32) {
        let Kind::Remote(remote) = &mut self.kind else { return };
        let Some(child) = remote.child else { return };
        let rect = self.rect;
        let size = (rect[2], rect[3], scale);
        if size != remote.size && rect[2] > 0 && rect[3] > 0 {
            remote.size = size;
            send(child, message::SIZE, format!("{} {} {}", rect[2], rect[3], scale).as_bytes());
        }
        let clip = |r: [i32; 4]| -> Option<[u32; 4]> {
            let (x0, y0) = (r[0].max(rect[0]).max(0), r[1].max(rect[1]).max(0));
            let (x1, y1) = ((r[0] + r[2]).min(rect[0] + rect[2]), (r[1] + r[3]).min(rect[1] + rect[3]));
            (x1 > x0 && y1 > y0).then_some([x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32])
        };
        let mut placed: Vec<[u32; 4]> = Vec::new();
        if let Some(area) = clip(rect) {
            placed.push(area);
            placed.extend(self.covers.iter().filter_map(|&c| clip(c)).take(modal::MAX_COVERS));
        }
        if placed != remote.placed {
            modal::place_child(child, placed.clone());
            remote.placed = placed;
        }
    }
}

impl Drop for View {
    fn drop(&mut self) {
        modal::set_place(modal::Place::None);
    }
}

impl View {
    // path は USB メモリの中の HTML ファイル（net::mount したパッケージの中身も）。strings/ は同じフォルダから読む
    pub fn open(path: &str) -> Result<View, String> {
        let surface = kingy::surface().ok_or("no surface")?;
        View::start(path, surface, None)
    }

    // 画面に出さずに開く。大きさは画素（倍率 100%）。入力は keys・pointer で渡す
    pub fn open_headless(path: &str, width: usize, height: usize) -> Result<View, String> {
        let mut pixels = vec![0xFFFFFF; width * height];
        let surface = Surface::memory(&mut pixels, width, height, 100);
        View::start(path, surface, Some(Headless { pixels, keys: VecDeque::new(), pointers: VecDeque::new() }))
    }

    fn start(path: &str, surface: Surface, headless: Option<Headless>) -> Result<View, String> {
        let url = net::local_url(path).ok_or_else(|| format!("cannot open {path}"))?;
        let path = path.trim().trim_start_matches('/');
        let base = String::from(&path[..path.rfind('/').map_or(0, |i| i + 1)]);
        let rect = [0, 0, surface.width as i32, surface.height as i32];
        let app = Frame::new(url.clone(), rect, surface.scale as u32, Some(base));
        let logical = (surface.width as u64 * 100 / surface.scale as u64, surface.height as u64 * 100 / surface.scale as u64);
        let mut view = View {
            size: if headless.is_some() { logical } else { kingy::screen_size() },
            outer: if headless.is_some() { None } else { kingy::window_size() },
            surface,
            app,
            pages: Vec::new(),
            asked: kingy::argument().and_then(Visiting::decode).filter(|_| headless.is_none()),
            focus: None,
            app_focus: None,
            hover: None,
            held: None,
            buf: vec![0; 64 << 10],
            focused: headless.is_some() || kingy::focused(),
            overlays: (Vec::new(), 0),
            headless,
        };
        modal::set_place(match view.headless.as_mut() {
            Some(h) => modal::Place::Memory(h.pixels.as_mut_ptr(), view.surface.width, view.surface.height),
            None => modal::Place::Window,
        });
        view.load(url)?;
        Ok(view)
    }

    fn viewport(&self) -> Viewport {
        Viewport { screen: (self.surface.width as u64, self.surface.height as u64), outer: self.outer }
    }

    fn load(&mut self, url: Url) -> Result<(), String> {
        let response = net::fetch(url, |_| {})?;
        self.pages.clear();
        api::clear_overlays();
        (self.focus, self.hover, self.held) = (None, None, None);
        let view = self.viewport();
        self.app.show(response.url, &[], &response.body, HEAP_LIMIT, &view)
    }

    // ウィンドウの大きさが変わっていたら、新しい大きさで並べ直す
    fn resize(&mut self) {
        if self.headless.is_some() {
            return;
        }
        let size = kingy::screen_size();
        if size == self.size {
            return;
        }
        let Some(surface) = kingy::surface() else { return };
        self.size = size;
        self.outer = kingy::window_size();
        self.surface = surface;
        let view = self.viewport();
        let rect = [0, 0, self.surface.width as i32, self.surface.height as i32];
        self.app.place(rect, self.surface.scale as u32, &view);
        for embed in &mut self.pages {
            if let Some(page) = embed.local() {
                page.frame.invalidate();
            }
        }
    }

    // JS・画像の読み込みを進め、変わっていれば描く。入力がない間、繰り返し呼ぶ
    pub fn tick(&mut self) {
        self.resize();
        let focused = self.headless.is_some() || kingy::focused();
        if focused != self.focused {
            self.focused = focused;
            if let Some(live) = self.app.live.as_mut() {
                live.window_focus(focused);
            }
            self.tell_page(focused);
        }
        let view = self.viewport();
        if let Some(requests) = self.app.tick(&view) {
            let ratio = self.app.ratio();
            if let Some((width, height)) = requests.resize_to.filter(|_| self.headless.is_none()) {
                let logical = |v: f64| (v.max(0.0) * ratio * 100.0 / self.surface.scale as f64) as u64;
                self.outer = kingy::resize_window(logical(width), logical(height)).or(self.outer);
            }
            let target = match requests.navigate {
                Some((target, _)) => Url::parse(&target, None).ok(),
                None if requests.reload => Some(self.app.url.clone()),
                None => None,
            };
            if let Some(url) = target {
                let _ = self.load(url);
                return;
            }
        }
        crate::audio::pump();
        self.app.edits(api::take_edits());
        self.app.dialogs(api::take_dialogs());
        self.find_pages();
        for (node, op) in api::take_webview_ops() {
            if let Some(embed) = self.pages.iter_mut().find(|embed| embed.node == node) {
                embed.op(op);
            }
        }
        self.sync_focus();
        for i in 0..self.pages.len() {
            self.receive(i);
            let Some(page) = self.pages[i].local() else {
                self.tell(i);
                continue;
            };
            // 待たずに進める。届くまでは前のページを動かし続ける
            if page.loading_document() {
                page.step(&view);
            }
            page.pump_download();
            if let Some(requests) = page.frame.tick(&view) {
                page.requests(requests);
            }
            page.follow();
            for popup in core::mem::take(&mut page.popups) {
                self.popup(i, &popup);
            }
            self.tell(i);
        }
        if modal::take_shown() {
            self.app.invalidate();
            for page in self.pages.iter_mut().filter_map(Embed::local) {
                page.frame.invalidate();
            }
            self.overlays = (Vec::new(), u8::MAX); // 伝え直す
        }
        let pages_draw = self.pages.iter_mut().any(|embed| embed.local().is_some_and(|page| page.frame.needs_draw()));
        if self.app.needs_draw() || pages_draw {
            self.sync_overlays(true);
            self.draw();
        }
        self.sync_overlays(false);
    }

    // 次に tick が要るまでの時間（ms）
    fn rest(&mut self) -> f64 {
        let pumps = [crate::audio::rest(), crate::ai::rest(), crate::update::rest(), crate::unpack::rest()];
        let pages = self.pages.iter_mut().filter_map(Embed::local).map(|page| page.rest());
        pages.chain(pumps).fold(self.app.rest(), f64::min)
    }

    // ダイアログと kingy.overlay の矩形をカーネルに伝える。画面に出した後で呼ぶ。
    // early なら描く前で、新しく透かす矩形があるときだけ伝える（カーネルが、まだ描いていない後ろの絵を写せるように）
    fn sync_overlays(&mut self, early: bool) {
        if self.headless.is_some() {
            return;
        }
        let ratio = self.app.ratio();
        let pixels = |v: f64| (v * ratio).max(0.0) as u32;
        let list = &api::overlays()[..api::overlays().len().min(7)]; // 8 つのうち 1 つはダイアログの分
        let mut areas: Vec<[u32; 4]> = list
            .iter()
            .map(|&([x, y, w, h], _)| [pixels(x), pixels(y), pixels(x + w) - pixels(x), pixels(y + h) - pixels(y)])
            .collect();
        let glass = list.iter().enumerate().fold(0u8, |bits, (i, &(_, glass))| bits | (glass as u8) << i);
        let fresh = |i: usize| glass >> i & 1 != 0 && !(0..self.overlays.0.len()).any(|j| self.overlays.1 >> j & 1 != 0 && self.overlays.0[j] == areas[i]);
        if early && !(0..areas.len()).any(fresh) {
            return;
        }
        if let Some(rect) = self.app.dialog_rect() {
            areas.push(rect.map(|v| v.max(0) as u32));
        }
        if (&areas, glass) != (&self.overlays.0, self.overlays.1) {
            kingy::set_overlays(&areas, glass);
            self.overlays = (areas, glass);
        }
    }

    // 子のタスクからの知らせを受け取る
    fn receive(&mut self, index: usize) {
        loop {
            let Kind::Remote(remote) = &mut self.pages[index].kind else { return };
            let Some(child) = remote.child else { return };
            match kingy::receive(child, &mut self.buf) {
                None => return,
                Some(Received::Gone) => {
                    remote.child = None;
                    modal::remove_child(child);
                    remote.placed.clear();
                    remote.size = (0, 0, 0);
                    remote.state.loading = false;
                    self.app.stirred = true;
                    let node = self.pages[index].node;
                    if self.focus == Some(index) {
                        self.focus = None;
                    }
                    self.app.invalidate();
                    if let Some(live) = self.app.live.as_mut() {
                        live.fire(node, "crash");
                    }
                    return;
                }
                Some(Received::Message(n)) => {
                    self.app.stirred = true;
                    let Some((kind, body)) = remote.joiner.push(&self.buf[..n.min(self.buf.len())]) else { continue };
                    let body = &body[..];
                    match kind {
                        message::STATE => {
                            if let Some(state) = State::decode(body) {
                                remote.state = state;
                            }
                        }
                        message::HISTORY => remote.history = String::from_utf8_lossy(body).into_owned(),
                        message::KEY => {
                            if let Some((key, mods, numpad)) = page::decode_key(body) {
                                self.app.key(key, mods, numpad);
                            }
                        }
                        message::PRESSED => self.set_focus(Some(index)),
                        message::POPUP => self.popup(index, &String::from_utf8_lossy(body)),
                        _ => {}
                    }
                }
            }
        }
    }

    // ページに頼まれたものを、新しいウィンドウで開く。利用者が使っているページの頼みだけを受ける。開けなければ、同じ場所に出す
    fn popup(&mut self, index: usize, text: &str) {
        if self.focus != Some(index) {
            return;
        }
        // 子のタスクの文字は、読めた分だけを書き直して渡す
        let Some(to) = Visiting::decode(text) else { return };
        let Some(text) = to.encode(LAUNCH_MAX) else { return };
        if self.headless.is_some() || !self.launch(&text) {
            self.pages[index].navigate(to);
        }
    }

    // 新しいウィンドウを開く。開けなければ false。足りないと分かっていれば、起動の失敗を画面に出さないように、頼む前にやめる
    fn launch(&self, text: &str) -> bool {
        let (used, all) = kingy::memory();
        let mut tasks = [kingy::Process::EMPTY; 16];
        let tasks = kingy::processes(&mut tasks);
        let windows = tasks.iter().filter(|task| task.name() == POPUP_APP && !task.service && task.caller.is_none()).count();
        all.saturating_sub(used) >= MEMORY_MIN && tasks.len() < 16 && windows < WINDOWS && kingy::launch(POPUP_APP, text).is_ok()
    }

    // アプリの文書のフォーカスが <k-webview> に移ったら、キーをそのページに渡す
    fn sync_focus(&mut self) {
        let now = self.app.focused();
        if now == self.app_focus {
            return;
        }
        self.app_focus = now;
        let target = now.and_then(|node| self.pages.iter().position(|embed| embed.node == node));
        if target.is_some() || self.focus.is_some_and(|i| Some(self.pages[i].node) != now) {
            self.set_focus(target);
        }
    }

    // アプリの文書の <k-webview> を探して、ページの場所を合わせる
    fn find_pages(&mut self) {
        let scale = self.surface.scale as u32;
        let view = self.viewport();
        let found: Vec<(NodeId, Option<[i32; 4]>, Option<String>, Vec<[i32; 4]>)> = {
            let screen = self.app.screen.borrow();
            let Some(doc) = screen.doc() else { return };
            let scroll = self.app.scroll as i32;
            let layers = screen.layers();
            doc.descendants(doc.root())
                .filter(|&n| doc.kind(n) == NodeKind::Element && doc.atoms().name(doc.tag(n)) == "k-webview")
                .map(|n| {
                    let rect = screen.rect(n).map(|r| [r.x, r.y - scroll, r.w, r.h]).filter(|r| r[2] > 0 && r[3] > 0);
                    let src = doc.attr(n, names::SRC).map(String::from);
                    // 祖先でない、z-index が正の要素は手前に出る
                    let ancestor = |root: NodeId| core::iter::successors(doc.parent(n), |&a| doc.parent(a)).any(|a| a == root);
                    let covers = layers
                        .iter()
                        .filter(|(root, ..)| !ancestor(*root))
                        .flat_map(|(_, _, rects)| rects.iter().map(|r| [r.x, r.y - scroll, r.w, r.h]))
                        .collect();
                    (n, rect, src, covers)
                })
                .collect()
        };
        // なくなったものを捨てる（子のタスクは終わらせる）
        let before = self.pages.len();
        let focused = self.focus.map(|i| self.pages[i].node);
        for embed in self.pages.iter().filter(|embed| !found.iter().any(|(n, ..)| *n == embed.node)) {
            if let Kind::Remote(Remote { child: Some(child), .. }) = embed.kind {
                kingy::kill(child as u8);
                modal::remove_child(child);
            }
        }
        self.pages.retain(|embed| found.iter().any(|(n, ..)| *n == embed.node));
        if self.pages.len() != before {
            self.focus = focused.and_then(|node| self.pages.iter().position(|embed| embed.node == node));
            (self.hover, self.held) = (None, None);
            self.app.invalidate();
        }
        for (node, rect, src, covers) in found {
            let index = match self.pages.iter().position(|embed| embed.node == node) {
                Some(index) => index,
                None => {
                    let kind = match Remote::spawn().filter(|_| self.headless.is_none()) {
                        Some(remote) => Kind::Remote(remote),
                        None => Kind::Local(Page::new(scale)),
                    };
                    self.pages.push(Embed { node, src: None, rect: [0, 0, 0, 0], covers: Vec::new(), told: State::default(), kind });
                    self.pages.len() - 1
                }
            };
            let embed = &mut self.pages[index];
            let rect = rect.unwrap_or([0, 0, 0, 0]);
            let moved = covers != embed.covers || rect != embed.rect;
            (embed.covers, embed.rect) = (covers, rect);
            if let Kind::Local(page) = &mut embed.kind {
                if moved {
                    page.frame.invalidate();
                }
                page.frame.place(rect, scale, &view);
            }
            embed.place(scale);
            if src != embed.src {
                embed.src = src.clone();
                if let Some(url) = src.as_deref().filter(|s| !s.is_empty()).and_then(net::parse) {
                    // 頼まれて起動したなら、URL が書き直されていても、利用者が開いたことにはしない
                    embed.navigate(match self.asked.take() {
                        Some(asked) => Visiting { url, ..asked },
                        None => Visiting::user(url),
                    });
                }
            }
        }
    }

    // ページの状態を <k-webview> の属性に書き、変わったことを知らせる
    fn tell(&mut self, index: usize) {
        let page = &mut self.pages[index];
        api::set_history(page.node, Some(page.history()));
        let state = page.state();
        if state == page.told {
            return;
        }
        let node = page.node;
        let link_changed = state.link != page.told.link;
        let changed = State { link: String::new(), ..state.clone() } != State { link: String::new(), ..page.told.clone() };
        page.told = state.clone();
        self.app.stirred = true;
        let progress = state.progress.to_string();
        let downloading = !state.download.is_empty();
        let (downloaded, size, rate) = (state.downloaded.to_string(), state.download_size.to_string(), state.download_rate.to_string());
        let site = net::parse(&state.url).and_then(|url| url.host().map(|host| String::from(guard::site(host))));
        let attrs: [(&str, Option<&str>); 16] = [
            ("url", Some(&state.url)),
            ("site", site.as_deref()),
            ("pagetitle", Some(&state.title)),
            ("loading", state.loading.then_some("")),
            ("progress", Some(&progress)),
            ("cangoback", state.back.then_some("")),
            ("cangoforward", state.forward.then_some("")),
            ("secure", Some(state.secure.as_str())),
            ("link", (!state.link.is_empty()).then_some(state.link.as_str())),
            ("download", downloading.then_some(state.download.as_str())),
            ("canfind", state.findable.then_some("")),
            ("blocked", state.blocked.then_some("")),
            ("found", Some(state.found.as_str()).filter(|found| !found.is_empty())),
            ("downloaded", downloading.then_some(downloaded.as_str())),
            ("downloadsize", downloading.then_some(size.as_str())),
            ("downloadrate", downloading.then_some(rate.as_str())),
        ];
        self.app.screen.borrow_mut().edit(node, |doc| {
            for (name, value) in attrs {
                let atom = doc.atom(name);
                match value {
                    Some(value) if doc.attr(node, atom) != Some(value) => doc.set_attr(node, atom, value),
                    None if doc.attr(node, atom).is_some() => {
                        doc.remove_attr(node, atom);
                    }
                    _ => {}
                }
            }
        });
        if let Some(live) = self.app.live.as_mut() {
            if changed {
                live.fire(node, "change");
            }
            if link_changed {
                live.fire(node, "linkhover");
            }
        }
    }

    fn draw(&mut self) {
        let (width, height, stride) = (self.surface.width, self.surface.height, self.surface.stride);
        let pixels = self.surface.pixels();
        let mut shown = self.app.draw_doc(pixels, stride);
        let lidded = self.app.popped();
        for embed in &mut self.pages {
            let covers = embed.covers.clone();
            let Some(page) = embed.local() else { continue };
            // アプリの文書が描き直した所は、ページも描き直す
            if let Some(rect) = shown {
                page.frame.repaint(pixels, rect);
            }
            if page.frame.rect[2] <= 0 || page.frame.rect[3] <= 0 {
                continue;
            }
            page.frame.lidded = !covers.is_empty() || lidded;
            let drawn = page.frame.draw(pixels, width, height, stride);
            let touched = union(drawn, shown.and_then(|rect| intersect(rect, page.frame.rect)));
            // 手前に出るアプリの文書を描き戻す
            if let Some(touched) = touched {
                for &cover in &covers {
                    if let Some(rect) = intersect(cover, touched) {
                        self.app.repaint(pixels, rect);
                    }
                }
            }
            shown = union(shown, drawn);
        }
        // 部品の下を描き直した所は、ページも描き直す（部品が変わった所をまとめて描き直すので、ページにかかることがある）
        let covers: Vec<[i32; 4]> = self.pages.iter().filter(|embed| matches!(embed.kind, Kind::Local(_))).flat_map(|embed| embed.covers.iter().copied()).collect();
        let pages = &mut self.pages;
        let kit = self.app.draw_kit_over(&covers, pixels, width, height, stride, |pixels, rect| {
            for page in pages.iter_mut().filter_map(Embed::local) {
                page.frame.repaint(pixels, rect);
            }
        });
        shown = union(shown, kit);
        if let Some([x, y, w, h]) = shown {
            let (x0, y0) = (x.max(0), y.max(0));
            let (x1, y1) = ((x + w).min(width as i32), (y + h).min(height as i32));
            if x1 > x0 && y1 > y0 {
                self.surface.present(x0 as usize, y0 as usize, (x1 - x0) as usize, (y1 - y0) as usize);
            }
        }
    }

    // 画面の at にあるページ（手前にアプリの文書が出ていなければ）
    fn page_at(&self, at: Point) -> Option<usize> {
        self.pages.iter().position(|embed| matches!(embed.kind, Kind::Local(_)) && inside(embed.rect, at) && !embed.covers.iter().any(|&cover| inside(cover, at)))
    }

    fn mods(&self) -> (bool, bool) {
        (modal::keyboard().shift_pressed(), modal::keyboard().ctrl_pressed())
    }

    // たまっているキーとマウスの入力を渡す
    pub fn input(&mut self) {
        while let Some(code) = self.headless.as_mut().map_or_else(kingy::get_key_code, |h| h.keys.pop_front()) {
            if let Some(key) = modal::keyboard().process(code) {
                self.key(key);
            }
        }
        let mut moved = None;
        while let Some(event) = self.headless.as_mut().map_or_else(modal::pointer_event, |h| modal::late_pointer().or_else(|| h.pointers.pop_front())) {
            let scale = self.surface.scale as i64;
            let px = |v: i64| (v * scale / 100) as i32;
            if let Some(scroll) = kingy::scroll_event(event) {
                if let Some((at, buttons)) = moved.take() {
                    self.pointer_move(Some(at), buttons);
                }
                let (at, mods) = (Point { x: px(scroll.x), y: px(scroll.y) }, self.mods());
                let target = self.page_at(at);
                self.frame(target).scroll_fine(at, (scroll.dx, scroll.dy), mods);
                continue;
            }
            let Some(pointer) = kingy::pointer_event(event) else { break };
            let at = Point { x: px(pointer.x), y: px(pointer.y) };
            let buttons = i32::from(pointer.left) | i32::from(pointer.right) << 1;
            if pointer.kind == PointerKind::Move {
                moved = Some((at, buttons)); // 続けて届いた動きは、最後のものだけ伝える
                continue;
            }
            if let Some((at, buttons)) = moved.take() {
                self.pointer_move(Some(at), buttons);
            }
            self.pointer(pointer.kind, at);
        }
        if let Some((at, buttons)) = moved {
            self.pointer_move(Some(at), buttons);
        }
    }

    fn frame(&mut self, target: Option<usize>) -> &mut Frame {
        match target.and_then(|i| match &mut self.pages[i].kind {
            Kind::Local(page) => Some(page),
            Kind::Remote(_) => None,
        }) {
            Some(page) => &mut page.frame,
            None => &mut self.app,
        }
    }

    fn pointer_move(&mut self, at: Option<Point>, buttons: i32) {
        let target = match (self.held, at) {
            (Some(held), _) => held,
            (None, Some(at)) => self.page_at(at),
            (None, None) => None,
        };
        if at.is_none() || target != self.hover {
            // 前にいた所からは出たことにする
            let before = self.hover;
            self.frame(before).pointer_move(None, 0);
        }
        self.hover = target;
        if at.is_some() {
            self.frame(target).pointer_move(at, buttons);
        }
    }

    fn pointer(&mut self, kind: PointerKind, at: Point) {
        let mods = self.mods();
        match kind {
            PointerKind::Down(_) => {
                let target = self.held.unwrap_or_else(|| self.page_at(at));
                self.held = Some(target);
                self.set_focus(target);
                self.frame(target).pointer(kind, at, mods);
            }
            PointerKind::Up(_) => {
                let target = self.held.unwrap_or_else(|| self.page_at(at));
                self.frame(target).pointer(kind, at, mods);
                if !self.frame(target).holding() {
                    self.held = None;
                }
            }
            PointerKind::Wheel(_) => {
                let target = self.page_at(at);
                self.frame(target).pointer(kind, at, mods);
            }
            PointerKind::Leave => self.pointer_move(None, 0),
            PointerKind::Move => {}
        }
    }

    // キーを渡すページに、キーを受けるようになったか、受けなくなったかを伝える
    fn tell_page(&mut self, on: bool) {
        let Some(i) = self.focus else { return };
        match &mut self.pages[i].kind {
            Kind::Local(page) if on => page.frame.refocus(),
            Kind::Local(page) => page.frame.blur(),
            Kind::Remote(remote) => remote.send(if on { message::FOCUS } else { message::BLUR }, &[]),
        }
    }

    // キーを渡す先を決める。ページなら、アプリの文書ではその <k-webview> にフォーカスを置く
    fn set_focus(&mut self, target: Option<usize>) {
        if target == self.focus {
            return;
        }
        self.tell_page(false);
        self.focus = target;
        let child = target.and_then(|i| match &self.pages[i].kind {
            Kind::Remote(remote) => remote.child,
            Kind::Local(_) => None,
        });
        if self.headless.is_none() {
            modal::focus_child(child.unwrap_or(0));
        }
        if let Some(i) = target {
            self.tell_page(self.focused);
            let node = self.pages[i].node;
            self.app.focus_node(Some(node));
            self.app_focus = Some(node);
        }
    }

    fn key(&mut self, key: Key) {
        let mods = (modal::keyboard().shift_pressed(), modal::keyboard().ctrl_pressed(), modal::keyboard().alt_pressed());
        let numpad = modal::keyboard().numpad();
        if let Some(page) = self.focus.and_then(|i| self.pages[i].local()) {
            if !page::reserved(key, mods) && page.frame.key(key, mods, numpad) {
                return;
            }
        }
        self.app.key(key, mods, numpad);
        // キーで頼まれた編集は、次のキーより先にする
        self.app.edits(api::take_edits());
    }

    // 画面に出さずに動かしているときの入力。次の input で渡す
    pub fn feed_keys(&mut self, codes: &[u8]) {
        if let Some(h) = self.headless.as_mut() {
            h.keys.extend(codes);
        }
    }

    pub fn feed_pointer(&mut self, event: u64) {
        if let Some(h) = self.headless.as_mut() {
            h.pointers.push_back(event);
        }
    }

    // 画面に出さずに動かしているときの絵（幅・高さ・0x00RRGGBB の画素）
    pub fn pixels(&self) -> Option<(usize, usize, &[u32])> {
        self.headless.as_ref().map(|h| (self.surface.width, self.surface.height, &h.pixels[..]))
    }

    // アプリのページでスクリプトを動かす（test.rs）
    pub fn evaluate(&mut self, script: &str) -> Result<String, String> {
        self.app.live.as_mut().ok_or_else(|| String::from("the page is not running"))?.evaluate(script)
    }

    // アプリの console に出た文（エラーも含む）
    pub fn console(&self) -> String {
        self.app.live.as_ref().map_or_else(String::new, crate::live::Live::console_text)
    }

    // 閉じられるまで動かす
    pub fn run(mut self) -> ! {
        loop {
            if modal::close_requested() && self.app.live.as_mut().is_none_or(crate::live::Live::before_unload) {
                drop(self);
                kingy::exit(0);
            }
            self.input();
            self.tick();
            crate::live::sleep(self.rest());
        }
    }
}

pub(crate) fn intersect(a: [i32; 4], b: [i32; 4]) -> Option<[i32; 4]> {
    let (x0, y0) = (a[0].max(b[0]), a[1].max(b[1]));
    let (x1, y1) = ((a[0] + a[2]).min(b[0] + b[2]), (a[1] + a[3]).min(b[1] + b[3]));
    (x1 > x0 && y1 > y0).then_some([x0, y0, x1 - x0, y1 - y0])
}
