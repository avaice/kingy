// <input>・<textarea> の、字を打つ所。字・枠・プレースホルダーはページのレイアウトが描くので、ここでは
// 編集（文字列・カーソル・選択・取り消し・未確定の文字列）と、カーソルの表示だけを受け持つ
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::ops::Range;
use engine::css::{Styles, TabSize, TextAlign};
use engine::{Document, NodeId, names};
use layout::{DisplayList, FontSpec, Item, Measure};
use ui::{Canvas, Edit, Event, Key, Look, Message, Mods, Mouse, Point, Rect, Reply, Size, Widget};

const BLINK: u32 = 500; // カーソルが点いている間・消えている間（ミリ秒）
const UNDO: usize = 200; // 取り消せる回数

// 画面の 1 行。start..end は値の byte の範囲、stops は字の境目の x（字の数 + 1 個）
#[derive(Clone, Default, PartialEq)]
pub struct Line {
    pub start: usize,
    pub end: usize,
    pub y: i32,
    pub h: i32,
    pub stops: Vec<i32>,
}

// 字の場所（画素。要素の枠の左上から）
#[derive(Clone, Default, PartialEq)]
pub struct Place {
    pub lines: Vec<Line>,
    pub pitch: i32, // 行の間隔
    pub inner: [i32; 4], // 字の入る範囲
    pub color: u32,      // カーソルの色
}

impl Place {
    fn line_of(&self, at: usize) -> Option<&Line> {
        self.lines.iter().rev().find(|line| line.start <= at).or(self.lines.first())
    }

    // at の境目の (x, y, 高さ)
    pub fn caret(&self, text: &str, at: usize) -> Option<(i32, i32, i32)> {
        let line = self.line_of(at)?;
        let n = text.get(line.start..at.clamp(line.start, line.end.max(line.start)))?.chars().count();
        Some((line.stops.get(n).or(line.stops.last()).copied()?, line.y, line.h))
    }

    // 行 line の中で、x にいちばん近い境目
    fn index_on(&self, text: &str, line: &Line, x: i32) -> usize {
        let n = (0..line.stops.len()).min_by_key(|&i| (line.stops[i] - x).abs()).unwrap_or(0);
        let part = text.get(line.start..line.end).unwrap_or("");
        line.start + part.char_indices().nth(n).map_or(part.len(), |(i, _)| i)
    }

    fn index_at(&self, text: &str, x: i32, y: i32) -> usize {
        let line = self.lines.iter().find(|line| y < line.y + line.h).or(self.lines.last());
        line.map_or(text.len(), |line| self.index_on(text, line, x))
    }
}

