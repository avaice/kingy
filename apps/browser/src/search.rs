// コネクタ browser.search。AI がツールとして呼ぶ。
// {"query": "..."} をもらって、DuckDuckGo の検索結果（題・URL・要約）をテキストで返す。失敗は "error: ..." で返す
use crate::net;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use engine::{Document, NodeId, NodeKind, names};

pub const QUERY: &str = r#"{"type":"object","properties":{"query":{"type":"string","description":"Words to search for"}},"required":["query"]}"#;

const MAX_HITS: usize = 8;

struct Hit {
    title: String,
    url: String,
    snippet: String,
}

pub fn search(request: &[u8]) -> String {
    let arguments = core::str::from_utf8(request).ok().and_then(ai::json::Value::parse);
    let query = arguments.as_ref().and_then(|arguments| arguments.get("query")).and_then(ai::json::Value::as_str).unwrap_or("").trim();
    if query.is_empty() {
        return String::from("error: no query");
    }
    let Some(url) = net::search(query) else {
        return String::from("error: bad query");
    };
    let response = match net::fetch(url, |_| {}) {
        Ok(response) => response,
        Err(message) => return format!("error: {message}"),
    };
    let doc = engine::parse(&response.body);
    let hits = hits(&doc);
    if hits.is_empty() {
        return String::from("no results");
    }
    let mut out = String::new();
    for (i, hit) in hits.iter().enumerate() {
        out.push_str(&format!("{}. {}\n{}\n{}\n\n", i + 1, hit.title, hit.url, hit.snippet));
    }
    out
}

// 検索結果のページから、結果を上から MAX_HITS 件まで取り出す
fn hits(doc: &Document) -> Vec<Hit> {
    let mut hits: Vec<Hit> = Vec::new();
    let mut open = false; // 直前の題が結果なら、続く要約はその結果のもの（広告の要約は捨てる）
    for node in doc.descendants(doc.root()) {
        if doc.kind(node) != NodeKind::Element {
            continue;
        }
        if doc.is_html(node, names::A) && has_class(doc, node, "result-link") {
            let url = doc.attr(node, names::HREF).and_then(target);
            open = url.is_some();
            if let Some(url) = url {
                if hits.len() == MAX_HITS {
                    break;
                }
                hits.push(Hit { title: text(doc, node), url, snippet: String::new() });
            }
        } else if open && doc.is_html(node, names::TD) && has_class(doc, node, "result-snippet") {
            if let Some(hit) = hits.last_mut() {
                hit.snippet = text(doc, node);
            }
            open = false;
        }
    }
    hits
}

fn has_class(doc: &Document, node: NodeId, class: &str) -> bool {
    doc.attr(node, names::CLASS).is_some_and(|classes| classes.split_whitespace().any(|c| c == class))
}

// node の中の文字を、空白を1つにして並べる
fn text(doc: &Document, node: NodeId) -> String {
    let mut out = String::new();
    for text in doc.descendants(node).filter(|&n| doc.kind(n) == NodeKind::Text) {
        for word in doc.text(text).split_whitespace() {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(word);
        }
    }
    out
}

// 結果のリンクの行き先。//duckduckgo.com/l/?uddg=行き先 の形から行き先を取り出す。広告は None
fn target(href: &str) -> Option<String> {
    let encoded = href.split_once("uddg=")?.1.split('&').next()?;
    let mut bytes = Vec::new();
    let mut rest = encoded.bytes();
    while let Some(b) = rest.next() {
        if b != b'%' {
            bytes.push(b);
            continue;
        }
        let hex = [rest.next()?, rest.next()?];
        bytes.push(u8::from_str_radix(core::str::from_utf8(&hex).ok()?, 16).ok()?);
    }
    let url = String::from_utf8(bytes).ok()?;
    url.starts_with("http").then_some(url)
}
