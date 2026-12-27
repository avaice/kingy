// iframe。中の文書を子の Frame として動かし、その絵を親の画像として描く
use crate::form;
use crate::frame::{Frame, Viewport};
use crate::guard::{Guard, Visiting, policies, same_site};
use crate::live::Requests;
use crate::net::{self, Delivery, Streams, Url};
use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;
use engine::{NodeId, names};
use fetch::encoding::{Encoding, TextDecoder};
use layout::Rect;
use ui::Point;
use web::agent::Opener;
use web::frames::{self, PARENT, POPUP, Packet, Source, TOP};
use web::host::Destination;
use web::permissions::Container;
use web::security::{Context, Sandbox, Space};

const MAX_DEPTH: usize = 3;          // 入れ子の深さ
const MAX_FRAMES: usize = 12;        // 1 つの文書の中で、文書を出す iframe の数
const MAX_BODY: usize = 8 << 20;
const MAX_PIXELS: usize = 8 << 20;   // 絵の大きさ（画素）の上限
const HEAP: usize = 128 << 20;       // JS のヒープの上限。番地だけなので、使うまでメモリは要らない

// iframe の中の文書が、外について知っていること
pub struct Outside {
    pub referrer: String,
    pub name: String,
    pub origins: Vec<String>, // 親から順に、外の文書の出どころ
    pub urls: Vec<String>,    // 同じく URL（# より後ろを除く）
    pub used: Vec<Rc<Cell<bool>>>, // 同じく、利用者の操作を受けたか（live.rs の used）
    pub parent: Opener, // 外の文書と、その中の iframe
    pub container: Container, // 使わせる機能
}

// 取りに行っている文書
struct Loading {
    id: u32,
    url: Url,
    headers: Vec<(String, String)>,
    html: bool,
    text: bool,
    refused: bool,
    initial: bool, // iframe の src の出どころから取ってきた
    space: Option<Space>, // 取ってきた相手の場所
    charset: Option<String>,
    body: Vec<u8>,
}

struct Child {
    node: NodeId,
    source: Source,
    frame: Option<Box<Frame>>,
    loading: Option<Loading>,
    lazy: bool,          // 近づくまで読まない
    told: bool,          // load を出した
    quiet: bool,         // load を出さない（もう出した）
    place: [i32; 4],     // 親のページの中の場所（画素。変換する前）。並んでいなければ大きさが 0
    pixels: Vec<u32>,    // 最後に描いた絵
    white: Vec<u32>,     // 地の色が透けるときの、白地に描いた絵
    thumbs: Vec<Rect>,   // 絵に重ねた、つまみの場所
}

// 外のフレームへの知らせ
pub struct Outgoing {
    to: u32,
    packet: Packet,
    direct: bool, // このフレームの文書が出した
}

pub struct Frames {
    list: Vec<Child>,
    streams: Streams,
    next: u32,
    version: Option<u32>,
    pub outside: Option<Outside>,
    pub up: Vec<Outgoing>,
    over: Option<NodeId>,  // ポインタが乗っている iframe
    grab: Option<NodeId>,  // 中でボタンを押している iframe
    keyed: Option<NodeId>, // キーを渡す iframe
}

impl Frames {
    pub fn new() -> Frames {
        Frames { list: Vec::new(), streams: Streams::new(), next: 1, version: None, outside: None, up: Vec::new(), over: None, grab: None, keyed: None }
    }

    // 次に進めるまでの時間（ms）
    pub fn rest(&self) -> f64 {
        // pixels が空なのは、見えている所から離れていて描かないもの
        let rest = |child: &Child| child.frame.as_deref().map(|frame| if child.pixels.is_empty() { frame.rest_unseen() } else { frame.rest() });
        self.list.iter().filter_map(rest).fold(self.streams.rest(), f64::min)
    }

    // 文書を替えるときに、中のものを捨てる
    pub fn clear(&mut self) {
        for child in &self.list {
            if let Some(loading) = &child.loading {
                self.streams.abort(loading.id);
            }
        }
        self.list.clear();
        self.version = None;
        (self.over, self.grab, self.keyed) = (None, None, None);
    }

    pub(crate) fn frame(&mut self, node: NodeId) -> Option<&mut Frame> {
        self.list.iter_mut().find(|child| child.node == node)?.frame.as_deref_mut()
    }

    pub fn grabbed(&self) -> bool {
        self.grab.is_some()
    }
}

fn bare(url: &str) -> &str {
    url.split('#').next().unwrap_or("")
}

