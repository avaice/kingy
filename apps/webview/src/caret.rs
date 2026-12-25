// 編集できる要素（contenteditable）の中の、カーソルの場所。並べた字と空の行から、文書の位置と画素の位置を行き来する
use alloc::vec::Vec;
use engine::css::{Display, LineHeight, Styles, TextAlign, WhiteSpaceCollapse};
use engine::{Document, NodeId, NodeKind, names};
use layout::{DisplayList, Item, Layouter, Measure, Rect};
use web::host::Point;

use crate::select::Caret;

pub enum Step {
    Up(i32), // 動く量（画素。0 なら 1 行）
    Down(i32),
    Home,
    End,
}

enum Kind {
    Text { node: NodeId, src: u32, from: u32, to: u32, entry: usize }, // 描いてある字（src は from の UTF-16 の位置、from..to は DisplayList::text の byte）
    Blank, // 字のない行
    Atom,  // 画像など
}

// 行の中の、ひと続きのもの
struct Piece {
    kind: Kind,
    rect: Rect,
    start: Point,
    end: Point,
}

pub struct Lines<'a> {
    list: &'a DisplayList,
    doc: &'a Document,
    pieces: Vec<Piece>,
    mark: Option<(usize, bool)>, // 探している位置の次のものの番号と、位置が行の先頭か
}

struct Walk<'a> {
    list: &'a DisplayList,
    doc: &'a Document,
    styles: &'a Styles,
    layouter: &'a Layouter,
    scale: i32,
    entries: Vec<(u32, u32, usize)>, // 字の entries の（始まり, 終わり, 番号）
    sources: Vec<(u32, usize)>,      // Source の（ノード, 番号）
    pieces: Vec<Piece>,
    mark: Option<(usize, bool)>,
    want: Point,
    fresh: bool, // 行の先頭
    pen: i32,    // 次の行の上の端
    began: usize, // 今のブロックの、最初のものの番号
}

pub fn lines<'a>(list: &'a DisplayList, m: &mut dyn Measure, doc: &'a Document, styles: &Styles, layouter: &Layouter, scale: i32, host: NodeId, want: Point) -> Lines<'a> {
    let mut entries: Vec<(u32, u32, usize)> = list
        .entries
        .iter()
        .enumerate()
        .filter_map(|(i, e)| if let Item::Text { start, len, .. } = e.item { Some((start, start + len, i)) } else { None })
        .collect();
    entries.sort_unstable();
    let mut sources: Vec<(u32, usize)> = list.sources.iter().enumerate().map(|(i, s)| (s.node, i)).collect();
    sources.sort_unstable();
    let mut walk = Walk { list, doc, styles, layouter, scale, entries, sources, pieces: Vec::new(), mark: None, want, fresh: true, pen: 0, began: 0 };
    walk.walk(m, host);
    Lines { list, doc, pieces: walk.pieces, mark: walk.mark }
}

// 中を見ている途中の要素
struct Open {
    el: NodeId,
    block: NodeId,         // el を含むブロック（el 自身も）
    next: Option<NodeId>,  // 次に見る子
    index: u32,            // その番号
    before: Option<usize>, // ブロックなら、見始めたときの pieces の数
}

