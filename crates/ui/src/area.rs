use alloc::rc::Rc;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::ops::Range;

use font::{Fonts, UNIT};

use crate::edit::{self, Editor, Line};
use crate::field::{BLINK, apply};
use crate::{Canvas, Edit, Event, Key, Look, Message, Mods, Mouse, Point, Rect, Reply, Scrollbar, Size, Widget, skin};

// 字の入る範囲とスクロールバーの場所
struct Frame {
    text: Rect,
    bar: Rect,
    row: i32, // 1行の高さ
}

// 折り返した各行の先頭と、それを作ったときの（字の版, 幅, 倍率）
type Lines = ((u32, i32, i32), Rc<Vec<usize>>);
type State = (u32, usize, usize, i32, bool, bool, bool);

/// 複数行の入力欄。幅に合わせて折り返す
pub struct TextArea {
    pub disabled: bool,
    pub read_only: bool,
    edit: Editor,
    bar: Scrollbar, // 行を単位に送る
    // 折り返した各行の先頭。字・幅・倍率が変わったら作り直す
    lines: RefCell<Lines>,
    hover: bool,
    focus: bool,
    drag: bool,
    pressed_bar: bool,
    over_bar: bool,
    at_end: bool,        // カーソルは折り返した行の末尾にある（次の行の先頭と同じ位置なので、区別する）
    column: Option<i32>, // ↑↓ で動いている間、保つ横の位置
    pointer: Point,
    now: u32,
    shown_at: u32,
}

impl TextArea {
    pub fn new(text: &str) -> TextArea {
        let mut edit = Editor::new(true);
        edit.set_text(text);
        edit.move_to(0, false);
        TextArea {
            disabled: false,
            read_only: false,
            edit,
            bar: Scrollbar::new(),
            lines: RefCell::new(((0, 0, 0), Rc::new(Vec::new()))),
            hover: false,
            focus: false,
            drag: false,
            pressed_bar: false,
            over_bar: false,
            at_end: false,
            column: None,
            pointer: Point::default(),
            now: 0,
            shown_at: 0,
        }
    }

    pub fn text(&self) -> &str {
        self.edit.text()
    }

    /// 中身を入れ替える。取り消しの履歴は消え、カーソルは先頭へ行く
    pub fn set_text(&mut self, text: &str) {
        self.edit.set_text(text);
        self.edit.move_to(0, false);
        self.bar.scroll_to(0);
    }

    /// (選択の起点, カーソル)。バイト位置。選んでいなければ同じ
    pub fn caret_range(&self) -> (usize, usize) {
        (self.edit.anchor, self.edit.cursor)
    }

    /// 先頭に見えている行
    pub fn top(&self) -> usize {
        self.bar.top() as usize
    }

    fn frame(&self, look: Look, rect: Rect) -> Frame {
        let line = look.line();
        let bar = Rect::new(rect.right() - look.px(16), rect.y, look.px(16), rect.h); // 外側の線は枠に重ねる
        let x = rect.x + line + look.px(6);
        let text = Rect {
            x,
            y: rect.y + line + look.px(3),
            w: (bar.x - look.px(6) - x).max(0),
            h: (rect.h - 2 * (line + look.px(3))).max(0),
        };
        Frame { text, bar, row: look.px(16).max(1) }
    }

    // 折り返した各行の先頭
    fn lines(&self, fonts: &Fonts, look: Look, width: i32) -> Rc<Vec<usize>> {
        let key = (self.edit.version, width, look.scale);
        let mut lines = self.lines.borrow_mut();
        if lines.0 != key || lines.1.is_empty() {
            *lines = (key, Rc::new(wrap(fonts, look, self.edit.text(), width)));
        }
        lines.1.clone()
    }

    // 行 index の字の範囲と、改行で終わっているか
    fn row(&self, lines: &[usize], index: usize) -> (Range<usize>, bool) {
        match lines.get(index + 1) {
            Some(&next) => {
                let newline = self.edit.text().as_bytes()[next - 1] == b'\n';
                (lines[index]..next - newline as usize, newline)
            }
            None => (lines[index]..self.edit.text().len(), false),
        }
    }

