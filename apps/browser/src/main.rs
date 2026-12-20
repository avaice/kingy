#![no_std]
#![no_main]

extern crate alloc;

mod http;
mod search;

use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::RefCell;
use engine::NodeId;
use engine::css::{Display, Env, PX, Visibility};
use flow::{Hint, Line, Page, Run};
use http::http;
use kingy::{Surface, tr};
use kingy::ui::{
    Area, Color, Dialog, DialogResult, FontSize, Key, KeyHints, Keyboard, Prompt, SCROLL_WIDTH, Style, TextView,
    poll_key, scroll_indicator, text_width,
};
use search::search;
use webview::live::Live;
use webview::net::Url;
use webview::styled::{Doc, Screen};
use webview::{download, form, live, net, style};

kingy::app! {
    type: app,
    permissions: [Read, Write, External],
    name: { en: "Browser (Legacy)", ja: "ブラウザ(レガシー版)" },
    icon: "assets/icon.kbmp",
    small_icon: "assets/small_icon.kbmp",
    connectors: [
        search: {
            permissions: [External], description: "Search the web. Returns the title, URL and snippet of each result.", parameters: search::QUERY,
            label: { en: "Search the web: {query}|Searched the web: {query}|Could not search the web: {query}", ja: "Web を検索します: {query}|Web を検索しました: {query}|Web を検索できませんでした: {query}" }
        },
        http: {
            permissions: [External], description: "Send an HTTP(S) request (default GET). Returns the status, final URL, headers and text body as JSON.", parameters: http::PARAMETERS,
            label: { en: "Request {url}|Received a response from {url}|Could not request {url}", ja: "{url} にリクエストします|{url} から応答を受け取りました|{url} にリクエストできませんでした" }
        },
    ],
}

// ページのスタイルシートを取ってきて、CSS どおりに並べて描く（layout と paint）。
// スクリプトのあるページは JS（web::Page）で動かし、DOM が変わった所だけ並べ直す。
// 並べられなかったときは、タグごとの決まった見た目で文章だけを流す（flow）

const HOME: &str = "<title>Kingy Browser</title><h1>Kingy Browser</h1>\
<ul><li><a href=https://ja.wikipedia.org/>Wikipedia</a>\
<li><a href=https://example.com/>example.com</a>\
<li><a href=https://www.w3.org/TR/css-flexbox-1/>CSS Flexible Box Layout</a></ul>";

const BOOKMARKS: &str = "system/config/bookmarks.txt"; // 1行に1つ。URL、タブ、題名（題名はなくてもよい）
const BOOKMARKS_MAX: usize = 64;

const WHITE: u8 = 15;
const BLACK: u8 = 0;
const LIGHT_GRAY: u8 = 7;
const LIGHT_CYAN: u8 = 11;
const HEADER: u64 = 24; // タイトルと読み込み時間の帯の高さ
const MARGIN: u64 = 12; // 文章の左右の余白（flow のとき）
const STEP: u32 = 60;   // 上下キーで動く量

// 画像を読み始めてからの記録
struct Loading {
    start: u64,
    settle: u64, // 並べ直しにかかった時間
    profiling: bool,
}

enum PageTime {
    Loading(u64), // 読み込みを始めた時刻（ticks）
    Complete(String), // 読み込みにかかった時間の表示
}

struct Browser {
    url: Option<Url>, // None はホーム
    page: Page,       // flow で並べたもの
    styled: bool,     // CSS どおりに並べたもの（screen が持つ）を出している
    screen: Rc<RefCell<Screen>>,
    live: Option<Live>, // JS が動いているページ（screen が文書を借りている）
    surface: Option<Surface>,
    scroll: u32,
    focus: Option<usize>, // 選んでいるリンクの番号
    history: Vec<(Option<Url>, u32)>,
    status: String,
    loading: Option<Loading>, // 画像を読んでいる間
    last_key: u64,            // 最後にキーを押した時刻（ticks）
    page_time: Option<PageTime>,
    refresh: Option<Url>, // 出しているページが、すぐ移ろうとしている先（meta refresh）
    bookmarks: Vec<String>,
    download: Option<net::Download>, // ページではなかった応答。保存するか聞く
    measure: Measure,
    js_log: String, // js.txt に書くもの
}

// JS のページの計測（js.txt）
#[derive(Default)]
struct Measure {
    first_draw: f64, // 読み込みを始めてから、最初に描くまで（ms）
    at: f64,         // 最後に書いた時刻
    frames: u64,     // そのときの動画のフレーム数
    loaded: bool,
}

// ページの上に重ねて出すもの
enum Overlay<'a, 'b> {
    Prompt(&'a Prompt<'b>),
    Dialog(&'a Dialog<'b>),
}

impl Overlay<'_, '_> {
    fn draw(&self) {
        match self {
            Overlay::Prompt(prompt) => prompt.draw(Area::screen().center(640, prompt.height())),
            Overlay::Dialog(dialog) => dialog.draw(Area::screen().center(480, 140)),
        }
    }
}

fn empty_page() -> Page {
    Page { title: String::new(), text: String::new(), runs: Vec::new(), lines: Vec::new(), links: Vec::new(), link_lines: Vec::new(), height: 0 }
}

