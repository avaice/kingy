use core::cell::Cell;

use super::{
    Area, BORDER, Color, FontSize, HitArea, Key, PAD_X, PAD_Y, Style, control_height, cursor_on, fit, ime, next_char, outline,
    previous_char,
};

const CURSOR_WIDTH: u64 = 2;

/// Appが用意したバッファで編集する一行の入力欄です。
pub struct TextField<'a> {
    buffer: &'a mut [u8],
    len: usize,
    cursor: usize,
    visible: Cell<(usize, usize)>,
    font_size: FontSize,
    pub(super) hit: HitArea,
    ime: ime::Ime,
}

impl<'a> TextField<'a> {
    pub fn new(buffer: &'a mut [u8]) -> Self {
        let capacity = buffer.len().min(256);
        Self {
            buffer: &mut buffer[..capacity],
            len: 0,
            cursor: 0,
            visible: Cell::new((0, 0)),
            font_size: FontSize::Normal,
            hit: HitArea::new(),
            ime: ime::new(),
        }
    }

    pub fn font_size(mut self, font_size: FontSize) -> Self {
        self.font_size = font_size;
        self
    }

    pub fn value(&self) -> &str {
        core::str::from_utf8(&self.buffer[..self.len]).expect("TextField stores UTF-8")
    }

    /// 改行などの制御文字がある場合と、容量を超える場合は false を返します。
    pub fn set_value(&mut self, value: &str) -> bool {
        if value.len() > self.buffer.len() || value.chars().any(char::is_control) {
            return false;
        }
        self.ime.reset();
        self.buffer[..value.len()].copy_from_slice(value.as_bytes());
        self.len = value.len();
        self.cursor = self.len;
        true
    }

    pub const fn height(&self) -> u64 {
        control_height(self.font_size)
    }

    /// areaの左上に、areaの幅で描きます。
    pub fn draw(&self, area: Area, focused: bool) {
        let area = Area { height: self.height(), ..area };
        area.fill(outline(focused));
        area.inset(BORDER).fill(Color::Black);
        let inner = area.shrink(BORDER + PAD_X, BORDER + PAD_Y);
        if inner.width < CURSOR_WIDTH {
            self.hit.clear();
            return;
        }

        let composing = self.cursor - self.ime.shown();
        let selection = if focused { self.ime.selected() } else { None };
        let view_cursor = selection.as_ref().map_or(self.cursor, |range| composing + range.end);
        // 選択中の文節か、カーソルが見える位置から描く。
        let before_cursor = &self.buffer[..view_cursor];
        let (_, cursor_x) = fit(before_cursor, u64::MAX, self.font_size);
        let cutoff = cursor_x.saturating_sub(inner.width - CURSOR_WIDTH);
        let (hidden, hidden_width) = fit(before_cursor, cutoff, self.font_size);
        let first = if hidden_width < cutoff { next_char(before_cursor, hidden) } else { hidden };
        let (visible, _) = fit(&self.buffer[first..self.len], inner.width, self.font_size);
        let last = first + visible;
        self.visible.set((first, last));
        self.hit.set(area);
        inner.text(&self.buffer[first..last], Style::new().font_size(self.font_size));
        let x = |end| fit(&self.buffer[first..end], u64::MAX, self.font_size).1;
        if focused {
            ime::draw_mark(area);
            let underline = |start: usize, end: usize, selected| {
                let (start, end) = (start.max(first), end.min(last));
                if start < end {
                    ime::underline(Area { x: inner.x + x(start), width: x(end) - x(start), ..inner }, self.font_size, selected);
                }
            };
            underline(composing, self.cursor, false);
            if let Some(range) = &selection {
                underline(composing + range.start, composing + range.end, true);
                ime::queue(&self.ime, Area { x: inner.x + x((composing + range.start).max(first)), ..inner });
            }
        }
        if focused && selection.is_none() && cursor_on() {
            Area { x: inner.x + x(view_cursor), width: CURSOR_WIDTH, ..inner }.fill(Color::Normal);
        }
    }

    /// 未確定の文字列がある間は true を返します。
    pub fn composing(&self) -> bool {
        self.ime.shown() > 0
    }

    /// キーを待つ間に呼びます。日本語入力の候補の一覧が変わったら true を返します。
    pub fn idle(&mut self) -> bool {
        self.ime.idle(self.buffer, self.len, self.cursor)
    }

    /// 内容またはカーソル位置が変わったら true を返します。
    pub fn handle_key(&mut self, key: Key, focused: bool) -> bool {
        if !focused {
            return false;
        }
        if let Key::Click { x, y } = key {
            let Some(area) = self.hit.at(x, y) else { return false };
            if self.composing() {
                return false;
            }
            let inner = area.shrink(BORDER + PAD_X, BORDER + PAD_Y);
            let (first, last) = self.visible.get();
            let (offset, _) = fit(&self.buffer[first..last], x.saturating_sub(inner.x), self.font_size);
            self.cursor = first + offset;
            self.ime.reset(); // 続けて打つ文は、確定した語につながない
            return true;
        }
        if self.ime.handle_key(key, super::numpad(), self.buffer, &mut self.len, &mut self.cursor) {
            return true;
        }
        let text = &self.buffer[..self.len];
        match key {
            Key::Left | Key::ShiftLeft if self.cursor > 0 => self.cursor = previous_char(text, self.cursor),
            Key::Right | Key::ShiftRight if self.cursor < self.len => self.cursor = next_char(text, self.cursor),
            Key::Backspace if self.cursor > 0 => {
                let start = previous_char(text, self.cursor);
                self.buffer.copy_within(self.cursor..self.len, start);
                self.len -= self.cursor - start;
                self.cursor = start;
            }
            Key::Delete if self.cursor < self.len => {
                let end = next_char(text, self.cursor);
                self.buffer.copy_within(end..self.len, self.cursor);
                self.len -= end - self.cursor;
            }
            Key::Character(byte) if is_printable(byte) && self.len < self.buffer.len() => {
                self.buffer.copy_within(self.cursor..self.len, self.cursor + 1);
                self.buffer[self.cursor] = byte;
                self.cursor += 1;
                self.len += 1;
            }
            _ => return false,
        }
        true
    }
}

pub(super) fn is_printable(byte: u8) -> bool {
    byte.is_ascii_graphic() || byte == b' '
}
