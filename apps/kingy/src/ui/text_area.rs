use core::cell::Cell;

use super::{
    Area, BORDER, Color, FontSize, HitArea, Key, PAD_X, PAD_Y, Style, cursor_on, ime, measure, next_char, outline, previous_char,
    scroll_indicator, text_field::is_printable, text_width,
};

const CURSOR_WIDTH: u64 = 2;

/// Appが用意したバッファで編集する、複数行の入力欄です。行は幅に合わせて折り返します。
pub struct TextArea<'a> {
    buffer: &'a mut [u8],
    len: usize,
    cursor: usize,
    rows: usize,
    first_row: Cell<usize>, // 一番上に見えている行
    width: Cell<u64>,       // 最後に描いたときの、1行に入る幅
    font_size: FontSize,
    pub(super) hit: HitArea,
    ime: ime::Ime,
}

impl<'a> TextArea<'a> {
    pub fn new(buffer: &'a mut [u8]) -> Self {
        Self {
            buffer,
            len: 0,
            cursor: 0,
            rows: 4,
            first_row: Cell::new(0),
            width: Cell::new(u64::MAX),
            font_size: FontSize::Normal,
            hit: HitArea::new(),
            ime: ime::new(),
        }
    }

    pub fn font_size(mut self, font_size: FontSize) -> Self {
        self.font_size = font_size;
        self
    }

    /// 一度に見せる行数を決めます。
    pub fn rows(mut self, rows: usize) -> Self {
        self.rows = rows.max(1);
        self
    }

    pub fn value(&self) -> &str {
        core::str::from_utf8(&self.buffer[..self.len]).expect("TextArea stores UTF-8")
    }

    /// 改行のほかの制御文字がある場合と、容量を超える場合は false を返します。
    pub fn set_value(&mut self, value: &str) -> bool {
        if value.len() > self.buffer.len() || value.chars().any(|c| c != '\n' && c.is_control()) {
            return false;
        }
        self.ime.reset();
        self.buffer[..value.len()].copy_from_slice(value.as_bytes());
        self.len = value.len();
        self.cursor = 0;
        self.first_row.set(0);
        true
    }

    pub const fn height(&self) -> u64 {
        self.rows as u64 * self.font_size.line_height() + 2 * (BORDER + PAD_Y)
    }