// HTML の文字として書ける形に
fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;")
}

// ブックマークの行の URL
fn url_of(line: &str) -> &str {
    line.split('\t').next().unwrap_or(line)
}

impl Browser {
    // ホームの HTML。ブックマークを下に並べる
    fn home(&self) -> String {
        let mut html = String::from(HOME);
        if !self.bookmarks.is_empty() {
            html.push_str("<h2>Bookmarks</h2><ul>");
            for line in &self.bookmarks {
                let (url, title) = line.split_once('\t').unwrap_or((line, line));
                html.push_str(&format!("<li><a href=\"{}\">{}</a>", escape(url), escape(title)));
            }
            html.push_str("</ul>");
        }
        html
    }

    fn show_home(&mut self) {
        let html = self.home();
        self.show(None, html.as_bytes(), true);
        self.page_time = None;
    }

    fn go_home(&mut self) {
        let Some(url) = self.url.take() else { return };
        self.history.push((Some(url), self.scroll));
        self.show_home();
    }

    fn save_bookmarks(&mut self) {
        let mut text = String::new();
        for url in &self.bookmarks {
            text.push_str(url);
            text.push('\n');
        }
        if kingy::write_file(BOOKMARKS, text.as_bytes()).is_none() {
            self.status = "cannot save bookmarks".into();
        }
    }

    // 開いているページを、ブックマークに入れる（入っていれば外す）。ホームでは、選んでいるブックマークを外す
    fn bookmark(&mut self) {
        let Some(url) = &self.url else {
            let href = self.focus.and_then(|link| self.page.links.get(link));
            let Some(index) = href.and_then(|href| self.bookmarks.iter().position(|line| url_of(line) == href)) else {
                return;
            };
            self.bookmarks.remove(index);
            self.save_bookmarks();
            let scroll = self.scroll;
            self.show_home();
            self.scroll = scroll.min(self.max_scroll());
            self.status = "Bookmark removed".into();
            return;
        };
        let url = String::from(url.as_str());
        if let Some(index) = self.bookmarks.iter().position(|line| url_of(line) == url) {
            self.bookmarks.remove(index);
            self.status = "Bookmark removed".into();
        } else if self.bookmarks.len() >= BOOKMARKS_MAX {
            self.status = "too many bookmarks".into();
            return;
        } else {
            self.bookmarks.push(url);
            self.status = "Bookmarked".into();
        }
        self.save_bookmarks();
    }

    // 倍率（%）
    fn scale(&self) -> u32 {
        self.surface.as_ref().map_or(100, |surface| surface.scale as u32)
    }

    // flow で使う、文章の幅と高さ
    fn view(&self) -> (u64, u64) {
        let content = content_area();
        (content.width.saturating_sub(SCROLL_WIDTH + 2 * MARGIN), content.height)
    }

    // ページを描く範囲（画素）。[x, y, 幅, 高さ]
    fn area(&self) -> [i32; 4] {
        let content = content_area();
        let px = |v: u64| (v * self.scale() as u64 / 100) as i32; // kingy::rect と同じ丸め方
        let top = px(content.y);
        [0, top, px(content.width.saturating_sub(SCROLL_WIDTH)), px(content.y + content.height) - top]
    }