impl Walk<'_> {
    // 要素の中身の左上の端と幅
    fn content(&self, el: NodeId) -> Option<Rect> {
        let r = self.layouter.rect(el)?;
        let px = |v: i32| (v * self.scale / 64 + 32) >> 6;
        let style = self.styles.get(el)?;
        let pad = |len| self.styles.resolve(len, r.w * 4096 / self.scale.max(1)).map_or(0, px);
        let [top, right, bottom, left] = style.border.width.map(px);
        let p = style.size.padding;
        let (pt, pr, pb, pl) = (pad(p[0]), pad(p[1]), pad(p[2]), pad(p[3]));
        let (sx, sy) = self.layouter.scroller(el).map_or((0, 0), |s| s.at);
        Some(Rect { x: r.x + left + pl - sx, y: r.y + top + pt - sy, w: r.w - left - right - pl - pr, h: r.h - top - bottom - pt - pb })
    }

    // 1 行の高さと、カーソルの高さ
    fn height(&self, el: NodeId) -> (i32, i32) {
        let Some(style) = self.styles.get(el) else { return (16, 16) };
        let px = |v: i32| (v * self.scale / 64 + 32) >> 6;
        let size = px(style.text.font_size);
        let tall = size * 5 / 4;
        let line = match style.text.line_height {
            LineHeight::Normal => tall,
            LineHeight::Number(n) => ((i64::from(size) * i64::from(n)) >> 16) as i32,
            LineHeight::Length(v) => px(v),
        };
        (line, tall.min(line.max(size)))
    }

    fn blank(&mut self, el: NodeId, block: NodeId, at: Point) {
        let Some(area) = self.content(block) else { return };
        let (mut line, tall) = self.height(el);
        // 1 行だけの箱なら、箱の高さが行の高さ
        if self.pieces.len() == self.began && area.h < line * 2 {
            line = area.h.max(tall);
        }
        let x = area.x + match self.styles.get(block).map(|s| s.text.text_align) {
            Some(TextAlign::Center) => area.w / 2,
            Some(TextAlign::Right | TextAlign::End) => area.w,
            _ => 0,
        };
        let rect = Rect { x, y: self.pen + (line - tall) / 2, w: 0, h: tall };
        self.pen += line;
        self.pieces.push(Piece { kind: Kind::Blank, rect, start: at, end: at });
    }

    fn mark(&mut self, at: Point) {
        if at == self.want && self.mark.is_none() {
            self.mark = Some((self.pieces.len(), self.fresh));
        }
    }

    // host の中を文書の順に見る。深い入れ子でもスタックがあふれないように、再帰しない
    fn walk(&mut self, m: &mut dyn Measure, host: NodeId) {
        let mut open = Vec::from([self.open(host, None)]);
        while let Some(top) = open.last_mut() {
            self.mark((top.el, top.index));
            if let Some(child) = top.next {
                let (el, block, index) = (top.el, top.block, top.index);
                top.next = self.doc.next_sibling(child);
                top.index += 1;
                open.extend(self.node(m, child, el, block, index));
                continue;
            }
            if let Some(Open { el, before: Some(before), .. }) = open.pop() {
                if self.pieces.len() == before && self.doc.first_child(el).is_none() {
                    self.blank(el, el, (el, 0));
                }
                self.fresh = true;
                if let Some(r) = self.layouter.rect(el) {
                    self.pen = r.y + r.h;
                }
            }
        }
    }

    // el の中を見始める。block は、行の中の要素なら、それを含むブロック
    fn open(&mut self, el: NodeId, block: Option<NodeId>) -> Open {
        if block.is_none() {
            (self.fresh, self.pen) = (true, self.content(el).map_or(self.pen, |r| r.y));
            self.began = self.pieces.len();
        }
        let before = block.is_none().then_some(self.pieces.len());
        Open { el, block: block.unwrap_or(el), next: self.doc.first_child(el), index: 0, before }
    }

    // 子を 1 つ見る。中も見る要素なら、それを返す
    fn node(&mut self, m: &mut dyn Measure, n: NodeId, parent: NodeId, block: NodeId, index: u32) -> Option<Open> {
        match self.doc.kind(n) {
            NodeKind::Text => self.text(m, n, parent, block),
            NodeKind::Element => return self.element(n, parent, block, index),
            _ => {}
        }
        None
    }

    fn element(&mut self, n: NodeId, parent: NodeId, block: NodeId, index: u32) -> Option<Open> {
        let style = self.styles.get(n)?;
        let (line, tall) = self.height(parent);
        if self.doc.is_html(n, names::BR) {
            if self.fresh {
                self.blank(parent, block, (parent, index));
            }
            self.fresh = true;
            return None;
        }
        let atom = [names::IMG, names::VIDEO, names::AUDIO, names::CANVAS, names::IFRAME, names::INPUT, names::TEXTAREA, names::SELECT, names::BUTTON, names::HR].iter().any(|&tag| self.doc.is_html(n, tag))
            || self.doc.attr(n, names::CONTENTEDITABLE).is_some_and(|v| v.eq_ignore_ascii_case("false"));
        let inline = matches!(style.boxs.display, Display::Inline | Display::Contents);
        if atom {
            let r = self.layouter.rect(n).or_else(|| self.layouter.bounds(self.doc, n))?;
            let tall = tall.min(r.h.max(1));
            let rect = Rect { x: r.x, y: r.y + r.h - tall, w: r.w, h: tall };
            self.pieces.push(Piece { kind: Kind::Atom, rect, start: (parent, index), end: (parent, index + 1) });
            self.fresh = false;
            self.pen = self.pen.max(rect.y + (tall + line) / 2);
        } else if style.boxs.display != Display::None {
            return Some(self.open(n, inline.then_some(block)));
        }
        None
    }

    fn text(&mut self, m: &mut dyn Measure, n: NodeId, parent: NodeId, block: NodeId) {
        let (line, tall) = self.height(parent);
        let key = n.index() as u32;
        let from = self.sources.partition_point(|s| s.0 < key);
        // 描いてある所ごとの（UTF-16 の位置, 字の範囲, entries の番号）
        let mut runs: Vec<(u32, u32, u32, usize)> = Vec::new();
        for &(_, i) in self.sources[from..].iter().take_while(|s| s.0 == key) {
            let s = &self.list.sources[i];
            let first = self.entries.partition_point(|e| e.1 <= s.out);
            for &(a, b, entry) in self.entries[first..].iter().take_while(|e| e.0 < s.out + s.len) {
                let (a, b) = (a.max(s.out), b.min(s.out + s.len));
                runs.push((s.src + units(self.list, s.out, a), a, b, entry));
            }
        }
        runs.sort_unstable();
        if self.want.0 == n {
            self.mark(self.want);
        }
        let keeps = self.styles.get(parent).is_some_and(|s| !matches!(s.text.white_space_collapse, WhiteSpaceCollapse::Collapse | WhiteSpaceCollapse::PreserveSpaces));
        let mut runs = runs.into_iter().peekable();
        let mut at = 0;
        for c in self.doc.text(n).chars().map(Some).chain([None]) {
            while let Some((src, from, to, entry)) = runs.next_if(|run| run.0 <= at) {
                let Item::Text { x, font, start, .. } = self.list.entries[entry].item else { continue };
                let (top, bottom) = (self.list.entries[entry].top, self.list.entries[entry].bottom);
                let mut width = |to: u32| self.list.text.get(start as usize..to as usize).map_or(0, |t| m.width(font, t) >> 6);
                let (x0, x1) = (x + width(from), x + width(to));
                let end = src + units(self.list, from, to);
                let h = tall.min(bottom - top);
                self.pieces.push(Piece { kind: Kind::Text { node: n, src, from, to, entry }, rect: Rect { x: x0, y: (top + bottom - h) / 2, w: x1 - x0, h }, start: (n, src), end: (n, end) });
                self.fresh = false;
                self.pen = (top + bottom + line) / 2;
            }
            if keeps && c == Some('\n') {
                if self.fresh {
                    self.blank(parent, block, (n, at));
                }
                self.fresh = true;
            }
            at += c.map_or(0, |c| c.len_utf16() as u32);
        }
    }
}