// 並べた結果にある入力欄の、字の場所。rect_of は要素の枠（ページの左上から）
pub fn places(list: &DisplayList, m: &mut dyn Measure, doc: &Document, styles: &Styles, scale: i32, rect_of: impl Fn(NodeId) -> Option<layout::Rect>) -> Vec<(NodeId, Place)> {
    let mut out = Vec::new();
    for (i, entry) in list.entries.iter().enumerate() {
        let Item::Field { rect, node, color, place } = entry.item else { continue };
        let node = NodeId::from_index(node as usize);
        let Some(own) = rect_of(node).filter(|_| doc.is_alive(node)) else { continue };
        let value = crate::kit::html_value(doc, node);
        let multi = doc.is_html(node, names::TEXTAREA);
        let (height, pitch) = (i32::from(place.height), i32::from(place.pitch));
        let align = styles.get(node).map(|s| s.text.text_align);
        let empty = rect.x - own.x + match align {
            Some(TextAlign::Center) => rect.w / 2,
            Some(TextAlign::Right | TextAlign::End) => rect.w,
            _ => 0,
        };
        // 描いてある字の並び（値の byte の位置, 左端, 字の上の端, 字, フォント）
        let mut runs: Vec<(usize, i32, i32, &str, FontSpec)> = Vec::new();
        if !value.is_empty() {
            let mut at = (0, 0); // 値の中の、byte と UTF-16 の位置
            for entry in list.entries[i + 1..].iter().take_while(|entry| !matches!(entry.item, Item::PopClip | Item::Field { .. })) {
                let Item::Text { x, y, font, start, len, .. } = entry.item else { continue };
                let Some(text) = list.text.get(start as usize..(start + len) as usize) else { continue };
                let Some(s) = list.sources.partition_point(|s| s.out <= start).checked_sub(1).map(|i| &list.sources[i]) else { continue };
                let to = s.src as usize + list.text.get(s.out as usize..start as usize).map_or(0, |t| t.encode_utf16().count());
                if multi {
                    for c in value[at.0..].chars() {
                        if at.1 >= to {
                            break;
                        }
                        at = (at.0 + c.len_utf8(), at.1 + c.len_utf16());
                    }
                }
                runs.push((at.0, x - own.x, y - own.y - i32::from(place.ascent), text, font));
            }
        }
        let mut lines: Vec<Line> = Vec::new();
        let tab_size = styles.get(node).map(|s| s.text.tab_size);
        let stops = |m: &mut dyn Measure, x: i32, text: &str, font: Option<FontSpec>| {
            let mut stops = alloc::vec![x];
            match font {
                Some(font) if !text.contains('\t') => stops.extend(m.stops(font, text).iter().map(|w| (x * 64 + w + 32) >> 6)),
                _ => {
                    // タブは、ページのレイアウトと同じく、行頭からの字の数で次のタブ位置まで空白を並べる
                    let advance = |m: &mut dyn Measure, c: char| font.map_or(pitch * 4, |font| m.advance(font, c));
                    let space = advance(m, ' ').max(1);
                    let tab = match tab_size {
                        Some(TabSize::Spaces(n)) => (n >> 16).max(0),
                        Some(TabSize::Length(v)) => (v / space).max(0),
                        None => 8,
                    };
                    let (mut pen, mut col) = (x * 64, 0);
                    for c in text.chars() {
                        let n = if c != '\t' { 1 } else if tab == 0 { 0 } else { tab - col % tab };
                        pen += if c == '\t' { n * space } else { advance(m, c) };
                        col += n;
                        stops.push((pen + 32) >> 6);
                    }
                }
            }
            stops
        };
        let (_, scroll) = doc.scroll_offset(node);
        let first = rect.y - own.y + i32::from(place.top);
        if !multi {
            let line = match runs.first() {
                Some(&(_, x, y, text, font)) => Line { start: 0, end: value.len(), y, h: height, stops: stops(m, x, text, Some(font)) },
                None => Line { start: 0, end: value.len(), y: first, h: height, stops: alloc::vec![empty] },
            };
            lines.push(line);
        } else {
            let any = runs.first().map(|run| run.4);
            let mut runs = runs.into_iter().peekable();
            let mut y = first * 16 - (i64::from(scroll) * i64::from(scale) / 256) as i32;
            let mut start = 0;
            for hard in value.split('\n') {
                let end = start + hard.len();
                // 画面の行ごとの（始まり, 左端, 上の端, フォント）
                let mut rows: Vec<(usize, i32, i32, FontSpec)> = Vec::new();
                while let Some(run) = runs.next_if(|run| run.0 < end) {
                    if rows.last().is_none_or(|row| row.2 != run.2) {
                        rows.push((run.0, run.1, run.2, run.4));
                    }
                }
                if rows.is_empty() {
                    lines.push(Line { start, end, y: y / 16, h: height, stops: stops(m, empty, hard, any) });
                    y += pitch;
                }
                for (n, &(from, x, top, font)) in rows.iter().enumerate() {
                    let from_ = if n == 0 { start } else { from };
                    let to = rows.get(n + 1).map_or(end, |next| next.0);
                    let lead = m.width(font, &value[from_..from]);
                    lines.push(Line { start: from_, end: to, y: top, h: height, stops: stops(m, x - (lead >> 6), &value[from_..to], Some(font)) });
                    y = top * 16 + pitch;
                }
                start = end + 1;
            }
        }
        let inner = [rect.x - own.x, rect.y - own.y, rect.w, rect.h];
        out.push((node, Place { lines, inner, color, pitch: (pitch / 16).max(1) }));
    }
    out
}

#[derive(Clone)]
struct Change {
    at: usize,
    removed: String,
    inserted: String,
    range: (usize, usize), // 書き換える前の選択（起点, カーソル）
    typing: bool,
}

// 編集する前の中身（beforeinput がキャンセルされたら戻す）
struct Before {
    text: String,
    range: (usize, usize),
    compose: Range<usize>,
    undo: Vec<Rc<Change>>,
    redo: Vec<Rc<Change>>,
}