    fn scr(&self) -> core::cell::RefMut<'_, Screen> {
        self.screen.borrow_mut()
    }

    // CSS どおりに並べる。並べられなければ doc を返す
    fn layout_styled(&mut self, doc: Doc, base: &Url, script: bool) -> Result<(), Doc> {
        if self.surface.is_none() {
            return Err(doc);
        }
        let area = self.area();
        let scale = self.scale();
        self.scr().layout(doc, base, area[2], area[3], scale, script)
    }

    // 1 CSS px の画素数
    fn ratio(&self) -> f64 {
        self.scr().scale64() as f64 / 64.0
    }

    // ビューポートの大きさとスクロール位置を JS に伝える
    fn tell_view(&mut self) {
        let ratio = self.ratio();
        let area = self.area();
        let (width, height) = kingy::screen_size();
        let scale = self.scale() as f64 / 100.0;
        let scroll = self.scroll as f64 / ratio;
        if let Some(live) = self.live.as_mut() {
            live.set_view((area[2] as f64 / ratio, area[3] as f64 / ratio), (width as f64 * scale / ratio, height as f64 * scale / ratio), ratio, scroll);
        }
    }

    // 文書のスクリプトを動かし始める
    fn start_live(&mut self) {
        self.tell_view();
        if let Some(live) = self.live.as_mut() {
            live.start();
        }
    }

    // JS を動かす。画面を描き直したら true
    fn run_live(&mut self) -> bool {
        if self.live.is_none() {
            return false;
        }
        let ratio = self.ratio();
        self.tell_view();
        let Some(live) = self.live.as_mut() else { return false };
        let requests = live.tick();
        if let Some(y) = requests.scroll_to {
            self.scroll = ((y * ratio) as u32).min(self.max_scroll());
        }
        if let Some(url) = requests.pushed.and_then(|url| Url::parse(&url, None).ok()) {
            self.url = Some(url);
        }
        if let Some((form, submitter)) = requests.submit {
            self.submit(submitter.unwrap_or(form));
            return true;
        }
        if let Some((target, replace)) = requests.navigate {
            match Url::parse(&target, None) {
                Ok(url) if replace => {
                    if self.open(url) {
                        self.history.pop();
                    }
                }
                Ok(url) => {
                    self.open(url);
                }
                Err(_) => self.status = format!("bad URL {target}"),
            }
            self.draw(None);
            return true;
        }
        if requests.reload {
            if let Some(url) = self.url.clone() {
                if self.open(url) {
                    self.history.pop();
                }
            }
            self.draw(None);
            return true;
        }
        if requests.history < 0 {
            self.back();
            self.draw(None);
            return true;
        }
        self.report_live();
        let changed = self.scr().refresh() | self.scr().take_updated();
        if changed {
            let title = self.scr().doc().map(flow::title);
            if let Some(title) = title {
                self.page.title = title;
            }
            self.scroll = self.scroll.min(self.max_scroll());
        }
        if changed || self.scr().has_fresh_frame() {
            self.draw(None);
            return true;
        }
        false
    }

    // JS のヒープ・メモリ・読み込みの時間・動画のフレームレートを js.txt に書く
    fn report_live(&mut self) {
        let Some(live) = self.live.as_ref() else { return };
        let now = live::now_ms();
        let loaded = live.stats.loaded_ms.is_some();
        if loaded == self.measure.loaded && now - self.measure.at < 5000.0 {
            return;
        }
        let fps = (live.stats.frames - self.measure.frames) as f64 * 1000.0 / (now - self.measure.at).max(1.0);
        let url = self.url.as_ref().map_or("", |url| url.as_str());
        let line = format!("{url}  first draw {} ms  fps {fps:.1}  {}", self.measure.first_draw as i64, live.report());
        self.js_log.push_str(&line);
        if self.js_log.len() > 16 << 10 {
            let cut = self.js_log.len() - (8 << 10);
            let cut = (cut..self.js_log.len()).find(|&i| self.js_log.is_char_boundary(i)).unwrap_or(0);
            self.js_log.drain(..cut);
        }
        kingy::write_file("js.txt", self.js_log.as_bytes());
        self.measure.loaded = loaded;
        self.measure.at = now;
        self.measure.frames = live.stats.frames;
    }

    // JS のページで、クリックした（x, y は Kingy の座標）
    fn click_live(&mut self, keyboard: &mut Keyboard, x: u64, y: u64) {
        let content = content_area();
        let content = Area { width: content.width.saturating_sub(SCROLL_WIDTH), ..content };
        if !content.contains(x, y) {
            return;
        }
        let px = |v| (v * u64::from(self.scale()) / 100) as i32;
        let ratio = self.ratio();
        let (vx, vy) = (px(x) as f64 / ratio, (px(y) - self.area()[1]) as f64 / ratio);
        let Some(live) = self.live.as_mut() else { return };
        if let Some(node) = live.click(vx, vy) {
            self.control(keyboard, node);
        }
    }

    // JS のページで、クリックされた入力欄を操作する（チェックや送信は web がする）
    fn control(&mut self, keyboard: &mut Keyboard, node: NodeId) {
        let kind = self.scr().doc().and_then(|doc| form::kind(doc, node));
        match kind {
            Some(form::Kind::Text) => {
                let Some((label, value)) = self.scr().doc().map(|doc| form::prompt_info(doc, node)) else {
                    return;
                };
                let Some(text) = self.ask(keyboard, clip(&label, 60), &value) else {
                    return;
                };
                self.scr().edit(node, |doc| form::set_text(doc, node, &text));
                let lone = self.scr().doc().is_some_and(|doc| form::lone_text_field(doc, node));
                if let Some(live) = self.live.as_mut() {
                    live.edited(node, &text);
                    if lone {
                        live.submit(node);
                    }
                }
            }
            Some(form::Kind::Select) => {
                self.scr().edit(node, |doc| form::cycle(doc, node));
                if let Some(live) = self.live.as_mut() {
                    live.edited(node, "");
                }
            }
            _ => {}
        }
    }

    // 画像を読み進める。キーを待っている間に、少しずつ呼ぶ。画面を描き直したら true
    // 見えている範囲と、その下の先読みの範囲の画像を、同時にいくつか読む
    fn idle(&mut self) -> bool {
        if !self.styled {
            return false;
        }
        let ran = self.run_live();
        let height = self.area()[3];
        self.scr().want(self.scroll as i32, height);
        if self.loading.is_none() {
            if self.scr().images_left() == 0 {
                if self.complete_page_load() {
                    net::release();
                    self.draw(None);
                    return true;
                }
                return ran;
            }
            let profiling = kingy::profile_start().is_some();
            self.loading = Some(Loading { start: kingy::ticks(), settle: 0, profiling });
        }
        // キーを押している間（スクロール中）は、時間のかかる読み込みを進めない
        if kingy::ticks() - self.last_key <= kingy::ticks_per_second() / 5 {
            return ran;
        }
        let mut placed = {
            let mut screen = self.scr();
            screen.images_left() > 0 && screen.load_images()
        };
        // まだ通信中の画像があっても、実寸が分かった画像は並べ直す
        let settle = self.scr().needs_settle();
        if settle {
            let settling = kingy::ticks();
            self.scr().settle();
            self.scroll = self.scroll.min(self.max_scroll());
            if let Some(loading) = self.loading.as_mut() {
                loading.settle += kingy::ticks() - settling;
            }
            self.scr().want(self.scroll as i32, height);
            placed = true;
        }
        if self.scr().images_left() == 0 {
            self.complete_page_load();
            self.draw_loading(placed);
            self.finish_loading();
            if !placed {
                self.draw(None);
            }
            return true;
        }
        self.draw_loading(placed)
    }

    fn complete_page_load(&mut self) -> bool {
        let Some(PageTime::Loading(start)) = self.page_time else { return false };
        let ms = ((kingy::ticks() - start) as u128 * 1000 / kingy::ticks_per_second().max(1) as u128) as u64;
        let time = if ms < 1000 {
            format!("{ms}ms")
        } else {
            let tenths = ms.saturating_add(50) / 100;
            format!("{}.{}s", tenths / 10, tenths % 10)
        };
        self.page_time = Some(PageTime::Complete(time));
        true
    }

    // 画像が読めていたら描き直す
    fn draw_loading(&mut self, placed: bool) -> bool {
        if placed {
            let drawing = kingy::ticks();
            self.draw(None);
            self.scr().drawn(kingy::ticks() - drawing);
        }
        placed
    }

    // 画像を読み終えた（やめた）。かかった時間を images.txt に、その間に実行していた番地を profile.bin に書く
    fn finish_loading(&mut self) {
        let Some(loading) = self.loading.take() else {
            return;
        };
        if loading.profiling {
            kingy::profile_stop("profile.bin");
        }
        let all = kingy::ticks() - loading.start;
        let report = self.scr().report(loading.settle, all);
        kingy::write_file("images.txt", report.as_bytes());
        net::release();
    }

    fn show(&mut self, url: Option<Url>, html: &[u8], is_html: bool) {
        self.finish_loading();
        // 前のページは、新しいページを作る前に捨てる（screen が JS の文書を借りているので、screen から）
        self.page = empty_page();
        self.scr().clear();
        self.live = None;
        self.measure = Measure::default();
        let width = self.view().0 as u32;
        self.styled = false;
        let mut refresh = None;
        self.page = if is_html {
            let doc = engine::parse(html);
            if let Some(base) = &url {
                refresh = net::refresh(&doc, base);
            }
            match &url {
                Some(base) => {
                    let title = flow::title(&doc);
                    // スクリプトがあれば JS で動かす（メモリが足りなければ、動かさずに出す）
                    let opened = if self.surface.is_some() { Live::open(doc, base, self.screen.clone()) } else { Err(doc) };
                    let doc = match opened {
                        Ok(mut live) => {
                            let page = live.page_ptr();
                            self.live = Some(live);
                            Doc::Js(page)
                        }
                        Err(doc) => Doc::Own(doc),
                    };
                    let script = self.live.is_some();
                    match self.layout_styled(doc, base, script) {
                        Ok(()) => {
                            self.styled = true;
                            if self.live.is_some() {
                                self.url = Some(base.clone());
                                self.scroll = 0;
                                self.start_live();
                            }
                            Page { title, ..empty_page() }
                        }
                        Err(Doc::Js(_)) => {
                            self.scr().clear();
                            self.live = None;
                            empty_page()
                        }
                        // 並べられなかった。スタイルシートは、隠す要素と字の大きさを決めるのにだけ使う
                        Err(Doc::Own(doc)) => {
                            let (_, height) = self.view();
                            let env = Env { width, height: height as u32, scale: 64 * self.scale() / 100, ..Env::default() };
                            let styles = style::compute(&doc, Some(base), &env, |_| {});
                            let hint = |node| match styles.get(node) {
                                Some(style) => Hint {
                                    hidden: style.boxs.display == Display::None || style.text.visibility != Visibility::Visible || style.boxs.opacity == 0,
                                    big: style.text.font_size >= 22 * PX,
                                },
                                None => Hint { hidden: true, big: false },
                            };
                            flow::layout_with(&doc, width, Some(&hint))
                        }
                    }
                }
                None => flow::layout(&doc, width),
            }
        } else {
            // HTML でない文章は、そのまま並べる
            let mut wrapped = b"<pre>".to_vec();
            for &b in html {
                match b {
                    b'<' => wrapped.extend_from_slice(b"&lt;"),
                    b'&' => wrapped.extend_from_slice(b"&amp;"),
                    b => wrapped.push(b),
                }
            }
            flow::layout(&engine::parse(&wrapped), width)
        };
        self.url = url;
        self.refresh = refresh;
        self.scroll = 0;
        self.focus = None;
        self.status.clear();
    }

    // url を開く。開けたら true
    fn open(&mut self, url: Url) -> bool {
        self.send(url, None)
    }

    // url を開く。body があれば POST する。開けたら true
    fn send(&mut self, url: Url, body: Option<String>) -> bool {
        self.status.clear();
        let previous_time = self.page_time.replace(PageTime::Loading(kingy::ticks()));
        self.draw(None);
        let opened = match net::visit(url, body, |_| {}) {
            Ok(net::Opened::Page(response)) => {
                let previous = (self.url.clone(), self.scroll);
                self.show(Some(response.url), &response.body, response.html);
                self.history.push(previous);
                self.follow_refresh();
                if !self.styled {
                    self.complete_page_load();
                }
                true
            }
            Ok(net::Opened::File(file)) => {
                self.page_time = previous_time;
                self.download = Some(file);
                false
            }
            Err(message) => {
                self.page_time = previous_time;
                self.status = message;
                false
            }
        };
        if !(opened && self.styled) {
            net::release(); // 画像を読むときは、つないだままの接続を使う
        }
        opened
    }

    // 保存するか聞いて、保存する
    fn offer(&mut self, keyboard: &mut Keyboard) {
        let Some(file) = self.download.take() else {
            return;
        };
        if let Some(size) = file.size.filter(|&size| size > download::MAX_SIZE as u64) {
            return self.status = format!("file too large ({})", download::size_text(size));
        }
        let size = file.size.map_or(String::new(), |size| format!(" ({})", download::size_text(size)));
        let message = format!("{}{size}\n{}", file.name, tr("Download this file?", "ダウンロードしますか？"));
        if !self.confirm(keyboard, &message, tr("Download", "ダウンロード")) {
            return; // file を捨てて、接続を閉じる
        }
        let name = file.name.clone();
        self.status = format!("Downloading {name}");
        self.draw(None);
        self.status = match file.receive(|_| {}) {
            Ok(data) => match download::save(&name, &data) {
                Some(path) => format!("Saved {path}"),
                None => "cannot save file".into(),
            },
            Err(message) => message,
        };
        net::release();
    }

    // ページが meta refresh で移ろうとしていたら、履歴に積まずに移る（何度までかは決めておく）
    fn follow_refresh(&mut self) {
        for _ in 0..5 {
            let Some(next) = self.refresh.take() else {
                return;
            };
            if self.url.as_ref().is_some_and(|url| url.as_str() == next.as_str()) {
                return;
            }
            self.draw(None);
            match net::fetch(next, |_| {}) {
                Ok(response) => self.show(Some(response.url), &response.body, response.html),
                Err(message) => return self.status = message,
            }
        }
        self.refresh = None;
    }

    fn back(&mut self) {
        let Some((url, scroll)) = self.history.pop() else {
            return;
        };
        match url {
            None => self.show_home(),
            Some(url) => {
                if self.open(url) {
                    self.history.pop(); // open が積んだ分
                }
            }
        }
        self.scroll = scroll.min(self.max_scroll());
    }

    // 見えている高さ（styled なら画素、flow なら Kingy の座標）
    fn view_height(&self) -> u32 {
        if self.styled { self.area()[3] as u32 } else { self.view().1 as u32 }
    }

    fn max_scroll(&self) -> u32 {
        self.page_height().saturating_sub(self.view_height())
    }

    fn page_height(&self) -> u32 {
        if self.styled { self.scr().height() } else { self.page.height }
    }

    // steps は STEP を1としたときの量
    fn scroll_by(&mut self, delta: i64) {
        let delta = if self.styled { delta * self.scale() as i64 / 100 } else { delta };
        self.scroll = (self.scroll as i64 + delta).clamp(0, self.max_scroll() as i64) as u32;
    }

    fn link_at(&self, x: u64, y: u64) -> Option<usize> {
        let content = content_area();
        let content = Area { width: content.width.saturating_sub(SCROLL_WIDTH), ..content };
        if !content.contains(x, y) {
            return None;
        }
        if self.styled {
            let px = |v| (v * u64::from(self.scale()) / 100) as i32;
            let (x, y) = (px(x), px(y) - self.area()[1] + self.scroll as i32);
            return self.scr().link_at(x, y);
        }

        let page_y = y - content.y + u64::from(self.scroll);
        let index = self.page.lines.partition_point(|line| u64::from(line.y) <= page_y);
        let line = self.page.lines.get(index.checked_sub(1)?)?;
        if line.y < self.scroll || u64::from(line.y + line.height) > u64::from(self.scroll) + content.height {
            return None;
        }
        self.page.runs_of(line).iter().rev().find_map(|run| {
            let area = self.run_area(line, run, content);
            (run.link != 0 && area.contains(x, y)).then(|| run.link as usize - 1)
        })
    }

    fn run_area(&self, line: &Line, run: &Run, content: Area) -> Area {
        let (size, line_height) = if run.big { (24, 32) } else { (16, 20) };
        let x = MARGIN + u64::from(run.x);
        let y = content.y + u64::from(line.y - self.scroll + (line.height - line_height)) + (line_height - size) as u64 / 2;
        let chars = self.page.run_text(run).chars().map(|c| if (c as u32) < 0x100 { 1 } else { 2 }).sum::<u64>();
        let width = (chars * size as u64 / 2).min(content.width.saturating_sub(x));
        Area::new(x, y, width, size as u64 + 2)
    }

    // link 番目のリンクの (上端, 下端)
    fn link_span(&self, link: usize) -> (u32, u32) {
        if self.styled {
            self.scr().link_span(link)
        } else {
            let line = &self.page.lines[self.page.link_lines[link] as usize];
            (line.y, line.y + line.height)
        }
    }

    fn link_count(&self) -> usize {
        if self.styled { self.scr().link_count() } else { self.page.links.len() }
    }

    // 次（前）のリンクを選んで、見える所まで動かす
    fn move_focus(&mut self, forward: bool) {
        let count = self.link_count();
        if count == 0 {
            return;
        }
        let height = self.view_height();
        let visible = |browser: &Browser, link: usize| {
            let (top, bottom) = browser.link_span(link);
            bottom > top && top >= browser.scroll && bottom <= browser.scroll + height
        };
        let next = match self.focus.filter(|&link| visible(self, link)) {
            Some(link) if forward => (link + 1).min(count - 1),
            Some(link) => link.saturating_sub(1),
            // 選んでいるリンクが見えていなければ、見えている最初のリンクから
            None => (0..count).find(|&link| visible(self, link)).unwrap_or_else(|| (0..count).find(|&link| self.link_span(link).0 >= self.scroll).unwrap_or(count - 1)),
        };
        self.focus = Some(next);
        let (top, bottom) = self.link_span(next);
        if top < self.scroll {
            self.scroll = top;
        } else if bottom > self.scroll + height {
            self.scroll = bottom.saturating_sub(height).min(self.max_scroll());
        }
    }

    // 選んでいる入力欄やボタンを操作する
    fn operate(&mut self, keyboard: &mut Keyboard, node: NodeId, kind: form::Kind) {
        match kind {
            form::Kind::Text => {
                let Some((label, value)) = self.scr().doc().map(|doc| form::prompt_info(doc, node)) else {
                    return;
                };
                let Some(text) = self.ask(keyboard, clip(&label, 60), &value) else {
                    return;
                };
                self.scr().edit(node, |doc| form::set_text(doc, node, &text));
                let lone = self.scr().doc().is_some_and(|doc| form::lone_text_field(doc, node));
                if lone {
                    self.submit(node);
                }
            }
            form::Kind::Check | form::Kind::Radio => self.scr().edit(node, |doc| form::toggle(doc, node)),
            form::Kind::Select => self.scr().edit(node, |doc| form::cycle(doc, node)),
            form::Kind::Submit => self.submit(node),
            form::Kind::Other => {}
        }
    }

    // node のフォームを送る
    fn submit(&mut self, node: NodeId) {
        let Some(base) = self.url.clone() else {
            return;
        };
        let submission = self.scr().doc().ok_or("no page").and_then(|doc| form::submission(doc, node, &base));
        match submission {
            Ok(form::Submission { url, body }) => {
                self.send(url, body);
            }
            Err(message) => self.status = message.into(),
        }
    }

    fn follow(&mut self, keyboard: &mut Keyboard) {
        if self.styled && self.live.is_some() {
            // JS のページでは、選んでいるリンクをクリックしたことにする
            let node = self.focus.and_then(|link| self.scr().node(link));
            let node = node.and_then(|node| self.live.as_mut().and_then(|live| live.activate(node)));
            if let Some(node) = node {
                self.control(keyboard, node);
            }
            return;
        }
        if self.styled {
            let control = self.focus.and_then(|link| self.scr().node(link));
            let kind = control.and_then(|node| self.scr().doc().and_then(|doc| form::kind(doc, node)));
            if let (Some(node), Some(kind)) = (control, kind) {
                return self.operate(keyboard, node, kind);
            }
        }
        let href = match self.focus {
            Some(link) if self.styled => self.scr().href(link),
            Some(link) => self.page.links.get(link).cloned(),
            None => None,
        };
        let Some(href) = href else {
            return;
        };
        let target = match &self.url {
            Some(base) => net::join(base, &href),
            None => net::parse(&href),
        };
        match target {
            Some(url) => {
                self.open(url);
            }
            None => self.status = format!("cannot open {href}"),
        }
    }

    fn draw_chrome(&self) {
        let (width, height) = kingy::screen_size();
        let content = content_area();
        kingy::rect(0, 0, width, HEADER, LIGHT_GRAY);
        let style = Style::new().font_size(FontSize::Small).color(Color::Black);
        let line_height = FontSize::Small.line_height();
        let header_y = (HEADER - line_height) / 2;
        let mut title_x = 8;
        if let Some(PageTime::Complete(time)) = &self.page_time {
            kingy::print_small(time.as_bytes(), title_x, header_y, BLACK);
            title_x += text_width(time.as_bytes(), FontSize::Small) + 16;
        }
        let mut title_right = width.saturating_sub(8);
        if !self.status.is_empty() {
            let status_width = width / 3;
            let status_x = title_right.saturating_sub(status_width);
            TextView::new(&self.status).style(style).draw(Area::new(status_x, header_y, status_width, line_height));
            title_right = status_x.saturating_sub(16);
        }
        let title = if matches!(self.page_time, Some(PageTime::Loading(_))) {
            tr("Loading…", "読み込み中…")
        } else if self.page.title.is_empty() {
            tr("Untitled page", "無題のページ")
        } else {
            &self.page.title
        };
        TextView::new(title).style(style).draw(Area::new(title_x, header_y, title_right.saturating_sub(title_x), line_height));

        let bottom = content.y + content.height;
        kingy::rect(0, bottom, width, height - bottom, BLACK);
        KeyHints::new(&[
            ("Up/Down/Left/Right", tr("Scroll", "スクロール")),
            ("Tab", tr("Link", "リンク")),
            ("G", "URL"),
            ("H", tr("Home", "ホーム")),
            ("Alt+←", tr("Back", "戻る")),
            ("Esc", tr("Exit", "終了")),
            ("D", tr("Bookmark", "ブックマーク")),
        ]).actions(&[
            ("Tab", Key::Tab), ("G", Key::Character(b'g')), ("H", Key::Character(b'h')),
            ("Alt+←", Key::Backspace), ("Esc", Key::Escape), ("D", Key::Character(b'd')),
        ]).draw();

        // 右の余白はページの描画範囲に入れない
        kingy::rect(width.saturating_sub(SCROLL_WIDTH), content.y, SCROLL_WIDTH, content.height, BLACK);
        scroll_indicator(content, self.page_height() as usize, self.view_height() as usize, self.scroll as usize);
    }

    fn draw(&mut self, prompt: Option<&Overlay>) {
        if self.styled && self.surface.is_some() {
            return self.draw_styled(prompt);
        }
        let buffered = kingy::begin_frame();
        let (width, height) = kingy::screen_size();
        kingy::rect(0, 0, width, height, WHITE);

        // 文章
        let content = content_area();
        let width = content.width.saturating_sub(SCROLL_WIDTH);
        let content = Area { width, ..content };
        let (top, view) = (content.y, content.height as u32);
        let first = self.page.lines.partition_point(|line| line.y < self.scroll);
        for line in &self.page.lines[first..] {
            if line.y + line.height > self.scroll + view {
                break;
            }
            let y = top + (line.y - self.scroll) as u64;
            if line.rule {
                kingy::rect(MARGIN, y + line.height as u64 / 2, width - 2 * MARGIN, 1, LIGHT_GRAY);
            }
            for run in self.page.runs_of(line) {
                let text = self.page.run_text(run).as_bytes();
                let Area { x, y, width: run_width, height } = self.run_area(line, run, content);
                if run.link != 0 {
                    if self.focus == Some(run.link as usize - 1) {
                        kingy::rect(x, y, run_width, height, LIGHT_CYAN);
                    }
                    kingy::rect(x, y + height - 1, run_width, 1, run.color);
                }
                if run.big {
                    kingy::print(text, x, y, run.color);
                } else {
                    kingy::print_small(text, x, y, run.color);
                }
            }
        }
        self.draw_chrome();
        if let Some(prompt) = prompt {
            prompt.draw();
        }
        if buffered {
            kingy::present_frame();
        }
        self.scr().invalidate(); // 画面のバッファを書き換えたので、次は全部描き直してもらう
    }

    // CSS どおりに並べたページを、画面のバッファに直接描く
    fn draw_styled(&mut self, prompt: Option<&Overlay>) {
        if self.scr().refresh() {
            self.scroll = self.scroll.min(self.max_scroll());
        }
        self.scr().sync();
        self.draw_chrome();
        let area = self.area();
        let Some(surface) = self.surface.as_mut() else {
            return;
        };
        let (width, height, stride) = (surface.width, surface.height, surface.stride);
        let mut screen = self.screen.borrow_mut();
        let changed = screen.draw(surface.pixels(), stride, area, self.scroll as i32, self.focus);
        if let Some(prompt) = prompt {
            prompt.draw();
            screen.invalidate(); // 入力欄がページの上に重なった
        }
        drop(screen);
        if self.live.is_some() && self.measure.first_draw == 0.0 {
            if let Some(PageTime::Loading(start)) = self.page_time {
                self.measure.first_draw = (kingy::ticks() - start) as f64 * 1000.0 / kingy::ticks_per_second().max(1) as f64;
            }
        }
        if prompt.is_some() || changed == Some(area) {
            surface.present(0, 0, width, height);
            return;
        }
        // 上下の帯、右のスクロールバー、ページで描き直した範囲を画面に出す
        let top = area[1] as usize;
        let right = area[2] as usize;
        let bottom = (area[1] + area[3]) as usize;
        surface.present(0, 0, width, top);
        if let Some([x, y, w, h]) = changed {
            surface.present(x as usize, y as usize, w as usize, h as usize);
        }
        surface.present(right, top, width.saturating_sub(right), bottom.saturating_sub(top));
        surface.present(0, bottom, width, height.saturating_sub(bottom));
    }

    // message を見せて、yes か Cancel を選んでもらう。yes なら true
    fn confirm(&mut self, keyboard: &mut Keyboard, message: &str, yes: &str) -> bool {
        let mut dialog = Dialog::new(message).actions(yes, tr("Cancel", "キャンセル")).font_size(FontSize::Small);
        dialog.handle_key(Key::Right); // 初めから yes を選んでおく
        let result = loop {
            self.draw(Some(&Overlay::Dialog(&dialog)));
            let key = loop {
                if let Some(key) = poll_key(keyboard) {
                    break key;
                }
            };
            if let Some(result) = dialog.handle_key(key) {
                break result;
            }
        };
        self.scr().invalidate();
        result == DialogResult::Confirm
    }

    // message を見出しに、文字を打ってもらう（初めに入っている文字は initial）。キャンセルなら None
    fn ask(&mut self, keyboard: &mut Keyboard, message: &str, initial: &str) -> Option<String> {
        let mut buffer = [0u8; 512];
        let mut prompt = Prompt::new(message, &mut buffer).font_size(FontSize::Small);
        prompt.set_value(initial);
        let result = loop {
            self.draw(Some(&Overlay::Prompt(&prompt)));
            let key = loop {
                if let Some(key) = poll_key(keyboard) {
                    break key;
                }
            };
            match prompt.handle_key(key) {
                Some(DialogResult::Confirm) => break Some(prompt.value().to_string()),
                Some(DialogResult::Cancel) => break None,
                None => {}
            }
        };
        self.scr().invalidate();
        result
    }
}

