// <k-webview> の中のページ。アプリと同じプロセスで動かすか（view.rs）、子のタスクとして動かす（run）
use crate::api::{DialogRequest, Find, WebviewOp};
use crate::download;
use crate::form;
use crate::frame::{Frame, Viewport};
use crate::guard::Visiting;
use crate::live::{HEAP_LIMIT, Requests};
use crate::net::{self, Download, Opened, Url};
use crate::pdf_view::{self, Viewer};
use alloc::boxed::Box;
use alloc::rc::Rc;
use core::cell::RefCell;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use engine::{Document, NodeKind, names};
use kingy::ui::{Key, Keyboard};
use kingy::{PointerKind, Received, Surface};
use ui::Point;

// 戻る・進むの 1 つ分
#[derive(Clone)]
struct Entry {
    url: Url,
    title: String,
    scroll: Option<u32>, // 戻す位置。まだ決まっていなければ None
}

// ページの状態のうち、<k-webview> の属性に書くもの
#[derive(Clone, PartialEq, Default)]
pub struct State {
    pub url: String,
    pub title: String,
    pub loading: bool,
    pub progress: u32,
    pub back: bool,
    pub forward: bool,
    pub secure: String,
    pub link: String,
    pub download: String, // 受け取っているファイルの名前（なければ空）
    pub downloaded: u64,
    pub download_size: u64, // 分からなければ 0
    pub download_rate: u64, // byte/秒
    pub findable: bool, // ページ内検索ができる
    pub found: String, // ページ内検索の「何番目/いくつ」（探していなければ空）
}

impl State {
    // 子のタスクから親へ送る形（\0 で区切る）
    fn encode(&self) -> Vec<u8> {
        let flag = |b: bool| if b { "1" } else { "0" };
        let progress = self.progress.to_string();
        let (downloaded, size, rate) = (self.downloaded.to_string(), self.download_size.to_string(), self.download_rate.to_string());
        let fields = [self.url.as_str(), &self.title, flag(self.loading), &progress, flag(self.back), flag(self.forward), &self.secure, &self.link, &self.download, &downloaded, &size, &rate, flag(self.findable), &self.found];
        fields.join("\0").into_bytes()
    }

    pub fn decode(bytes: &[u8]) -> Option<State> {
        let text = core::str::from_utf8(bytes).ok()?;
        let f: Vec<&str> = text.split('\0').collect();
        let [url, title, loading, progress, back, forward, secure, link, download, downloaded, size, rate, findable, found] = f[..] else { return None };
        Some(State {
            url: url.into(),
            title: title.into(),
            loading: loading == "1",
            progress: progress.parse().unwrap_or(0),
            back: back == "1",
            forward: forward == "1",
            secure: secure.into(),
            link: link.into(),
            download: download.into(),
            downloaded: downloaded.parse().unwrap_or(0),
            download_size: size.parse().unwrap_or(0),
            download_rate: rate.parse().unwrap_or(0),
            findable: findable == "1",
            found: found.into(),
        })
    }
}

// ページの移動
struct Go {
    to: Visiting,
    scroll: Option<u32>, // 戻したときのスクロール
    asked: bool,         // 出ているページが頼んだ（出るまでは、行き先を見せない）
}

// 読み込みの途中
enum Load {
    Waiting(Go),                  // 次に描いてから取ってくる
    Fetching(net::Visit, Go),     // 待たずに取っている。前のページは出したまま動かす
    Receiving(Box<Receiving>, Go), // PDF を受け取っている
    Images,                       // 文書は出した。画像を読んでいる
}

struct Receiving {
    file: Download,
    body: Vec<u8>,
    buf: Vec<u8>,
}

impl Receiving {
    // 待たずに少し受け取る。終わったら Some
    fn poll(&mut self) -> Option<Result<(), String>> {
        let result = self.file.poll(&mut self.buf);
        self.body.append(&mut self.file.take());
        result
    }
}

// 読み込みを始める前の履歴（読み込みをやめたら戻す）
type History = (Option<Entry>, Vec<Entry>, Vec<Entry>);

// <k-webview> の中のページ。戻る・進むの履歴を持つ
pub struct Page {
    pub frame: Frame,
    current: Option<Entry>,
    past: Vec<Entry>,
    future: Vec<Entry>,
    load: Option<Load>,
    before: Option<History>,
    pdf: Option<Rc<Viewer>>, // 出している PDF
    failed: bool,            // 出しているのは、読み込めなかったことを伝えるページ
    secure: bool,            // 出している文書を https で取った
    saving: Rc<RefCell<Option<download::Saving>>>, // 受け取っているファイル（保存するか聞いたダイアログからも置く）
}

