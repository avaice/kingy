// <k-webview> の中のページ。アプリと同じプロセスで動かすか（view.rs）、子のタスクとして動かす（run）
use crate::api::{DialogCallback, DialogRequest, Find, Static, WebviewOp};
use crate::{download, files, hsts};
use crate::form;
use crate::frame::{Frame, Viewport};
use crate::guard::{Visiting, decode_limit, encode_limit, outer};
use crate::live::{self, HEAP_LIMIT, Requests};
use crate::modal;
use crate::net::{self, Download, Opened, Url};
use crate::passkey;
use crate::pdf_view::{self, Viewer};
use crate::pulse;
use crate::swipe::Swipe;
use crate::wire::{self, Fields, Reader};
use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::rc::Rc;
use core::cell::{Cell, RefCell, UnsafeCell};
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use engine::{Document, NodeKind, names};
use kingy::keyboard::Key;
use kingy::{PointerKind, ScrollPhase, Surface};
use ui::Point;
use web::location::{HistoryEntry, HistoryStep};
use web::security::{Client, Space};

// アプリに伝えるものの上限（個数のほかは byte）
const TITLE_MAX: usize = 1024;
const LINK_MAX: usize = 2048;
const URL_MAX: usize = 64 << 10;
const HISTORY_MAX: usize = 50;
const ASK_MAX: usize = 4096; // ダイアログの文の 1 つ
const AMEND_MS: f64 = 250.0; // 引き継いだ移動の間に、スクロール位置を伝え直す間隔
pub const LAUNCH_MAX: usize = 1024; // 起動するときの引数の上限（byte。カーネルが決めている）

// 戻る・進むの 1 つ分
#[derive(Clone)]
struct Entry {
    document: u32, // 同じ文書の項目は同じ番号
    url: Url,
    title: String,
    state: String,       // history.state（web::location::HistoryEntry の形）
    manual: bool,        // history.scrollRestoration が manual
    scroll: Option<u32>, // 戻す位置。まだ離れていなければ None
    across: i32,         // 戻す位置の横
    limit: Option<Client>, // ページやリダイレクトで移ったとき、つなぐ相手を制限する文書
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
    pub blocked: bool,  // サイトの設定で、新しいウィンドウを開かなかった
    pub found: String, // ページ内検索の「何番目/いくつ」（探していなければ空）
    pub passkey: String, // スマートフォンのパスキーを待つ段階（passkey::Shown）。待っていなければ空
    pub passkey_site: String,
    pub passkey_code: String,
    pub passkey_id: u64, // passkey::Shown の id と acted
    pub passkey_acted: u64,
    pub limit: String, // url を開き直すとき、つなぐ相手を制限する文書（guard::encode_limit）
}

impl State {
    // 子のタスクから親へ送る形
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Fields::default();
        for text in [&self.url, &self.title, &self.secure, &self.link, &self.download, &self.found, &self.passkey, &self.passkey_site, &self.passkey_code, &self.limit] {
            out.text(text);
        }
        for number in [self.loading.into(), self.progress.into(), self.back.into(), self.forward.into(), self.downloaded, self.download_size, self.download_rate, self.findable.into(), self.blocked.into(), self.passkey_id, self.passkey_acted] {
            out.number(number);
        }
        out.0
    }

    pub fn decode(bytes: &[u8]) -> Option<State> {
        let mut from = Reader(bytes);
        let state = State {
            url: from.text()?,
            title: from.text()?,
            secure: from.text()?,
            link: from.text()?,
            download: from.text()?,
            found: from.text()?,
            passkey: from.text()?,
            passkey_site: from.text()?,
            passkey_code: from.text()?,
            limit: from.text()?,
            loading: from.number()? != 0,
            progress: from.number()? as u32,
            back: from.number()? != 0,
            forward: from.number()? != 0,
            downloaded: from.number()?,
            download_size: from.number()?,
            download_rate: from.number()?,
            findable: from.number()? != 0,
            blocked: from.number()? != 0,
            passkey_id: from.number()?,
            passkey_acted: from.number()?,
        };
        from.0.is_empty().then_some(state)
    }
}

// 読み込んだ文書を、履歴のどこに入れるか
#[derive(Clone, Copy)]
enum Place {
    Push,
    Replace,
    Traverse(usize),
    Reload,
}

// ページの移動
#[derive(Clone)]
struct Go {
    to: Visiting,
    place: Place,
    asked: bool,  // 出ているページが頼んだ（出るまでは、行き先を見せない）
    active: bool, // 頼んだとき、利用者がページを操作したところだった
}

// 出す文書を取ってきた所
struct Source {
    url: Url,
    space: Space,
    limit: Option<Client>, // 開き直すとき、つなぐ相手を制限する文書
}

impl Source {
    fn of(to: &Visiting) -> Source {
        Source { url: to.url.clone(), space: Space::default(), limit: to.limit() }
    }
}

// 別の子のタスクへ引き継ぐ移動（files::confine）。履歴と、これからする移動
pub struct Handover {
    entries: Vec<Entry>,
    index: usize,
    documents: u32,
    declined: bool,
    go: Go,
}

impl Handover {
    // 大きすぎて送れなければ、history.state、離れた履歴の順に捨てる。それでも送れなければ None
    pub fn encode(mut self) -> Option<Vec<u8>> {
        let limits = |entry: &Entry| encode_limit(entry.limit.as_ref()).len();
        let size = |entry: &Entry| entry.url.as_str().len() + entry.title.len() + entry.state.len() + limits(entry) + 64;
        let mut sizes: Vec<usize> = self.entries.iter().map(size).collect();
        let mut total: usize = sizes.iter().sum();
        if total > wire::LIMIT / 2 {
            self.entries.iter_mut().for_each(|entry| entry.state = String::new());
            sizes = self.entries.iter().map(size).collect();
            total = sizes.iter().sum();
        }
        let to = if let Place::Traverse(to) = self.go.place { to } else { self.index };
        let (mut first, mut last) = (0, self.entries.len());
        while total > wire::LIMIT / 2 {
            if first < self.index.min(to) {
                total -= sizes[first];
                first += 1;
            } else if last > self.index.max(to) + 1 {
                last -= 1;
                total -= sizes[last];
            } else {
                break;
            }
        }
        self.entries.truncate(last);
        self.entries.drain(..first);
        self.index -= first;
        if let Place::Traverse(to) = &mut self.go.place {
            *to -= first;
        }
        let mut out = Fields::default();
        out.number(self.documents.into()).number(self.index as u64).number(self.entries.len() as u64);
        for entry in &self.entries {
            out.number(entry.document.into()).text(entry.url.as_str()).text(&entry.title).text(&entry.state);
            out.number(entry.manual.into()).number(entry.scroll.map_or(0, |scroll| u64::from(scroll) + 1)).number((entry.across as u32).into()).text(&encode_limit(entry.limit.as_ref()));
        }
        let (place, to) = match self.go.place {
            Place::Push => (0, 0),
            Place::Replace => (1, 0),
            Place::Traverse(to) => (2, to),
            Place::Reload => (3, 0),
        };
        out.number(place).number(to as u64).number(self.go.asked.into()).number(self.go.active.into()).number(self.declined.into());
        self.go.to.pack(&mut out);
        (out.0.len() <= wire::LIMIT).then_some(out.0)
    }

    pub fn decode(bytes: &[u8]) -> Option<Handover> {
        let mut from = Reader(bytes);
        let documents = from.number()? as u32;
        let (index, count) = (from.number()? as usize, from.number()?);
        let mut entries = Vec::new();
        for _ in 0..count {
            entries.push(Entry {
                document: from.number()? as u32,
                url: Url::parse(&from.text()?, None).ok()?,
                title: from.text()?,
                state: from.text()?,
                manual: from.number()? != 0,
                scroll: from.number()?.checked_sub(1).map(|scroll| scroll as u32),
                across: from.number()? as u32 as i32,
                limit: decode_limit(&from.text()?),
            });
        }
        let place = match (from.number()?, from.number()? as usize) {
            (0, _) => Place::Push,
            (1, _) => Place::Replace,
            (2, to) if to < entries.len() => Place::Traverse(to),
            (3, _) if !entries.is_empty() => Place::Reload,
            _ => return None,
        };
        let (asked, active, declined) = (from.number()? != 0, from.number()? != 0, from.number()? != 0);
        let to = Visiting::unpack(&mut from)?;
        (index < entries.len().max(1)).then_some(Handover { entries, index, documents, declined, go: Go { to, place, asked, active } })
    }

    pub fn to(&self) -> &Url {
        &self.go.to.url
    }

    pub fn visiting(&mut self) -> &mut Visiting {
        &mut self.go.to
    }

    pub fn history(&self) -> Vec<&Url> {
        self.entries.iter().map(|entry| &entry.url).collect()
    }
}