fn content_area() -> Area {
    let mut area = KeyHints::above();
    area.skip(HEADER);
    area
}

// 入力欄の見出しに収まる長さに切る
fn clip(text: &str, columns: usize) -> &str {
    let mut used = 0;
    for (i, c) in text.char_indices() {
        used += if (c as u32) < 0x100 { 1 } else { 2 };
        if used > columns {
            return &text[..i];
        }
    }
    text
}

#[unsafe(no_mangle)]
fn main() {
    let mut browser = Browser {
        url: None,
        page: empty_page(),
        styled: false,
        screen: Rc::new(RefCell::new(Screen::new())),
        live: None,
        surface: kingy::surface(),
        scroll: 0,
        focus: None,
        history: Vec::new(),
        status: String::new(),
        loading: None,
        last_key: 0,
        page_time: None,
        refresh: None,
        bookmarks: Vec::new(),
        download: None,
        measure: Measure::default(),
        js_log: String::new(),
    };
    let mut saved = [0u8; 8192];
    let len = kingy::read_file(BOOKMARKS, &mut saved).unwrap_or(0).min(saved.len());
    let saved = core::str::from_utf8(&saved[..len]).unwrap_or("");
    browser.bookmarks = saved.lines().map(str::trim).filter(|line| !line.is_empty()).take(BOOKMARKS_MAX).map(String::from).collect();
    browser.show_home();
    let mut keyboard = Keyboard::new();
    // ホーム画面から開かれたときは、? で始まれば検索、そうでなければ URL
    if let Some(text) = kingy::argument() {
        let url = match text.strip_prefix('?') {
            Some(words) => net::search(words),
            None => net::local_url(text).or_else(|| net::address(text)),
        };
        if let Some(url) = url {
            browser.open(url);
        }
    }
    browser.offer(&mut keyboard);
    browser.draw(None);
    loop {
        let Some(key) = poll_key(&mut keyboard) else {
            browser.idle();
            continue;
        };
        browser.last_key = kingy::ticks();
        let page = browser.view().1 as i64 - STEP as i64;
        let key = KeyHints::resolve_click(key);
        // JS のページでは、キーを先にページに渡す（キャンセルされたら、ブラウザの操作にしない）
        if !matches!(key, Key::Click { .. }) && browser.styled {
            let shift = keyboard.shift_pressed();
            if let Some(live) = browser.live.as_mut()
                && !live.key(key, shift)
            {
                browser.run_live();
                browser.draw(None);
                continue;
            }
        }
        match key {
            Key::Click { x, y } if browser.styled && browser.live.is_some() => browser.click_live(&mut keyboard, x, y),
            Key::Click { x, y } => {
                let Some(link) = browser.link_at(x, y) else { continue };
                browser.focus = Some(link);
                browser.follow(&mut keyboard);
            }
            Key::Escape => kingy::exit(0),
            Key::Up => browser.scroll_by(-(STEP as i64)),
            Key::Down => browser.scroll_by(STEP as i64),
            Key::Left | Key::ShiftLeft if keyboard.alt_pressed() => browser.back(),
            Key::Backspace => browser.back(),
            Key::Left | Key::ShiftLeft => browser.scroll_by(-page),
            Key::Right | Key::ShiftRight | Key::Character(b' ') => browser.scroll_by(page),
            Key::Tab => browser.move_focus(true),
            Key::BackTab => browser.move_focus(false),
            Key::Enter => browser.follow(&mut keyboard),
            Key::Character(b'h' | b'H') => browser.go_home(),
            Key::Character(b'd' | b'D') => browser.bookmark(),
            Key::Character(b'g' | b'G') => {
                if let Some(text) = browser.ask(&mut keyboard, "URL or search", "") {
                    match net::local_url(&text).or_else(|| net::address(&text)) {
                        Some(url) => {
                            browser.open(url);
                        }
                        None => browser.status = format!("bad URL {text}"),
                    }
                }
            }
            _ => continue,
        }
        browser.offer(&mut keyboard);
        browser.draw(None);
    }
}

