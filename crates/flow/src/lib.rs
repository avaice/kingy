//! 文書を、カーネルの等幅フォント（16px と 24px）で読める行の並びにする。
//! CSS は見ない。タグごとの決まった見た目で、上から順に流し込む
#![cfg_attr(not(test), no_std)]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use engine::{Atom, Document, NodeId, NodeKind, names};

// Kingy の色番号
pub const BLACK: u8 = 0;
pub const BLUE: u8 = 1;
pub const GRAY: u8 = 8;

const SMALL_LINE: u32 = 20; // 16px の字の行の高さ
const BIG_LINE: u32 = 32;   // 24px の字の行の高さ
const INDENT: u32 = 24;     // リストや引用の字下げ
const MAX_RUN: usize = 200; // 1回に描ける長さ（カーネルは 256 byte まで）

/// 同じ見た目で続けて描く文字
#[derive(Clone, Copy)]
pub struct Run {
    pub x: u32,     // 行の左端からの位置
    pub start: u32, // Page::text の中の範囲
    pub len: u32,
    pub big: bool,  // 24px の字。false なら 16px
    pub color: u8,
    pub link: u32,  // Page::links の番号 + 1。0 ならリンクでない
}

#[derive(Clone, Copy)]
pub struct Line {
    pub y: u32,
    pub height: u32,
    pub first: u32, // Page::runs の中の範囲
    pub count: u32,
    pub rule: bool, // 横線（<hr>）
}

pub struct Page {
    pub title: String,
    pub text: String,
    pub runs: Vec<Run>,
    pub lines: Vec<Line>,
    pub links: Vec<String>,   // href そのまま
    pub link_lines: Vec<u32>, // そのリンクが最初に出てくる行
    pub height: u32,
}

impl Page {
    pub fn run_text(&self, run: &Run) -> &str {
        &self.text[run.start as usize..(run.start + run.len) as usize]
    }

    pub fn runs_of(&self, line: &Line) -> &[Run] {
        &self.runs[line.first as usize..(line.first + line.count) as usize]
    }
}

// 字の幅。カーネルのフォントは、半角が高さの半分、全角が高さと同じ
fn advance(c: char, big: bool) -> u32 {
    let half = if big { 12 } else { 8 };
    if (c as u32) < 0x100 || ('\u{FF61}'..='\u{FF9F}').contains(&c) { half } else { half * 2 }
}

// 途中で折り返してよい字（漢字やかな）
fn breakable(c: char) -> bool {
    (c as u32) >= 0x2E80
}

// 行の先頭に置かない字
fn no_start(c: char) -> bool {
    ",.)]}!?:;%、。，．・：；？！）］｝」』】〉》〕’”…‥ー々ゝゞヽヾぁぃぅぇぉっゃゅょゎァィゥェォッャュョヮ".contains(c)
}

// 幅のない字。出さない
fn invisible(c: char) -> bool {
    matches!(c, '\u{AD}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}')
}

// 行の末尾に置かない字
fn no_end(c: char) -> bool {
    "([{（［｛「『【〈《〔‘“".contains(c)
}

// 属性の数（colspan など）
fn number(doc: &Document, node: NodeId, name: Atom) -> u32 {
    doc.attr(node, name).and_then(|s| s.trim().parse().ok()).unwrap_or(1)
}

// 文書の順で、node の中に入らずに次へ進む。root の外へは出ない
fn next_after(doc: &Document, mut node: NodeId, root: NodeId) -> Option<NodeId> {
    loop {
        if node == root {
            return None;
        }
        if let Some(next) = doc.next_sibling(node) {
            return Some(next);
        }
        node = doc.parent(node)?;
    }
}

// style 属性が、空白を除いて display:none か visibility:hidden を含むか
fn style_hides(style: &str) -> bool {
    let b = style.as_bytes();
    for pattern in [b"display:none".as_slice(), b"visibility:hidden".as_slice()] {
        'at: for i in 0..b.len() {
            let mut j = i;
            for &p in pattern {
                while j < b.len() && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j >= b.len() || b[j].to_ascii_lowercase() != p {
                    continue 'at;
                }
                j += 1;
            }
            return true;
        }
    }
    false
}

// CSS で隠されることが多いクラス。画面に出さない
const HIDDEN_CLASS: &[&str] = &[
    "sr-only", "visually-hidden", "visuallyhidden", "screen-reader-text", "screen-reader-only", "show-for-sr", "is-hidden", "u-hidden",
    "skip-link", "skiplink", "skip-to-content", "noprint", "navbox", "printfooter",
    // Wikipedia（MediaWiki）の、本文でない部分
    "mw-jump-link", "mw-editsection", "mw-indicators", "vector-header-container", "vector-column-start", "vector-column-end",
    "vector-page-toolbar", "vector-dropdown", "vector-sticky-header", "vector-settings",
];

fn class_hides(class: &str) -> bool {
    let mut hide = false;
    let mut responsive = false; // 画面の幅で出し分けている（hidden md:block など）
    for token in class.split_ascii_whitespace() {
        if HIDDEN_CLASS.contains(&token) {
            return true;
        }
        if token == "hidden" || token == "d-none" || token == "hide" {
            hide = true;
        } else if token.contains(':') || token.starts_with("d-") {
            responsive = true;
        }
    }
    hide && !responsive
}