// 応答のヘッダが、iframe の中に出すのを断っているか（CSP の frame-ancestors と X-Frame-Options）
fn refuses(headers: &[(String, String)], url: &Url, origins: &[String]) -> bool {
    let policies = policies(headers, url);
    if policies.has_ancestors() {
        return !policies.allows_ancestors(origins);
    }
    let own = Context::default().origin(url.as_str());
    headers.iter().filter(|(name, _)| name == "x-frame-options").flat_map(|(_, value)| value.split(',')).any(|value| {
        let value = value.trim();
        value.eq_ignore_ascii_case("deny") || value.eq_ignore_ascii_case("sameorigin") && origins.iter().any(|origin| *origin != own)
    })
}

fn decode(body: &[u8], charset: Option<&str>, html: bool) -> (String, Encoding) {
    let mut decoder = TextDecoder::new(charset.map(str::as_bytes), html);
    let mut text = String::new();
    decoder.feed(body, &mut |part| text.push_str(part));
    decoder.finish(&mut |part| text.push_str(part));
    (text, decoder.encoding().unwrap_or(Encoding::Utf8))
}

// 幅 width、高さ height の絵の part の、行ごとの範囲
fn part_rows(part: &Rect, width: usize, height: usize) -> impl Iterator<Item = core::ops::Range<usize>> + use<> {
    let clamp = |v: i32, max: usize| (v.max(0) as usize).min(max);
    let (x0, x1) = (clamp(part.x, width), clamp(part.x + part.w, width));
    (clamp(part.y, height)..clamp(part.y + part.h, height)).filter(move |_| x0 < x1).map(move |y| y * width + x0..y * width + x1)
}

// つまみを重ねる。clear でなければ、画素の濃さは使わない
fn paint_thumbs(thumbs: &[Rect], pixels: &mut [u32], width: usize, clear: bool) {
    let height = pixels.len() / width.max(1);
    for row in thumbs.iter().flat_map(|thumb| part_rows(thumb, width, height)) {
        for pixel in pixels.get_mut(row).into_iter().flatten() {
            let alpha = if clear { (*pixel >> 24).max(128) } else { 0 };
            *pixel = alpha << 24 | (*pixel >> 1 & 0x7F_7F7F) + 0x40_4040;
        }
    }
}

// 白地と黒地に描いた絵から、透け具合のついた絵（0xAARRGGBB）を作る
fn blend(white: &[u32], black: &[u32]) -> Vec<u32> {
    let channel = |v: u32, at: u32| v >> at & 0xFF;
    white.iter().zip(black).map(|(&w, &b)| {
        let alpha = 255 - channel(w, 8).saturating_sub(channel(b, 8)).min(255);
        if alpha == 0 {
            return 0;
        }
        let un = |at: u32| (channel(b, at) * 255 + alpha / 2) / alpha;
        alpha << 24 | un(16).min(255) << 16 | un(8).min(255) << 8 | un(0).min(255)
    }).collect()
}

impl Frame {
    // スクリプトを動かす前に、文書にある iframe の読み込みを load が待つようにする
    pub(crate) fn frames_begin(&mut self) {
        let Some(live) = self.live.as_mut() else { return };
        for node in frames::list(live.vm()) {
            frames::began(live.vm(), node);
        }
    }

    // iframe を文書に合わせて、中を進める。描き直した iframe があれば true
    pub(crate) fn frames_tick(&mut self, requests: &mut Requests, moved: bool, view: &Viewport) -> bool {
        if self.live.is_none() {
            return false;
        }
        let fresh = self.frames_sync();
        self.frames_focus();
        if self.context.sandbox.blocks(Sandbox::FORMS) {
            requests.submit = None;
        }
        for (to, url) in core::mem::take(&mut requests.opens) {
            let Ok(url) = Url::parse(&url, None) else { continue };
            let go = Visiting::asked(self.initiator(), url);
            if !matches!(to, PARENT | TOP | POPUP) {
                self.frame_open(NodeId::from_index(to as usize), go);
            } else if self.may_leave(to == POPUP) {
                requests.open = Some(go);
            }
        }
        for (url, referrer) in core::mem::take(&mut requests.windows) {
            requests.popups.extend(self.link(&url, referrer));
        }
        if let Some((url, referrer)) = requests.in_place.take()
            && self.may_leave(false)
        {
            requests.open = self.link(&url, referrer);
        }
        if let Some((node, submitter, _)) = requests.submit {
            self.frames_submit(requests, node, submitter);
        }
        for (to, packet) in core::mem::take(&mut requests.posts) {
            if to == PARENT || to == TOP {
                self.frames.up.push(Outgoing { to, packet, direct: true });
            } else if let Some(live) = self.frames.frame(NodeId::from_index(to as usize)).and_then(|frame| frame.live.as_mut()) {
                frames::message(live.vm(), None, &packet);
            }
        }
        if self.frames.list.is_empty() {
            return false;
        }
        if moved || fresh {
            let rects = self.screen.borrow().frame_rects();
            for child in &mut self.frames.list {
                child.place = rects.iter().find(|(node, _)| *node == child.node).map_or([0; 4], |(_, rect)| [rect.x, rect.y, rect.w, rect.h]);
            }
        }
        self.frames_fetch(view);
        let mut drawn = false;
        for at in 0..self.frames.list.len() {
            drawn |= self.frame_tick(at, requests, view);
        }
        drawn
    }