    // カーソルのある行
    fn caret_row(&self, lines: &[usize]) -> usize {
        let at = self.edit.cursor;
        let row = lines.partition_point(|&start| start <= at) - 1;
        let wrapped = row > 0 && lines[row] == at && self.edit.text().as_bytes()[at - 1] != b'\n';
        row - (self.at_end && wrapped) as usize
    }

    // at にいちばん近い字の位置。押したまま外へ出たら、1行だけ先へ進む
    fn index_at(&mut self, fonts: &Fonts, look: Look, frame: &Frame, lines: &[usize], at: Point) -> usize {
        let (top, last) = (self.bar.top(), lines.len() as i32 - 1);
        let over = top + (at.y - frame.text.y).div_euclid(frame.row);
        let row = over.clamp(top - 1, top + self.bar.page.max(1)).clamp(0, last) as usize;
        let (range, newline) = self.row(lines, row);
        let index = range.start + edit::index_at(fonts, look, &self.edit.text()[range.clone()], at.x - frame.text.x);
        self.at_end = index == range.end && index > range.start && !newline && (row as i32) < last;
        index
    }

    // 行数とスクロールバーをそろえ、カーソルが見えるように送る
    fn reveal(&mut self, lines: &[usize], frame: &Frame, follow: bool) {
        self.bar.total = lines.len() as i32;
        self.bar.page = (frame.text.h / frame.row).max(1);
        let row = self.caret_row(lines) as i32;
        if follow && row < self.bar.top() {
            self.bar.scroll_to(row);
        } else if follow && row >= self.bar.top() + self.bar.page {
            self.bar.scroll_to(row - self.bar.page + 1);
        } else {
            self.bar.scroll_to(self.bar.top());
        }
    }

    fn caret(&self) -> bool {
        self.focus && (self.now.wrapping_sub(self.shown_at) / BLINK).is_multiple_of(2)
    }

    fn state(&self) -> State {
        (self.edit.version, self.edit.cursor, self.edit.anchor, self.bar.top(), self.hover, self.focus, self.caret())
    }

    fn finish(&mut self, fonts: &Fonts, look: Look, frame: &Frame, before: State, used: bool) -> Reply {
        let moved = (before.0, before.1, before.2) != (self.edit.version, self.edit.cursor, self.edit.anchor);
        if moved {
            self.shown_at = self.now;
        }
        let lines = self.lines(fonts, look, frame.text.w);
        self.reveal(&lines, frame, moved);
        let message = (before.0 != self.edit.version).then_some(Message::Change);
        Reply { redraw: before != self.state(), used, message }
    }

    fn key(&mut self, fonts: &Fonts, look: Look, frame: &Frame, key: Key, mods: Mods) -> bool {
        let lines = self.lines(fonts, look, frame.text.w);
        let row = self.caret_row(&lines);
        let (range, newline) = self.row(&lines, row);
        let (column, at_end) = (self.column.take(), core::mem::take(&mut self.at_end));
        match key {
            Key::Up | Key::Down | Key::PageUp | Key::PageDown => {
                let page = (self.bar.page - 1).max(1) as isize;
                let step = [-1, 1, -page, page]
                    [[Key::Up, Key::Down, Key::PageUp, Key::PageDown].iter().position(|&k| k == key).unwrap()];
                let text = self.edit.text();
                let x = column
                    .unwrap_or_else(|| edit::offset(fonts, look, &text[range.clone()], self.edit.cursor - range.start));
                let target = row as isize + step;
                let to = if target < 0 {
                    0
                } else if target >= lines.len() as isize {
                    text.len()
                } else {
                    let (range, newline) = self.row(&lines, target as usize);
                    let index = range.start + edit::index_at(fonts, look, &text[range.clone()], x);
                    self.at_end =
                        index == range.end && index > range.start && !newline && target as usize + 1 < lines.len();
                    index
                };
                self.edit.move_to(to, mods.shift);
                self.column = Some(x);
            }
            Key::Home | Key::End => {
                let to = match (key, mods.ctrl) {
                    (Key::Home, false) => range.start,
                    (Key::Home, true) => 0,
                    (_, false) => range.end,
                    (_, true) => usize::MAX,
                };
                self.at_end =
                    key == Key::End && !mods.ctrl && !newline && row + 1 < lines.len() && range.end > range.start;
                self.edit.move_to(to, mods.shift);
            }
            Key::Enter if !mods.ctrl && !mods.alt => {
                if !self.read_only {
                    self.edit.insert("\n", true);
                }
            }
            key => {
                let used = self.edit.key(key, mods, self.read_only);
                // 動かなかったキーでは、行末にいることを忘れない
                self.at_end = at_end && !used;
                return used;
            }
        }
        true
    }
}