#[derive(Clone, Copy)]
struct Style {
    big: bool,
    color: u8,
    link: u32,
    pre: bool,
    indent: u32,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Plain,
    List,       // ul / ol
    InlineCell, // " | " でつなぐセル
    BoxCell,    // 列にそろえるセル
    Row,
    Table,
    Link,
    Button,
}

struct Frame {
    style: Style, // この要素に入る前の見た目
    width: u32,   // この要素に入る前の右端
    block: bool,
    margin: u32,
    kind: Kind,
    mark: u32, // a: 入ったときの link_puts
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Block,  // レイアウト用の表。セルを上から順に流す
    Boxed,  // 列をそろえる
    Inline, // 列が多すぎる。セルを " | " でつなぐ
}

struct Row {
    node: NodeId,
    top: u32,
    bottom: u32,
    first_line: u32,
    first_run: u32,
    ends: Vec<u32>, // 各セルの終わりの行
}

struct Table {
    node: NodeId,
    mode: Mode,
    cols: Vec<(u32, u32)>, // 列の左端と幅
    spans: Vec<u32>,       // rowspan の残り
    col: usize,
    row: Option<Row>,
}

const COL_GAP: u32 = 16; // 列の間
const MAX_COLS: usize = 64;

// 表の列の幅を調べる
struct Columns {
    avail: u32,
    nat: Vec<u32>,
    spans: Vec<u32>,
    wide: Vec<(usize, usize, u32)>, // colspan のあるセル
    rows: u32,
    nested: bool,   // 中に表がある
    too_many: bool,
    long: bool,     // 段落などを含む長いセルがある
    big: bool,      // 1行に入らないセルがある
}

/// CSS から分かった、要素の見せ方
#[derive(Clone, Copy)]
pub struct Hint {
    pub hidden: bool, // display: none
    pub big: bool,    // 大きい字
}

struct Flow<'a> {
    doc: &'a Document,
    hint: Option<&'a dyn Fn(NodeId) -> Hint>,
    page: Page,
    width: u32,
    style: Style,
    frames: Vec<Frame>,
    lists: Vec<Option<u32>>, // 番号つきなら次の番号
    tables: Vec<Table>,
    x: u32,
    y: u32,
    line_first: u32,
    line_big: bool,
    space: bool, // 次の語の前に空白を入れる
    gap: u32,    // 次の行の前に空ける高さ
    top: bool,   // ページやセルの先頭。gap を空けない
    marker: bool,    // 今の行にあるのはリストの記号だけ
    blank: bool,     // 直前の行は空
    link_puts: u32,  // リンクの中に置いた文字の数
    link_img: bool,  // リンクの中に alt のない画像があった
    button: u8,      // 1: "[" をまだ出していない 2: 出した
    end_x: u32,      // 最後に置いた文字の右端
}

fn is(tag: Atom, list: &[Atom]) -> bool {
    list.contains(&tag)
}

const SKIP: &[Atom] = &[names::SCRIPT, names::STYLE, names::HEAD, names::TEMPLATE, names::SVG, names::IFRAME, names::OBJECT, names::SELECT, names::AUDIO, names::VIDEO, names::CANVAS, names::DATALIST, names::MAP];
const BLOCK: &[Atom] = &[
    names::ADDRESS, names::ARTICLE, names::ASIDE, names::BLOCKQUOTE, names::BODY, names::CENTER, names::DD, names::DETAILS, names::DIALOG,
    names::DIR, names::DIV, names::DL, names::DT, names::FIELDSET, names::FIGCAPTION, names::FIGURE, names::FOOTER, names::FORM, names::H1,
    names::H2, names::H3, names::H4, names::H5, names::H6, names::HEADER, names::HGROUP, names::HTML, names::LI, names::MAIN, names::MENU,
    names::NAV, names::OL, names::P, names::PRE, names::SEARCH, names::SECTION, names::SUMMARY, names::TABLE, names::TBODY, names::THEAD,
    names::TFOOT, names::TR, names::UL, names::CAPTION, names::LEGEND,
];
const SPACED: &[Atom] = &[
    names::P, names::BLOCKQUOTE, names::PRE, names::TABLE, names::FIGURE, names::DL, names::H1, names::H2, names::H3, names::H4, names::H5,
    names::H6, names::FIELDSET,
];

impl Columns {
    fn row(&mut self, flow: &Flow, tr: NodeId) {
        let doc = flow.doc;
        let mut col = 0;
        for cell in doc.children(tr) {
            if !(doc.is_html(cell, names::TD) || doc.is_html(cell, names::TH)) || flow.hidden(cell) {
                continue;
            }
            while col < self.spans.len() && self.spans[col] > 0 {
                col += 1;
            }
            let end = col + number(doc, cell, names::COLSPAN).clamp(1, MAX_COLS as u32) as usize;
            if end > MAX_COLS {
                self.too_many = true;
                return;
            }
            if self.nat.len() < end {
                self.nat.resize(end, 0);
                self.spans.resize(end, 0);
            }
            let (width, total, blocky, nested) = flow.cell_size(cell);
            if nested {
                self.nested = true;
                return;
            }
            // 表の幅いっぱいのセル（見出しや図）は、長くてもよい
            let single = end == col + 1;
            self.long |= single && blocky && total > self.avail;
            self.big |= single && total > self.avail;
            let width = width.min(self.avail);
            if end == col + 1 {
                self.nat[col] = self.nat[col].max(width);
            } else {
                self.wide.push((col, end, width));
            }
            let rows = number(doc, cell, names::ROWSPAN).clamp(1, 0xFFFF);
            for span in &mut self.spans[col..end] {
                *span = rows;
            }
            col = end;
        }
        for span in &mut self.spans {
            *span = span.saturating_sub(1);
        }
        self.rows += 1;
    }
}

