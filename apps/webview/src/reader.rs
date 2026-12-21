// kingy.readPage: ページを取ってきて、読める文字にする（コネクタ用。待つので画面のあるときは使わない）
//
// readPage(url) → { url, title, text } の JSON。リンクは「文字 (URL)」、見出しは「# 」、項目は「- 」で書く
use crate::api::require;
use crate::net::{self, Url};
use alloc::string::String;
use alloc::vec::Vec;
use engine::{Document, NodeId, NodeKind, names};
use i3engine_js::{R, Value, Vm, builtins};
use web::binding::str_arg;

const MAX_TEXT: usize = 512 << 10; // 返す文字の上限（バイト）

struct Text {
    out: String,
    space: bool,    // 次の文字の前に空白を入れる
    breaks: usize,  // 次の文字の前に入れる改行の数
    pre: usize,     // <pre> の中にいる深さ
}

impl Text {
    fn full(&self) -> bool {
        self.out.len() >= MAX_TEXT
    }

    // 区切りを入れてから続ける
    fn start(&mut self) {
        if self.out.is_empty() {
            self.breaks = 0;
            self.space = false;
            return;
        }
        if self.breaks > 0 {
            while self.out.ends_with(' ') {
                self.out.pop();
            }
            let have = self.out.len() - self.out.trim_end_matches('\n').len();
            for _ in have..self.breaks {
                self.out.push('\n');
            }
        } else if self.space && !self.out.ends_with(['\n', ' ']) {
            self.out.push(' ');
        }
        self.breaks = 0;
        self.space = false;
    }

    // ページの文字（空白はまとめる）
    fn text(&mut self, s: &str) {
        if self.pre > 0 {
            if !s.is_empty() {
                self.start();
                self.out.push_str(s);
            }
            return;
        }
        for word in s.split(|c: char| c.is_ascii_whitespace()) {
            if word.is_empty() {
                self.space = true;
                continue;
            }
            self.start();
            self.out.push_str(word);
            self.space = true;
        }
        if !s.ends_with(|c: char| c.is_ascii_whitespace()) {
            self.space = false;
        }
    }

    // 印など、そのまま書くもの
    fn mark(&mut self, s: &str) {
        self.start();
        self.out.push_str(s);
    }

    fn block(&mut self, lines: usize) {
        self.breaks = self.breaks.max(lines);
    }
}

fn skipped(doc: &Document, n: NodeId) -> bool {
    use names::*;
    if doc.namespace(n) != engine::Namespace::Html {
        return true;
    }
    [HEAD, SCRIPT, STYLE, NOSCRIPT, TEMPLATE, IFRAME, OBJECT, CANVAS, VIDEO, AUDIO, SELECT, TEXTAREA, INPUT, BUTTON, IMG].iter().any(|&tag| doc.is_html(n, tag))
        || doc.attr(n, HIDDEN).is_some()
}

// 前後で改行する要素の、空ける行数（0 なら改行しない）
fn lines(doc: &Document, n: NodeId) -> usize {
    use names::*;
    let is = |tags: &[engine::Atom]| tags.iter().any(|&tag| doc.is_html(n, tag));
    if is(&[P, H1, H2, H3, H4, H5, H6, PRE, TABLE, BLOCKQUOTE, UL, OL, DL, FIGURE, HR]) {
        2
    } else if is(&[DIV, LI, TR, SECTION, ARTICLE, HEADER, FOOTER, MAIN, ASIDE, NAV, FORM, DT, DD, FIGCAPTION, ADDRESS, DETAILS, SUMMARY, CAPTION, BR, BODY]) {
        1
    } else {
        0
    }
}

fn enter(doc: &Document, n: NodeId, t: &mut Text, links: &mut Vec<usize>) {
    use names::*;
    match doc.kind(n) {
        NodeKind::Text => t.text(doc.text(n)),
        NodeKind::Element => {
            t.block(lines(doc, n));
            let heading = [H1, H2, H3, H4, H5, H6].iter().position(|&tag| doc.is_html(n, tag));
            if let Some(level) = heading {
                t.mark(&"#".repeat(level + 1));
                t.space = true;
            } else if doc.is_html(n, LI) {
                t.mark("-");
                t.space = true;
            } else if (doc.is_html(n, TD) || doc.is_html(n, TH)) && t.breaks == 0 && !t.out.is_empty() && !t.out.ends_with('\n') {
                t.mark(" |");
                t.space = true;
            } else if doc.is_html(n, PRE) {
                t.pre += 1;
            } else if doc.is_html(n, A) {
                links.push(t.out.len());
            }
        }
        _ => {}
    }
}

