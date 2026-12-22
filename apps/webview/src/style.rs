// ページが読み込むスタイルシートを集めて、スタイルを計算する
use crate::guard::{Initiator, Sheet};
use crate::net::{self, Url};
use alloc::rc::Rc;
use alloc::sync::Arc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use engine::css::{self, Origin, SheetId, StyleSheets, StyleSource};
use engine::{Document, NodeId, NodeKind, names};
use web::security::Inline;

const MAX_SHEETS: usize = 64; // 取りに行くスタイルシートの数の上限
const IMPORT_ROUNDS: usize = 3; // @import の中の @import をたどる深さ
const CACHE_MAX: usize = 64; // 覚えておくスタイルシートの数
const CACHE_BYTES: usize = 512 << 10; // 覚えておくスタイルシートの大きさの合計の上限（これより大きな1つは覚えない）

// 取ってきたスタイルシート（Sheet::key, 中身）。JS が <style> を足すたびに作り直すので、取り直さずに使う
pub type Cache = Vec<(String, Rc<str>)>;

// スタイルシートを読む文書
pub struct Reader<'a> {
    pub doc: &'a Document,
    pub base: &'a Url, // 相対の URL を解決するのに使う
    pub from: Initiator,
    pub nonce: &'a dyn Fn(NodeId) -> String,
}

impl Reader<'_> {
    fn link(&self, node: NodeId, href: &str) -> Option<Sheet> {
        let doc = self.doc;
        Some(Sheet::link(net::join(self.base, href)?, (self.nonce)(node), doc.attr(node, names::CROSSORIGIN), doc.attr(node, names::INTEGRITY)))
    }

    // <style> の中身を使ってよいか（CSP）。JS が CSSOM で変えたものは調べ直さない
    fn allows(&self, node: NodeId, text: &str) -> bool {
        self.doc.has_sheet_text(node) || self.from.client.csp.allows_inline(Inline::Style, &(self.nonce)(node), text)
    }
}

// 文書のスタイルシートを足した記録。何を足したか（中身の指紋）を持ち、変わった所だけ足し直すのに使う
#[derive(Default)]
pub struct Parts {
    document: Vec<Part>,
    // shadow の木のスタイルシート（範囲の番号と、その中身）。同じものを持つ shadow root は 1 つにまとめる
    shadows: Vec<(u16, Vec<Part>)>,
    // Some なら、まだ取っていないスタイルシートを待たずに取る（届くまでは、ないものとして並べる）。None なら待つ
    pub later: Option<Later>,
}

struct Part {
    key: Key,
    id: Option<SheetId>, // 取れなかった <link> は None（取り直さない）
    waiting: bool,       // 取っている途中（届いたら足し直す）
}

// 待たずに取っているスタイルシート
#[derive(Default)]
pub struct Later {
    batch: Option<net::Batch>,
    urls: Vec<(Sheet, bool)>,        // batch に渡した番号のものと、受け取ったか
    ready: Vec<(String, Rc<str>)>,   // 届いて、まだ足していないもの（Sheet::key）
}

impl Later {
    fn want(&mut self, from: &Initiator, sheet: &Sheet) {
        if self.urls.iter().any(|(asked, _)| asked.key() == sheet.key()) {
            return;
        }
        let batch = self.batch.get_or_insert_with(|| net::Batch::new(from.clone()));
        batch.from = from.clone();
        batch.start_sheet(self.urls.len(), sheet);
        self.urls.push((sheet.clone(), false));
    }

    fn take(&mut self, sheet: &Sheet) -> Option<Rc<str>> {
        let key = sheet.key();
        let at = self.ready.iter().position(|(asked, _)| *asked == key)?;
        Some(self.ready.remove(at).1)
    }

    // 届いたものがあれば true（スタイルシートを足し直す）
    pub fn poll(&mut self) -> bool {
        let Some(batch) = self.batch.as_mut() else { return false };
        let mut bodies: Vec<(usize, Result<Vec<u8>, String>)> = Vec::new();
        // JS の <link> が先に取り終えていれば、それを使う（load が出たときには、もう並べに入っているように）
        for (id, (sheet, got)) in self.urls.iter().enumerate() {
            if !*got && let Some(body) = net::js_sheet(sheet, &batch.from.client.origin) {
                batch.cancel(id);
                bodies.push((id, body));
            }
        }
        bodies.extend(batch.poll().into_iter().map(|fetched| (fetched.id, fetched.body)));
        let mut arrived = false;
        for (id, body) in bodies {
            let Some((sheet, got)) = self.urls.get_mut(id).filter(|(_, got)| !*got) else { continue };
            *got = true;
            // 取れなかったものは空にする（取り直さない）
            let text = body.map(|body| String::from_utf8(body).unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).into_owned())).unwrap_or_default();
            let text = absolute(&text, &sheet.url).unwrap_or(text);
            self.ready.push((sheet.key(), Rc::from(text)));
            arrived = true;
        }
        if batch.len() == 0 && self.ready.is_empty() {
            self.batch = None;
            self.urls.clear();
        }
        arrived
    }

    // 取っている途中の数
    pub fn len(&self) -> usize {
        self.batch.as_ref().map_or(0, net::Batch::len)
    }
}