impl<'a> Flow<'a> {
    fn line_height(&self) -> u32 {
        if self.line_big { BIG_LINE } else { SMALL_LINE }
    }

    // 今の行を終わらせる。何もなければ何もしない（force なら空の行を作る）
    fn break_line(&mut self, force: bool) {
        let count = self.page.runs.len() as u32 - self.line_first;
        // 記号だけの行は、続く中身と同じ行にする。空の行は続けて作らない
        if (count == 0 || self.marker) && (!force || (self.blank && !self.style.pre)) {
            if !self.marker {
                self.x = self.style.indent;
            }
            self.space = false;
            return;
        }
        if !self.top {
            self.y += self.gap;
        }
        self.gap = 0;
        self.top = false;
        self.marker = false;
        self.blank = count == 0;
        let height = self.line_height();
        self.page.lines.push(Line { y: self.y, height, first: self.line_first, count, rule: false });
        self.y += height;
        self.line_first = self.page.runs.len() as u32;
        self.line_big = false;
        self.x = self.style.indent;
        self.space = false;
    }

    fn margin(&mut self, px: u32) {
        self.gap = self.gap.max(px);
    }

    fn indent(&mut self) {
        if self.style.indent + INDENT + 200 <= self.width {
            self.style.indent += INDENT;
        }
        if !self.marker {
            self.x = self.style.indent;
        }
    }

    // 今の位置に text（折り返さないひとかたまり）を置く
    fn put(&mut self, text: &str, width: u32) {
        let start = self.page.text.len() as u32;
        self.page.text.push_str(text);
        let style = self.style;
        let on_line = self.page.runs.len() as u32 > self.line_first;
        let joined = match self.page.runs.last_mut() {
            Some(run)
                if on_line
                    && self.x == self.end_x
                    && run.start + run.len == start
                    && run.big == style.big
                    && run.color == style.color
                    && run.link == style.link
                    && (run.len as usize + text.len()) <= MAX_RUN =>
            {
                run.len += text.len() as u32;
                true
            }
            _ => false,
        };
        if !joined {
            self.page.runs.push(Run { x: self.x, start, len: text.len() as u32, big: style.big, color: style.color, link: style.link });
        }
        if style.link != 0 {
            self.link_puts += 1;
        }
        self.marker = false;
        self.line_big |= style.big;
        self.x += width;
        self.end_x = self.x;
    }

    // 語を1つ置く。入らなければ折り返す
    fn word(&mut self, word: &str) {
        let big = self.style.big;
        let width: u32 = word.chars().map(|c| advance(c, big)).sum();
        let space = if self.space && self.x > self.style.indent { advance(' ', big) } else { 0 };
        if self.x + space + width > self.width && self.x > self.style.indent {
            self.marker = false;
            self.break_line(false);
        } else if space > 0 {
            self.put(" ", space);
        }
        self.space = false;
        if width <= self.width.saturating_sub(self.style.indent) {
            return self.put(word, width);
        }
        // 1行に入らない長い語は、字ごとに折り返す
        let mut buf = [0u8; 4];
        for c in word.chars() {
            let w = advance(c, big);
            if self.x + w > self.width && self.x > self.style.indent {
                self.marker = false;
                self.break_line(false);
            }
            self.put(c.encode_utf8(&mut buf), w);
        }
    }

    fn text(&mut self, text: &str) {
        if self.style.pre {
            return self.pre_text(text);
        }
        if self.button == 1 && text.chars().any(|c| !c.is_whitespace()) {
            self.button = 2;
            self.note("[");
        }
        // 禁則: 行頭に置けない字は前の字に、行末に置けない字は次の字につなげて、ひとかたまりで折り返す
        let mut start = None;
        let mut sticky = false;
        let mut wide = false;
        for (i, c) in text.char_indices() {
            let blank = c.is_whitespace();
            if blank || invisible(c) {
                if let Some(s) = start.take() {
                    self.word(&text[s..i]);
                }
                self.space |= blank;
                sticky = false;
                continue;
            }
            let now = breakable(c);
            if start.is_none() || !(sticky || no_start(c) || (!now && !wide)) {
                if let Some(s) = start.take() {
                    self.word(&text[s..i]);
                }
                start = Some(i);
            }
            sticky = no_end(c);
            wide = now;
        }
        if let Some(s) = start {
            self.word(&text[s..]);
        }
    }