    // _blank のリンクか window.open の行き先
    fn link(&self, url: &str, referrer: bool) -> Option<Visiting> {
        let from = self.initiator();
        let from = if referrer { from } else { from.without_referrer() };
        Some(Visiting::asked(from, Url::parse(url, None).ok()?))
    }

    // 一番上のページを移してよいか。別のサイトの文書には、利用者の操作を受けたときだけ許す。popup は新しいタブの代わり
    fn may_leave(&mut self, popup: bool) -> bool {
        let Some(top) = self.frames.outside.as_ref().and_then(|outside| outside.origins.last()) else { return true };
        let (own, sandbox) = (self.context.origin(self.url.as_str()), self.context.sandbox);
        let same = own != "null" && *top == own;
        let active = self.live.as_mut().is_some_and(|live| web::input::active(live.vm()));
        if popup && !sandbox.blocks(Sandbox::POPUPS) {
            return active;
        }
        if sandbox.blocks(Sandbox::TOP) { active && !sandbox.blocks(Sandbox::TOP_BY_USER) } else { same || active }
    }

    // フォームの行き先が別のフレームなら、ここで送る
    fn frames_submit(&mut self, requests: &mut Requests, node: NodeId, submitter: Option<NodeId>) {
        let found = {
            let screen = self.screen.borrow();
            let Some(doc) = screen.doc() else { return };
            let by = submitter.filter(|&s| doc.attr(s, names::FORMTARGET).is_some());
            let (el, attr) = by.map_or((node, names::TARGET), |s| (s, names::FORMTARGET));
            let to = web::host::destination(doc, el, attr);
            if to == Destination::Here || !matches!(to, Destination::Frame(_)) && self.frames.outside.is_none() {
                return;
            }
            form::submission(doc, submitter.unwrap_or(node), &self.url).ok().map(|s| (to, s))
        };
        requests.submit = None;
        match found {
            Some((to, s)) => {
                let go = Visiting::form(self.initiator(), s.url, s.body);
                match to {
                    Destination::Frame(frame) => self.frame_open(frame, go),
                    to if self.may_leave(to == Destination::New) => requests.open = Some(go),
                    _ => {}
                }
            }
            None => {}
        }
    }

    // 文書の木が変わっていたら、iframe の一覧を合わせる
    fn frames_sync(&mut self) -> bool {
        let Some(live) = self.live.as_mut() else { return false };
        let version = frames::version(live.vm());
        if self.frames.version.replace(version) == Some(version) {
            return false;
        }
        let nodes = frames::list(live.vm());
        if nodes.is_empty() && self.frames.list.is_empty() {
            return false;
        }
        let mut gone = Vec::new();
        self.frames.list.retain(|child| {
            let keep = nodes.contains(&child.node);
            if !keep {
                gone.push((child.node, child.loading.as_ref().map(|l| l.id)));
            }
            keep
        });
        for (node, id) in gone {
            if let Some(id) = id {
                self.frames.streams.abort(id);
            }
            for at in [&mut self.frames.over, &mut self.frames.grab, &mut self.frames.keyed] {
                if *at == Some(node) {
                    *at = None;
                }
            }
            frames::gone(live.vm(), node);
        }
        for node in nodes {
            let source = frames::source(live.vm(), node);
            let at = self.frames.list.iter().position(|child| child.node == node);
            if at.is_some_and(|at| self.frames.list[at].source == source) {
                continue;
            }
            let old = at.map(|at| self.frames.list.remove(at));
            // 書き込まれた中身が変わっただけなら、load は出さない
            let quiet = matches!(source, Source::Written(_)) && old.as_ref().is_some_and(|old| matches!(old.source, Source::Blank | Source::Written(_)) && (old.told || old.quiet));
            if let Some(old) = old {
                if let Some(loading) = old.loading {
                    self.frames.streams.abort(loading.id);
                }
                self.screen.borrow_mut().set_live(node, 0, 0, Vec::new(), true);
            }
            // スクリプトを止めた文書では、読んだ所がサーバーに伝わらないように、すぐに読む
            let lazy = self.context.scripting() && self.screen.borrow().doc().is_some_and(|doc| doc.attr(node, names::LOADING).is_some_and(|v| v.eq_ignore_ascii_case("lazy")));
            if lazy {
                frames::gone(live.vm(), node); // load を待たせない
            } else if !quiet {
                frames::began(live.vm(), node);
            }
            self.frames.list.push(Child { node, source, quiet, frame: None, loading: None, lazy, told: false, place: [0; 4], pixels: Vec::new(), white: Vec::new(), thumbs: Vec::new() });
        }
        true
    }

