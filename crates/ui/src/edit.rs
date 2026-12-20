//! 入力欄の中身。文字列と、カーソル・選択・取り消し・未確定の文字列（日本語入力の途中）
use alloc::string::String;
use alloc::vec::Vec;
use core::ops::Range;

use font::{Fonts, UNIT};

use crate::{Canvas, Key, Look, Mods, Rect, skin};

const UNDO: usize = 500; // 取り消せる回数

// 取り消せる1回の書き換え。at から removed を消して inserted を入れた
struct Change {
    at: usize,
    removed: String,
    inserted: String,
    cursor: usize, // 書き換える前のカーソルと選択の起点
    anchor: usize,
    typing: bool, // 続けて打った字は、ここに足していく
}

pub(crate) struct Editor {
    text: String,
    pub cursor: usize,             // バイト位置
    pub anchor: usize,             // 選択の起点。選んでいなければ cursor と同じ
    compose: usize,                // 未確定の文字列の長さ。カーソルの手前にある
    segment: Option<Range<usize>>, // その中で変換している文節
    undo: Vec<Change>,
    redo: Vec<Change>,
    multiline: bool,
    pub version: u32, // 文字列が変わるたびに増える
}

impl Editor {
    pub fn new(multiline: bool) -> Editor {
        Editor {
            text: String::new(),
            cursor: 0,
            anchor: 0,
            compose: 0,
            segment: None,
            undo: Vec::new(),
            redo: Vec::new(),
            multiline,
            version: 0,
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// 中身を入れ替える。取り消しの履歴は消え、カーソルは末尾へ行く
    pub fn set_text(&mut self, text: &str) {
        self.text = self.clean(text);
        (self.cursor, self.anchor) = (self.text.len(), self.text.len());
        (self.compose, self.segment) = (0, None);
        self.undo.clear();
        self.redo.clear();
        self.version += 1;
    }

    pub fn selection(&self) -> Range<usize> {
        self.cursor.min(self.anchor)..self.cursor.max(self.anchor)
    }

    pub fn selected(&self) -> &str {
        &self.text[self.selection()]
    }

    pub fn composing(&self) -> bool {
        self.compose > 0
    }

    /// 未確定の文字列の範囲と、その中で変換している文節の範囲
    pub fn composition(&self) -> Option<(Range<usize>, Option<Range<usize>>)> {
        let start = self.cursor - self.compose;
        let segment = self.segment.clone().map(|segment| start + segment.start..start + segment.end);
        (self.compose > 0).then_some((start..self.cursor, segment))
    }

    // 入れてよい字だけにする。1行なら改行とタブは空白に、複数行なら改行は \n にそろえる
    fn clean(&self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            let c = match c {
                '\r' => {
                    chars.next_if_eq(&'\n');
                    '\n'
                }
                c => c,
            };
            match c {
                '\n' | '\t' if !self.multiline => out.push(' '),
                '\n' | '\t' => out.push(c),
                c if c.is_control() => {}
                c => out.push(c),
            }
        }
        out
    }

    // at 以下で、いちばん近い字の境目
    fn floor(&self, at: usize) -> usize {
        let mut at = at.min(self.text.len());
        while !self.text.is_char_boundary(at) {
            at -= 1;
        }
        at
    }

    /// カーソルを動かす。extend なら選択を伸ばす
    pub fn move_to(&mut self, at: usize, extend: bool) {
        self.commit();
        self.cursor = self.floor(at);
        if !extend {
            self.anchor = self.cursor;
        }
    }

    pub fn select(&mut self, range: Range<usize>) {
        self.commit();
        (self.anchor, self.cursor) = (self.floor(range.start), self.floor(range.end));
    }

    pub fn select_all(&mut self) {
        self.select(0..self.text.len());
    }

    // range を with に置き換えて、取り消せるように覚える
    fn replace(&mut self, range: Range<usize>, with: &str, typing: bool) -> bool {
        if range.is_empty() && with.is_empty() {
            return false;
        }
        let removed: String = self.text[range.clone()].into();
        // 続けて打った字は、1回の取り消しにまとめる。改行はまとめない
        let typing = typing && with != "\n";
        let last = self
            .undo
            .last_mut()
            .filter(|last| typing && last.typing && removed.is_empty() && last.at + last.inserted.len() == range.start);
        match last {
            Some(last) => last.inserted.push_str(with),
            None => {
                let (cursor, anchor) = (self.cursor, self.anchor);
                self.undo.push(Change { at: range.start, removed, inserted: with.into(), cursor, anchor, typing });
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
        true
    }

    /// 選んでいる所を text に置き換える（選んでいなければカーソルの所に入れる）。変わったら true
    pub fn insert(&mut self, text: &str, typing: bool) -> bool {
        self.commit();
        let text = self.clean(text);
        self.replace(self.selection(), &text, typing)
    }

    /// 選んでいる所を消す。選んでいなければ、カーソルから to までを消す
    pub fn delete(&mut self, to: usize) -> bool {
        self.commit();
        let selection = self.selection();
        let range = if selection.is_empty() { self.cursor.min(to)..self.cursor.max(to) } else { selection };
        self.replace(range, "", false)
    }

    pub fn undo(&mut self) -> bool {
        self.commit();
        let Some(change) = self.undo.pop() else { return false };
        self.text.replace_range(change.at..change.at + change.inserted.len(), &change.removed);
        (self.cursor, self.anchor) = (change.cursor, change.anchor);
        self.redo.push(change);
        self.version += 1;
        true
    }

    pub fn redo(&mut self) -> bool {
        self.commit();
        let Some(change) = self.redo.pop() else { return false };
        self.text.replace_range(change.at..change.at + change.removed.len(), &change.inserted);
        self.cursor = change.at + change.inserted.len();
        self.anchor = self.cursor;
        self.undo.push(change);
        self.version += 1;
        true
    }

    /// 未確定の文字列を text に置き換える。空なら消す
    pub fn compose(&mut self, text: &str, segment: Option<Range<usize>>) -> bool {
        let text = self.clean(text);
        if self.compose == 0 {
            if text.is_empty() {
                return false;
            }
            // 選んでいた字は、打ち始めたときに消える
            self.replace(self.selection(), "", false);
        }
        let start = self.cursor - self.compose;
        self.text.replace_range(start..self.cursor, &text);
        self.compose = text.len();
        self.cursor = start + text.len();
        self.anchor = self.cursor;
        self.segment = segment.filter(|segment| {
            segment.start <= segment.end && text.is_char_boundary(segment.start) && text.is_char_boundary(segment.end)
        });
        self.version += 1;
        true
    }

    /// 未確定の文字列を、そのまま確定する
    pub fn commit(&mut self) {
        if self.compose == 0 {
            return;
        }
        let at = self.cursor - self.compose;
        let inserted = self.text[at..self.cursor].into();
        self.undo.push(Change { at, removed: String::new(), inserted, cursor: at, anchor: at, typing: false });
        self.redo.clear();
        (self.compose, self.segment) = (0, None);
    }

    pub fn prev(&self, at: usize) -> usize {
        self.text[..at].char_indices().next_back().map_or(0, |(index, _)| index)
    }

    pub fn next(&self, at: usize) -> usize {
        self.text[at..].chars().next().map_or(at, |c| at + c.len_utf8())
    }

    /// 前の語の先頭
    pub fn word_left(&self, at: usize) -> usize {
        let before = self.text[..at].trim_end_matches(char::is_whitespace);
        let Some(last) = before.chars().next_back() else { return 0 };
        before.trim_end_matches(|c| kind(c) == kind(last)).len()
    }

    /// 次の語の先頭
    pub fn word_right(&self, at: usize) -> usize {
        let after = &self.text[at..];
        let Some(first) = after.chars().next() else { return at };
        let rest = after.trim_start_matches(|c| kind(c) == kind(first) && !c.is_whitespace());
        self.text.len() - rest.trim_start_matches(char::is_whitespace).len()
    }

    /// at にある語
    pub fn word_at(&self, at: usize) -> Range<usize> {
        let (before, after) = self.text.split_at(self.floor(at));
        let Some(c) = after.chars().next().or(before.chars().next_back()) else { return 0..0 };
        let start = before.trim_end_matches(|other| kind(other) == kind(c)).len();
        start..self.text.len() - after.trim_start_matches(|other| kind(other) == kind(c)).len()
    }

    /// 1行でも複数行でも同じ働きのキー。扱ったら true
    pub fn key(&mut self, key: Key, mods: Mods, read_only: bool) -> bool {
        match key {
            Key::Char(c) if mods.ctrl && !mods.alt => match c.to_ascii_lowercase() {
                'a' => self.select_all(),
                'z' if !read_only && mods.shift => _ = self.redo(),
                'z' if !read_only => _ = self.undo(),
                'y' if !read_only => _ = self.redo(),
                _ => return false,
            },
            Key::Char(c) if !mods.alt => {
                if !read_only {
                    self.insert(c.encode_utf8(&mut [0; 4]), true);
                }
            }
            Key::Backspace | Key::Delete => {
                let to = match (key, mods.ctrl) {
                    (Key::Backspace, true) => self.word_left(self.cursor),
                    (Key::Backspace, false) => self.prev(self.cursor),
                    (_, true) => self.word_right(self.cursor),
                    (_, false) => self.next(self.cursor),
                };
                if !read_only {
                    self.delete(to);
                }
            }
            Key::Left | Key::Right => {
                let selection = self.selection();
                let to = match (key, mods.shift || selection.is_empty(), mods.ctrl) {
                    // 選んでいるときは、まず選択の端へ行く
                    (Key::Left, false, _) => selection.start,
                    (_, false, _) => selection.end,
                    (Key::Left, _, true) => self.word_left(self.cursor),
                    (Key::Left, _, false) => self.prev(self.cursor),
                    (_, _, true) => self.word_right(self.cursor),
                    (_, _, false) => self.next(self.cursor),
                };
                self.move_to(to, mods.shift);
            }
            _ => return false,
        }
        true
    }
}

// Ctrl+←→ やダブルクリックで、ひとかたまりに扱う字の種類
fn kind(c: char) -> u8 {
    match c {
        c if c.is_whitespace() => 0,
        '_' => 1,
        c if c.is_ascii_alphanumeric() => 1,
        c if c.is_ascii() => 2,
        'ぁ'..='ゖ' | 'ゝ' | 'ゞ' => 3,
        'ァ'..='ヺ' | 'ー' | 'ヽ' | 'ヾ' | 'ｦ'..='ﾟ' => 4,
        '、'..='〟' | '！'..='／' | '：'..='＠' | '［'..='｀' | '｛'..='･' => 5,
        _ => 6,
    }
}

/// 字の幅（1/64 px）。タブは空白4つ分
pub(crate) fn advance(fonts: &Fonts, look: Look, c: char) -> i32 {
    if c == '\t' { 4 * fonts.advance(look.font, ' ') } else { fonts.advance(look.font, c) }
}

/// text の幅（1/64 px）
pub(crate) fn width(fonts: &Fonts, look: Look, text: &str) -> i32 {
    text.chars().map(|c| advance(fonts, look, c)).sum()
}

/// text の先頭から index までの幅（px）
pub(crate) fn offset(fonts: &Fonts, look: Look, text: &str, index: usize) -> i32 {
    (width(fonts, look, &text[..index]) + UNIT / 2) / UNIT
}

/// text の先頭から x（px）の所に、いちばん近い字の境目
pub(crate) fn index_at(fonts: &Fonts, look: Look, text: &str, x: i32) -> usize {
    let mut left = 0;
    for (index, c) in text.char_indices() {
        let advance = advance(fonts, look, c);
        if left + advance / 2 > x.saturating_mul(UNIT) {
            return index;
        }
        left += advance;
    }
    text.len()
}

/// 描く1行。range の字を、x から右へ band の高さの中に置く
pub(crate) struct Line {
    pub range: Range<usize>,
    pub newline: bool, // 改行で終わっている（選択が改行に及ぶとき、行末を少し塗る）
    pub x: i32,
    pub band: Rect,
}

/// 1行ぶんの字を描く。focus なら選択も、caret ならカーソルも描く
pub(crate) fn paint_line(canvas: &mut Canvas, edit: &Editor, line: Line, ink: u32, focus: bool, caret: bool) {
    let look = canvas.look;
    let Line { range: row, newline, x, band } = line;
    let text = &edit.text()[row.clone()];
    let at = |canvas: &Canvas, index: usize| {
        x + offset(canvas.fonts, look, text, index.clamp(row.start, row.end) - row.start)
    };
    canvas.run(x, band, ink, text);
    let selection = edit.selection();
    let starts_here = selection.start < row.end || newline && selection.start == row.end;
    if focus && !selection.is_empty() && starts_here && selection.end > row.start {
        let tail = if newline && selection.end > row.end { look.px(4) } else { 0 };
        let from = at(canvas, selection.start);
        let mark = Rect { x: from, w: at(canvas, selection.end) + tail - from, ..band };
        let clip = canvas.clip(mark);
        canvas.fill(mark, skin::SELECT);
        canvas.run(x, band, skin::SELECT_INK, text);
        canvas.set_clip(clip);
    }
    let under = |canvas: &mut Canvas, range: Range<usize>, thick: i32| {
        if range.start < row.end && range.end > row.start {
            let from = at(canvas, range.start);
            let y = band.y + band.h / 2 + look.px(8) - thick;
            canvas.fill(Rect { x: from, y, w: at(canvas, range.end) - from, h: thick }, ink);
        }
    };
    if let Some((composition, segment)) = edit.composition() {
        under(canvas, composition, look.line());
        if let Some(segment) = segment {
            under(canvas, segment, 2 * look.line());
        }
    }
    if caret {
        let height = look.px(14).min(band.h);
        canvas.fill(
            Rect { x: at(canvas, edit.cursor), y: band.y + (band.h - height) / 2, w: look.line(), h: height },
            ink,
        );
    }
}