// 幅 width（px）に収まるように折り返して、各行の先頭を返す。
// 空白の後ろと、全角の字の前後で折り返す。それでも収まらない語は、字の間で折り返す
fn wrap(fonts: &Fonts, look: Look, text: &str, width: i32) -> Vec<usize> {
    let max = width.saturating_mul(UNIT);
    let mut lines = vec![0];
    let (mut x, mut start) = (0, 0);
    let mut fold: Option<(usize, i32)> = None; // 折り返せる所と、そこまでの幅
    let mut before = None;
    for (index, c) in text.char_indices() {
        if c == '\n' {
            lines.push(index + 1);
            (x, start, fold, before) = (0, index + 1, None, None);
            continue;
        }
        if let Some(before) = before
            && c != ' '
            && (before == ' ' || before == '\t' || !c.is_ascii() || !char::is_ascii(&before))
        {
            fold = Some((index, x));
        }
        let advance = edit::advance(fonts, look, c);
        // 行末の空白は、はみ出たままにする
        if x + advance > max && index > start && c != ' ' {
            let (at, width) = fold.take().unwrap_or((index, x));
            lines.push(at);
            (x, start) = (x - width, at);
        }
        x += advance;
        before = Some(c);
    }
    lines
}

impl Widget for TextArea {
    fn size(&self, _fonts: &Fonts, look: Look) -> Size {
        Size { w: look.px(240), h: look.px(104) }
    }

    fn paint(&self, canvas: &mut Canvas, rect: Rect) {
        let look = canvas.look;
        let (line, radius) = (look.line(), look.px(3));
        let frame = self.frame(look, rect);
        let lines = self.lines(canvas.fonts, look, frame.text.w);
        let mut bar = self.bar.clone();
        (bar.total, bar.page) = (lines.len() as i32, (frame.text.h / frame.row).max(1));
        let (edge, face, ink) = match (self.disabled, self.hover) {
            (true, _) => (skin::BUTTON_OFF_LINE, skin::BUTTON_OFF, skin::OFF_INK),
            (false, true) => (skin::FIELD_HOT_LINE, skin::CONTENT, skin::INK),
            (false, false) => (skin::LINE, skin::CONTENT, skin::INK),
        };
        canvas.frame(rect, radius, line, edge, face, if self.disabled { face } else { skin::FIELD_TOP });
        let caret_row = self.caret_row(&lines);
        canvas.keep_corners(rect, radius, |canvas| {
            // 字は上下の余白にも描く（送っている途中の行が、枠の内側いっぱいまで見える）
            let inner = rect.inset(line);
            let clip = canvas.clip(Rect { x: frame.text.x, w: frame.text.w + look.px(5), ..inner });
            let top = bar.top() as usize;
            for index in top..lines.len() {
                let band = Rect { y: frame.text.y + (index - top) as i32 * frame.row, h: frame.row, ..frame.text };
                if band.y >= inner.bottom() {
                    break;
                }
                let (range, newline) = self.row(&lines, index);
                let row = Line { range, newline, x: frame.text.x, band };
                edit::paint_line(canvas, &self.edit, row, ink, self.focus, self.caret() && index == caret_row);
            }
            canvas.set_clip(clip);
            bar.paint(canvas, frame.bar);
        });
        // スクロールバーの外側の線は、枠の線に隠れる
        let across = Rect { x: frame.bar.x, w: frame.bar.w - radius, h: line, ..rect };
        canvas.fill(across, edge);
        canvas.fill(Rect { y: rect.bottom() - line, ..across }, edge);
        canvas.fill(Rect::new(rect.right() - line, rect.y + radius, line, rect.h - 2 * radius), edge);
    }