    // この文書が、iframe の中を移す
    fn frame_open(&mut self, node: NodeId, go: Visiting) {
        let origins = self.frame_origins();
        self.sessions.borrow_mut().embed(&origins[origins.len() - 1], &origins[0], go.url.as_str());
        self.frame_load(node, go);
    }

    // iframe の中を移す
    fn frame_load(&mut self, node: NodeId, go: Visiting) {
        let embedder = self.initiator();
        let Visiting { url, body, form, from, .. } = go;
        let guard = Guard::frame(from.unwrap_or_else(|| embedder.clone()), embedder.client, form);
        let frames = &mut self.frames;
        let Some(child) = frames.list.iter_mut().find(|child| child.node == node) else { return };
        if let Some(old) = child.loading.take() {
            frames.streams.abort(old.id);
        }
        if let Some(live) = child.frame.as_mut().and_then(|frame| frame.live.as_mut()) {
            live.hold_refresh();
        }
        let mut request = net::page_request(if body.is_some() { "POST" } else { "GET" }, url.clone());
        if let Some(body) = body {
            request.headers.set("Content-Type", b"application/x-www-form-urlencoded");
            request.body = body.into_bytes();
        }
        let id = frames.next;
        frames.next += 1;
        frames.streams.start(id, request, guard, false, false);
        child.loading = Some(Loading { id, url, headers: Vec::new(), html: false, text: false, refused: false, initial: false, space: None, charset: None, body: Vec::new() });
        child.lazy = false;
        child.told = false;
    }

    // 読み始める iframe を始めて、届いたものを文書にする
    fn frames_fetch(&mut self, view: &Viewport) {
        let depth = self.frames.outside.as_ref().map_or(0, |outside| outside.urls.len());
        let height = self.rect[3];
        for at in 0..self.frames.list.len() {
            let child = &mut self.frames.list[at];
            if child.told || child.frame.is_some() || child.loading.is_some() {
                continue;
            }
            if child.lazy {
                let top = child.place[1] - self.scroll as i32;
                if child.place[2] <= 0 || top > height * 2 || top + child.place[3] < -height {
                    continue;
                }
                child.lazy = false;
            }
            let node = child.node;
            let busy = self.frames.list.iter().filter(|child| child.frame.is_some() || child.loading.is_some()).count();
            if depth >= MAX_DEPTH || busy >= MAX_FRAMES {
                self.frame_told(node);
                continue;
            }
            match self.frames.list[at].source.clone() {
                Source::Blank => self.frame_told(node),
                Source::Srcdoc(text) | Source::Written(text) => self.frame_show(node, self.url.clone(), None, true, None, text, Encoding::Utf8, view),
                Source::Url(url) => {
                    // 自分か、外にある文書と同じものは出さない
                    let same = |other: &str| bare(other) == bare(&url);
                    let inside = same(self.url.as_str()) || self.frames.outside.as_ref().is_some_and(|outside| outside.urls.iter().any(|other| same(other)));
                    match Url::parse(&url, None) {
                        Ok(url) if !inside => {
                            self.frame_open(node, Visiting::user(url));
                            self.frames.list[at].loading.iter_mut().for_each(|loading| loading.initial = true);
                        }
                        _ => self.frame_told(node),
                    }
                }
            }
        }
        let origins = self.frame_origins();
        for (id, delivery) in self.frames.streams.poll() {
            let Some(child) = self.frames.list.iter_mut().find(|child| child.loading.as_ref().is_some_and(|l| l.id == id)) else { continue };
            let Some(loading) = child.loading.as_mut() else { continue };
            match delivery {
                Delivery::Head { headers, url, space, .. } => {
                    loading.space = space;
                    if let Ok(url) = Url::parse(&url, None) {
                        let origin = |url: &Url| Context::default().origin(url.as_str());
                        loading.initial &= origin(&url) == origin(&loading.url);
                        loading.url = url;
                    }
                    let kind = headers.iter().find(|(name, _)| name == "content-type").map_or("text/html", |(_, value)| value.as_str());
                    let mime = kind.split(';').next().unwrap_or("").trim();
                    loading.html = mime.eq_ignore_ascii_case("text/html") || mime.eq_ignore_ascii_case("application/xhtml+xml");
                    loading.text = mime.starts_with("text/") || mime == "application/json";
                    loading.charset = kind.split(';').skip(1).find_map(|p| p.trim().strip_prefix("charset=")).map(|c| c.trim_matches('"').into());
                    loading.refused = refuses(&headers, &loading.url, &origins) || !loading.html && !loading.text && !mime.starts_with("image/");
                    if loading.html {
                        loading.headers = headers;
                    }
                }
                Delivery::Data(mut bytes) => {
                    if loading.refused || loading.body.len() + bytes.len() > MAX_BODY {
                        loading.refused = true;
                        loading.body = Vec::new();
                    } else {
                        loading.body.append(&mut bytes);
                    }
                }
                Delivery::Done(error) => {
                    let node = child.node;
                    let Some(loading) = child.loading.take() else { continue };
                    if loading.refused || error.is_some() && loading.body.is_empty() {
                        child.frame = None;
                        self.screen.borrow_mut().set_live(node, 0, 0, Vec::new(), true);
                        self.frame_told(node);
                        continue;
                    }
                    let (text, encoding) = if loading.html {
                        decode(&loading.body, loading.charset.as_deref(), true)
                    } else if loading.text {
                        let (text, encoding) = decode(&loading.body, loading.charset.as_deref(), false);
                        (crate::page::text_page(&text), encoding)
                    } else {
                        (crate::page::image_page(&loading.url, "", &loading.body), Encoding::Utf8)
                    };
                    self.frame_show(node, loading.url, Some(&loading.headers), loading.initial, loading.space, text, encoding, view);
                }
            }
        }
    }