    /// areaの左上に、areaの幅で描きます。
    pub fn draw(&self, area: Area, focused: bool) {
        let area = Area { height: self.height(), ..area };
        area.fill(outline(focused));
        area.inset(BORDER).fill(Color::Black);
        let inner = area.shrink(BORDER + PAD_X, BORDER + PAD_Y);
        let line_height = self.font_size.line_height();
        if inner.width <= CURSOR_WIDTH {
            self.hit.clear();
            return;
        }
        self.hit.set(area);
        self.width.set(inner.width - CURSOR_WIDTH);

        let composing = self.cursor - self.ime.shown()..self.cursor;
        let selection = if focused { self.ime.selected() } else { None };
        // 選択中の文節か、カーソルの行が見える位置までスクロールする。
        let view_cursor = selection.as_ref().map_or(self.cursor, |range| composing.start + range.end);
        let (cursor_row, cursor_start) = self.locate(view_cursor);
        let first_row = self.first_row.get().clamp((cursor_row + 1).saturating_sub(self.rows), cursor_row);
        self.first_row.set(first_row);

        // 目印は右の余白に描くので、出ても折り返しの位置は変わらない
        let total_rows = self.locate(self.len).0 + 1;
        if total_rows > self.rows {
            scroll_indicator(area.inset(BORDER), total_rows, self.rows, first_row);
        }

        let style = Style::new().font_size(self.font_size);
        let row_area = |row: usize| Area {
            y: inner.y + (row - first_row) as u64 * line_height,
            height: line_height,
            ..inner
        };
        let width = |from: usize, to: usize| text_width(&self.buffer[from..to], self.font_size);
        self.each_row(|row, start, end| {
            if row >= first_row + self.rows {
                return false;
            }
            if row >= first_row {
                row_area(row).text(&self.buffer[start..end], style);
                if focused {
                    let underline = |from: usize, to: usize, selected| {
                        let (from, to) = (from.max(start), to.min(end));
                        if from < to {
                            let x = inner.x + width(start, from);
                            ime::underline(Area { x, width: width(from, to), ..row_area(row) }, self.font_size, selected);
                        }
                    };
                    underline(composing.start, composing.end, false);
                    if let Some(range) = &selection {
                        underline(composing.start + range.start, composing.start + range.end, true);
                    }
                }
            }
            true
        });

        if focused {
            ime::draw_mark(area);
            if let Some(range) = &selection {
                let at = composing.start + range.start;
                let (row, start) = self.locate(at);
                ime::queue(&self.ime, Area { x: inner.x + width(start, at), ..row_area(row.max(first_row)) });
            }
        }
        if focused && selection.is_none() && cursor_on() {
            Area {
                x: inner.x + width(cursor_start, self.cursor),
                width: CURSOR_WIDTH,
                ..row_area(cursor_row)
            }
            .fill(Color::Normal);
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
            let row = (y.saturating_sub(inner.y) / self.font_size.line_height()) as usize;
            self.cursor = self.index_at(self.first_row.get() + row.min(self.rows - 1), x.saturating_sub(inner.x));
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
            Key::Up | Key::Down => {
                let (row, start) = self.locate(self.cursor);
                let x = text_width(&text[start..self.cursor], self.font_size);
                let next = match key {
                    Key::Up if row > 0 => self.index_at(row - 1, x),
                    Key::Up => 0,
                    _ => self.index_at(row + 1, x),
                };
                if next == self.cursor {
                    return false;
                }
                self.cursor = next;
            }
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
            Key::Enter => return self.insert(b'\n'),
            Key::Character(byte) if is_printable(byte) => return self.insert(byte),
            _ => return false,
        }
        true
    }

    fn insert(&mut self, byte: u8) -> bool {
        if self.len == self.buffer.len() {
            return false;
        }
        self.buffer.copy_within(self.cursor..self.len, self.cursor + 1);
        self.buffer[self.cursor] = byte;
        self.cursor += 1;
        self.len += 1;
        true
    }

    // index の位置に置いたカーソルがある行の (行番号, 行の始まり)
    fn locate(&self, index: usize) -> (usize, usize) {
        let mut at = (0, 0);
        self.each_row(|row, start, end| {
            at = (row, start);
            index > end || (index == end && self.wrapped(end))
        });
        at
    }

    // target_row 行目で、行の始まりからの幅が x に一番近いカーソルの位置。その行がなければ末尾
    fn index_at(&self, target_row: usize, x: u64) -> usize {
        let mut found = self.len;
        self.each_row(|row, start, end| {
            if row == target_row {
                let index = start + measure(&self.buffer[start..end], x, self.font_size).0;
                // 折り返した行の終わりに置いたカーソルは次の行の先頭に出るので、1文字手前にする
                found = if index == end && index > start && self.wrapped(end) { previous_char(self.buffer, end) } else { index };
            }
            row < target_row
        });
        found
    }

    // end で終わる行が、折り返して次の行に続いているか
    fn wrapped(&self, end: usize) -> bool {
        end < self.len && self.buffer[end] != b'\n'
    }

    // 行を上から順に (行番号, 始まり, 終わり) で f に渡す。f が false を返したら終わる
    fn each_row(&self, mut f: impl FnMut(usize, usize, usize) -> bool) {
        let (mut row, mut start) = (0, 0);
        loop {
            let line = &self.buffer[start..self.len];
            let line = &line[..line.iter().position(|&byte| byte == b'\n').unwrap_or(line.len())];
            let mut end = start + measure(line, self.width.get(), self.font_size).0;
            if end == start && !line.is_empty() {
                end = next_char(&self.buffer[..self.len], start); // 幅が狭くても、1行に1文字は入れる
            }
            if !f(row, start, end) || end == self.len {
                return;
            }
            start = end + usize::from(self.buffer[end] == b'\n');
            row += 1;
        }
    }
}