// DisplayList::text の from から to までの、UTF-16 の長さ
fn units(list: &DisplayList, from: u32, to: u32) -> u32 {
    list.text.get(from as usize..to as usize).map_or(0, |t| t.chars().map(|c| c.len_utf16() as u32).sum())
}

impl Lines<'_> {
    // 字の中の at（UTF-16）の x
    fn x_in(&self, m: &mut dyn Measure, piece: &Piece, at: u32) -> i32 {
        let Kind::Text { src, from, entry, .. } = piece.kind else { return piece.rect.x };
        let Item::Text { x, font, start, .. } = self.list.entries[entry].item else { return piece.rect.x };
        let mut left = at.saturating_sub(src);
        let part = self.list.text.get(from as usize..).unwrap_or("");
        let mut to = from;
        for c in part.chars() {
            if left < c.len_utf16() as u32 {
                break;
            }
            left -= c.len_utf16() as u32;
            to += c.len_utf8() as u32;
        }
        x + self.list.text.get(start as usize..to as usize).map_or(0, |t| m.width(font, t) >> 6)
    }

    // 探している位置の、カーソルの場所
    pub fn caret(&self, m: &mut dyn Measure, want: Point) -> Option<Rect> {
        let slim = |x: i32, r: &Rect| Rect { x, y: r.y, w: 1, h: r.h };
        if let Some(p) = self.pieces.iter().find(|p| matches!(p.kind, Kind::Blank) && p.start == want) {
            return Some(slim(p.rect.x, &p.rect));
        }
        let mut near: Option<&Piece> = None;
        for p in &self.pieces {
            if let Kind::Text { node, .. } = p.kind
                && node == want.0
                && p.start.1 <= want.1
            {
                near = Some(p);
            }
        }
        if let Some(p) = near {
            return Some(slim(self.x_in(m, p, want.1.min(p.end.1)), &p.rect));
        }
        let (next, fresh) = self.mark?;
        let after = self.pieces.get(next).map(|p| slim(p.rect.x, &p.rect));
        let before = next.checked_sub(1).map(|i| &self.pieces[i].rect).map(|r| slim(r.x + r.w, r));
        if fresh { after.or(before) } else { before.or(after) }
    }

    // (x, y) に近い位置
    pub fn at(&self, m: &mut dyn Measure, x: i32, y: i32) -> Option<Caret> {
        let away = |p: &Piece| (p.rect.y - y).max(y - p.rect.y - p.rect.h + 1).max(0);
        let least = self.pieces.iter().map(away).min()?;
        let row = self.pieces.iter().find(|p| away(p) == least)?;
        self.on_row(m, row.rect, x)
    }

    // row と同じ行の中で、x に近い位置
    fn on_row(&self, m: &mut dyn Measure, row: Rect, x: i32) -> Option<Caret> {
        let same = |p: &&Piece| same_row(&p.rect, &row);
        let away = |p: &&Piece| (p.rect.x - x).max(x - p.rect.x - p.rect.w).max(0);
        let (index, p) = self.pieces.iter().enumerate().filter(|(_, p)| same(p)).min_by_key(|(_, p)| away(p))?;
        let out = |i: usize| self.pieces[..i].iter().rev().find_map(|p| if let Kind::Text { to, .. } = p.kind { Some(to) } else { None }).unwrap_or(0);
        let Kind::Text { node, src, from, to, entry } = p.kind else {
            let after = x > p.rect.x + p.rect.w / 2;
            return Some(Caret { out: out(index), point: if after { p.end } else { p.start }, after });
        };
        let Item::Text { x: left, font, start, .. } = self.list.entries[entry].item else { return None };
        let text = self.list.text.get(start as usize..to as usize)?;
        let (mut pen, mut at, mut byte, mut after) = (p.rect.x, src, from, true);
        for ((i, c), stop) in text.char_indices().zip(m.stops(font, text)) {
            if start + (i as u32) < from {
                continue;
            }
            let end = left + (stop >> 6);
            if x < end {
                after = x >= (pen + end) / 2;
                if after {
                    (at, byte) = (at + c.len_utf16() as u32, byte + c.len_utf8() as u32);
                }
                break;
            }
            (pen, at, byte) = (end, at + c.len_utf16() as u32, byte + c.len_utf8() as u32);
        }
        Some(Caret { out: byte, point: (node, at), after })
    }

    // from にあるカーソルを動かした先。上下は x に近い所
    pub fn step(&self, m: &mut dyn Measure, from: Rect, step: Step, x: i32) -> Option<Point> {
        let middle = |r: &Rect| r.y + r.h / 2;
        let row = match step {
            Step::Home | Step::End => {
                let row: Vec<&Piece> = self.pieces.iter().filter(|p| same_row(&p.rect, &from)).collect();
                return if matches!(step, Step::Home) { row.first().map(|p| p.start) } else { row.last().map(|p| p.end) };
            }
            Step::Up(by) => {
                let above = self.pieces.iter().filter(|p| !same_row(&p.rect, &from) && middle(&p.rect) < from.y);
                if by > 0 { above.min_by_key(|p| (middle(&p.rect) - (middle(&from) - by)).abs()) } else { above.max_by_key(|p| middle(&p.rect)) }
            }
            Step::Down(by) => {
                let below = self.pieces.iter().filter(|p| !same_row(&p.rect, &from) && middle(&p.rect) > from.y + from.h);
                if by > 0 { below.min_by_key(|p| (middle(&p.rect) - (middle(&from) + by)).abs()) } else { below.min_by_key(|p| middle(&p.rect)) }
            }
        };
        match row {
            Some(p) => self.on_row(m, p.rect, x).map(|c| c.point),
            // 最初の行から上は先頭へ、最後の行から下は末尾へ
            None if matches!(step, Step::Up(_)) => self.pieces.first().map(|p| p.start),
            None => self.pieces.last().map(|p| p.end),
        }
    }

    // 文字のノード node の from から to までの、行ごとの場所
    pub fn span(&self, m: &mut dyn Measure, node: NodeId, from: u32, to: u32) -> Vec<Rect> {
        let mut out = Vec::new();
        for p in &self.pieces {
            let (a, b) = (from.max(p.start.1), to.min(p.end.1));
            if matches!(p.kind, Kind::Text { node: n, .. } if n == node) && a < b && self.doc.is_alive(node) {
                let (x0, x1) = (self.x_in(m, p, a), self.x_in(m, p, b));
                out.push(Rect { x: x0, w: x1 - x0, ..p.rect });
            }
        }
        out
    }
}

fn same_row(a: &Rect, b: &Rect) -> bool {
    let shared = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
    shared * 2 > a.h.min(b.h)
}