    // 中の文書から見た、外の文書の出どころ（親から順に）
    fn frame_origins(&self) -> Vec<String> {
        let mut origins = alloc::vec![self.context.origin(self.url.as_str())];
        if let Some(outside) = &self.frames.outside {
            origins.extend(outside.origins.iter().cloned());
        }
        origins
    }

    // headers は取ってきた応答のもの。この文書が中身を持っていたなら None。initial は、iframe の src などで決めた文書か
    fn frame_show(&mut self, node: NodeId, url: Url, headers: Option<&[(String, String)]>, initial: bool, space: Option<Space>, html: String, encoding: Encoding, view: &Viewport) {
        let (name, sandbox, allow) = {
            let screen = self.screen.borrow();
            let Some(doc) = screen.doc() else { return };
            (String::from(doc.attr(node, names::NAME).unwrap_or("")), doc.attr(node, names::SANDBOX).map_or(Sandbox::default(), Sandbox::parse), String::from(doc.attr(node, names::ALLOW).unwrap_or("")))
        };
        let from = self.initiator();
        // 出どころを持たない文書は、この文書の CSP を受け継ぐ
        let local = headers.is_none() || !matches!(url.scheme(), "http" | "https" | "file");
        let context = Context {
            csp: if local { self.context.csp.clone() } else { Default::default() },
            sandbox: self.context.sandbox.with(sandbox),
            app: false,
            storage: self.context.storage,
            secure: from.client.secure,
            third_party: from.client.third_party || headers.is_some() && !same_site(&self.url, &url),
            space: space.unwrap_or(from.client.space), // 通信していない文書は、この文書のものを受け継ぐ
            permissions: Default::default(), // show が決める
            noscript: self.context.noscript,
        };
        let own = bare(self.url.as_str());
        let mut urls = alloc::vec![String::from(own)];
        if let Some(outside) = &self.frames.outside {
            urls.extend(outside.urls.iter().cloned());
        }
        let referrer = from.referrer(&url).unwrap_or_default();
        let Some(live) = self.live.as_mut() else { return };
        let used = live.all_used();
        let parent = live.opener(node);
        let origins = self.frame_origins();
        let scale = self.scale;
        let Some(child) = self.frames.list.iter_mut().find(|child| child.node == node) else { return };
        let src = match &child.source {
            Source::Url(url) => url.as_str(),
            _ => self.url.as_str(),
        };
        let container = Container { permissions: self.context.permissions.clone(), origin: origins[0].clone(), allow, src: context.origin(src), initial };
        let outside = Outside { referrer, name, origins, urls, used, parent, container };
        // 同じサイトの中の移動では、前の文書が操作を受けたことを引き継ぐ
        let used = child.frame.take().is_some_and(|old| old.used() && same_site(&old.url, &url));
        let size = [0, 0, child.place[2], child.place[3]];
        let mut frame = Box::new(Frame::new(url.clone(), size, scale, None));
        frame.use_host_scrollbar();
        frame.screen.borrow_mut().inner = true;
        frame.scripts = !matches!(child.source, Source::Written(_));
        frame.outer = context;
        frame.sessions = self.sessions.clone();
        frame.frames.outside = Some(outside);
        frame.asleep = self.asleep || self.frames.keyed != Some(node);
        frame.used = used;
        child.told = false;
        child.pixels = Vec::new();
        if net::with_encoding(encoding, || frame.show(url, headers.unwrap_or_default(), html.as_bytes(), HEAP, view)).is_ok() {
            child.frame = Some(frame);
        }
    }