#[derive(PartialEq)]
enum Key {
    Inline { media: Option<String>, len: usize, hash: u64 },
    Link { href: String, media: Option<String>, cors: Option<String>, integrity: Option<String> },
    Adopted(Arc<str>),
}

// 1 つの木のスタイルシート 1 つ
enum Source<'a> {
    Node(StyleSource<'a>),
    Adopted(&'a Arc<str>),
}

// ページのスタイルシートがまだ入っていない集まり
pub fn fresh(doc: &Document, script: bool, extra: &str) -> StyleSheets {
    let mut sheets = StyleSheets::for_doc(doc);
    if !extra.is_empty() {
        sheets.add(extra, Origin::UserAgent, None);
    }
    if script {
        sheets.add("noscript { display: none !important }", Origin::UserAgent, None);
    }
    sheets
}

// 外した分の解析結果がメモリに残りすぎたので、作り直したほうがよい
pub fn bloated(sheets: &StyleSheets) -> bool {
    let removed = sheets.removed_rules();
    removed > 2000 && removed * 2 > sheets.counts().0
}

// <style> の中身の指紋（連結せずに読む）。FNV-1a
fn fingerprint(doc: &Document, node: NodeId) -> (usize, u64) {
    let (mut len, mut hash) = (0, 0xcbf29ce484222325u64);
    let mut add = |t: &str| {
        len += t.len();
        for &b in t.as_bytes() {
            hash = (hash ^ b as u64).wrapping_mul(0x100000001b3);
        }
    };
    if doc.has_sheet_text(node) {
        add(&css::style_text(doc, node)); // CSSOM で変えられている
    } else {
        doc.children(node).filter(|&c| doc.kind(c) == NodeKind::Text).for_each(|c| add(doc.text(c)));
    }
    (len, hash)
}

fn sources_of(doc: &Document, root: NodeId) -> (Vec<Source<'_>>, Vec<Key>) {
    let sources: Vec<Source> = css::tree_sources(doc, root).into_iter().map(Source::Node).chain(doc.adopted_sheets(root).iter().map(Source::Adopted)).collect();
    let keys = sources.iter().map(|source| key_of(doc, source)).collect();
    (sources, keys)
}

fn key_of(doc: &Document, source: &Source) -> Key {
    let source = match source {
        Source::Node(source) => source,
        Source::Adopted(text) => return Key::Adopted((*text).clone()),
    };
    match source {
        StyleSource::Inline { node, media } => {
            let (len, hash) = fingerprint(doc, *node);
            Key::Inline { media: media.map(String::from), len, hash }
        }
        StyleSource::Link { node, href, media } => {
            let attr = |name| doc.attr(*node, name).map(String::from);
            Key::Link { href: String::from(*href), media: media.map(String::from), cors: attr(names::CROSSORIGIN), integrity: attr(names::INTEGRITY) }
        }
    }
}

// 文書のスタイルシートに合わせて sheets を直す。増えた・変わったものだけ解析し、
// 減ったものは外す。前から変わっていないものは、解析し直さない
pub fn update(sheets: &mut StyleSheets, parts: &mut Parts, reader: &Reader, cache: &mut Cache) {
    let doc = reader.doc;
    let links = |parts: &[Part]| parts.iter().filter(|part| matches!(part.key, Key::Link { .. }) && part.id.is_some()).count();
    let later = &mut parts.later;
    let mut fetched = links(&parts.document) + parts.shadows.iter().map(|(_, parts)| links(parts)).sum::<usize>();
    let mut room = || {
        fetched += 1;
        fetched <= MAX_SHEETS
    };
    let (sources, keys) = sources_of(doc, doc.root());
    sync(reader, sheets, &mut parts.document, 0, &sources, keys, cache, later, &mut room);
    // shadow の木。並びが同じものは、範囲を分け合う
    let mut scopes: Vec<(NodeId, u16)> = Vec::new();
    for root in doc.shadow_roots() {
        let (sources, keys) = sources_of(doc, root);
        if keys.is_empty() {
            continue;
        }
        let same = parts.shadows.iter().find(|(_, parts)| parts.len() == keys.len() && parts.iter().zip(&keys).all(|(part, key)| part.key == *key && !part.waiting));
        let scope = match same {
            Some((scope, _)) => *scope,
            None => {
                let Some(scope) = (1..u16::MAX - 1).find(|scope| parts.shadows.iter().all(|(used, _)| used != scope)) else { continue };
                let mut added = Vec::new();
                sync(reader, sheets, &mut added, scope, &sources, keys, cache, later, &mut room);
                parts.shadows.push((scope, added));
                scope
            }
        };
        scopes.push((root, scope));
    }
    parts.shadows.retain(|(scope, parts)| {
        let used = scopes.iter().any(|(_, s)| s == scope);
        if !used {
            parts.iter().filter_map(|part| part.id).for_each(|id| {
                sheets.remove(id);
            });
        }
        used
    });
    sheets.set_scopes(scopes);
    for _ in 0..IMPORT_ROUNDS {
        let pending: Vec<_> = sheets.imports().filter(|import| !import.loaded).map(|import| (import.id, import.url.to_string())).collect();
        if pending.is_empty() {
            break;
        }
        let urls = pending.iter().map(|(_, href)| room().then(|| net::join(reader.base, href)).flatten().map(Sheet::plain)).collect();
        let mut added = false;
        for ((id, _), (text, waiting)) in pending.iter().zip(fetch_cached(&reader.from, urls, cache, parts.later.as_mut())) {
            // 取っている途中のものは、届いてから足す
            if !waiting {
                sheets.add_import(*id, text.as_deref().unwrap_or_default());
                added = true;
            }
        }
        if !added {
            break;
        }
    }
}

// 1 つの木のスタイルシートを、前の記録 old から keys の並びに直す
#[allow(clippy::too_many_arguments)]
fn sync(reader: &Reader, sheets: &mut StyleSheets, old: &mut Vec<Part>, scope: u16, sources: &[Source], keys: Vec<Key>, cache: &mut Cache, later: &mut Option<Later>, room: &mut impl FnMut() -> bool) {
    // 前と後ろで変わっていない所を除いた、まん中だけを入れ替える（取っている途中だったものは、足し直す）
    let same = |part: &Part, key: &Key| part.key == *key && !part.waiting;
    let head = old.iter().zip(&keys).take_while(|(part, key)| same(part, key)).count();
    let tail = old[head..].iter().rev().zip(keys[head..].iter().rev()).take_while(|(part, key)| same(part, key)).count();
    let removed: Vec<Part> = old.drain(head..old.len() - tail).collect();
    for part in removed {
        if let Some(id) = part.id {
            sheets.remove(id);
        }
    }
    // 後ろに残るもののうち、先頭の手前に入れる
    let before = old[head..].iter().find_map(|part| part.id);
    let middle = &sources[head..sources.len() - tail];
    let urls: Vec<Option<Sheet>> = middle
        .iter()
        .filter_map(|source| match source {
            Source::Node(StyleSource::Link { node, href, .. }) => Some((*node, *href)),
            _ => None,
        })
        .map(|(node, href)| room().then(|| reader.link(node, href)).flatten())
        .collect();
    let mut texts = fetch_cached(&reader.from, urls, cache, later.as_mut()).into_iter();
    let mut added = Vec::new();
    for (source, key) in middle.iter().zip(keys.into_iter().skip(head)) {
        let mut waiting = false;
        let id = match source {
            Source::Node(StyleSource::Inline { node, media }) => {
                let text = css::style_text(reader.doc, *node);
                reader.allows(*node, &text).then(|| sheets.insert(before, &text, Origin::Author, *media))
            }
            Source::Node(StyleSource::Link { media, .. }) => {
                let (text, wait) = texts.next().unwrap_or_default();
                waiting = wait;
                text.map(|text| sheets.insert(before, &text, Origin::Author, *media))
            }
            Source::Adopted(text) => Some(sheets.insert(before, text, Origin::Author, None)),
        };
        if let Some(id) = id {
            sheets.set_scope(id, scope);
            if let Source::Node(src) = source {
                sheets.set_owner(id, src.node());
            }
        }
        added.push(Part { key, id, waiting });
    }
    old.splice(head..head, added);
}

// 相対の URL（url() と、@import の文字列）を、スタイルシートの場所から解決した文にする。直すものがなければ None
fn absolute(css: &str, base: &Url) -> Option<String> {
    let b = css.as_bytes();
    let space = |mut i: usize| {
        while b.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        i
    };
    // i にある文字列の終わり（閉じる引用符の次）
    let string_end = |mut i: usize| {
        let quote = b[i];
        i += 1;
        while i < b.len() && b[i] != quote && b[i] != b'\n' {
            i += if b[i] == b'\\' { 2 } else { 1 };
        }
        (i + 1).min(b.len())
    };
    let word = |i: usize, w: &str| b.get(i..i + w.len()).is_some_and(|s| s.eq_ignore_ascii_case(w.as_bytes()));
    let mut out = String::new();
    let (mut i, mut copied) = (0, 0);
    while i < b.len() {
        // URL の書いてある範囲（引用符は含まない）
        let range = match b[i] {
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i = css[i + 2..].find("*/").map_or(b.len(), |n| i + 2 + n + 2);
                continue;
            }
            b'"' | b'\'' => {
                i = string_end(i);
                continue;
            }
            b'\\' => {
                i += 2;
                continue;
            }
            b'@' if word(i, "@import") => {
                i = space(i + 7);
                if !matches!(b.get(i), Some(b'"' | b'\'')) {
                    continue;
                }
                i + 1..string_end(i) - 1
            }
            b'u' | b'U' if word(i, "url(") && !i.checked_sub(1).is_some_and(|p| b[p].is_ascii_alphanumeric() || matches!(b[p], b'-' | b'_')) => {
                let start = space(i + 4);
                if matches!(b.get(start), Some(b'"' | b'\'')) {
                    start + 1..string_end(start) - 1
                } else {
                    let end = b[start..].iter().position(|&c| c == b')').map_or(b.len(), |n| start + n);
                    start..start + css[start..end].trim_end().len()
                }
            }
            _ => {
                i += 1;
                continue;
            }
        };
        i = range.end.max(range.start);
        if b.get(i).is_some_and(|c| matches!(c, b'"' | b'\'')) {
            i += 1;
        }
        let Some(url) = css.get(range.clone()) else { continue };
        if url.is_empty() || url.starts_with('#') || url.contains('\\') || url.get(..5).is_some_and(|s| s.eq_ignore_ascii_case("data:")) {
            continue;
        }
        if let Ok(joined) = base.join(url)
            && joined.as_str() != url
        {
            out.push_str(&css[copied..range.start]);
            out.push_str(&joined.as_str().replace('\'', "%27").replace('(', "%28").replace(')', "%29"));
            copied = range.end;
        }
    }
    (copied > 0).then(|| out + &css[copied..])
}