pub struct PageField {
    pub multiline: bool,
    pub disabled: bool,
    pub read_only: bool,
    pub secret: bool, // 字を伏せている（コピーさせない）
    pub limit: Option<usize>, // maxlength（UTF-16 の長さ）
    pub place: Place,
    text: String,
    anchor: usize,
    cursor: usize,
    compose: Range<usize>, // 未確定の文字列
    segment: Option<Range<usize>>,
    undo: Vec<Rc<Change>>,
    redo: Vec<Rc<Change>>,
    version: u32,
    before: Option<Before>,
    action: (&'static str, Option<String>), // 最後の書き換え（InputEvent の inputType と data）
    column: Option<i32>, // 上下に動くときの x
    wheel: i32,          // 頼まれたスクロール（ホイールの目盛り）
    pixels: i32,         // 同じく、画素の分
    focus: bool,
    drag: bool,
    now: u32,
    shown_at: u32,
}

// Ctrl+←→ やダブルクリックで、ひとかたまりに扱う字の種類
fn class(c: char) -> u8 {
    match c {
        c if c.is_whitespace() => 0,
        'ぁ'..='ゖ' | 'ゝ' | 'ゞ' => 2,
        'ァ'..='ヺ' | 'ー' | 'ヽ' | 'ヾ' | 'ｦ'..='ﾟ' => 3,
        '\u{3400}'..='\u{9FFF}' | '々' => 4,
        c if c.is_alphanumeric() || c == '_' => 1,
        _ => 5,
    }
}

impl PageField {
    pub fn new(multiline: bool) -> PageField {
        PageField {
            multiline,
            disabled: false,
            read_only: false,
            secret: false,
            limit: None,
            place: Place::default(),
            text: String::new(),
            anchor: 0,
            cursor: 0,
            compose: 0..0,
            segment: None,
            undo: Vec::new(),
            redo: Vec::new(),
            version: 0,
            before: None,
            action: ("insertText", None),
            column: None,
            wheel: 0,
            pixels: 0,
            focus: false,
            drag: false,
            now: 0,
            shown_at: 0,
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    // 中身を入れ替える（ページが値を変えたとき）。カーソルは末尾へ行く
    pub fn set_text(&mut self, text: &str) {
        self.text = text.into();
        (self.anchor, self.cursor) = (text.len(), text.len());
        (self.compose, self.segment) = (0..0, None);
        self.undo.clear();
        self.redo.clear();
        self.version += 1;
    }

    // 未確定の文字列（なければ、選んでいる範囲）の手前の文字
    pub fn before(&self) -> &str {
        &self.text[..if self.compose.is_empty() { self.anchor.min(self.cursor) } else { self.compose.start }]
    }

    // (選択の起点, カーソル)。byte の位置
    pub fn caret_range(&self) -> (usize, usize) {
        (self.anchor, self.cursor)
    }

    pub fn selected(&self) -> Range<usize> {
        self.anchor.min(self.cursor)..self.anchor.max(self.cursor)
    }

    // 選択を変える（ページが変えたとき）
    pub fn select(&mut self, anchor: usize, cursor: usize) {
        self.move_to(anchor, false);
        self.move_to(cursor, true);
        self.shown_at = self.now;
    }

    pub fn version(&self) -> u32 {
        self.version
    }

    fn keep(&mut self) {
        self.before = Some(Before { text: self.text.clone(), range: (self.anchor, self.cursor), compose: self.compose.clone(), undo: self.undo.clone(), redo: self.redo.clone() });
    }

    // 最後の編集をなかったことにする
    pub fn revert(&mut self) {
        let Some(before) = self.before.take() else { return };
        self.text = before.text;
        (self.anchor, self.cursor) = before.range;
        (self.undo, self.redo) = (before.undo, before.redo);
        // 未確定の文字列が残るなら、確定したことにする
        self.compose = before.compose;
        self.commit();
        self.version += 1;
    }

    pub fn action(&self) -> &(&'static str, Option<String>) {
        &self.action
    }

    pub fn wheeled(&self) -> bool {
        (self.wheel, self.pixels) != (0, 0)
    }

    // 頼まれたスクロール（目盛り, 画素）
    pub fn take_wheel(&mut self) -> (i32, i32) {
        (core::mem::take(&mut self.wheel), core::mem::take(&mut self.pixels))
    }

    pub fn scroll_pixels(&mut self, by: i32) {
        self.pixels += by;
    }

    fn clean(&self, text: &str) -> String {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        if self.multiline { text } else { text.replace('\n', "") }
    }

    fn move_to(&mut self, at: usize, extend: bool) {
        self.commit();
        let mut at = at.min(self.text.len());
        while !self.text.is_char_boundary(at) {
            at -= 1;
        }
        self.cursor = at;
        if !extend {
            self.anchor = at;
        }
    }

    fn replace(&mut self, range: Range<usize>, with: &str, typing: bool) {
        if range.is_empty() && with.is_empty() {
            return;
        }
        let removed: String = self.text[range.clone()].into();
        let typing = typing && with != "\n";
        match self.undo.last_mut().filter(|last| typing && last.typing && removed.is_empty() && last.at + last.inserted.len() == range.start) {
            Some(last) => Rc::make_mut(last).inserted.push_str(with),
            None => {
                self.undo.push(Rc::new(Change { at: range.start, removed, inserted: with.into(), range: (self.anchor, self.cursor), typing }));
                if self.undo.len() > UNDO {
                    self.undo.remove(0);
                }
            }
        }
        self.redo.clear();
        self.text.replace_range(range.clone(), with);
        self.cursor = range.start + with.len();
        self.anchor = self.cursor;
        self.version += 1;
    }

    fn insert(&mut self, text: &str, typing: bool) {
        self.commit();
        let mut text = self.clean(text);
        if let Some(limit) = self.limit {
            let units = |s: &str| s.encode_utf16().count();
            let mut room = limit.saturating_sub(units(&self.text) - units(&self.text[self.selected()]));
            let fits = text.chars().take_while(|c| room.checked_sub(c.len_utf16()).inspect(|&rest| room = rest).is_some()).map(char::len_utf8).sum();
            text.truncate(fits);
        }
        self.replace(self.selected(), &text, typing);
    }

    fn undo(&mut self) {
        self.commit();
        let Some(change) = self.undo.pop() else { return };
        self.action = ("historyUndo", None);
        self.text.replace_range(change.at..change.at + change.inserted.len(), &change.removed);
        (self.anchor, self.cursor) = change.range;
        self.redo.push(change);
        self.version += 1;
    }

    fn redo(&mut self) {
        self.commit();
        let Some(change) = self.redo.pop() else { return };
        self.action = ("historyRedo", None);
        self.text.replace_range(change.at..change.at + change.removed.len(), &change.inserted);
        self.cursor = change.at + change.inserted.len();
        self.anchor = self.cursor;
        self.undo.push(change);
        self.version += 1;
    }

    // 未確定の文字列を置き換える
    fn compose(&mut self, text: &str, segment: Option<Range<usize>>) {
        let text = self.clean(text);
        self.action = ("insertCompositionText", Some(text.clone()));
        if self.compose.is_empty() {
            if text.is_empty() {
                return;
            }
            self.replace(self.selected(), "", false);
            self.compose = self.cursor..self.cursor;
        }
        let start = self.compose.start;
        self.text.replace_range(self.compose.clone(), &text);
        self.compose = start..start + text.len();
        (self.cursor, self.anchor) = (self.compose.end, self.compose.end);
        self.segment = segment.map(|s| start + s.start..start + s.end).filter(|s| self.text.get(s.clone()).is_some());
        self.version += 1;
    }

    // 未確定の文字列を確定する
    fn commit(&mut self) {
        if !self.compose.is_empty() {
            let at = self.compose.start;
            self.undo.push(Rc::new(Change { at, removed: String::new(), inserted: self.text[self.compose.clone()].into(), range: (at, at), typing: false }));
            self.redo.clear();
        }
        (self.compose, self.segment) = (0..0, None);
    }

    fn step(&self, back: bool, word: bool) -> usize {
        let (before, after) = self.text.split_at(self.cursor);
        match (back, word) {
            (true, false) => before.char_indices().next_back().map_or(0, |(i, _)| i),
            (false, false) => after.chars().next().map_or(self.cursor, |c| self.cursor + c.len_utf8()),
            (true, true) => {
                let before = before.trim_end_matches(char::is_whitespace);
                let Some(last) = before.chars().next_back() else { return 0 };
                before.trim_end_matches(|c| class(c) == class(last)).len()
            }
            (false, true) => {
                let Some(first) = after.chars().next() else { return self.cursor };
                let rest = after.trim_start_matches(|c| class(c) == class(first) && !char::is_whitespace(c));
                self.text.len() - rest.trim_start_matches(char::is_whitespace).len()
            }
        }
    }

    fn word_at(&self, at: usize) -> Range<usize> {
        let (before, after) = self.text.split_at(at);
        let Some(c) = after.chars().next().or(before.chars().next_back()) else { return 0..0 };
        let start = before.trim_end_matches(|other| class(other) == class(c)).len();
        start..self.text.len() - after.trim_start_matches(|other| class(other) == class(c)).len()
    }

    // カーソルのある画面の行の番号
    fn row(&self) -> usize {
        self.place.lines.iter().rposition(|line| line.start <= self.cursor).unwrap_or(0)
    }

    fn vertical(&mut self, by: isize, extend: bool) {
        let row = self.row() as isize + by;
        let x = self.column.unwrap_or_else(|| self.place.caret(&self.text, self.cursor).map_or(0, |c| c.0));
        let to = if row < 0 {
            0
        } else {
            self.place.lines.get(row as usize).map_or(self.text.len(), |line| self.place.index_on(&self.text, line, x))
        };
        self.move_to(to, extend);
        self.column = Some(x);
    }

    fn key(&mut self, key: Key, mods: Mods) -> bool {
        let column = self.column.take();
        match key {
            Key::Char(c) if mods.ctrl && !mods.alt => match c.to_ascii_lowercase() {
                'a' => (self.anchor, self.cursor) = (0, self.text.len()),
                'z' if !self.read_only && mods.shift => self.redo(),
                'z' if !self.read_only => self.undo(),
                'y' if !self.read_only => self.redo(),
                _ => return false,
            },
            Key::Char(c) if !mods.alt => {
                if !self.read_only {
                    let text = String::from(c);
                    self.insert(&text, true);
                    self.action = ("insertText", Some(text));
                }
            }
            Key::Enter if self.multiline => {
                if !self.read_only {
                    self.action = ("insertLineBreak", None);
                    self.insert("\n", true);
                }
            }
            Key::Backspace | Key::Delete if !self.read_only => {
                let to = self.step(key == Key::Backspace, mods.ctrl);
                self.commit();
                self.action = (if key == Key::Backspace { "deleteContentBackward" } else { "deleteContentForward" }, None);
                let range = if self.anchor != self.cursor { self.selected() } else { to.min(self.cursor)..to.max(self.cursor) };
                self.replace(range, "", false);
            }
            Key::Left | Key::Right => {
                let selected = self.selected();
                let to = if mods.shift || selected.is_empty() {
                    self.step(key == Key::Left, mods.ctrl)
                } else if key == Key::Left {
                    selected.start
                } else {
                    selected.end
                };
                self.move_to(to, mods.shift);
            }
            Key::Up | Key::Down if self.multiline => {
                self.column = column;
                self.vertical(if key == Key::Up { -1 } else { 1 }, mods.shift);
            }
            Key::PageUp | Key::PageDown if self.multiline => {
                self.column = column;
                let rows = self.place.lines.first().map_or(1, |line| (self.place.inner[3] / line.h.max(1)).max(1)) as isize;
                self.vertical(if key == Key::PageUp { -rows } else { rows }, mods.shift);
            }
            Key::Home | Key::End => {
                let line = self.place.lines.get(self.row()).filter(|_| self.multiline && !mods.ctrl);
                let to = match (key, line) {
                    (Key::Home, Some(line)) => line.start,
                    (Key::Home, None) => 0,
                    (_, Some(line)) => line.end,
                    (_, None) => self.text.len(),
                };
                self.move_to(to, mods.shift);
            }
            _ => return false,
        }
        true
    }

    fn caret_shown(&self) -> bool {
        self.focus && (self.now.wrapping_sub(self.shown_at) / BLINK).is_multiple_of(2)
    }

    fn state(&self) -> (u32, usize, usize, bool, bool) {
        (self.version, self.cursor, self.anchor, self.focus, self.caret_shown())
    }

    fn finish(&mut self, before: (u32, usize, usize, bool, bool), used: bool) -> Reply {
        if (before.0, before.1, before.2) != (self.version, self.cursor, self.anchor) {
            self.shown_at = self.now;
        }
        Reply { redraw: before != self.state(), used, message: (before.0 != self.version).then_some(Message::Change) }
    }
}

impl Widget for PageField {
    fn size(&self, _fonts: &font::Fonts, _look: Look) -> Size {
        Size { w: 0, h: 0 }
    }

    fn paint(&self, canvas: &mut Canvas, rect: Rect) {
        if !self.focus {
            return;
        }
        let [x, y, w, h] = self.place.inner;
        let one = canvas.look.line().max(1);
        // カーソルは、右端の字の後ろでも見えるように 1 本分はみ出してよい
        let clip = canvas.clip(Rect::new(rect.x + x, rect.y + y, w + one, h));
        if !self.compose.is_empty() {
            let mut under = |range: &Range<usize>, thick: i32| {
                for line in self.place.lines.iter().filter(|line| line.start < range.end && line.end > range.start) {
                    let at = |i: usize| {
                        let n = self.text.get(line.start..i.clamp(line.start, line.end)).map_or(0, |s| s.chars().count());
                        line.stops.get(n).or(line.stops.last()).copied().unwrap_or(0)
                    };
                    let (a, b) = (at(range.start), at(range.end));
                    canvas.fill(Rect::new(rect.x + a, rect.y + line.y + line.h - thick, b - a, thick), self.place.color);
                }
            };
            under(&self.compose, one);
            if let Some(segment) = &self.segment {
                under(segment, 2 * one);
            }
        }
        if self.caret_shown()
            && let Some((cx, cy, ch)) = self.place.caret(&self.text, self.cursor)
        {
            canvas.fill(Rect::new(rect.x + cx, rect.y + cy, one, ch), self.place.color);
        }
        canvas.set_clip(clip);
    }

    fn event(&mut self, _fonts: &font::Fonts, _look: Look, rect: Rect, event: Event) -> Reply {
        if self.disabled {
            return Reply::NONE;
        }
        let before = self.state();
        let mut used = false;
        let index = |field: &PageField, at: Point| field.place.index_at(&field.text, at.x - rect.x, at.y - rect.y);
        match event {
            Event::Move(at) if self.drag => {
                let to = index(self, at);
                self.move_to(to, true);
            }
            Event::Down(at, button, mods) => {
                let to = index(self, at);
                self.column = None;
                if button == Mouse::Left {
                    self.drag = true;
                    self.move_to(to, mods.shift);
                    self.shown_at = self.now;
                } else {
                    if !self.selected().contains(&to) {
                        self.move_to(to, false);
                    }
                    return Reply { message: Some(Message::Menu(at)), ..self.finish(before, true) };
                }
            }
            Event::Up(_, Mouse::Left) => self.drag = false,
            Event::Double(at) => {
                let word = self.word_at(index(self, at));
                self.commit();
                (self.anchor, self.cursor) = (word.start, word.end);
            }
            Event::Wheel(_, notches) if self.multiline => self.wheel += notches,
            Event::Focus => {
                self.focus = true;
                self.shown_at = self.now;
            }
            Event::Blur => {
                (self.focus, self.drag) = (false, false);
                self.commit();
            }
            Event::Tick(now) => self.now = now,
            Event::Key(Key::Enter, _) if !self.multiline => {
                self.commit();
                return Reply { message: Some(Message::Submit), ..self.finish(before, true) };
            }
            Event::Key(key, mods) => {
                self.keep();
                used = self.key(key, mods);
                if used {
                    self.shown_at = self.now;
                }
            }
            _ => {}
        }
        self.finish(before, used)
    }

    fn disabled(&self) -> bool {
        self.disabled
    }

    fn selection(&self) -> Option<&str> {
        if self.secret { Some("") } else { self.text.get(self.selected()) }
    }

    fn composing(&self) -> bool {
        !self.compose.is_empty()
    }

    fn edit(&mut self, _fonts: &font::Fonts, _look: Look, _rect: Rect, edit: Edit) -> Reply {
        if self.disabled {
            return Reply::NONE;
        }
        let before = self.state();
        self.keep();
        match edit {
            Edit::SelectAll => {
                self.commit();
                (self.anchor, self.cursor) = (0, self.text.len());
            }
            Edit::Copy | Edit::Paste => {}
            _ if self.read_only => {}
            Edit::Cut => {
                self.action = ("deleteByCut", None);
                self.insert("", false);
            }
            Edit::Insert(text) => {
                self.action = if text.is_empty() { ("deleteContentBackward", None) } else { ("insertText", Some(text.into())) };
                self.insert(text, false);
            }
            Edit::Undo => self.undo(),
            Edit::Redo => self.redo(),
            Edit::Compose(text, segment) => self.compose(text, segment),
        }
        self.shown_at = self.now;
        self.finish(before, true)
    }
}