    // load を出す
    fn frame_told(&mut self, node: NodeId) {
        if let Some(child) = self.frames.list.iter_mut().find(|child| child.node == node) {
            child.told = true;
            if child.quiet {
                return;
            }
        }
        if let Some(live) = self.live.as_mut() {
            self.stirred = true;
            frames::loaded(live.vm(), node);
        }
    }

    // at 番目の iframe の中を進めて、見えていれば描く
    fn frame_tick(&mut self, at: usize, requests: &mut Requests, view: &Viewport) -> bool {
        let outer = self.frames.outside.is_some();
        let Some(child) = self.frames.list.get_mut(at) else { return false };
        let node = child.node;
        let [_, top, width, height] = child.place;
        let Some(frame) = child.frame.as_deref_mut() else {
            if !child.told && child.loading.is_none() && !child.lazy {
                self.frame_told(node);
            }
            return false;
        };
        let height = if width > 0 { height.min((MAX_PIXELS / width as usize) as i32) } else { height };
        frame.place([0, 0, width, height], self.scale, view);
        let asked = frame.tick(view);
        let done = frame.live.as_ref().is_none_or(|live| live.stats.loaded_ms.is_some());
        let up = core::mem::take(&mut frame.frames.up);
        let url = frame.url.clone();
        let mut go = None;
        if let Some(asked) = asked {
            let from = frame.initiator();
            let leaving = asked.submit.is_some() || asked.navigate.is_some();
            if let Some(dialog) = asked.link_dialog {
                requests.link_dialog = Some(dialog);
            }
            if let Some(open) = asked.open {
                requests.open = Some(open);
            }
            requests.popups.extend(asked.popups);
            requests.blocked |= asked.blocked;
            if let Some(url) = asked.changes.last().and_then(|change| Url::parse(&change.entry.url, None).ok()) {
                frame.url = url;
            }
            if let Some((form, submitter, _)) = asked.submit {
                let screen = frame.screen.borrow();
                let sent = screen.doc().and_then(|doc| form::submission(doc, submitter.unwrap_or(form), &frame.url).ok());
                go = sent.map(|s| Visiting::form(from, s.url, s.body));
            } else if let Some((url, _)) = asked.navigate {
                go = Url::parse(&url, None).ok().map(|url| Visiting::asked(from, url));
            } else if asked.reload {
                go = Some(Visiting::asked(from, url));
            }
            if let (None, Some(live)) = (&go, frame.live.as_mut().filter(|_| leaving)) {
                live.resume_refresh();
            }
        }
        // 見えている所か、その近くにあるものだけを描く
        let view_height = self.rect[3];
        let y = top - self.scroll as i32;
        let near = width > 0 && height > 0 && y < view_height * 3 / 2 && y + height > -view_height / 2;
        let mut drawn = false;
        if near && (child.pixels.is_empty() || frame.needs_draw()) {
            drawn = true;
            let (w, h) = (width as usize, height as usize);
            let clear = frame.screen.borrow().clear_ground();
            if child.pixels.len() != w * h {
                child.pixels = alloc::vec![0xFF_FFFF; w * h];
                frame.invalidate();
            }
            let thumbs = frame.page_thumbs();
            if clear {
                child.white.resize(w * h, 0);
                frame.paint_on(0xFF_FFFF, &mut child.white, w, h);
                frame.paint_on(0, &mut child.pixels, w, h);
                let mut shown = blend(&child.white, &child.pixels);
                paint_thumbs(&thumbs, &mut shown, w, true);
                self.screen.borrow_mut().set_live(node, w, h, shown, false);
            } else {
                child.white = Vec::new();
                frame.screen.borrow_mut().set_ground(0xFF_FFFF);
                let drawn = frame.draw(&mut child.pixels, w, h, w);
                // 変わった所と、つまみのあった所だけを写す
                let drawn = drawn.map(|[x, y, w, h]| Rect { x, y, w, h });
                let parts: Vec<Rect> = drawn.into_iter().chain(child.thumbs.drain(..)).chain(thumbs.iter().copied()).collect();
                let pixels = &child.pixels;
                let copy = |shown: &mut [u32]| {
                    for part in &parts {
                        for row in part_rows(part, w, h) {
                            shown[row.clone()].iter_mut().zip(&pixels[row]).for_each(|(to, from)| *to = from & 0xFF_FFFF);
                        }
                    }
                    paint_thumbs(&thumbs, shown, w, false);
                };
                let mut screen = self.screen.borrow_mut();
                if !screen.change_live(node, w, h, &parts, copy) {
                    let mut shown = child.pixels.clone();
                    paint_thumbs(&thumbs, &mut shown, w, false);
                    screen.set_live(node, w, h, shown, true);
                }
            }
            child.thumbs = thumbs;
        } else if !near && !child.pixels.is_empty() {
            (child.pixels, child.white) = (Vec::new(), Vec::new());
            self.screen.borrow_mut().set_live(node, 0, 0, Vec::new(), true);
        }
        let first = done && !core::mem::replace(&mut child.told, done);
        for Outgoing { to, packet, direct } in up {
            if to == TOP && outer {
                self.frames.up.push(Outgoing { to, packet, direct: false });
            } else if let Some(live) = self.live.as_mut() {
                self.stirred = true;
                frames::message(live.vm(), Some(Some(node).filter(|_| direct)), &packet);
            }
        }
        if first {
            self.frame_told(node);
        }
        if let Some(go) = go {
            self.frame_load(node, go);
        }
        drawn
    }