// 覚えているものはそれを使い、ほかは並行して取ってくる。
// later があれば待たずに取り始めて、届くまでは (None, true) を返す
fn fetch_cached(from: &Initiator, urls: Vec<Option<Sheet>>, cache: &mut Cache, mut later: Option<&mut Later>) -> Vec<(Option<Rc<str>>, bool)> {
    let known = |sheet: &Option<Sheet>, cache: &Cache| sheet.as_ref().map(Sheet::key).and_then(|key| cache.iter().find(|(k, _)| *k == key).map(|(_, text)| text.clone()));
    let mut out = Vec::new();
    let mut missing: Vec<Option<Sheet>> = Vec::new();
    for url in &urls {
        if let Some(text) = known(url, cache) {
            out.push(Some((Some(text), false)));
            missing.push(None);
            continue;
        }
        match (url, later.as_deref_mut()) {
            (Some(url), Some(later)) => {
                match later.take(url) {
                    Some(text) => {
                        remember(cache, url, &text);
                        out.push(Some((Some(text), false)));
                    }
                    None => {
                        later.want(from, url);
                        out.push(Some((None, true)));
                    }
                }
                missing.push(None);
            }
            _ => {
                out.push(None);
                missing.push(url.clone());
            }
        }
    }
    let mut fresh = net::fetch_texts(from.clone(), missing.into_iter());
    out.into_iter()
        .zip(&urls)
        .map(|(done, url)| {
            let got = fresh.next().flatten();
            if let Some(done) = done {
                return done;
            }
            let got: Option<Rc<str>> = got.map(|text| Rc::from(url.as_ref().and_then(|sheet| absolute(&text, &sheet.url)).unwrap_or(text)));
            if let (Some(url), Some(text)) = (url, &got) {
                remember(cache, url, text);
            }
            (got, false)
        })
        .collect()
}

// 大きすぎるものは覚えない。合計が上限を超える間は、古いものから捨てる
fn remember(cache: &mut Cache, sheet: &Sheet, text: &Rc<str>) {
    if text.len() <= CACHE_BYTES / 2 {
        while cache.len() >= CACHE_MAX || cache.iter().map(|(_, t)| t.len()).sum::<usize>() + text.len() > CACHE_BYTES {
            cache.remove(0);
        }
        cache.push((sheet.key(), text.clone()));
    }
}