    fn event(&mut self, fonts: &Fonts, look: Look, rect: Rect, event: Event) -> Reply {
        if self.disabled {
            return Reply::NONE;
        }
        let frame = self.frame(look, rect);
        let lines = self.lines(fonts, look, frame.text.w);
        self.reveal(&lines, &frame, false);
        let before = self.state();
        let bar = |area: &mut TextArea, event: Event| area.bar.event(fonts, look, frame.bar, event).redraw;
        let mut redraw = false;
        let mut used = false;
        match event {
            Event::Tick(now) => {
                self.now = now;
                redraw = self.pressed_bar && bar(self, event);
                // 押したまま上下の外にいる間は、1行ずつ送りながら選ぶ
                if self.drag && !(frame.text.y..frame.text.bottom()).contains(&self.pointer.y) {
                    let index = self.index_at(fonts, look, &frame, &lines, self.pointer);
                    self.edit.move_to(index, true);
                }
            }
            Event::Move(at) => {
                self.hover = true;
                self.pointer = at;
                let over_bar = self.pressed_bar || !self.drag && frame.bar.contains(at);
                if over_bar {
                    redraw = bar(self, event);
                } else if self.over_bar {
                    redraw = bar(self, Event::Leave);
                }
                self.over_bar = over_bar;
                if self.drag {
                    let index = self.index_at(fonts, look, &frame, &lines, at);
                    self.edit.move_to(index, true);
                    self.column = None;
                }
            }
            Event::Leave => {
                (self.hover, self.over_bar) = (false, false);
                redraw = bar(self, event);
            }
            Event::Down(at, Mouse::Left, _) if frame.bar.contains(at) => {
                self.pressed_bar = true;
                redraw = bar(self, event);
            }
            Event::Down(at, button, mods) => {
                let index = self.index_at(fonts, look, &frame, &lines, at);
                (self.pointer, self.column) = (at, None);
                if button == Mouse::Left {
                    self.drag = true;
                    self.edit.move_to(index, mods.shift);
                    self.shown_at = self.now;
                } else {
                    // 選んでいない所なら、そこへカーソルを移してからメニューを出す
                    if !self.edit.selection().contains(&index) {
                        self.edit.move_to(index, false);
                    }
                    let reply = self.finish(fonts, look, &frame, before, true);
                    return Reply { message: Some(Message::Menu(at)), ..reply };
                }
            }
            Event::Up(_, Mouse::Left) => {
                self.drag = false;
                if core::mem::take(&mut self.pressed_bar) {
                    bar(self, event);
                    redraw = true;
                }
            }
            Event::Double(at) if !frame.bar.contains(at) => {
                let index = self.index_at(fonts, look, &frame, &lines, at);
                self.edit.select(self.edit.word_at(index));
                (self.at_end, self.column) = (false, None);
            }
            Event::Wheel(..) => redraw = bar(self, event),
            Event::Focus => (self.focus, self.shown_at) = (true, self.now),
            Event::Blur => {
                (self.focus, self.drag) = (false, false);
                self.edit.commit();
            }
            Event::Key(key, mods) => {
                used = self.key(fonts, look, &frame, key, mods);
                if used {
                    self.shown_at = self.now;
                }
            }
            _ => {}
        }
        let reply = self.finish(fonts, look, &frame, before, used);
        Reply { redraw: reply.redraw || redraw, ..reply }
    }

    fn disabled(&self) -> bool {
        self.disabled
    }

    fn selection(&self) -> Option<&str> {
        Some(self.edit.selected())
    }

    fn composing(&self) -> bool {
        self.edit.composing()
    }

    fn edit(&mut self, fonts: &Fonts, look: Look, rect: Rect, edit: Edit) -> Reply {
        if self.disabled {
            return Reply::NONE;
        }
        let frame = self.frame(look, rect);
        let before = self.state();
        apply(&mut self.edit, edit, self.read_only);
        (self.at_end, self.column) = (false, None);
        self.shown_at = self.now;
        self.finish(fonts, look, &frame, before, true)
    }
}