    // 空白と改行をそのまま出す
    fn pre_text(&mut self, text: &str) {
        let big = self.style.big;
        let mut buf = [0u8; 4];
        for c in text.chars() {
            match c {
                '\n' => self.break_line(true),
                '\r' => {}
                '\t' => {
                    for _ in 0..4 {
                        self.put(" ", advance(' ', big));
                    }
                }
                c => {
                    let w = advance(c, big);
                    if self.x + w > self.width && self.x > self.style.indent {
                        self.break_line(false);
                    }
                    self.put(c.encode_utf8(&mut buf), w);
                }
            }
        }
    }

    // 灰色の補足（画像の代わりの文字など）
    fn note(&mut self, text: &str) {
        let saved = self.style;
        if self.style.link == 0 {
            self.style.color = GRAY;
        }
        self.style.pre = false;
        self.text(text);
        self.style = saved;
    }

    fn hidden(&self, node: NodeId) -> bool {
        if let Some(hint) = self.hint {
            return hint(node).hidden; // CSS があれば、クラス名からの推測は使わない
        }
        let doc = self.doc;
        doc.attr(node, names::HIDDEN).is_some()
            || doc.attr(node, names::ARIA_HIDDEN) == Some("true")
            || doc.attr(node, names::STYLE).is_some_and(style_hides)
            || doc.attr(node, names::CLASS).is_some_and(class_hides)
    }