    // 地の色を color にして、全部描く
    fn paint_on(&mut self, color: u32, pixels: &mut [u32], width: usize, height: usize) {
        self.screen.borrow_mut().set_ground(color);
        self.invalidate();
        self.draw(pixels, width, height, width);
    }

    // スクロールできるときの、つまみの場所
    fn page_thumbs(&self) -> Vec<Rect> {
        let (left, right) = self.scroll_sides();
        let screen = self.screen.borrow();
        let locked = screen.locked();
        let scroller = layout::Scroller {
            at: (self.scroll_x, self.scroll as i32),
            min: (left, 0),
            max: (right, self.max_scroll() as i32),
            view: (self.rect[2], self.rect[3]),
            user: (!locked.0, !locked.1),
            ..Default::default()
        };
        scroller.thumbs(screen.scale64()).into_iter().flatten().collect()
    }

    // ---- 入力 ----

    // at の下にある、中の文書が出ている iframe と、その中での位置
    fn frame_at(&self, at: Point) -> Option<(NodeId, Point)> {
        if self.frames.list.iter().all(|child| child.frame.is_none()) || !crate::frame::inside(self.content(), at) {
            return None;
        }
        let (x, y) = self.page_px(at);
        let node = self.screen.borrow().element_at(x, y)?;
        let child = self.frames.list.iter().find(|child| child.node == node && child.frame.is_some())?;
        let to = self.into_frame(child, at);
        (to.x >= 0 && to.y >= 0 && to.x < child.place[2] && to.y < child.place[3]).then_some((node, to))
    }

    fn into_frame(&self, child: &Child, at: Point) -> Point {
        let (mut x, mut y) = self.page_px(at);
        let screen = self.screen.borrow();
        if let Some(place) = screen.placement(child.node) {
            let ratio = screen.scale64() as f64 / 64.0;
            if let Some((fx, fy)) = place.find(x as f64 / ratio, y as f64 / ratio) {
                (x, y) = ((fx * ratio) as i32, (fy * ratio) as i32);
            }
        }
        Point { x: x - child.place[0], y: y - child.place[1] }
    }

    // ポインタが動いた。iframe の中なら、そこへ渡して true
    pub(crate) fn frames_move(&mut self, at: Option<Point>, buttons: i32) -> bool {
        let grab = self.frames.grab.filter(|_| buttons != 0).and_then(|node| {
            let child = self.frames.list.iter().find(|child| child.node == node)?;
            Some((node, self.into_frame(child, at?)))
        });
        let kit = at.is_some_and(|at| self.kit.as_ref().is_some_and(|kit| kit.wants(at)));
        let found = grab.or_else(|| at.filter(|_| !kit).and_then(|at| self.frame_at(at)));
        let over = found.map(|f| f.0);
        let entered = self.frames.over != over;
        if entered && let Some(frame) = self.frames.over.and_then(|old| self.frames.frame(old)) {
            frame.pointer_move(None, 0);
        }
        self.frames.over = over;
        let Some((node, to)) = found else { return false };
        if entered {
            let css = at.map(|at| self.css(at));
            if let Some(live) = self.live.as_mut() {
                live.pointer_move(css, buttons);
            }
            self.hover = Some(node);
        }
        if let Some(frame) = self.frames.frame(node) {
            frame.pointer_move(Some(to), buttons);
        }
        true
    }