fn leave(doc: &Document, base: &Url, n: NodeId, t: &mut Text, links: &mut Vec<usize>) {
    use names::*;
    if doc.kind(n) != NodeKind::Element {
        return;
    }
    if doc.is_html(n, PRE) {
        t.pre = t.pre.saturating_sub(1);
    }
    if doc.is_html(n, A) {
        let wrote = t.out.len() > links.pop().unwrap_or(usize::MAX);
        let url = doc.attr(n, HREF).and_then(|href| net::join(base, href)).filter(|url| url.scheme().starts_with("http"));
        if let (true, Some(url)) = (wrote, url) {
            t.mark(" (");
            t.out.push_str(url.as_str());
            t.out.push(')');
        }
    }
    t.block(lines(doc, n));
}

fn title(doc: &Document) -> String {
    let found = doc.descendants(doc.root()).find(|&n| doc.is_html(n, names::TITLE));
    let mut out = String::new();
    if let Some(n) = found {
        for c in doc.children(n) {
            out.push_str(doc.text(c));
        }
    }
    out.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
}

// 文書をたどって、読める文字にする
fn readable(doc: &Document, base: &Url) -> String {
    let mut t = Text { out: String::new(), space: false, breaks: 0, pre: 0 };
    let mut links = Vec::new();
    let root = doc.root();
    let shown = |n: NodeId| doc.kind(n) != NodeKind::Element || !skipped(doc, n);
    let Some(mut n) = doc.first_child(root) else { return t.out };
    'walk: loop {
        if shown(n) {
            enter(doc, n, &mut t, &mut links);
            if let Some(child) = doc.first_child(n).filter(|_| doc.kind(n) == NodeKind::Element) {
                n = child;
                continue;
            }
        }
        // n の中は読み終えた。次の兄弟か、親の続きへ
        loop {
            if shown(n) {
                leave(doc, base, n, &mut t, &mut links);
            }
            if t.full() {
                break 'walk;
            }
            if let Some(next) = doc.next_sibling(n) {
                n = next;
                continue 'walk;
            }
            match doc.parent(n) {
                Some(parent) if parent != root => n = parent,
                _ => break 'walk,
            }
        }
    }
    let mut out = String::from(t.out.trim());
    let mut end = out.len().min(MAX_TEXT);
    while !out.is_char_boundary(end) {
        end -= 1;
    }
    out.truncate(end);
    out
}

fn read_page(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::External)?;
    let text = str_arg(vm, args, 0)?;
    let url = net::parse(&text).filter(|url| url.scheme().starts_with("http"));
    let result = match url {
        Some(url) => net::fetch(url, |_| {}),
        None => Err(String::from("not an http or https URL")),
    };
    let response = result.map_err(|e| {
        let proto = vm.intr.error_proto;
        vm.make_error(proto, &e)
    })?;
    let body = String::from_utf8_lossy(&response.body);
    let (title, text) = if response.html {
        let doc = engine::parse(body.as_bytes());
        (title(&doc), readable(&doc, &response.url))
    } else {
        let mut end = body.len().min(MAX_TEXT);
        while !body.is_char_boundary(end) {
            end -= 1;
        }
        (String::new(), String::from(&body[..end]))
    };
    let mut out = String::from("{\"url\":");
    ai::json::quote(&mut out, response.url.as_str());
    out.push_str(",\"title\":");
    ai::json::quote(&mut out, &title);
    out.push_str(",\"text\":");
    ai::json::quote(&mut out, &text);
    out.push('}');
    Ok(vm.new_str(&out))
}

pub fn install(vm: &mut Vm, natives: Value) {
    builtins::method(vm, natives, "readPage", 1, read_page);
}