fn title(doc: &Document) -> String {
    let Some(node) = doc.descendants(doc.root()).find(|&n| doc.is_html(n, names::TITLE)) else { return String::new() };
    let text = doc.text_content(node).unwrap_or_default();
    let mut out = String::new();
    for word in text.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

// ポインタの下の要素から、いちばん近いリンクの URL
fn link_under(frame: &Frame) -> Option<String> {
    let screen = frame.screen.borrow();
    let doc = screen.doc()?;
    let mut at = frame.hover;
    while let Some(n) = at {
        if doc.kind(n) == NodeKind::Element && (doc.is_html(n, names::A) || doc.is_html(n, names::AREA)) {
            let href = doc.attr(n, names::HREF)?;
            return net::join(&frame.url, href).map(|url| String::from(url.as_str()));
        }
        at = doc.flat_parent(n);
    }
    None
}

pub(crate) fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn local_preview(url: &Url) -> Option<(&'static str, String)> {
    if url.scheme() != "file" {
        return None;
    }
    let path = fetch::url::percent_decode(url.path().as_bytes());
    let name = core::str::from_utf8(&path).ok()?.rsplit('/').next()?;
    let kind = net::local_type(name);
    (kind.starts_with("image/") || matches!(kind, "video/mp4" | "application/pdf")).then(|| (kind, escape(name)))
}

pub(crate) fn image_page(url: &Url, name: &str, bytes: &[u8]) -> String {
    let src = escape(url.as_str());
    let size = if svg::is_svg(bytes) {
        paint::vector::plan(bytes, url.fragment().unwrap_or(""), None, 64, u32::MAX).map(|plan| plan.asked)
    } else {
        image::size(bytes)
    };
    let sizing = size.filter(|&(w, h)| w > 0 && h > 0).map_or_else(String::new, |(w, h)| {
        let fit_width = 100.0 * f64::from(w) / f64::from(h);
        format!("width:min({w}px,{fit_width:.5}vh);aspect-ratio:{w}/{h}")
    });
    format!(
        "<!doctype html><meta charset=utf-8><title>{name}</title>\
<style>body{{margin:0;background:#27292c}}\
img{{display:block;margin:0 auto;max-width:100%;color:white}}</style>\
<img src=\"{src}\" alt=\"{name}\" style=\"{sizing}\">"
    )
}

pub(crate) fn text_page(text: &str) -> String {
    format!("<!doctype html><meta charset=utf-8><pre style=\"white-space:pre-wrap\">{}</pre>", escape(text))
}

fn video_page(name: &str) -> String {
    let error = kingy::tr("This video cannot be played.", "この動画は再生できません。");
    let viewer = include_str!("video_view.html");
    format!(
        "<!doctype html><meta charset=utf-8><title>{name}</title>\
<body>{viewer}<p id=\"error\" role=\"status\" hidden>{error}</p>"
    )
}

// つながらなかったときに出すページ
fn error_page(url: &Url, message: &str) -> String {
    let host = escape(url.host().unwrap_or(url.as_str()));
    format!(
        "<!doctype html><meta charset=utf-8><title>{host}</title>\
<style>body{{margin:0;padding:64px 48px;font:14px/22px sans-serif;color:#1a1c20}}h1{{margin:0 0 12px;font-size:18px;line-height:26px}}p{{margin:0 0 12px;color:#454b57}}code{{color:#1a1c20}}</style>\
<h1>{}</h1><p><code>{}</code></p><p>{}</p>",
        kingy::tr("This site can't be reached", "このサイトに接続できません"),
        escape(url.as_str()),
        escape(message)
    )
}

// 開いたのがページではないファイルなら、downloads/ に保存するか聞く。保存するなら slot に置いて、受け取り始める。
// head は、もう受け取った分
fn save_dialog(file: Download, head: Vec<u8>, slot: Rc<RefCell<Option<download::Saving>>>) -> DialogRequest {
    let size = file.size.map_or(String::new(), |size| format!(" ({})", download::size_text(size)));
    let japanese = kingy::language() == kingy::Language::Japanese;
    let name = download::short(&file.name);
    let text = match (file.is_pdf(), japanese) {
        // 開けるのに聞くのは、大きすぎるときだけ
        (true, true) => format!("{name}{size} は大きいため、保存しないと開けません。保存しますか？"),
        (true, false) => format!("{name}{size} is too large to open without saving. Save it?"),
        (false, true) => format!("{name}{size} を保存しますか？"),
        (false, false) => format!("Save {name}{size}?"),
    };
    DialogRequest {
        title: "WebTraveler".into(),
        text,
        warning: false,
        buttons: vec![kingy::tr("Save", "保存").into(), kingy::tr("Cancel", "キャンセル").into()],
        default: 0, cancel: 1, field: None,
        callback: Box::new(move |frame, button, _| {
            if button != 0 {
                return;
            }
            match download::Saving::start(file, &head) {
                Ok(saving) => *slot.borrow_mut() = Some(saving),
                Err(message) => frame.dialogs(vec![save_failed(message)]),
            }
        }),
    }
}

fn save_failed(message: String) -> DialogRequest {
    let text = kingy::tr("Could not save the file.", "保存できませんでした");
    DialogRequest {
        title: "WebTraveler".into(),
        text: if message.is_empty() { text.into() } else { format!("{text} ({message})") },
        warning: true, buttons: vec!["OK".into()], default: 0, cancel: 0, field: None,
        callback: Box::new(|_, _, _| {}),
    }
}

pub(crate) fn json_str(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

impl Page {
    pub fn new(scale: u32) -> Page {
        let blank = Url::parse("about:blank", None).expect("about:blank");
        Page {
            frame: Frame::new(blank, [0, 0, 0, 0], scale, None),
            current: None,
            past: Vec::new(),
            future: Vec::new(),
            load: None,
            before: None,
            pdf: None,
            failed: false,
            secure: false,
            saving: Rc::new(RefCell::new(None)),
        }
    }

    fn going(&self) -> Option<&Go> {
        match &self.load {
            Some(Load::Waiting(go) | Load::Fetching(_, go) | Load::Receiving(_, go)) => Some(go),
            _ => None,
        }
    }

    pub fn state(&self) -> State {
        let shown = match self.going() {
            Some(go) if go.asked => self.before.as_ref().and_then(|(current, ..)| current.as_ref()),
            _ => self.current.as_ref(),
        };
        let going = self.going().filter(|go| !go.asked);
        let url = going.map(|go| &go.to.url).or(shown.map(|entry| &entry.url)).map_or(String::new(), |url| String::from(url.as_str()));
        let secure = String::from(if self.secure && going.is_none() { "secure" } else { "none" });
        let link = link_under(self.frame.innermost()).unwrap_or_default();
        State {
            title: shown.map_or(String::new(), |entry| entry.title.clone()),
            loading: self.load.is_some(),
            progress: match self.load {
                Some(Load::Waiting(..)) => 0,
                Some(Load::Fetching(..)) => 30,
                Some(Load::Receiving(..)) => 45,
                Some(Load::Images) => 60,
                None => 100,
            },
            back: !self.past.is_empty(),
            forward: !self.future.is_empty(),
            secure,
            link,
            url,
            findable: self.pdf.is_none(),
            found: self.frame.found(),
            ..self.download_state()
        }
    }

    fn download_state(&self) -> State {
        let saving = self.saving.borrow();
        let Some(saving) = saving.as_ref() else { return State::default() };
        State {
            download: saving.name.clone(),
            downloaded: saving.shown.0,
            download_size: saving.total.unwrap_or(0),
            download_rate: saving.shown.1,
            ..State::default()
        }
    }

    // 受け取っているファイルを、待たずに少し進める
    pub fn pump_download(&mut self) {
        let Some(saving) = self.saving.borrow_mut().take() else { return };
        match saving.pump() {
            Ok(saving) => *self.saving.borrow_mut() = Some(saving),
            Err(Ok(())) => {}
            Err(Err(message)) => self.frame.dialogs(vec![save_failed(message)]),
        }
    }

    pub fn history_json(&self) -> String {
        let entry = |e: &Entry, current: bool| format!("{{\"url\":{},\"title\":{},\"current\":{current}}}", json_str(e.url.as_str()), json_str(&e.title));
        let mut items: Vec<String> = self.past.iter().map(|e| entry(e, false)).collect();
        if let Some(e) = &self.current {
            items.push(entry(e, true));
        }
        items.extend(self.future.iter().rev().map(|e| entry(e, false)));
        format!("[{}]", items.join(","))
    }

    // 今のページを履歴に入れる形にする
    fn leave(&mut self) -> Option<Entry> {
        let mut entry = self.current.take()?;
        if !self.failed {
            entry.scroll = self.pdf.as_ref().map_or(Some(self.frame.scroll), |pdf| pdf.place.get());
        }
        Some(entry)
    }

    // 履歴を変える前に呼ぶ。続けて移ったときは、最初の前を覚えておく
    fn remember(&mut self) {
        if self.before.is_none() {
            self.before = Some((self.current.clone(), self.past.clone(), self.future.clone()));
        }
    }

    pub fn navigate(&mut self, to: Visiting, replace: bool) {
        if !to.allowed() {
            return;
        }
        self.remember();
        if let Some(entry) = self.leave() {
            if !replace {
                self.past.push(entry);
            }
        }
        self.future.clear();
        let asked = to.from.is_some();
        self.load = Some(Load::Waiting(Go { to, scroll: None, asked }));
    }

    // asked は、ページが頼んだとき
    fn back(&mut self, asked: bool) {
        if self.past.is_empty() {
            return;
        }
        self.remember();
        let Some(entry) = self.past.pop() else { return };
        if let Some(now) = self.leave() {
            self.future.push(now);
        }
        self.load = Some(Load::Waiting(Go { to: Visiting::user(entry.url), scroll: entry.scroll, asked }));
    }

    fn forward(&mut self, asked: bool) {
        if self.future.is_empty() {
            return;
        }
        self.remember();
        let Some(entry) = self.future.pop() else { return };
        if let Some(now) = self.leave() {
            self.past.push(now);
        }
        self.load = Some(Load::Waiting(Go { to: Visiting::user(entry.url), scroll: entry.scroll, asked }));
    }

    fn reload(&mut self, asked: bool) {
        if self.current.is_none() {
            return;
        }
        self.remember();
        let Some(entry) = self.leave() else { return };
        self.load = Some(Load::Waiting(Go { to: Visiting::user(entry.url), scroll: entry.scroll, asked }));
    }

    fn stop(&mut self) {
        match self.load.take() {
            Some(Load::Waiting(go) | Load::Fetching(_, go) | Load::Receiving(_, go)) => {
                self.stop_document_at(go.to.url);
            }
            Some(Load::Images) => self.frame.screen.borrow_mut().stop_images(),
            _ => {}
        }
    }

    // 文書の読み込みをやめて、出ている前のページに履歴を戻す
    fn stop_document_at(&mut self, url: Url) {
        net::forget_ahead();
        if let Some((current, past, future)) = self.before.take() {
            (self.current, self.past, self.future) = (current, past, future);
        }
        if self.current.is_none() {
            // まだ何も出していない。行き先だけ覚えておく
            self.current = Some(Entry { url, title: String::new(), scroll: None });
        }
    }

    pub fn op(&mut self, op: WebviewOp) {
        match op {
            WebviewOp::Navigate(text) => {
                let base = self.current.as_ref().map(|entry| entry.url.clone());
                let url = match &base {
                    Some(base) => net::join(base, &text),
                    None => net::parse(&text),
                };
                if let Some(url) = url {
                    self.navigate(Visiting::user(url), false);
                }
            }
            WebviewOp::Back => self.back(false),
            WebviewOp::Forward => self.forward(false),
            WebviewOp::Reload => self.reload(false),
            WebviewOp::Stop => self.stop(),
            WebviewOp::CancelDownload => {
                if let Some(saving) = self.saving.borrow_mut().take() {
                    saving.cancel();
                }
            }
            WebviewOp::Edit(command) => self.frame.command(&command),
            WebviewOp::Find(to, text) => self.frame.find(to, &text),
        }
    }

    // 読み込みを待っている
    pub fn waiting(&self) -> bool {
        matches!(self.load, Some(Load::Waiting(..)))
    }

    // 文書を取ってくる途中（step で進める）
    pub fn loading_document(&self) -> bool {
        matches!(self.load, Some(Load::Waiting(..) | Load::Fetching(..) | Load::Receiving(..)))
    }

    // 待っていた読み込みをする（終わるまで戻らない）
    pub fn fetch(&mut self, view: &Viewport) {
        self.fetch_with(view, |to| net::visit(to, |_| {}));
    }

    // 文書の読み込みを、待たずに少し進める。届いたら出す
    pub fn step(&mut self, view: &Viewport) {
        match self.load.take() {
            Some(Load::Waiting(go)) if !matches!(local_preview(&go.to.url), Some(("video/mp4", _))) => {
                self.load = Some(Load::Fetching(net::Visit::start(go.to.clone()), go));
            }
            Some(Load::Waiting(go)) => self.open(view, go, None),
            Some(Load::Fetching(mut visit, go)) => match visit.poll() {
                Some(result) => {
                    // 先読みしているスクリプトと画像は、ページの JS が受け取る
                    self.frame.early = visit.take_early();
                    self.open(view, go, Some(result));
                }
                None => self.load = Some(Load::Fetching(visit, go)),
            },
            Some(Load::Receiving(mut receiving, go)) => match receiving.poll() {
                // 大きさが分からないまま受け取っていたら、大きすぎた
                _ if receiving.body.len() > pdf_view::MAX_SIZE => self.ask_to_save(view, go.to.url, receiving.file, receiving.body),
                Some(result) => {
                    let Receiving { file, body, .. } = *receiving;
                    let (shown, name) = (file.url().clone(), file.name.clone());
                    let (url, scroll) = (go.to.url, go.scroll);
                    match file.finish(result) {
                        Ok(()) => self.open_pdf(view, shown, &name, pdf::Source::whole(body), Some(name.clone()), scroll),
                        Err(message) => self.show_error(view, url.clone(), &error_page(&url, &message), scroll),
                    }
                }
                None => self.load = Some(Load::Receiving(receiving, go)),
            },
            load => self.load = load,
        }
    }

    fn open_pdf(&mut self, view: &Viewport, url: Url, name: &str, source: pdf::Source, save: Option<String>, scroll: Option<u32>) {
        let viewer = Viewer::open(source, save, scroll);
        self.frame.pdf = Some(viewer.clone());
        self.show(view, url, &[], viewer.page(name).as_bytes(), None);
        self.pdf = Some(viewer);
    }

    // ページは変えずに、保存するか聞く
    fn ask_to_save(&mut self, view: &Viewport, url: Url, file: Download, head: Vec<u8>) {
        let first = self.before.as_ref().map_or(&self.current, |before| &before.0).is_none();
        self.stop_document_at(url.clone());
        if first {
            // ダイアログは文書の上に出す
            self.show(view, url, &[], b"", None);
        }
        let dialog = if self.saving.borrow().is_some() {
            save_failed(String::from(kingy::tr("Another file is being downloaded.", "ほかのファイルをダウンロードしています")))
        } else {
            save_dialog(file, head, self.saving.clone())
        };
        self.frame.dialogs(vec![dialog]);
    }

    // ホストが明示的に開いたファイルだけをトップレベルの文書として渡せるようにする。
    pub fn fetch_with(&mut self, view: &Viewport, visit: impl FnOnce(Visiting) -> Result<Opened, String>) {
        let Some(Load::Waiting(go)) = self.load.take() else { return };
        let result = (!matches!(local_preview(&go.to.url), Some(("video/mp4", _)))).then(|| visit(go.to.clone()));
        self.open(view, go, result);
    }

    // 取ってきた結果を出す。result が None なら動画の再生ページ
    fn open(&mut self, view: &Viewport, go: Go, result: Option<Result<Opened, String>>) {
        let (url, scroll) = (go.to.url.clone(), go.scroll);
        let mut headers = Vec::new();
        let preview = local_preview(&url);
        let (shown_url, html) = if let (Some((_, name)), None) = (&preview, &result) {
            (url.clone(), video_page(name).into_bytes())
        } else {
            match result.unwrap_or_else(|| Err(String::new())) {
                Ok(Opened::Page(response)) if response.html => {
                    headers = response.headers;
                    (response.url, response.body)
                }
                Ok(Opened::Page(response)) => {
                    if let Some(("application/pdf", name)) = &preview {
                        return self.open_pdf(view, response.url, name, pdf::Source::whole(response.body), None, scroll);
                    }
                    let html = if let Some((_, name)) = &preview {
                        image_page(&response.url, name, &response.body)
                    } else {
                        text_page(&String::from_utf8_lossy(&response.body))
                    };
                    (response.url, html.into_bytes())
                }
                Ok(Opened::File(file)) if file.is_pdf() && file.size.is_none_or(|size| size <= pdf_view::MAX_SIZE as u64) => {
                    let receiving = Receiving { file, body: Vec::new(), buf: vec![0u8; 64 << 10] };
                    self.load = Some(Load::Receiving(Box::new(receiving), go));
                    return;
                }
                Ok(Opened::File(file)) => return self.ask_to_save(view, url, file, Vec::new()),
                Ok(Opened::Pdf(shown, source)) => {
                    let name = preview.map_or(String::new(), |(_, name)| name);
                    return self.open_pdf(view, shown, &name, source, None, scroll);
                }
                Err(message) => return self.show_error(view, url.clone(), &error_page(&url, &message), scroll),
            }
        };
        self.show(view, shown_url, &headers, &html, scroll);
    }

    // 読み込めなかったことを伝えるページ。戻す位置は、読み込めたときのために残す
    fn show_error(&mut self, view: &Viewport, url: Url, html: &str, scroll: Option<u32>) {
        self.show(view, url, &[], html.as_bytes(), None);
        self.failed = true;
        self.secure = false;
        if let Some(entry) = &mut self.current {
            entry.scroll = scroll;
        }
    }

    // headers は文書の応答のヘッダー（CSP などを読む）
    fn show(&mut self, view: &Viewport, shown_url: Url, headers: &[(String, String)], html: &[u8], scroll: Option<u32>) {
        self.pdf = None;
        self.failed = false;
        self.secure = shown_url.scheme() == "https";
        if let Err(message) = self.frame.show(shown_url.clone(), headers, html, HEAP_LIMIT, view) {
            self.secure = false;
            let _ = self.frame.show(shown_url.clone(), &[], error_page(&shown_url, &message).as_bytes(), HEAP_LIMIT, view);
        }
        if let Some(scroll) = scroll {
            self.frame.scroll = scroll;
        }
        net::forget_ahead();
        let title = self.frame.screen.borrow().doc().map(title).unwrap_or_default();
        self.current = Some(Entry { url: shown_url, title, scroll: None });
        self.before = None;
        self.load = Some(Load::Images);
    }

    // ページに頼まれたこと
    pub fn requests(&mut self, requests: Requests) {
        if let Some(dialog) = requests.link_dialog {
            self.frame.dialogs(vec![dialog]);
        }
        // 次の文書を取っている間は、前のページの履歴の書き換えは受けない
        if let Some((url, scroll)) = requests.pushed.filter(|_| !self.loading_document()).and_then(|(url, scroll)| Some((Url::parse(&url, None).ok()?, scroll))) {
            let ratio = self.frame.screen.borrow().scale64() as f64 / 64.0;
            if let Some(mut entry) = self.leave() {
                entry.scroll = entry.scroll.map(|_| (scroll * ratio + 0.5) as u32); // 今の位置は、もう # の指すところに動いている
                self.past.push(entry);
            }
            self.future.clear();
            self.frame.url = url.clone();
            self.current = Some(Entry { url, title: String::new(), scroll: None });
        }
        if let Some(to) = requests.open {
            return self.navigate(to, false);
        }
        if let Some((form_node, submitter)) = requests.submit {
            let submission = {
                let screen = self.frame.screen.borrow();
                screen.doc().ok_or("no page").and_then(|doc| form::submission(doc, submitter.unwrap_or(form_node), &self.frame.url))
            };
            if let Ok(form::Submission { url, body }) = submission {
                self.navigate(Visiting { url, body, form: true, from: Some(self.frame.initiator()) }, false);
            }
            return;
        }
        if let Some((target, replace)) = requests.navigate {
            if let Ok(url) = Url::parse(&target, None) {
                self.navigate(Visiting { url, body: None, form: false, from: Some(self.frame.initiator()) }, replace);
            }
            return;
        }
        if requests.reload {
            return self.reload(true);
        }
        if requests.history < 0 {
            self.back(true);
        } else if requests.history > 0 {
            self.forward(true);
        }
    }

    // 題名と、読み込みの終わりを見る
    pub fn follow(&mut self) {
        if matches!(self.load, Some(Load::Images)) && !self.frame.busy() {
            self.load = None;
        }
        let title = self.frame.screen.borrow().doc().map(title);
        if let (Some(entry), Some(title)) = (self.current.as_mut(), title) {
            entry.title = title;
        }
    }
}


// 親（アプリ）と子（ページ）の間の知らせ。1 byte 目が種類
pub mod message {
    // 親から子へ
    pub const SIZE: u8 = b'g';     // 幅 高さ 倍率（画素、%）
    pub const NAVIGATE: u8 = b'n'; // 行き先
    pub const BACK: u8 = b'b';
    pub const FORWARD: u8 = b'f';
    pub const RELOAD: u8 = b'r';
    pub const STOP: u8 = b's';
    pub const CANCEL_DOWNLOAD: u8 = b'x';
    pub const EDIT: u8 = b'e'; // undo・redo・cut・copy・paste・selectAll
    pub const FIND: u8 = b'/'; // 探す字
    pub const FIND_NEXT: u8 = b'>';
    pub const FIND_PREVIOUS: u8 = b'<';
    pub const FOCUS: u8 = b'F';
    pub const BLUR: u8 = b'B';
    // 子から親へ
    pub const STATE: u8 = b'S';    // State::encode
    pub const HISTORY: u8 = b'H';  // 履歴の JSON
    pub const KEY: u8 = b'K';      // ページが使わなかったキー
    pub const PRESSED: u8 = b'P';  // ページの中でボタンを押した（フォーカスを移す）
}

// キーと Shift・Ctrl・Alt、テンキーのキーかどうかを 3 byte にする（Click は送らない）
pub fn encode_key(key: Key, mods: (bool, bool, bool), numpad: bool) -> Option<[u8; 3]> {
    let (code, value) = match key {
        Key::Character(c) => (0, c),
        Key::Enter => (1, 0),
        Key::Backspace => (2, 0),
        Key::Delete => (3, 0),
        Key::Tab => (4, 0),
        Key::BackTab => (5, 0),
        Key::Escape => (6, 0),
        Key::Up => (7, 0),
        Key::Down => (8, 0),
        Key::Left => (9, 0),
        Key::Right => (10, 0),
        Key::Home => (11, 0),
        Key::End => (12, 0),
        Key::PageUp => (13, 0),
        Key::PageDown => (14, 0),
        Key::ShiftLeft => (15, 0),
        Key::ShiftRight => (16, 0),
        Key::F1 => (17, 0),
        Key::F2 => (18, 0),
        Key::F3 => (19, 0),
        Key::F4 => (20, 0),
        Key::F5 => (21, 0),
        Key::F6 => (22, 0),
        Key::F7 => (23, 0),
        Key::F8 => (24, 0),
        Key::F9 => (25, 0),
        Key::F10 => (26, 0),
        Key::F11 => (27, 0),
        Key::F12 => (28, 0),
        Key::Kana(None) => (29, 0),
        Key::Kana(Some(on)) => (30, on as u8),
        Key::Click { .. } | Key::Meta => return None, // Meta はシェルにだけ届く
    };
    Some([code, value, mods.0 as u8 | (mods.1 as u8) << 1 | (mods.2 as u8) << 2 | (numpad as u8) << 3])
}

pub fn decode_key(bytes: &[u8]) -> Option<(Key, (bool, bool, bool), bool)> {
    let [code, value, mods] = *bytes else { return None };
    const KEYS: [Key; 29] = [
        Key::Character(0), Key::Enter, Key::Backspace, Key::Delete, Key::Tab, Key::BackTab, Key::Escape, Key::Up, Key::Down,
        Key::Left, Key::Right, Key::Home, Key::End, Key::PageUp, Key::PageDown, Key::ShiftLeft, Key::ShiftRight, Key::F1,
        Key::F2, Key::F3, Key::F4, Key::F5, Key::F6, Key::F7, Key::F8, Key::F9, Key::F10, Key::F11, Key::F12,
    ];
    let key = match code {
        0 => Key::Character(value),
        29 => Key::Kana(None),
        30 => Key::Kana(Some(value != 0)),
        code => *KEYS.get(code as usize)?,
    };
    Some((key, (mods & 1 != 0, mods & 2 != 0, mods & 4 != 0), mods & 8 != 0))
}

// アドレス欄・閉じる・新しいウィンドウ・戻る・進むは、アプリが先に受け取る
pub fn reserved(key: Key, mods: (bool, bool, bool)) -> bool {
    let (_, ctrl, alt) = mods;
    ctrl && matches!(key, Key::Character(b'l' | b'w' | b'n' | b'L' | b'W' | b'N')) || alt && matches!(key, Key::Left | Key::Right)
}

fn send(kind: u8, body: &[u8]) {
    let mut data = Vec::with_capacity(1 + body.len());
    data.push(kind);
    data.extend_from_slice(body);
    // 親の受け取りが追いつくまで待つ
    while !kingy::send(0, &data) {
        if kingy::parent().is_none() {
            kingy::exit(0);
        }
    }
}

// 子のタスクとして、親の <k-webview> の中のページを動かす（親が終われば、カーネルが終わらせる）
pub fn run() -> ! {
    let Some(mut surface) = kingy::surface() else { kingy::exit(1) };
    let mut page = Page::new(surface.scale as u32);
    let mut keyboard = Keyboard::new();
    let mut buf = vec![0u8; 64 << 10];
    let mut size = (0usize, 0usize);
    let mut told = State::default();
    let mut told_history = String::new();
    let mut moved: Option<(Point, i32)> = None;
    loop {
        // 親からの知らせ
        while let Some(Received::Message(n)) = kingy::receive(0, &mut buf) {
            let data = &buf[..n.min(buf.len())];
            let Some((&kind, body)) = data.split_first() else { continue };
            let text = core::str::from_utf8(body).unwrap_or("");
            match kind {
                message::SIZE => {
                    let v: Vec<usize> = text.split(' ').filter_map(|s| s.parse().ok()).collect();
                    if let [w, h, scale] = v[..] {
                        if surface.scale != scale {
                            if let Some(s) = kingy::surface() {
                                surface = s;
                            }
                        }
                        size = (w.min(surface.width), h.min(surface.height));
                        let view = Viewport { screen: (surface.width as u64, surface.height as u64), outer: None };
                        page.frame.place([0, 0, size.0 as i32, size.1 as i32], scale as u32, &view);
                        page.frame.invalidate();
                    }
                }
                message::NAVIGATE => page.op(WebviewOp::Navigate(String::from(text))),
                message::BACK => page.op(WebviewOp::Back),
                message::FORWARD => page.op(WebviewOp::Forward),
                message::RELOAD => page.op(WebviewOp::Reload),
                message::STOP => page.op(WebviewOp::Stop),
                message::CANCEL_DOWNLOAD => page.op(WebviewOp::CancelDownload),
                message::EDIT => page.op(WebviewOp::Edit(String::from(text))),
                message::FIND => page.op(WebviewOp::Find(Find::Here, String::from(text))),
                message::FIND_NEXT => page.op(WebviewOp::Find(Find::Next, String::from(text))),
                message::FIND_PREVIOUS => page.op(WebviewOp::Find(Find::Previous, String::from(text))),
                message::BLUR => page.frame.blur(),
                message::FOCUS => page.frame.refocus(),
                _ => {}
            }
        }
        // キーとマウス（カーネルは、このページに向いたものだけを渡す）
        while let Some(code) = kingy::get_key_code() {
            let Some(key) = keyboard.process(code) else { continue };
            let mods = (keyboard.shift_pressed(), keyboard.ctrl_pressed(), keyboard.alt_pressed());
            let numpad = keyboard.numpad();
            if reserved(key, mods) || !page.frame.key(key, mods, numpad) {
                if let Some(bytes) = encode_key(key, mods, numpad) {
                    send(message::KEY, &bytes);
                }
            }
        }
        while let Some(event) = kingy::poll_pointer_event() {
            let px = |v: i64| (v * surface.scale as i64 / 100) as i32;
            if let Some(scroll) = kingy::scroll_event(event) {
                if let Some((at, buttons)) = moved.take() {
                    page.frame.pointer_move(Some(at), buttons);
                }
                let at = Point { x: px(scroll.x), y: px(scroll.y) };
                page.frame.scroll_fine(at, (scroll.dx, scroll.dy), (keyboard.shift_pressed(), keyboard.ctrl_pressed()));
                continue;
            }
            let Some(pointer) = kingy::pointer_event(event) else { break };
            let at = Point { x: px(pointer.x), y: px(pointer.y) };
            let buttons = i32::from(pointer.left) | i32::from(pointer.right) << 1;
            if pointer.kind == PointerKind::Move {
                moved = Some((at, buttons));
                continue;
            }
            if let Some((at, buttons)) = moved.take() {
                page.frame.pointer_move(Some(at), buttons);
            }
            if matches!(pointer.kind, PointerKind::Down(_)) {
                send(message::PRESSED, &[]);
            }
            let mods = (keyboard.shift_pressed(), keyboard.ctrl_pressed());
            page.frame.pointer(pointer.kind, at, mods);
        }
        if let Some((at, buttons)) = moved.take() {
            page.frame.pointer_move(Some(at), buttons);
        }
        if size.0 == 0 || size.1 == 0 {
            continue; // 場所が決まるまで待つ
        }
        let view = Viewport { screen: (surface.width as u64, surface.height as u64), outer: None };
        let draw = |page: &mut Page, surface: &mut Surface| {
            // ダイアログはページの表示領域の中央に置く
            let (width, height, stride) = (size.0.min(surface.width), size.1.min(surface.height), surface.stride);
            if let Some([x, y, w, h]) = page.frame.draw(surface.pixels(), width, height, stride) {
                let (x0, y0) = (x.max(0), y.max(0));
                let (x1, y1) = ((x + w).min(width as i32), (y + h).min(height as i32));
                if x1 > x0 && y1 > y0 && !surface.present(x0 as usize, y0 as usize, (x1 - x0) as usize, (y1 - y0) as usize) {
                    return false;
                }
            }
            true
        };
        if page.loading_document() {
            // 待たずに進める。届くまでは前のページを動かし続ける
            page.step(&view);
        }
        page.pump_download();
        if let Some(requests) = page.frame.tick(&view) {
            page.requests(requests);
        }
        page.follow();
        let state = page.state();
        if state != told {
            send(message::STATE, &state.encode());
            told = state;
        }
        let history = page.history_json();
        if history != told_history {
            send(message::HISTORY, history.as_bytes());
            told_history = history;
        }
        if page.frame.needs_draw() && !draw(&mut page, &mut surface) {
            // 画面の大きさが変わって、借り直す
            if let Some(s) = kingy::surface() {
                surface = s;
                page.frame.invalidate();
            }
        }
    }
}