    // ボタンを押した。iframe の中なら、そこへ渡して true
    pub(crate) fn frames_down(&mut self, kind: kingy::PointerKind, at: Point, mods: (bool, bool)) -> bool {
        let Some((node, to)) = self.frame_at(at) else {
            self.frames_blur();
            return false;
        };
        if self.frames.keyed != Some(node) {
            self.frames_blur();
            self.frames.keyed = Some(node);
            self.focus_node(Some(node));
        }
        self.frames.grab = Some(node);
        if let Some(frame) = self.frames.frame(node) {
            // フォーカスは、押した所で決まる
            frame.left = None;
            frame.pointer(kind, to, mods);
        }
        true
    }

    // 中を探せる iframe と、親のページの中の場所（画素）
    pub(crate) fn frames_shown(&self) -> Vec<(NodeId, [i32; 4])> {
        self.frames.list.iter().filter(|child| child.frame.is_some() && child.place[2] > 0 && child.place[3] > 0).map(|child| (child.node, child.place)).collect()
    }

    pub(crate) fn frames_up(&mut self, kind: kingy::PointerKind, at: Point, mods: (bool, bool)) -> bool {
        let Some(node) = self.frames.grab.take() else { return false };
        let Some(to) = self.frames.list.iter().find(|child| child.node == node).map(|child| self.into_frame(child, at)) else { return true };
        if let Some(frame) = self.frames.frame(node) {
            frame.pointer(kind, to, mods);
        }
        true
    }

    // ホイール。iframe の中で使ったら true
    pub(crate) fn frames_wheel(&mut self, at: Point, delta: f64, mods: (bool, bool)) -> bool {
        let Some((node, to)) = self.frame_at(at) else { return false };
        let Some(frame) = self.frames.frame(node) else { return false };
        if frame.kit.as_ref().is_some_and(|kit| kit.wants(to)) {
            frame.pointer(kingy::PointerKind::Wheel((delta / crate::frame::WHEEL as f64) as i8), to, mods);
            return true;
        }
        if !frame.dispatch_wheel(to, delta, mods) {
            return true;
        }
        frame.wheel_page(delta, mods.0)
    }

    // トラックパッドのスクロール。iframe の中で使ったら true
    pub(crate) fn frames_scroll(&mut self, at: Point, by: (i32, i32), mods: (bool, bool)) -> bool {
        let Some((node, to)) = self.frame_at(at) else { return false };
        self.frames.frame(node).is_some_and(|frame| frame.scroll_fine(to, by, mods))
    }

    // キーを渡す iframe。フォーカスがほかへ移っていたら、やめる
    pub(crate) fn frames_key(&mut self) -> Option<&mut Frame> {
        self.frames_focus();
        self.frames.frame(self.frames.keyed?)
    }

    // キーを渡す iframe を、文書のフォーカスに合わせる（ページが focus() で移すこともある）
    pub(crate) fn frames_focus(&mut self) {
        if self.frame_focused() == self.frames.keyed {
            return;
        }
        self.frames_blur();
        // 中の blur や change のリスナーが、フォーカスを動かしていることがある
        let node = self.frame_focused();
        self.frames.keyed = node;
        let asleep = self.asleep;
        if let Some(frame) = node.and_then(|node| self.frames.frame(node)).filter(|_| !asleep) {
            frame.refocus();
        }
    }

    pub(crate) fn frames_blur(&mut self) {
        if let Some(frame) = self.frames.keyed.take().and_then(|node| self.frames.frame(node)) {
            frame.blur();
            let left = frame.focused();
            frame.focus_node(None);
            frame.left = left;
        }
    }

    // 文書のフォーカスがある iframe
    fn frame_focused(&mut self) -> Option<NodeId> {
        self.focused().filter(|&node| self.frames.frame(node).is_some())
    }

    // ポインタの下の、いちばん内側のフレーム
    pub fn innermost(&self) -> &Frame {
        let over = self.frames.over.and_then(|node| self.frames.list.iter().find(|child| child.node == node)?.frame.as_deref());
        over.map_or(self, Frame::innermost)
    }
}