    // セルの中身の幅（折り返さないときの幅、字の幅の合計、段落などを含むか、表を含むか）
    fn cell_size(&self, cell: NodeId) -> (u32, u32, bool, bool) {
        let doc = self.doc;
        let (mut line, mut max, mut total, mut extra) = (0u32, 0u32, 0u32, 0u32);
        let (mut space, mut blocky) = (false, false);
        let mut next = doc.first_child(cell);
        while let Some(node) = next {
            let mut descend = false;
            match doc.kind(node) {
                NodeKind::Text => {
                    for c in doc.text(node).chars() {
                        if c.is_whitespace() {
                            space = true;
                            continue;
                        }
                        let w = advance(c, false) + if space && line > 0 { 8 } else { 0 };
                        space = false;
                        line = line.saturating_add(w);
                        total = total.saturating_add(w);
                    }
                }
                NodeKind::Element => {
                    let tag = doc.tag(node);
                    if doc.namespace(node) == engine::Namespace::Html && !is(tag, SKIP) && !self.hidden(node) {
                        descend = true;
                        if tag == names::TABLE {
                            return (0, 0, true, true);
                        }
                        if tag == names::BR || is(tag, BLOCK) {
                            max = max.max(line);
                            line = 0;
                            space = false;
                            blocky |= tag != names::BR;
                        }
                        match tag {
                            names::UL | names::OL | names::BLOCKQUOTE | names::DD => extra = INDENT,
                            names::IMG => {
                                let alt = doc.attr(node, names::ALT).unwrap_or("");
                                line = line.saturating_add(alt.chars().map(|c| advance(c, false)).sum::<u32>().max(32) + 16);
                            }
                            names::INPUT => line = line.saturating_add(160),
                            names::BUTTON => line = line.saturating_add(16),
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
            next = if descend { doc.first_child(node) } else { None }.or_else(|| next_after(doc, node, cell));
        }
        (max.max(line) + extra, total, blocky, false)
    }

    // 表の描き方と、列の位置を決める
    fn measure(&self, table: NodeId) -> (Mode, Vec<(u32, u32)>) {
        let doc = self.doc;
        let avail = self.width.saturating_sub(self.style.indent);
        if matches!(doc.attr(table, names::ROLE), Some("presentation" | "none")) {
            return (Mode::Block, Vec::new());
        }
        let mut c = Columns { avail, nat: Vec::new(), spans: Vec::new(), wide: Vec::new(), rows: 0, nested: false, too_many: false, long: false, big: false };
        'rows: for part in doc.children(table) {
            if self.hidden(part) {
                continue;
            }
            if doc.is_html(part, names::TR) {
                c.row(self, part);
            } else if doc.is_html(part, names::TBODY) || doc.is_html(part, names::THEAD) || doc.is_html(part, names::TFOOT) {
                for tr in doc.children(part) {
                    if doc.is_html(tr, names::TR) && !self.hidden(tr) {
                        c.row(self, tr);
                    }
                    if c.nested || c.too_many {
                        break 'rows;
                    }
                }
            }
            if c.nested || c.too_many {
                break;
            }
        }
        if c.too_many {
            return (Mode::Inline, Vec::new());
        }
        if c.nested || c.nat.len() < 2 || c.long || (c.rows <= 2 && c.big) {
            return (Mode::Block, Vec::new());
        }
        for &(a, b, width) in &c.wide {
            let sum = c.nat[a..b].iter().sum::<u32>() + COL_GAP * (b - a - 1) as u32;
            c.nat[b - 1] += width.saturating_sub(sum);
        }
        let count = c.nat.iter().filter(|w| **w > 0).count() as u32;
        if count == 0 {
            return (Mode::Block, Vec::new());
        }
        let room = avail.saturating_sub(COL_GAP * (count - 1));
        if room / count < 64 {
            return (Mode::Inline, Vec::new());
        }
        if c.nat.iter().sum::<u32>() > room {
            // 入らない。狭い列はそのまま、広い列で残りを分ける
            let mut order: Vec<usize> = (0..c.nat.len()).filter(|&i| c.nat[i] > 0).collect();
            order.sort_unstable_by_key(|&i| c.nat[i]);
            let mut left = room;
            let mut n = count;
            for i in order {
                let width = c.nat[i].min(left / n) & !7;
                c.nat[i] = width;
                left -= width;
                n -= 1;
            }
        }
        let mut x = self.style.indent;
        let cols = c
            .nat
            .iter()
            .map(|&width| {
                let col = (x, width);
                if width > 0 {
                    x += width + COL_GAP;
                }
                col
            })
            .collect();
        (Mode::Boxed, cols)
    }

    // 列にそろえるセルを始める。列が足りなければ false
    fn box_cell(&mut self, node: NodeId) -> bool {
        let doc = self.doc;
        let Some(table) = self.tables.last_mut() else {
            return false;
        };
        let Some(row) = &table.row else {
            return false;
        };
        while table.col < table.cols.len() && table.spans[table.col] > 0 {
            table.col += 1;
        }
        let first = table.col;
        if first >= table.cols.len() {
            return false;
        }
        let end = (first + number(doc, node, names::COLSPAN).clamp(1, MAX_COLS as u32) as usize).min(table.cols.len());
        let rows = number(doc, node, names::ROWSPAN).clamp(1, 0xFFFF);
        for span in &mut table.spans[first..end] {
            *span = rows;
        }
        table.col = end;
        let left = table.cols[first].0;
        let right = table.cols[end - 1].0 + table.cols[end - 1].1;
        let top = row.top;
        self.style.indent = left;
        self.width = right.max(left + 16);
        self.x = left;
        self.y = top;
        self.gap = 0;
        self.top = true;
        self.blank = false;
        true
    }

    // 行のセルを横に並べる。セルごとに作った行を、上から1行ずつまとめる
    fn merge_row(&mut self, mut row: Row) {
        let first = row.first_line as usize;
        let base = row.first_run as usize;
        self.top = self.page.lines.is_empty();
        self.blank = false;
        if row.ends.last().is_some_and(|&end| (end as usize) < self.page.lines.len()) {
            row.ends.push(self.page.lines.len() as u32);
        }
        if row.ends.len() < 2 || first > self.page.lines.len() || base > self.page.runs.len() {
            self.y = self.y.max(row.bottom);
            return;
        }
        let lines = self.page.lines.split_off(first);
        let runs = self.page.runs.split_off(base);
        let mut y = row.top;
        let mut i = 0;
        loop {
            let (mut any, mut gap, mut height) = (false, 0, 0);
            let run_first = self.page.runs.len();
            let mut start = first;
            for &end in &row.ends {
                let end = end as usize;
                let n = start + i;
                if n < end {
                    if let Some(line) = lines.get(n - first) {
                        let above = if i == 0 { row.top } else { lines[n - first - 1].y + lines[n - first - 1].height };
                        gap = gap.max(line.y.saturating_sub(above));
                        height = height.max(line.height);
                        let a = (line.first as usize).saturating_sub(base);
                        if let Some(part) = runs.get(a..a + line.count as usize) {
                            self.page.runs.extend_from_slice(part);
                        }
                        any = true;
                    }
                }
                start = start.max(end);
            }
            if !any {
                break;
            }
            y += gap;
            self.page.lines.push(Line { y, height, first: run_first as u32, count: (self.page.runs.len() - run_first) as u32, rule: false });
            y += height;
            i += 1;
        }
        self.y = y;
        self.line_first = self.page.runs.len() as u32;
    }

    // 要素に入る。中身をたどるなら true
    fn enter(&mut self, node: NodeId) -> bool {
        let doc = self.doc;
        let tag = doc.tag(node);
        let html = doc.namespace(node) == engine::Namespace::Html;
        let mut frame = Frame { style: self.style, width: self.width, block: false, margin: 0, kind: Kind::Plain, mark: 0 };
        if !html || is(tag, SKIP) || self.hidden(node) || (tag == names::DIALOG && doc.attr(node, names::OPEN).is_none()) {
            self.frames.push(frame);
            return false;
        }
        if let Some(hint) = self.hint {
            self.style.big = hint(node).big;
        }
        if is(tag, BLOCK) {
            frame.block = true;
            self.break_line(false);
            if is(tag, SPACED) {
                frame.margin = if is(tag, &[names::H1, names::H2, names::H3]) { 16 } else { 10 };
                self.margin(frame.margin);
            }
        }
        match tag {
            names::H1 | names::H2 | names::H3 => self.style.big = true,
            names::A => {
                if let Some(href) = doc.attr(node, names::HREF) {
                    // 前の語との間の空白は、リンクに含めない
                    let space = advance(' ', self.style.big);
                    if self.space && self.x > self.style.indent && self.x + space <= self.width {
                        self.put(" ", space);
                        self.space = false;
                    }
                    self.page.links.push(String::from(href));
                    self.style.link = self.page.links.len() as u32;
                    self.style.color = BLUE;
                    self.link_img = false;
                    frame.kind = Kind::Link;
                    frame.mark = self.link_puts;
                }
            }
            names::PRE | names::TEXTAREA | names::LISTING | names::XMP => self.style.pre = true,
            names::UL | names::OL | names::MENU | names::DIR => {
                frame.kind = Kind::List;
                if self.lists.is_empty() {
                    frame.margin = 10;
                    self.margin(10);
                }
                let start = doc.attr(node, names::START).and_then(|s| s.trim().parse().ok()).unwrap_or(1);
                self.lists.push((tag == names::OL).then_some(start));
                self.indent();
            }
            names::BLOCKQUOTE | names::DD => self.indent(),
            names::LI => {
                let saved = self.style;
                self.style.link = 0;
                self.style.color = BLACK;
                self.marker = false;
                self.break_line(false);
                match self.lists.last_mut() {
                    Some(Some(number)) => {
                        let mut buf = [0u8; 12];
                        let mut i = buf.len();
                        let mut n = *number;
                        *number = number.wrapping_add(1);
                        i -= 2;
                        buf[i..].copy_from_slice(b". ");
                        loop {
                            i -= 1;
                            buf[i] = b'0' + (n % 10) as u8;
                            n /= 10;
                            if n == 0 || i == 0 {
                                break;
                            }
                        }
                        let label = core::str::from_utf8(&buf[i..]).unwrap_or("");
                        let width = label.len() as u32 * advance(' ', saved.big);
                        self.x = self.style.indent.saturating_sub(width);
                        self.put(label, width);
                    }
                    _ => {
                        self.x = self.style.indent.saturating_sub(INDENT - 4);
                        self.put("・", advance('・', saved.big));
                    }
                }
                self.x = self.style.indent.max(self.x);
                self.marker = true;
                self.style = saved;
            }
            names::TABLE => {
                let (mode, cols) = self.measure(node);
                let spans = alloc::vec![0; cols.len()];
                self.tables.push(Table { node, mode, cols, spans, col: 0, row: None });
                frame.kind = Kind::Table;
            }
            names::TR => {
                let parent = doc.parent(node);
                let ours = |t: &Table| parent == Some(t.node) || parent.and_then(|p| doc.parent(p)) == Some(t.node);
                if self.tables.last().is_some_and(|t| t.mode == Mode::Boxed && t.row.is_none() && ours(t)) {
                    // 記号だけの行が残っていれば、先に出す
                    self.marker = false;
                    self.break_line(false);
                    if !self.top {
                        self.y += self.gap;
                    }
                    self.gap = 0;
                    let top = self.y;
                    let first_line = self.page.lines.len() as u32;
                    let first_run = self.page.runs.len() as u32;
                    if let Some(table) = self.tables.last_mut() {
                        table.col = 0;
                        table.row = Some(Row { node, top, bottom: top, first_line, first_run, ends: Vec::new() });
                        frame.kind = Kind::Row;
                    }
                }
            }
            names::TD | names::TH => {
                let in_row = self.tables.last().is_some_and(|t| t.row.as_ref().is_some_and(|r| doc.parent(node) == Some(r.node)));
                if in_row && self.box_cell(node) {
                    frame.kind = Kind::BoxCell;
                } else if self.tables.last().is_some_and(|t| t.mode == Mode::Block) {
                    frame.block = true;
                    self.break_line(false);
                } else {
                    frame.kind = Kind::InlineCell;
                    if self.x > self.style.indent {
                        self.note(" | ");
                    }
                }
            }
            names::BR => self.break_line(true),
            names::HR => {
                self.marker = false;
                self.break_line(false);
                self.margin(8);
                self.blank = false;
                self.break_line(true);
                self.blank = false;
                let in_cell = self.tables.last().is_some_and(|t| t.row.is_some());
                if let Some(line) = self.page.lines.last_mut().filter(|_| !in_cell) {
                    line.rule = true;
                }
                self.margin(8);
            }
            names::IMG => {
                let tiny = |name| matches!(doc.attr(node, name).map(str::trim), Some("0" | "1"));
                let alt = doc.attr(node, names::ALT).unwrap_or("").trim();
                if tiny(names::WIDTH) || tiny(names::HEIGHT) {
                } else if alt.chars().any(char::is_alphanumeric) {
                    self.note("[");
                    self.note(alt);
                    self.note("]");
                } else {
                    self.link_img = true;
                }
            }
            names::INPUT => {
                let value = doc.attr(node, names::VALUE).map(str::trim).filter(|v| !v.is_empty());
                let text = match doc.attr(node, names::TYPE).unwrap_or("text") {
                    "hidden" => None,
                    "checkbox" | "radio" => Some(if doc.attr(node, names::CHECKED).is_some() { "x" } else { " " }),
                    "submit" => Some(value.unwrap_or("送信")),
                    "reset" | "button" | "file" => value,
                    "image" => doc.attr(node, names::ALT).map(str::trim).filter(|v| !v.is_empty()),
                    _ => Some(value.or(doc.attr(node, names::PLACEHOLDER).map(str::trim)).filter(|v| !v.is_empty()).unwrap_or("        ")),
                };
                if let Some(text) = text {
                    self.note("[");
                    let saved = self.style;
                    self.style.pre = true;
                    self.style.color = if saved.link == 0 { GRAY } else { saved.color };
                    for part in text.split(['\n', '\r']) {
                        self.pre_text(part);
                    }
                    self.style = saved;
                    self.note("]");
                }
            }
            names::BUTTON => {
                frame.kind = Kind::Button;
                self.button = 1;
            }
            // <rp> がなければ、ふりがなをかっこで囲む
            names::RT => {
                if !doc.prev_sibling(node).is_some_and(|p| doc.is_html(p, names::RP)) {
                    self.text("(");
                }
            }
            _ => {}
        }
        self.frames.push(frame);
        true
    }

    fn leave(&mut self, node: NodeId) {
        let Some(frame) = self.frames.pop() else {
            return;
        };
        let doc = self.doc;
        match frame.kind {
            Kind::Button => {
                if self.button == 2 {
                    self.note("]");
                }
                self.button = 0;
            }
            Kind::List => {
                self.lists.pop();
            }
            Kind::Link => {
                if self.link_puts == frame.mark {
                    if self.link_img {
                        self.text("[画像]");
                    } else if self.page.links.len() as u32 == self.style.link {
                        self.page.links.pop(); // 中身のないリンク
                    }
                }
                self.link_img = false;
            }
            _ => {}
        }
        if doc.is_html(node, names::RT) && frame.kind == Kind::Plain {
            let closed = doc.next_sibling(node).is_some_and(|n| doc.is_html(n, names::RP));
            let opened = !doc.prev_sibling(node).is_some_and(|p| doc.is_html(p, names::RP));
            if opened && !closed && !self.hidden(node) {
                self.text(")");
            }
        }
        self.style = frame.style;
        if frame.block || frame.kind == Kind::BoxCell {
            if self.marker && doc.is_html(node, names::LI) {
                // 中身のない項目は出さない
                self.page.runs.truncate(self.line_first as usize);
                self.marker = false;
                self.line_big = false;
            }
            self.break_line(false);
            self.margin(frame.margin);
        }
        match frame.kind {
            Kind::InlineCell => self.space = true,
            Kind::BoxCell => {
                self.width = frame.width;
                self.gap = 0;
                self.x = self.style.indent;
                let lines = self.page.lines.len() as u32;
                let y = self.y;
                if let Some(row) = self.tables.last_mut().and_then(|t| t.row.as_mut()) {
                    row.ends.push(lines);
                    row.bottom = row.bottom.max(y);
                }
            }
            Kind::Row => {
                if let Some(table) = self.tables.last_mut() {
                    for span in &mut table.spans {
                        *span = span.saturating_sub(1);
                    }
                    if let Some(row) = table.row.take() {
                        self.merge_row(row);
                    }
                }
            }
            Kind::Table => {
                self.tables.pop();
            }
            _ => {}
        }
    }
}

/// HTML 文書のタイトル。空白は一つにまとめます。
pub fn title(doc: &Document) -> String {
    let mut title = String::new();
    if let Some(node) = doc.descendants(doc.root()).find(|&n| doc.is_html(n, names::TITLE)) {
        for child in doc.children(node) {
            title.push_str(doc.text(child));
        }
    }
    let mut out = String::new();
    for word in title.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

/// 文書を、幅 width（px）に収まる行の並びにする
pub fn layout(doc: &Document, width: u32) -> Page {
    layout_with(doc, width, None)
}

/// layout と同じだが、隠す要素と字の大きさを hint（CSS の結果）で決める
pub fn layout_with<'a>(doc: &'a Document, width: u32, hint: Option<&'a dyn Fn(NodeId) -> Hint>) -> Page {
    let style = Style { big: false, color: BLACK, link: 0, pre: false, indent: 0 };
    let page = Page { title: title(doc), text: String::new(), runs: Vec::new(), lines: Vec::new(), links: Vec::new(), link_lines: Vec::new(), height: 0 };
    let mut flow = Flow {
        doc,
        hint,
        page,
        width: width.max(64),
        style,
        frames: Vec::new(),
        lists: Vec::new(),
        tables: Vec::new(),
        x: 0,
        y: 0,
        line_first: 0,
        line_big: false,
        space: false,
        gap: 0,
        top: true,
        marker: false,
        blank: false,
        link_puts: 0,
        link_img: false,
        button: 0,
        end_x: 0,
    };

    // 再帰を使わずに、文書の順にたどる
    let root = doc.root();
    let mut node = root;
    'walk: loop {
        let element = doc.kind(node) == NodeKind::Element;
        let descend = match doc.kind(node) {
            NodeKind::Element => flow.enter(node),
            NodeKind::Text => {
                flow.text(doc.text(node));
                false
            }
            NodeKind::Document => true,
            _ => false,
        };
        if descend {
            if let Some(child) = doc.first_child(node) {
                node = child;
                continue;
            }
        }
        if element {
            flow.leave(node);
        }
        loop {
            if node == root {
                break 'walk;
            }
            if let Some(next) = doc.next_sibling(node) {
                node = next;
                break;
            }
            let Some(parent) = doc.parent(node) else {
                break 'walk;
            };
            node = parent;
            if doc.kind(node) == NodeKind::Element {
                flow.leave(node);
            }
        }
    }
    flow.marker = false;
    flow.break_line(false);
    flow.page.height = flow.y;
    let mut page = flow.page;
    page.link_lines.resize(page.links.len(), u32::MAX);
    for (i, line) in page.lines.iter().enumerate() {
        for run in &page.runs[line.first as usize..(line.first + line.count) as usize] {
            if let Some(first) = page.link_lines.get_mut((run.link as usize).wrapping_sub(1)).filter(|first| **first == u32::MAX) {
                *first = i as u32;
            }
        }
    }
    for line in &mut page.link_lines {
        if *line == u32::MAX {
            *line = 0; // 中身のないリンク
        }
    }
    page
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(html: &str, width: u32) -> String {
        let page = layout(&engine::parse(html.as_bytes()), width);
        let mut out = String::new();
        for line in &page.lines {
            let mut col = 0;
            for run in page.runs_of(line) {
                while col < run.x / 8 {
                    out.push(' ');
                    col += 1;
                }
                out.push_str(page.run_text(run));
                col += page.run_text(run).chars().map(|c| advance(c, false) / 8).sum::<u32>();
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn basic() {
        let out = render("<title>t</title><h1>Head</h1><p>Hello <a href=/x>link</a> world</p><ul><li>one<li>two</ul>", 400);
        assert!(out.contains("Head"));
        assert!(out.contains("Hello link world"));
        assert!(out.contains("・ one"));
    }

    #[test]
    fn wraps() {
        let out = render("<p>aaa bbb ccc ddd eee fff</p>", 64);
        assert!(out.lines().count() >= 3);
        let page = layout(&engine::parse("<p>日本語の文章を折り返す。</p>".as_bytes()), 64);
        assert!(page.lines.len() >= 3);
    }

    #[test]
    fn table_columns() {
        let out = render("<table><tr><th>名前<th>説明<tr><td>a<td>one<tr><td>bbbb<td>two</table>", 400);
        assert_eq!(out, "名前  説明\na     one\nbbbb  two\n");
        // 入らない列は、列の中で折り返す
        let out = render("<table><tr><td>k<td>aaa bbb ccc ddd eee fff ggg hhh<tr><td>k2<td>x</table>", 160);
        assert!(out.lines().count() >= 3 && out.lines().all(|l| l.len() <= 20), "{out}");
        // レイアウト用の表は、セルを順に流す
        let out = render("<table><tr><td><table><tr><td>a<td>b</table><td>c</table>", 400);
        assert_eq!(out, "a  b\nc\n");
    }

    #[test]
    fn hides() {
        let out = render("<a class=mw-jump-link href=#x>skip</a><p>body<span class=sr-only>x</span><span class='hidden md:block'>shown</span><span style='DISPLAY : none'>y</span></p>", 400);
        assert_eq!(out, "bodyshown\n");
    }

    #[test]
    fn links() {
        let page = layout(&engine::parse(b"<a href=/empty></a><a href=/img><img src=x></a> <a href=/alt><img alt=logo src=x></a> t <a href=/t>text</a>"), 400);
        assert_eq!(page.links, ["/img", "/alt", "/t"]);
        assert_eq!(page.text, "[画像] [logo] t text");
        // 空白はリンクに含めない
        assert!(page.runs.iter().filter(|r| r.link != 0).all(|r| !page.run_text(r).contains(' ')));
        assert_eq!(page.link_lines, [0, 0, 0]);
    }

    #[test]
    fn kinsoku() {
        for width in [64, 80, 96, 112, 128] {
            let out = render("<p>これは「日本語」の文章です。行頭に、句読点（かっこ）を置かない。</p>", width);
            for line in out.lines() {
                assert!(!line.starts_with(['。', '、', '」', '）']), "{out}");
                assert!(!line.ends_with(['「', '（']), "{out}");
                assert!(line.chars().map(|c| advance(c, false)).sum::<u32>() <= width, "{out}");
            }
        }
    }

    #[test]
    fn lists() {
        let out = render("<ol><li><p>one</p><p>two</p><li>x<ul><li>y</ul></ol><br><br><br><p>end", 400);
        assert_eq!(out, "1. one\n   two\n2. x\n   ・ y\n\nend\n");
    }

    #[test]
    fn odd_input() {
        let deep = "<div><table><tr><td>".repeat(3000) + "x";
        let cases = [
            deep.as_str(),
            "<table><td colspan=999999 rowspan=0>a<td>b<tr><td rowspan=70000>c</table>",
            "<table><tr><td>a<td>b<li>c<hr><tr><li><table><tr><td>d<td>e</table>",
            "<ul><li><table><tr><td>a<td>b</table><li></ul><button><img></button><ruby>漢<rt>かん</ruby>\u{FEFF}a\u{200B}b",
            "<pre>\n\n\na\tb</pre><a href=x><table><tr><td>1<td>2</table></a><input type=checkbox><input value='a\nb'>",
        ];
        for html in cases {
            for width in [0, 1, 64, 100, 1024] {
                let page = layout(&engine::parse(html.as_bytes()), width);
                for line in &page.lines {
                    for run in page.runs_of(line) {
                        let _ = page.run_text(run);
                    }
                }
                assert_eq!(page.links.len(), page.link_lines.len());
                assert!(!page.text.contains('\u{FEFF}'));
            }
        }
    }
}