// 引き継いだ移動で利用者に聞くこと。まだ画面に出ていない子の代わりに、親が出す
pub struct Asked {
    title: String,
    text: String,
    warning: bool,
    buttons: Vec<String>,
    default: usize,
    pub cancel: usize,
}

impl Asked {
    fn encode(request: &DialogRequest) -> Vec<u8> {
        let mut out = Fields::default();
        out.text(&request.title).text(&request.text).number(request.warning.into());
        out.number(request.default as u64).number(request.cancel as u64);
        for button in &request.buttons {
            out.text(button);
        }
        out.0
    }

    pub fn decode(body: &[u8]) -> Option<Asked> {
        let from = &mut Reader(body);
        let (title, text, warning) = (from.text()?, from.text()?, from.number()? != 0);
        let (default, cancel) = (from.number()? as usize, from.number()? as usize);
        let mut buttons = Vec::new();
        while !from.0.is_empty() {
            buttons.push(from.text()?);
        }
        let short = title.len() <= ASK_MAX && text.len() <= ASK_MAX && buttons.iter().all(|button| button.len() <= ASK_MAX);
        (short && buttons.len() <= 3 && default.max(cancel) < buttons.len()).then_some(Asked { title, text, warning, buttons, default, cancel })
    }

    pub fn dialog(&self, callback: DialogCallback) -> DialogRequest {
        let Asked { title, text, warning, buttons, default, cancel } = self;
        DialogRequest { title: title.clone(), text: text.clone(), warning: *warning, buttons: buttons.clone(), default: *default, cancel: *cancel, field: None, callback }
    }
}

// 開いた文書のスクロール位置を決める途中。文書が伸びるのを、読み終わるまで待つ
struct Restore {
    to: Option<u32>, // None なら、URL の # が指すところ
    found: bool,     // # が指すところに、一度は合わせた
    at: Option<(i32, u32)>, // 今までに戻せた位置。ほかから動かされたらやめる
}

// 読み込みの途中
enum Load {
    Waiting(Go),                  // 次に描いてから取ってくる
    Fetching(net::Visit, Go),     // 待たずに取っている。前のページは出したまま動かす
    Receiving(Box<Receiving>, Go), // PDF を受け取っている
    Asking(Box<Asking>, Go),      // LAN などへ移ってよいか、利用者に聞いている
    Elsewhere(Box<Elsewhere>, Go), // 別の子のタスクが読み込んでいる
    Images,                       // 文書は出した。画像を読んでいる
}

struct Asking {
    blocked: net::Blocked,
    question: Question,
}

#[derive(Default)]
struct Elsewhere {
    turn: u64,                  // HAND_OVER の番号
    asking: bool,               // 読み込みを止めて、利用者に聞いている
    scroll: (i32, Option<u32>), // 伝えた、今の項目のスクロール位置
    told: u64,                  // 伝えた時刻
    stale: bool,                // 伝えた後で、履歴が変わった
}

// 押し間違いを防いで、ダイアログで聞く
#[derive(Default)]
pub struct Question {
    shown: Option<Rc<Cell<Option<usize>>>>, // 出したダイアログの答え
    seen: u64, // ダイアログが見えていた時間
    last: u64, // 前に確かめた時刻
}

impl Question {
    // 出して、答えを待つ。答えたら、ボタンの番号を返す
    pub fn poll(&mut self, frame: &mut Frame, request: impl FnOnce(DialogCallback) -> DialogRequest, cancel: usize) -> Option<usize> {
        let now = kingy::ticks();
        let second = kingy::ticks_per_second();
        if modal::closed() > self.last {
            self.seen = 0;
        }
        // 出た直後や、手前のダイアログを閉じた直後の操作は、ほかに向けたものかもしれない。親に頼んだときは、親が確かめる
        let late = self.seen >= second / 2 || frame.relayed.is_some();
        // JS が長く動いた間の操作は、いつのものか分からないので、1 周を 0.1 秒までに数える
        if frame.dialog_drawn() {
            self.seen += (now - self.last).min(second / 10);
        }
        self.last = now;
        match self.shown.as_ref().and_then(|answer| answer.get()) {
            Some(button) if late || button == cancel => return Some(button),
            Some(_) => self.shown = None,
            None => {}
        }
        // ほかのダイアログが閉じてから出す
        if self.shown.is_none() && !frame.asking() {
            let answer = Rc::new(Cell::new(None));
            (self.shown, self.seen) = (Some(answer.clone()), 0);
            frame.dialogs(vec![request(Box::new(move |_, button, _| answer.set(Some(button))))]);
        }
        None
    }

    // 次に poll が要るまでの時間（ms）
    pub fn rest(&self) -> f64 {
        match self.shown.as_ref().map(|answer| answer.get()) {
            Some(Some(_)) => 0.0,
            // ほかのダイアログが閉じるのを待つか、見えていた時間を数える
            None => live::FRAME_MS,
            Some(None) if self.seen < kingy::ticks_per_second() / 2 => live::FRAME_MS,
            Some(None) => f64::INFINITY,
        }
    }

    // 出していれば閉じる
    pub fn close(&self, frame: &mut Frame) {
        if self.shown.as_ref().is_some_and(|answer| answer.get().is_none()) {
            frame.key(Key::Escape, (false, false, false), false);
        }
    }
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

// <k-webview> の中のページ。戻る・進むの履歴を持つ
pub struct Page {
    pub frame: Frame,
    entries: Vec<Entry>, // 履歴。まだ何も出していなければ空
    index: usize,        // 出しているもの
    documents: u32,      // 使った文書の番号の数
    load: Option<Load>,
    restore: Option<Restore>,
    pdf: Option<Rc<Viewer>>, // 出している PDF
    declined: bool,          // LAN などへの移動を利用者がやめた。操作なしで移った先でも残る
    failed: bool,            // 出しているのは、読み込めなかったことを伝えるページ
    secure: bool,            // 出している文書を https で取った
    saving: Rc<RefCell<Option<download::Saving>>>, // 受け取っているファイル（保存するか聞いたダイアログからも置く）
    blocked: bool,           // 出している文書で、サイトの設定により新しいウィンドウを開かなかった
    pub popups: Vec<String>, // 新しいウィンドウで開くもの（Visiting::encode）
    handover: bool, // このタスクでは開けない移動を、まだ親に頼んでいない
    handovers: u64, // 頼んだ数
    dropped: bool, // 別の子に頼んだ移動を、やめた
    vacant: bool, // 移動を引き継いで、まだ文書を出していない
    swipe: Swipe,
}

pub(crate) fn title(doc: &Document) -> String {
    let Some(node) = doc.descendants(doc.root()).find(|&n| doc.is_html(n, names::TITLE)) else { return String::new() };
    let text = doc.text_content(node).unwrap_or_default();
    let mut out = String::new();
    for word in text.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
        if out.len() > TITLE_MAX {
            return cut(&out, TITLE_MAX).into();
        }
    }
    out
}

// text の先頭の、max byte に収まる分
fn cut(text: &str, max: usize) -> &str {
    &text[..text.floor_char_boundary(max)]
}

// 見せる URL。長ければ、ホストが残るように、ユーザー名とパスワードを除いてから切る
pub fn shown_url(url: &Url, max: usize) -> String {
    let text = url.as_str();
    if text.len() <= max {
        return text.into();
    }
    let (name, password) = (url.username().len(), url.password().len());
    let user = name + if password > 0 { password + 1 } else { 0 };
    if user == 0 {
        return cut(text, max).into();
    }
    let start = url.scheme().len() + 3; // ://
    let rest = &text[start + user + 1..]; // @
    format!("{}{}", &text[..start], cut(rest, max - start))
}

// ポインタの下の要素から、いちばん近いリンクの URL（見せる分だけ）
fn link_under(frame: &Frame) -> Option<String> {
    let screen = frame.screen.borrow();
    let doc = screen.doc()?;
    let mut at = frame.hover;
    while let Some(n) = at {
        if doc.kind(n) == NodeKind::Element && (doc.is_html(n, names::A) || doc.is_html(n, names::AREA)) {
            let href = doc.attr(n, names::HREF)?;
            return net::join(&frame.url, href).map(|url| shown_url(&url, LINK_MAX));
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

// LAN や自分の機器へ移ってよいか聞く
fn open_dialog(blocked: &mut net::Blocked, callback: DialogCallback) -> DialogRequest {
    let from = Url::parse(blocked.from(), None).ok().and_then(|url| url.host().map(download::short)).unwrap_or_default();
    let from = if from.is_empty() { String::from(kingy::tr("This page", "このページ")) } else { from };
    let (sends, ip, to) = (blocked.sends(), blocked.ip(), blocked.to());
    let [a, b, c, d] = ip;
    let port = to.port().map_or(String::new(), |port| format!(":{port}"));
    let host = to.host().unwrap_or("");
    let mut place = format!("{}://{}{port}", to.scheme(), download::short(host));
    if !crate::guard::is_ip(host) {
        place.push_str(&format!(" ({a}.{b}.{c}.{d})"));
    }
    let where_to = match Space::of(ip) {
        Space::Loopback => kingy::tr("this device", "この機器"),
        _ => kingy::tr("your local network", "ローカルネットワーク"),
    };
    let text = match (kingy::language() == kingy::Language::Japanese, sends) {
        (true, false) => format!("{from} が、{where_to}のアドレスを開こうとしています。\n{place}"),
        (true, true) => format!("{from} が、{where_to}のアドレスへフォームの内容を送ろうとしています。\n{place}"),
        (false, false) => format!("{from} wants to open an address on {where_to}.\n{place}"),
        (false, true) => format!("{from} wants to send form data to an address on {where_to}.\n{place}"),
    };
    DialogRequest {
        title: "WebTraveler".into(),
        text,
        warning: true,
        buttons: vec![kingy::tr("Open", "開く").into(), kingy::tr("Don't Open", "やめる").into()],
        default: 1, cancel: 1, field: None,
        callback,
    }
}

fn save_failed(message: String) -> DialogRequest {
    let text = kingy::tr("Could not save the file.", "保存できませんでした");
    notice(if message.is_empty() { text.into() } else { format!("{text} ({message})") })
}

fn notice(text: String) -> DialogRequest {
    DialogRequest {
        title: "WebTraveler".into(),
        text,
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
    // 届いているポインタのイベントを渡す（カーネルは、このページに向いたものだけを渡す）。
    // 続けて届いた動きと、同じ場所で逆を向かないスクロールは、1 つにまとめる。ボタンを押したら、渡す前に pressed を呼ぶ。
    // 2本指で戻る（左）・進む（右）にしたキーを返す
    pub fn take_pointers(&mut self, scale: usize, pressed: impl Fn()) -> Vec<Key> {
        let mut swiped = Vec::new();
        let px = |v: i64| (v * scale as i64 / 100) as i32;
        let mods = || (modal::keyboard().shift_pressed(), modal::keyboard().ctrl_pressed());
        let mut moved: Option<(Point, i32)> = None;
        let mut scrolled: Option<pulse::Turn> = None;
        self.frame.ahead = false;
        loop {
            // 渡し終えるまでは、待っているものに残しておく
            let next = modal::next_pointer();
            let moving = |event| kingy::pointer_event(event).is_some_and(|pointer| pointer.kind == PointerKind::Move);
            if !next.is_some_and(moving) && let Some((at, buttons)) = moved.take() {
                self.frame.lend();
                self.frame.pointer_move(Some(at), buttons);
                self.frame.reclaim();
            }
            let more = next.and_then(kingy::scroll_event).map(|scroll| pulse::Turn::fine(Point { x: px(scroll.x), y: px(scroll.y) }, &scroll));
            if let Some(turn) = scrolled.take_if(|turn| !more.is_some_and(|more| turn.joins(&more))) {
                self.frame.lend();
                pulse::giving(Some(turn));
                swiped.extend(self.swipe.scroll(&mut self.frame, &turn, mods()));
                pulse::spend(self.swipe.is_done());
                self.frame.reclaim();
                // 次のイベントは、動かした後の位置で届く
                self.frame.settle_scroll();
                pulse::giving(None);
            }
            // 渡している間に続きの動きが届くと、新しいほうに替わっている
            let Some(event) = next.and_then(|_| modal::pointer_event()) else { break };
            if let Some(turn) = more {
                match scrolled.as_mut() {
                    Some(scrolled) => scrolled.join(&turn),
                    None => scrolled = Some(turn),
                }
                continue;
            }
            let Some(pointer) = kingy::pointer_event(event) else { break };
            let at = Point { x: px(pointer.x), y: px(pointer.y) };
            if pointer.kind == PointerKind::Move {
                moved = Some((at, i32::from(pointer.left) | i32::from(pointer.right) << 1));
                continue;
            }
            if matches!(pointer.kind, PointerKind::Down(_)) {
                pressed();
            }
            if matches!(pointer.kind, PointerKind::Down(_) | PointerKind::Up(_)) {
                self.frame.face_pointer();
            }
            // 押した後のスクロールがどこに届くかは、渡し終えるまで分からない
            if !matches!(pointer.kind, PointerKind::Down(_)) {
                self.frame.lend();
            }
            if let PointerKind::Wheel(notches) = pointer.kind {
                pulse::giving(Some(pulse::Turn { at, by: (0, 0), notches: notches.into(), phase: ScrollPhase::Inertia }));
            }
            self.frame.pointer(pointer.kind, at, mods());
            self.frame.reclaim();
            pulse::giving(None);
        }
        self.frame.catch_up();
        pulse::take_seen();
        swiped
    }

    // 次に指を動かし始めるまで、スクロールしない
    pub fn rest_swipe(&mut self) {
        self.swipe = Swipe::done();
        pulse::spend(true);
    }

    pub fn new(scale: u32) -> Page {
        let blank = Url::parse("about:blank", None).expect("about:blank");
        Page {
            frame: Frame::new(blank, [0, 0, 0, 0], scale, None),
            entries: Vec::new(),
            index: 0,
            documents: 0,
            load: None,
            restore: None,
            pdf: None,
            declined: false,
            failed: false,
            secure: false,
            saving: Rc::new(RefCell::new(None)),
            blocked: false,
            popups: Vec::new(),
            handover: false,
            handovers: 0,
            dropped: false,
            vacant: false,
            swipe: Swipe::default(),
        }
    }

    fn going(&self) -> Option<&Go> {
        match &self.load {
            Some(Load::Waiting(go) | Load::Fetching(_, go) | Load::Receiving(_, go) | Load::Asking(_, go) | Load::Elsewhere(_, go)) => Some(go),
            _ => None,
        }
    }

    pub fn state(&self) -> State {
        // 新しいウィンドウで、まだ何も出していなければ、頼まれた行き先も見せる
        let going = self.going().filter(|go| !go.asked || self.entries.is_empty());
        let url = going.map(|go| &go.to.url).or(self.entries.get(self.index).map(|entry| &entry.url)).map_or(String::new(), |url| shown_url(url, URL_MAX));
        let limit = match going {
            Some(go) => go.to.limit(),
            None => self.entries.get(self.index).and_then(|entry| entry.limit.clone()),
        };
        let secure = String::from(if self.secure && going.is_none() { "secure" } else { "none" });
        let link = link_under(self.frame.innermost()).unwrap_or_default();
        let position = self.position();
        let passkey = passkey::shown();
        State {
            title: self.entries.get(self.index).filter(|_| going.is_none()).map_or(String::new(), |entry| entry.title.clone()),
            loading: match &self.load {
                None | Some(Load::Asking(..)) => false,
                Some(Load::Elsewhere(elsewhere, _)) => !elsewhere.asking,
                _ => true,
            },
            progress: match self.load {
                Some(Load::Waiting(..)) => 0,
                Some(Load::Fetching(..)) => 30,
                Some(Load::Receiving(..)) => 45,
                Some(Load::Asking(..) | Load::Elsewhere(..)) => 30,
                Some(Load::Images) => 60,
                None => 100,
            },
            back: position > 0,
            forward: position + 1 < self.entries.len(),
            secure,
            link,
            url,
            findable: self.pdf.is_none(),
            blocked: self.blocked,
            found: self.frame.found(),
            passkey: passkey.phase.into(),
            passkey_site: passkey.site,
            passkey_code: passkey.code,
            passkey_id: passkey.id,
            passkey_acted: passkey.acted,
            limit: encode_limit(limit.as_ref()),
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
        if let Some(message) = self.receive_download() {
            self.frame.dialogs(vec![save_failed(message)]);
        }
    }

    // 失敗したら、その理由を返す
    fn receive_download(&mut self) -> Option<String> {
        let saving = self.saving.borrow_mut().take()?;
        match saving.pump() {
            Ok(saving) => *self.saving.borrow_mut() = Some(saving),
            Err(result) => return result.err(),
        }
        None
    }

    // アプリに見せる履歴（新しい方から HISTORY_MAX 個）
    pub fn history_json(&self) -> String {
        let entry = |(i, e): (usize, &Entry)| format!("{{\"url\":{},\"title\":{},\"current\":{}}}", json_str(e.url.as_str()), json_str(&e.title), i == self.index);
        let mut items: Vec<String> = self.entries.iter().enumerate().rev().filter(|(_, e)| e.url.as_str().len() <= LINK_MAX).take(HISTORY_MAX).map(entry).collect();
        items.reverse();
        format!("[{}]", items.join(","))
    }

    // 戻る・進むの起点（戻っている途中なら、その行き先）
    fn position(&self) -> usize {
        match self.going() {
            Some(Go { place: Place::Traverse(to), .. }) => *to,
            _ => self.index,
        }
    }

    // スクロール位置を戻す途中で、scroll がまだ戻しかけの位置か（文書が縮んで切り詰めた分は、動いたとみなさない）
    fn restoring(&self, (x, y): (i32, u32)) -> bool {
        let (left, right) = self.frame.scroll_sides();
        self.restore.as_ref().is_some_and(|restore| restore.at.is_none_or(|at| at.0.clamp(left, right).abs_diff(x) <= 1 && at.1.min(self.frame.max_scroll()).abs_diff(y) <= 1))
    }

    // 今のスクロール位置。PDF がまだ決めていなければ、縦は None
    fn scrolled(&self) -> (i32, Option<u32>) {
        (self.frame.scroll_x, self.pdf.as_ref().map_or(Some(self.frame.scroll), |pdf| pdf.place.get()))
    }

    // 今の項目に、離れるときのスクロール位置を覚える。戻す途中なら、前に覚えた位置を残す
    fn leave(&mut self) {
        if self.pdf.is_none() && self.restoring((self.frame.scroll_x, self.frame.scroll)) {
            return;
        }
        let scrolled = self.scrolled();
        if let Some(entry) = self.entries.get_mut(self.index).filter(|_| !self.failed) {
            (entry.across, entry.scroll) = scrolled;
        }
    }

    fn go(&mut self, mut to: Visiting, place: Place, asked: bool) {
        hsts::upgrade(&mut to.url); // 任せる子は、つなぐ URL で決まる
        self.hold_refresh();
        self.close_question();
        self.dropped |= matches!(self.load, Some(Load::Elsewhere(..)));
        let active = self.active();
        let go = Go { to, place, asked, active };
        if files::confine(&go.to.url) {
            self.load = Some(Load::Waiting(go));
            return;
        }
        self.depart(go);
    }

    // 別の子に頼む
    fn depart(&mut self, go: Go) {
        self.catch_up();
        self.stop_document();
        self.hold_refresh();
        self.handovers += 1;
        self.load = Some(Load::Elsewhere(Box::new(Elsewhere { turn: self.handovers, ..Elsewhere::default() }), go));
        self.handover = true;
    }

    // 別の子に頼む移動を、今の履歴と合わせて送る形にする
    fn hand_over(&mut self) -> Option<Vec<u8>> {
        self.leave();
        let scroll = self.entries.get(self.index).map_or((0, None), |entry| (entry.across, entry.scroll));
        let Some(Load::Elsewhere(elsewhere, go)) = &mut self.load else { return None };
        (elsewhere.scroll, elsewhere.told, elsewhere.stale) = (scroll, kingy::ticks(), false);
        Handover { entries: self.entries.clone(), index: self.index, documents: self.documents, declined: self.declined, go: go.clone() }.encode()
    }

    // 別の子に頼んだ移動について、親に伝えること
    fn tell_elsewhere(&mut self) -> Option<(u8, Vec<u8>)> {
        if core::mem::take(&mut self.handover) {
            if let Some(handover) = self.hand_over() {
                self.dropped = false;
                return Some((message::HAND_OVER, wire::numbered(self.handovers, &handover)));
            }
            if matches!(self.load, Some(Load::Elsewhere(..))) {
                self.load = None;
                self.resume_refresh();
                let text = kingy::tr("The data to send is too large.", "送るデータが大きすぎます");
                self.frame.dialogs(vec![notice(text.into())]);
            }
        }
        if core::mem::take(&mut self.dropped) {
            return Some((message::DROP, Vec::new()));
        }
        let due = |told: u64| kingy::ticks() >= told + kingy::ticks_per_second() * AMEND_MS as u64 / 1000;
        match &self.load {
            Some(Load::Elsewhere(elsewhere, _)) if (elsewhere.stale || self.moved(elsewhere)) && due(elsewhere.told) => Some((message::AMEND, self.hand_over()?)),
            _ => None,
        }
    }

    // 別の子に頼んだ後で、スクロールした
    fn moved(&self, elsewhere: &Elsewhere) -> bool {
        !self.failed && !self.entries.is_empty() && !(self.pdf.is_none() && self.restoring((self.frame.scroll_x, self.frame.scroll))) && self.scrolled() != elsewhere.scroll
    }

    // 今、別の子に頼んでいるのが turn 番目の移動なら
    fn elsewhere(&mut self, turn: Option<u64>) -> Option<&mut Elsewhere> {
        match &mut self.load {
            Some(Load::Elsewhere(elsewhere, _)) if Some(elsewhere.turn) == turn => Some(elsewhere),
            _ => None,
        }
    }

    // 頼んだ別の子が、文書を出さずに終わった
    fn abandoned(&mut self, view: &Viewport, declined: bool, broken: bool) {
        let Some(go) = self.going().cloned() else { return };
        self.declined = declined;
        if broken {
            self.load = None;
            let text = kingy::tr("The page could not be opened.", "ページを開けませんでした");
            return self.show_error(view, Source::of(&go.to), text, go.place);
        }
        self.stop();
        self.dropped = false;
    }

    // 文書を片付ける。ダウンロードは残す
    fn clear(&mut self, view: &Viewport) {
        let (rect, scale) = (self.frame.rect, self.frame.scale);
        *self = Page { saving: self.saving.clone(), handovers: self.handovers, ..Page::new(scale) };
        self.frame.place(rect, scale, view);
    }

    // url のサイトのデータを消す。文書を先に止めて、消したものを書き戻させない
    fn erase(&mut self, url: &Url) {
        self.frame.clear();
        files::forget(url, &self.frame.sessions);
    }

    // 引き継いだ移動をする
    fn take_over(&mut self, Handover { entries, index, documents, declined, go }: Handover) {
        self.vacant = true;
        self.frame.relayed = Some(VecDeque::new());
        (self.entries, self.index, self.documents) = (entries, index, documents);
        (self.failed, self.declined) = (true, declined);
        self.go(go.to, go.place, go.asked);
        if let Some(Load::Waiting(started)) = &mut self.load {
            started.active = go.active;
        }
    }

    // 別の子に頼んだ turn 番目の移動が、このタスクのサイトへ転送された。続きをする
    fn come_back(&mut self, turn: Option<u64>, to: Visiting) {
        if self.elsewhere(turn).is_some()
            && let Some(Load::Elsewhere(_, go)) = self.load.take()
        {
            self.load = Some(Load::Waiting(Go { to, ..go }));
        }
    }

    // 引き継いだ移動の間に、前の文書の履歴が変わった
    fn amend(&mut self, Handover { entries, index, documents, go: Go { place, .. }, .. }: Handover) {
        if !self.vacant {
            return;
        }
        (self.entries, self.index, self.documents) = (entries, index, documents);
        if let Some(Load::Waiting(go) | Load::Fetching(_, go) | Load::Receiving(_, go) | Load::Asking(_, go)) = &mut self.load {
            go.place = place;
        }
    }

    // 新しいウィンドウで開けなかったものを、ここで開く。操作の記録は頼んだときに消えているので、利用者の操作による移動とする
    pub fn open_here(&mut self, to: Visiting) {
        if !to.allowed() {
            return;
        }
        self.navigate(to, false);
        if let Some(Load::Waiting(go)) = &mut self.load {
            go.active = true;
        }
    }

    pub fn navigate(&mut self, to: Visiting, replace: bool) {
        if !to.allowed() {
            return;
        }
        let asked = to.from.is_some();
        let same = !asked && self.entries.get(self.index).is_some_and(|entry| entry.url == to.url);
        self.go(to, if replace || same { Place::Replace } else { Place::Push }, asked);
    }

    // 履歴を delta だけたどる。asked は、ページが頼んだとき
    fn traverse(&mut self, delta: i32, asked: bool) {
        self.catch_up();
        let Some(to) = self.position().checked_add_signed(delta as isize).filter(|&to| to < self.entries.len()) else { return };
        if to == self.index && !self.vacant {
            return self.stop_document();
        }
        if !self.failed && self.entries[to].document == self.entries[self.index].document {
            let delta = to as i32 - self.index as i32;
            if self.frame.live.as_mut().is_some_and(|live| live.traverse(delta)) {
                self.stop_document();
                self.catch_up();
                self.frame.screen.borrow_mut().refresh(); // popstate で変わった高さに合わせて戻す
                return self.restore_scroll();
            }
        }
        let entry = &self.entries[to];
        let limit = if asked {
            let own = self.frame.initiator().client;
            Some(entry.limit.iter().fold(own, outer))
        } else {
            entry.limit.clone()
        };
        self.go(Visiting::again(entry.url.clone(), limit), Place::Traverse(to), asked);
    }

    fn reload(&mut self, asked: bool) {
        self.catch_up();
        // アプリに行き先の URL を見せているときは、行き先を読み込み直す
        if let Some(go) = self.going().filter(|go| !asked && (!go.asked || self.entries.is_empty())) {
            let (to, place, asked, active) = (go.to.clone(), go.place, go.asked, go.active);
            net::forget_ahead();
            self.go(to, place, asked);
            if let Some(Load::Waiting(go)) = &mut self.load {
                go.active = active;
            }
        } else if let Some(entry) = self.entries.get(self.index) {
            // 出ている文書を開き直すのは、その文書がする移動とみなす
            let limit = if self.failed { entry.limit.clone() } else { Some(self.frame.initiator().client) };
            self.go(Visiting::again(entry.url.clone(), limit), Place::Reload, asked);
        }
    }

    fn hold_refresh(&mut self) {
        if let Some(live) = self.frame.live.as_mut() {
            live.hold_refresh();
        }
    }

    // 文書を替えずに移動が終わったら、出ている文書の refresh を続ける
    fn resume_refresh(&mut self) {
        if let Some(live) = self.frame.live.as_mut() {
            live.resume_refresh();
        }
    }

    fn stop(&mut self) {
        if let (Some(go), true) = (self.going(), self.entries.is_empty() && !self.vacant) {
            // まだ何も出していない。行き先だけ覚えておく
            let source = Source::of(&go.to);
            self.commit(source.url, source.limit, Place::Push);
            self.failed = true;
        }
        if matches!(self.load, Some(Load::Images)) {
            self.frame.screen.borrow_mut().stop_images();
            self.load = None;
        }
        self.stop_document();
    }

    // 文書の読み込みをやめる。履歴は、文書を出すまで変わっていない
    fn stop_document(&mut self) {
        self.close_question();
        if self.loading_document() {
            net::forget_ahead();
            self.dropped |= matches!(self.load, Some(Load::Elsewhere(..)));
            self.load = None;
            self.resume_refresh();
        }
    }

    // これから出す文書を履歴に入れる
    fn commit(&mut self, url: Url, limit: Option<Client>, place: Place) {
        match place {
            Place::Push | Place::Replace => {
                self.documents += 1;
                let entry = Entry { document: self.documents, url, title: String::new(), state: String::new(), manual: false, scroll: None, across: 0, limit };
                if matches!(place, Place::Push) || self.entries.is_empty() {
                    self.push(entry);
                } else {
                    self.entries[self.index] = entry;
                }
            }
            Place::Traverse(_) | Place::Reload => {
                if let Place::Traverse(to) = place {
                    self.index = to;
                }
                let entry = &mut self.entries[self.index];
                if !entry.url.same_origin(&url) {
                    // 別の出どころへ転送された。前の文書の状態は渡さない
                    self.documents += 1;
                    (entry.document, entry.state, entry.manual) = (self.documents, String::new(), false);
                }
                entry.url = url;
                entry.limit = entry.limit.take().map_or(limit.clone(), |old| Some(limit.iter().fold(old, outer)));
            }
        }
    }

    // 今の項目の次に足す。その先にあった項目は消える
    fn push(&mut self, entry: Entry) {
        self.entries.truncate(self.index + 1);
        self.entries.push(entry);
        self.index = self.entries.len() - 1;
    }

    // 出す文書に渡す履歴
    fn document_history(&self) -> live::History {
        let document = self.entries[self.index].document;
        let start = self.entries[..self.index].iter().rposition(|entry| entry.document != document).map_or(0, |i| i + 1);
        let entries: Vec<HistoryEntry> = self.entries[start..]
            .iter()
            .take_while(|entry| entry.document == document)
            .map(|entry| HistoryEntry { url: entry.url.as_str().into(), state: entry.state.clone(), manual: entry.manual })
            .collect();
        live::History { before: start, at: self.index - start, after: self.entries.len() - start - entries.len(), entries }
    }

    // ページが変えた履歴のうち、まだ受け取っていないものを写す
    fn catch_up(&mut self) {
        let changes = self.frame.live.as_mut().map(|live| live.take_history()).unwrap_or_default();
        self.follow_history(changes);
    }

    fn follow_history(&mut self, changes: Vec<live::HistoryChange>) {
        let opening = self.frame.live.as_mut().is_some_and(|live| live.opening());
        let opened = self.frame.url.clone();
        let own = (!changes.is_empty()).then(|| self.frame.initiator().client);
        if let (Some(Load::Elsewhere(elsewhere, _)), false) = (&mut self.load, changes.is_empty()) {
            elsewhere.stale = true;
        }
        for live::HistoryChange { step, entry: HistoryEntry { url, state, manual }, scroll } in changes {
            let ratio = self.frame.ratio();
            let (across, scroll) = ((scroll.0 * ratio + if scroll.0 < 0.0 { -0.5 } else { 0.5 }) as i32, (scroll.1 * ratio + 0.5) as u32);
            let restoring = self.restoring((across, scroll));
            let (Ok(url), Some(now)) = (Url::parse(&url, None), self.entries.get_mut(self.index)) else { continue };
            let (across, scroll) = if restoring { (now.across, now.scroll) } else { (across, Some(scroll)) };
            // 文書が決めた URL は、その文書がする移動とみなす
            let limit = now.limit.iter().cloned().chain(own.clone()).reduce(|one, other| outer(one, &other));
            match step {
                HistoryStep::Push => {
                    (now.across, now.scroll) = (across, scroll);
                    let entry = Entry { document: now.document, url: url.clone(), title: now.title.clone(), state, manual, scroll: None, across: 0, limit };
                    // 進んでいる途中なら、その行き先の項目は消える
                    if let Some(Load::Waiting(go) | Load::Fetching(_, go) | Load::Receiving(_, go) | Load::Asking(_, go) | Load::Elsewhere(_, go)) = &mut self.load
                        && matches!(go.place, Place::Traverse(to) if to > self.index)
                    {
                        go.place = Place::Push;
                    }
                    self.push(entry);
                    self.restore = None;
                }
                HistoryStep::Replace => (now.url, now.state, now.manual, now.limit) = (url.clone(), state, manual, limit),
                HistoryStep::Traverse(delta) => {
                    (now.across, now.scroll) = (across, scroll);
                    let Some(to) = self.index.checked_add_signed(delta as isize).filter(|&to| to < self.entries.len()) else { continue };
                    self.index = to;
                    self.restore();
                }
                HistoryStep::Restoration => now.manual = manual,
            }
            self.frame.url = url;
        }
        if opening && self.frame.url.fragment() != opened.fragment() && self.entries[self.index].scroll.is_none() {
            self.restore(); // 解析中に変えた # は、開くときの行き先になる
        }
    }

    // 今の項目のスクロール位置に戻し始める
    fn restore(&mut self) {
        let entry = &self.entries[self.index];
        self.restore = match entry.scroll {
            Some(_) if entry.manual => None,
            None if entry.url.fragment().is_none() => None,
            to => Some(Restore { to, found: false, at: None }),
        };
    }

    pub fn op(&mut self, op: WebviewOp) {
        match op {
            WebviewOp::Navigate(text) => {
                let base = self.entries.get(self.index).map(|entry| entry.url.clone());
                let url = match &base {
                    Some(base) => net::join(base, &text),
                    None => net::parse(&text),
                };
                if let Some(url) = url {
                    self.navigate(Visiting::user(url), false);
                }
            }
            WebviewOp::Back => self.traverse(-1, false),
            WebviewOp::Forward => self.traverse(1, false),
            WebviewOp::Reload => self.reload(false),
            WebviewOp::Stop => {
                if let Some(live) = self.frame.live.as_mut() {
                    live.cancel_refresh();
                }
                self.stop();
            }
            WebviewOp::CancelDownload => {
                self.saving.borrow_mut().take(); // 途中のファイルは消える
            }
            WebviewOp::CancelPasskey(id) => passkey::cancel(id),
            WebviewOp::ClearData(text) => {
                let Some(url) = net::parse(&text) else { return };
                self.reload(false);
                net::forget_ahead();
                self.erase(&url);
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
        matches!(self.load, Some(Load::Waiting(..) | Load::Fetching(..) | Load::Receiving(..) | Load::Asking(..) | Load::Elsewhere(..)))
    }

    // 次に進めるまでの時間（ms）
    pub fn rest(&self) -> f64 {
        let load = match self.load {
            Some(Load::Waiting(..)) => 0.0,
            Some(Load::Fetching(..) | Load::Receiving(..)) => net::REST_MS,
            Some(Load::Asking(ref asking, _)) => asking.question.rest(),
            Some(Load::Elsewhere(ref elsewhere, _)) if elsewhere.stale || self.moved(elsewhere) => AMEND_MS,
            _ if self.saving.borrow().is_some() => net::REST_MS,
            _ => f64::INFINITY,
        };
        self.frame.rest().min(load)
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
                _ if receiving.body.len() > pdf_view::MAX_SIZE => self.ask_to_save(view, Source::of(&go.to), receiving.file, receiving.body),
                Some(result) => {
                    let Receiving { file, body, .. } = *receiving;
                    let name = file.name.clone();
                    let shown = Source { url: file.url().clone(), space: file.space(), limit: file.limit() };
                    match file.finish(result) {
                        Ok(()) => self.open_pdf(view, shown, &name, pdf::Source::whole(body), Some(name.clone()), go.place),
                        Err(message) => self.show_error(view, Source::of(&go.to), &message, go.place),
                    }
                }
                None => self.load = Some(Load::Receiving(receiving, go)),
            },
            Some(Load::Asking(asking, go)) => self.wait_answer(asking, go),
            load => self.load = load,
        }
    }

    fn open_pdf(&mut self, view: &Viewport, shown: Source, name: &str, source: pdf::Source, save: Option<String>, place: Place) {
        self.leave();
        let at = match place {
            Place::Push | Place::Replace => None,
            Place::Traverse(to) => Some(to),
            Place::Reload => Some(self.index),
        };
        let scroll = at.and_then(|at| self.entries.get(at)?.scroll);
        let viewer = Viewer::open(source, save, scroll);
        self.frame.pdf = Some(viewer.clone());
        self.frame.viewer = true;
        self.show(view, shown, &[], viewer.page(name).as_bytes(), place);
        self.restore = None; // PDF を見る画面が自分で戻す
        self.pdf = Some(viewer);
    }

    // ページは変えずに、保存するか聞く
    fn ask_to_save(&mut self, view: &Viewport, source: Source, file: Download, head: Vec<u8>) {
        self.stop_document();
        self.resume_refresh();
        if self.entries.is_empty() && !self.vacant {
            // ダイアログは文書の上に出す
            self.show(view, source, &[], b"", Place::Push);
        }
        let dialog = if self.saving.borrow().is_some() {
            save_failed(String::from(kingy::tr("Another file is being downloaded.", "ほかのファイルをダウンロードしています")))
        } else {
            save_dialog(file, head, self.saving.clone())
        };
        self.frame.dialogs(vec![dialog]);
    }

    // 利用者がページを操作したところか
    fn active(&mut self) -> bool {
        self.frame.live.as_mut().is_some_and(|live| web::input::active(live.vm()))
    }

    // LAN などへ移ってよいか聞く。やめたあとに、操作なしで繰り返すものは聞かない
    fn ask_to_open(&mut self, view: &Viewport, go: Go, blocked: net::Blocked) {
        if self.entries.is_empty() && !self.vacant {
            // ダイアログは文書の上に出す
            let _ = self.frame.show(go.to.url.clone(), &[], b"", HEAP_LIMIT, view);
        }
        self.load = Some(Load::Asking(Box::new(Asking { blocked, question: Question::default() }), go));
        if self.declined {
            self.stop();
        }
    }

    fn wait_answer(&mut self, mut asking: Box<Asking>, go: Go) {
        let Asking { blocked, question } = &mut *asking;
        match question.poll(&mut self.frame, |callback| open_dialog(blocked, callback), 1) {
            Some(0) => self.load = Some(Load::Fetching(asking.blocked.allow(), go)),
            Some(_) => {
                self.declined = true;
                self.load = Some(Load::Asking(asking, go));
                self.stop();
            }
            None => self.load = Some(Load::Asking(asking, go)),
        }
    }

    // 出している質問を閉じる
    fn close_question(&mut self) {
        if let Some(Load::Asking(asking, _)) = &self.load {
            asking.question.close(&mut self.frame);
        }
    }

    // ホストが明示的に開いたファイルだけをトップレベルの文書として渡せるようにする。
    pub fn fetch_with(&mut self, view: &Viewport, visit: impl FnOnce(Visiting) -> Result<Opened, String>) {
        let Some(Load::Waiting(go)) = self.load.take() else { return };
        let result = (!matches!(local_preview(&go.to.url), Some(("video/mp4", _)))).then(|| visit(go.to.clone()));
        self.open(view, go, result);
    }

    // 取ってきた結果を出す。result が None なら動画の再生ページ
    fn open(&mut self, view: &Viewport, go: Go, result: Option<Result<Opened, String>>) {
        let (mut source, place) = (Source::of(&go.to), go.place);
        self.declined &= go.asked && !go.active;
        let preview = local_preview(&source.url);
        let html = if let (Some((_, name)), None) = (&preview, &result) {
            self.frame.viewer = true;
            video_page(name).into_bytes()
        } else {
            match result.unwrap_or_else(|| Err(String::new())) {
                Ok(Opened::Page(response)) => {
                    source = Source { url: response.url.clone(), space: response.space, limit: response.limit };
                    if response.html {
                        if !go.asked {
                            crate::passkey::acted(); // 利用者が開いた文書
                        }
                        return self.show(view, source, &response.headers, &response.body, place);
                    }
                    if let Some(("application/pdf", name)) = &preview {
                        return self.open_pdf(view, source, name, pdf::Source::whole(response.body), None, place);
                    }
                    let html = if let Some((_, name)) = &preview {
                        image_page(&response.url, name, &response.body)
                    } else {
                        text_page(&String::from_utf8_lossy(&response.body))
                    };
                    html.into_bytes()
                }
                Ok(Opened::File(file)) if file.is_pdf() && file.size.is_none_or(|size| size <= pdf_view::MAX_SIZE as u64) => {
                    let receiving = Receiving { file, body: Vec::new(), buf: vec![0u8; 64 << 10] };
                    self.load = Some(Load::Receiving(Box::new(receiving), go));
                    return;
                }
                Ok(Opened::File(file)) => return self.ask_to_save(view, source, file, Vec::new()),
                Ok(Opened::Pdf(url, pdf)) => {
                    let name = preview.map_or(String::new(), |(_, name)| name);
                    return self.open_pdf(view, Source { url, ..source }, &name, pdf, None, place);
                }
                Ok(Opened::Blocked(blocked)) => return self.ask_to_open(view, go, blocked),
                Ok(Opened::Elsewhere(to)) => return self.depart(Go { to: *to, ..go }),
                Err(message) => return self.show_error(view, source, &message, place),
            }
        };
        self.show(view, source, &[], &html, place);
    }

    // 読み込めなかったことを伝えるページ。戻す位置は、読み込めたときのために残す
    fn show_error(&mut self, view: &Viewport, source: Source, message: &str, place: Place) {
        let html = error_page(&source.url, message);
        self.show(view, source, &[], html.as_bytes(), place);
        self.failed = true;
        self.secure = false;
        self.restore = None;
    }

    // headers は文書の応答のヘッダー（CSP などを読む）
    fn show(&mut self, view: &Viewport, source: Source, headers: &[(String, String)], html: &[u8], place: Place) {
        self.leave();
        let Source { url: shown_url, space, limit } = source;
        self.frame.outer.space = space;
        self.commit(shown_url.clone(), limit, place);
        self.frame.history = Some(self.document_history());
        self.pdf = None;
        self.failed = false;
        self.vacant = false;
        let relayed = self.frame.relayed.take();
        self.blocked = false;
        self.secure = shown_url.scheme() == "https";
        if let Err(message) = self.frame.show(shown_url.clone(), headers, html, HEAP_LIMIT, view) {
            self.secure = false;
            let _ = self.frame.show(shown_url.clone(), &[], error_page(&shown_url, &message).as_bytes(), HEAP_LIMIT, view);
        }
        // 親に頼んだまま、答えの出ていないもの
        self.frame.dialogs(relayed.into_iter().flatten().collect());
        self.restore();
        if let Some(live) = self.frame.live.as_mut() {
            live.update_target();
        }
        net::forget_ahead();
        self.entries[self.index].title = self.frame.screen.borrow().doc().map(title).unwrap_or_default();
        self.load = Some(Load::Images);
    }

    // ページに頼まれたこと
    pub fn requests(&mut self, requests: Requests) {
        let leaving = requests.submit.is_some() || requests.navigate.is_some() || requests.reload || !requests.traverse.is_empty();
        self.follow_requests(requests);
        if leaving && !self.loading_document() {
            self.resume_refresh(); // 断ったか、行き先がなかった
        }
    }

    fn follow_requests(&mut self, requests: Requests) {
        if let Some(dialog) = requests.link_dialog {
            self.frame.dialogs(vec![dialog]);
        }
        self.follow_history(requests.changes);
        self.blocked |= requests.blocked;
        if matches!(&self.load, Some(Load::Asking(..))) || matches!(&self.load, Some(Load::Elsewhere(elsewhere, _)) if elsewhere.asking) {
            return; // 利用者が答えるまで、ページには移らせない
        }
        for to in requests.popups {
            match to.encode(LAUNCH_MAX) {
                Some(text) => self.popups.push(text),
                None => return self.open_here(to),
            }
        }
        if let Some(to) = requests.open {
            return self.navigate(to, false);
        }
        if let Some((form_node, submitter, replace)) = requests.submit {
            let submission = {
                let screen = self.frame.screen.borrow();
                screen.doc().ok_or("no page").and_then(|doc| form::submission(doc, submitter.unwrap_or(form_node), &self.frame.url))
            };
            if let Ok(form::Submission { url, body }) = submission {
                self.navigate(Visiting::form(self.frame.initiator(), url, body), replace);
            }
            return;
        }
        if let Some((target, replace)) = requests.navigate {
            if let Ok(url) = Url::parse(&target, None) {
                self.navigate(Visiting::asked(self.frame.initiator(), url), replace);
            }
            return;
        }
        if requests.reload {
            return self.reload(true);
        }
        for delta in requests.traverse {
            self.traverse(delta, true);
        }
    }

    fn restore_scroll(&mut self) {
        let restoring = self.restoring((self.frame.scroll_x, self.frame.scroll));
        if let Some(Restore { to, found, .. }) = self.restore.take().filter(|_| restoring) {
            let ratio = self.frame.ratio();
            let place = match to {
                Some(to) => Some((self.entries[self.index].across, to)),
                None => self.frame.live.as_mut().and_then(|live| live.fragment_position(found)).map(|(x, y)| ((x * ratio) as i32, (y * ratio) as u32)),
            };
            if let Some((x, y)) = place {
                self.frame.scroll_across(x);
                self.frame.scroll_to(y);
                self.frame.sync_bar();
            }
            let loading = self.load.is_some() || self.frame.live.as_ref().is_some_and(|live| live.stats.loaded_ms.is_none());
            let at = (self.frame.scroll_x, self.frame.scroll);
            if to.is_none_or(|to| at != (self.entries[self.index].across, to)) && loading {
                self.restore = Some(Restore { to, found: found || place.is_some(), at: Some(at) });
            }
        }
    }

    // 題名と、読み込みの終わりを見る。スクロール位置を戻す
    pub fn follow(&mut self) {
        if matches!(self.load, Some(Load::Images)) && !self.frame.busy() {
            self.load = None;
        }
        self.restore_scroll();
        let title = self.frame.screen.borrow().doc().map(title);
        if let (Some(entry), Some(title)) = (self.entries.get_mut(self.index).filter(|_| !self.vacant), title) {
            entry.title = title;
        }
    }
}


// 親（アプリ）と子（ページ）の間の知らせ。1 byte 目が種類
pub mod message {
    // 親から子へ
    pub const SIZE: u8 = b'g';     // 幅 高さ 倍率（画素、%）
    pub const NAVIGATE: u8 = b'n'; // 行き先
    pub const VISIT: u8 = b'v';    // ほかのページに頼まれた行き先（Visiting::encode）
    pub const REOPEN: u8 = b'o';   // State::limit と行き先（\0 で区切る）
    pub const BACK: u8 = b'b';
    pub const FORWARD: u8 = b'f';
    pub const RELOAD: u8 = b'r';
    pub const STOP: u8 = b's';
    pub const CANCEL_DOWNLOAD: u8 = b'x';
    pub const CANCEL_PASSKEY: u8 = b'p'; // State::passkey_id
    pub const CLEAR_DATA: u8 = b'd'; // サイトの URL
    pub const EDIT: u8 = b'e'; // undo・redo・cut・copy・paste・selectAll
    pub const FIND: u8 = b'/'; // 探す字
    pub const FIND_NEXT: u8 = b'>';
    pub const FIND_PREVIOUS: u8 = b'<';
    // 今のページを離れる知らせか
    pub fn leaves(kind: u8) -> bool {
        matches!(kind, NAVIGATE | VISIT | REOPEN | BACK | FORWARD | RELOAD | CLEAR_DATA)
    }
    // 出しているダイアログをやめる知らせか
    pub fn ends(kind: u8) -> bool {
        leaves(kind) || matches!(kind, TAKE_OVER | LEAVE)
    }
    pub const FOCUS: u8 = b'F';
    pub const BLUR: u8 = b'B';
    pub const TAKE_OVER: u8 = b't'; // ほかの子から引き継ぐ移動（Handover::encode）。最初に 1 回だけ届く。文書ができるまで画面には出ない
    pub const LEAVE: u8 = b'l';     // 画面に出さなくなった。文書を片付けて、ダウンロードだけを続ける
    pub const SYNC: u8 = b'y';      // ここまでの操作を終えたら、同じ番号で SYNCED を返す
    pub const ABANDONED: u8 = b'u'; // HAND_OVER の移動は、文書を出さずに終わった（HAND_OVER の番号、Page::declined、開けなかったか）
    pub const COME_BACK: u8 = b'k'; // HAND_OVER の移動が、この子のサイトへ転送された（HAND_OVER の番号、Handover::encode）
    pub const ASKING: u8 = b'q';    // HAND_OVER の移動で、利用者に聞いているか（番号、1 か 0）。履歴を伝え直す
    pub const ANSWER: u8 = b'a';    // ASK の答え（ボタンの番号）
    pub const CLOSE: u8 = b'c';     // ウィンドウを閉じる。書き終えたら CLOSED を返す
    // 両方
    pub const AMEND: u8 = b'm';    // HAND_OVER の後で、履歴が変わった（Handover::encode）
    pub const SAVE_FAILED: u8 = b'!'; // 出していない方の子のダウンロードの失敗。出している方の子がダイアログにする
    pub const FILE: u8 = b'D';     // ファイルや cookie の頼みと返事（files.rs）
    // 子から親へ
    pub const STATE: u8 = b'S';    // State::encode
    pub const HISTORY: u8 = b'H';  // 履歴の JSON
    pub const KEY: u8 = b'K';      // ページが使わなかったキー
    pub const SWIPE: u8 = b'w';    // 2本指で横に動かした（0 = 戻る、1 = 進む）
    pub const POPUP: u8 = b'W';    // 新しいウィンドウで開くもの（Visiting::encode）
    pub const HAND_OVER: u8 = b'O'; // このタスクでは開けない移動（番号、Handover::encode）
    pub const DROP: u8 = b'X';      // HAND_OVER の移動をやめた
    pub const ARRIVED: u8 = b'A';   // 引き継いだ移動の文書を描いた
    pub const LEFT: u8 = b'L';      // LEAVE の文書を片付けた（ダウンロードを続けているか）
    pub const SYNCED: u8 = b'Y';
    pub const HAND_BACK: u8 = b'R'; // 引き継いだ移動は、文書を出さずに終わった（Page::declined）
    pub const ASK: u8 = b'Q';       // 引き継いだ移動で、利用者に聞く（Asked::encode）
    pub const CLOSED: u8 = b'C';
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
        Key::Meta => return None, // Meta はシェルにだけ届く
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

// ページが使わないキーを親に渡す
pub(crate) fn send_key(key: Key, mods: (bool, bool, bool), numpad: bool) {
    if let Some(bytes) = encode_key(key, mods, numpad) {
        wire::tell(message::KEY, &bytes);
    }
}

// message::SIZE の幅・高さ・倍率
pub(crate) fn decode_size(body: &[u8]) -> Option<(usize, usize, usize)> {
    let v: Vec<usize> = core::str::from_utf8(body).ok()?.split(' ').filter_map(|s| s.parse().ok()).collect();
    let [width, height, scale] = v[..] else { return None };
    Some((width, height, scale))
}

static ARRIVING: Static<bool> = Static(UnsafeCell::new(false)); // 引き継いだ移動を、まだ終わらせていない

// 引き継いだ移動の文書を、画面に出してもらう
pub fn arrive() {
    if core::mem::take(ARRIVING.get()) {
        wire::tell(message::ARRIVED, &[]);
    }
}

fn tell_moves(page: &mut Page, synced: &mut Option<u64>) {
    if let Some((kind, body)) = page.tell_elsewhere() {
        wire::tell(kind, &body);
    }
    // 移動を頼んだか、やめたかを伝えた後で返す
    if let Some(number) = synced.take() {
        wire::tell(message::SYNCED, &wire::numbered(number, &[]));
    }
}

fn tell_swipes(keys: &[Key]) {
    for &key in keys {
        wire::tell(message::SWIPE, if key == Key::Left { b"0" } else { b"1" });
    }
}

// 子のタスクとして、親の <k-webview> の中のページを動かす（親が終われば、カーネルが終わらせる）
pub fn run() -> ! {
    let Some(mut surface) = kingy::surface() else { kingy::exit(1) };
    let mut page = Page::new(surface.scale as u32);
    let keyboard = modal::keyboard;
    modal::set_place(modal::Place::Child);
    let mut size = (0usize, 0usize);
    let mut told = None;
    let mut told_history = None;
    let mut away = false; // 移動をほかのタスクに引き継いだ。ダウンロードだけを続ける
    let mut synced = None; // まだ返していない SYNC の番号
    let mut asked = false; // 引き継いだ移動のダイアログを、親に頼んである
    files::start_child();
    pulse::start(&raw mut surface);
    page.rest_swipe(); // 前のページを戻る・進むにした動きの、残りを使わない
    let pressed = || wire::tell(message::PRESSED, &[]);
    let mut leaving = false; // 利用者に頼まれて、ほかのページを読み込んでいる
    loop {
        files::refresh();
        // 親からの知らせ
        while let Some((kind, body)) = wire::next() {
            let text = core::str::from_utf8(&body).unwrap_or("");
            leaving |= message::leaves(kind);
            let view = Viewport { screen: (surface.width as u64, surface.height as u64), outer: None };
            match kind {
                message::TAKE_OVER => {
                    page.rest_swipe();
                    surface.pixels().fill(0xFFFFFF);
                    *ARRIVING.get() = true;
                    if let Some(handover) = Handover::decode(&body) {
                        page.take_over(handover);
                    }
                }
                message::AMEND => {
                    if let Some(handover) = Handover::decode(&body) {
                        page.amend(handover);
                    }
                }
                message::ANSWER => {
                    if let (Some(button), Some(request)) = (Reader(&body).number(), page.frame.relayed.as_mut().and_then(VecDeque::pop_front))
                    {
                        asked = false;
                        (request.callback)(&mut page.frame, button as usize, "");
                    }
                }
                message::ASKING => {
                    let mut from = Reader(&body);
                    if let Some(elsewhere) = page.elsewhere(from.number()) {
                        (elsewhere.asking, elsewhere.stale) = (from.number() == Some(1), true);
                    }
                }
                message::COME_BACK => {
                    let mut from = Reader(&body);
                    let turn = from.number();
                    if let Some(handover) = Handover::decode(from.0) {
                        page.come_back(turn, handover.go.to);
                    }
                }
                message::ABANDONED => {
                    let mut from = Reader(&body);
                    if page.elsewhere(from.number()).is_some() {
                        page.abandoned(&view, from.number() == Some(1), from.number() == Some(1));
                    }
                }
                message::LEAVE => {
                    page.clear(&view);
                    (away, *ARRIVING.get(), told) = (true, false, None);
                    wire::tell(message::LEFT, &Fields::default().number(page.saving.borrow().is_some().into()).0);
                }
                message::SYNC => synced = Reader(&body).number(),
                message::CLOSE => {
                    page = Page::new(surface.scale as u32);
                    wire::tell(message::CLOSED, &[]);
                    (away, *ARRIVING.get()) = (true, false);
                }
                message::CLEAR_DATA if away => {
                    if let Some(url) = net::parse(text) {
                        page.erase(&url);
                    }
                }
                _ if away && !matches!(kind, message::SIZE | message::CANCEL_DOWNLOAD) => {}
                message::SIZE => {
                    if let Some((w, h, scale)) = decode_size(&body) {
                        if surface.scale != scale {
                            if let Some(s) = kingy::surface() {
                                surface = s;
                            }
                        }
                        size = (w.min(surface.width), h.min(surface.height));
                        modal::set_size(size);
                        page.frame.place([0, 0, size.0 as i32, size.1 as i32], scale as u32, &view);
                        page.frame.invalidate();
                    }
                }
                message::NAVIGATE => page.op(WebviewOp::Navigate(String::from(text))),
                message::VISIT => {
                    if let Some(to) = Visiting::decode(text) {
                        page.open_here(to);
                    }
                }
                message::REOPEN => {
                    if let Some((limit, url)) = text.split_once('\0')
                        && let Some(url) = net::parse(url)
                    {
                        page.navigate(Visiting::again(url, decode_limit(limit)), false);
                    }
                }
                message::BACK => page.op(WebviewOp::Back),
                message::FORWARD => page.op(WebviewOp::Forward),
                message::RELOAD => page.op(WebviewOp::Reload),
                message::STOP => page.op(WebviewOp::Stop),
                message::CANCEL_DOWNLOAD => page.op(WebviewOp::CancelDownload),
                message::CANCEL_PASSKEY => page.op(WebviewOp::CancelPasskey(Reader(&body).number().unwrap_or(0))),
                message::CLEAR_DATA => page.op(WebviewOp::ClearData(String::from(text))),
                message::EDIT => page.op(WebviewOp::Edit(String::from(text))),
                message::FIND => page.op(WebviewOp::Find(Find::Here, String::from(text))),
                message::FIND_NEXT => page.op(WebviewOp::Find(Find::Next, String::from(text))),
                message::FIND_PREVIOUS => page.op(WebviewOp::Find(Find::Previous, String::from(text))),
                message::SAVE_FAILED => page.frame.dialogs(vec![save_failed(String::from(text))]),
                message::BLUR => page.frame.blur(),
                message::FOCUS => page.frame.refocus(),
                _ => {}
            }
        }
        if away {
            if let Some(number) = synced.take() {
                wire::tell(message::SYNCED, &wire::numbered(number, &[]));
            }
            if let Some(reason) = page.receive_download() {
                wire::tell(message::SAVE_FAILED, reason.as_bytes());
            }
            let state = page.download_state();
            if told.as_ref() != Some(&state) {
                wire::tell(message::STATE, &state.encode());
                told = Some(state);
            }
            live::sleep(if page.saving.borrow().is_some() { net::REST_MS } else { f64::INFINITY });
            continue;
        }
        // 前のページがダイアログを出し続けると、読み込みが進まない
        leaving &= page.loading_document();
        modal::set_leaving(leaving);
        // キーとマウス（カーネルは、このページに向いたものだけを渡す）
        while let Some(code) = kingy::get_key_code() {
            let Some(key) = keyboard().process(code) else { continue };
            let mods = (keyboard().shift_pressed(), keyboard().ctrl_pressed(), keyboard().alt_pressed());
            let numpad = keyboard().numpad();
            page.frame.lend();
            if reserved(key, mods) || !page.frame.key(key, mods, numpad) {
                send_key(key, mods, numpad);
            }
            page.frame.reclaim();
        }
        let swiped = page.take_pointers(surface.scale, pressed);
        tell_swipes(&swiped);
        if size.0 == 0 || size.1 == 0 {
            kingy::wait(kingy::IDLE_MS);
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
                pulse::drawn();
            }
            true
        };
        if page.loading_document() {
            // 待たずに進める。届くまでは前のページを動かし続ける
            modal::set_leaving(false);
            page.step(&view);
            leaving &= page.loading_document();
            modal::set_leaving(leaving);
        }
        page.pump_download();
        if let Some(requests) = page.frame.tick(&view) {
            page.requests(requests);
        }
        // 画面に出したスクロールを、描く前にページにも渡す
        if page.frame.ahead {
            let swiped = page.take_pointers(surface.scale, pressed);
            tell_swipes(&swiped);
        }
        page.follow();
        if modal::take_shown() {
            page.frame.invalidate();
        }
        // 引き継いだ移動の文書がすぐに別のサイトへ移るときは、ARRIVED と STATE を先に伝える。この文書が頼んだ移動として扱わせ、大きなデータを送る間も、この文書の URL を出させる
        let showing = *ARRIVING.get() && !page.vacant;
        if !showing {
            tell_moves(&mut page, &mut synced);
        }
        if *ARRIVING.get() && page.vacant {
            if let Some(request) = page.frame.relayed.as_ref().and_then(|relayed| relayed.front()) {
                if !asked {
                    wire::tell(message::ASK, &Asked::encode(request));
                    asked = true;
                }
            } else if page.load.is_none() {
                wire::tell(message::HAND_BACK, &Fields::default().number(page.declined.into()).0);
                *ARRIVING.get() = false;
            }
            let state = page.download_state();
            if told.as_ref() != Some(&state) {
                wire::tell(message::STATE, &state.encode());
                told = Some(state);
            }
            live::sleep(page.rest());
            continue;
        }
        if page.frame.needs_draw() && !draw(&mut page, &mut surface) {
            // 画面の大きさが変わって、借り直す
            if let Some(s) = kingy::surface() {
                surface = s;
                page.frame.invalidate();
            }
        }
        arrive();
        for popup in page.popups.drain(..) {
            wire::tell(message::POPUP, popup.as_bytes());
        }
        let state = page.state();
        if told.as_ref() != Some(&state) {
            wire::tell(message::STATE, &state.encode());
            told = Some(state);
        }
        let history = page.history_json();
        if told_history.as_ref() != Some(&history) {
            wire::tell(message::HISTORY, history.as_bytes());
            told_history = Some(history);
        }
        if showing {
            tell_moves(&mut page, &mut synced);
        }
        live::sleep(page.rest());
    }
}
