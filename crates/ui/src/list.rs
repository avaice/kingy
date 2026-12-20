use alloc::string::String;
use alloc::vec::Vec;

use font::Fonts;

use crate::{
    Align, Canvas, Event, Icon, Key, Look, Message, Mods, Mouse, Point, Rect, Reply, Scrollbar, Size, Way, Widget, skin,
};

const TYPE_AHEAD: u32 = 700; // 続けて打った字を1つの語として扱う間（ミリ秒）

pub struct Column {
    pub title: String,
    pub width: i32, // 等倍での px。0 なら残りの幅を分け合う
    pub align: Align,
}

impl Column {
    pub fn new(title: &str, width: i32, align: Align) -> Column {
        Column { title: title.into(), width, align }
    }
}

pub struct Row {
    pub cells: Vec<String>,
    pub icon: Option<usize>, // List の icons の番号
    pub selected: bool,
    pub dim: bool, // 薄く描く（切り取った行）
}

impl Row {
    pub fn new(cells: &[&str]) -> Row {
        Row { cells: cells.iter().map(|&cell| cell.into()).collect(), icon: None, selected: false, dim: false }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Over {
    None,
    Row(usize),
    Head(usize),
    Bar,
}

// 見出し・行・スクロールバーの場所
struct Layout {
    head: Rect,
    body: Rect,
    bar: Rect,
    row: i32, // 1行の高さ
}

/// 行を選ぶ一覧。見出しを押したら Message::Sort が届くので、呼ぶ側が rows を並べ替える
pub struct List {
    pub columns: Vec<Column>, // 空なら見出しなしで、1つ目のセルだけを描く
    pub rows: Vec<Row>,
    pub icons: Vec<Icon>,
    pub sort: Option<(usize, bool)>, // 見出しに出す並び順の印（列, 昇順）
    pub multi: bool,                 // Ctrl・Shift で複数選べる
    pub disabled: bool,
    cursor: usize,
    anchor: usize, // Shift で範囲を選ぶときの起点
    bar: Scrollbar,
    focus: bool,
    over: Over,
    pressed_head: Option<usize>,
    pressed_bar: bool,
    typed: String,
    typed_at: u32,
    now: u32,
}

impl List {
    pub fn new(columns: Vec<Column>) -> List {
        List {
            columns,
            rows: Vec::new(),
            icons: Vec::new(),
            sort: None,
            multi: true,
            disabled: false,
            cursor: 0,
            anchor: 0,
            bar: Scrollbar::new(),
            focus: false,
            over: Over::None,
            pressed_head: None,
            pressed_bar: false,
            typed: String::new(),
            typed_at: 0,
            now: 0,
        }
    }

    pub fn cursor(&self) -> usize {
        self.cursor.min(self.rows.len().saturating_sub(1))
    }

    /// 先頭に見えている行
    pub fn top(&self) -> usize {
        self.bar.top() as usize
    }

    pub fn selected(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.rows.len()).filter(|&i| self.rows[i].selected)
    }

    /// index の行だけを選ぶ（None なら何も選ばない）。変わったら true
    pub fn select_only(&mut self, index: Option<usize>) -> bool {
        if let Some(index) = index {
            (self.cursor, self.anchor) = (index, index);
        }
        self.select(|i| Some(i) == index)
    }

    fn select(&mut self, chosen: impl Fn(usize) -> bool) -> bool {
        let mut changed = false;
        for (i, row) in self.rows.iter_mut().enumerate() {
            changed |= core::mem::replace(&mut row.selected, chosen(i)) != chosen(i);
        }
        changed
    }

    fn layout(&self, look: Look, rect: Rect) -> Layout {
        let line = look.line();
        let bar = Rect::new(rect.right() - look.px(16), rect.y, look.px(16), rect.h); // 外側の線は枠に重ねる
        let inner = rect.inset(line);
        let width = (bar.x - inner.x).max(0);
        let head = if self.columns.is_empty() { 0 } else { (look.px(20) + line).min(inner.h) };
        Layout {
            head: Rect::new(inner.x, inner.y, width, head),
            body: Rect::new(inner.x, inner.y + head, width, inner.h - head),
            bar,
            row: look.px(20).max(1),
        }
    }

    // 列 index の横の範囲
    fn column(&self, look: Look, area: Rect, index: usize) -> Rect {
        if self.columns.is_empty() {
            return area;
        }
        let fixed: i32 = self.columns.iter().map(|column| look.px(column.width)).sum();
        let flexible = self.columns.iter().filter(|column| column.width == 0).count().max(1) as i32;
        let width = |column: &Column| {
            if column.width == 0 { (area.w - fixed).max(0) / flexible } else { look.px(column.width) }
        };
        let x = area.x + self.columns[..index].iter().map(width).sum::<i32>();
        Rect { x, w: width(&self.columns[index]), ..area }
    }

    // 行数とスクロールバーをそろえ、カーソルを行の範囲に収める
    fn sync(&mut self, layout: &Layout) {
        self.bar.total = self.rows.len() as i32;
        self.bar.page = layout.body.h / layout.row;
        let last = self.rows.len().saturating_sub(1);
        (self.cursor, self.anchor) = (self.cursor.min(last), self.anchor.min(last));
    }

    fn over(&self, look: Look, layout: &Layout, at: Point) -> Over {
        if layout.bar.contains(at) {
            Over::Bar
        } else if layout.head.contains(at) {
            (0..self.columns.len())
                .find(|&i| self.column(look, layout.head, i).contains(at))
                .map_or(Over::None, Over::Head)
        } else if layout.body.contains(at) {
            let index = self.top() + ((at.y - layout.body.y) / layout.row) as usize;
            if index < self.rows.len() { Over::Row(index) } else { Over::None }
        } else {
            Over::None
        }
    }

    fn show(&mut self, index: usize) {
        let (index, page) = (index as i32, self.bar.page.max(1));
        if index < self.bar.top() {
            self.bar.scroll_to(index);
        } else if index >= self.bar.top() + page {
            self.bar.scroll_to(index - page + 1);
        }
    }

    // 行を押した
    fn press(&mut self, index: Option<usize>, mods: Mods) -> bool {
        match index {
            Some(index) if mods.ctrl && self.multi => {
                (self.cursor, self.anchor) = (index, index);
                self.rows[index].selected = !self.rows[index].selected;
                true
            }
            Some(index) if mods.shift && self.multi => self.range(index),
            _ => self.select_only(index),
        }
    }

    // 起点から index までを選ぶ
    fn range(&mut self, index: usize) -> bool {
        self.cursor = index;
        let (from, to) = (self.anchor.min(index), self.anchor.max(index));
        self.select(|i| (from..=to).contains(&i))
    }

    fn key(&mut self, look: Look, layout: &Layout, key: Key, mods: Mods) -> Option<Reply> {
        let count = self.rows.len() as i32;
        let page = (self.bar.page - 1).max(1);
        let step = match key {
            Key::Down => 1,
            Key::Up => -1,
            Key::PageDown => page,
            Key::PageUp => -page,
            Key::Home => -count,
            Key::End => count,
            Key::Enter if self.rows.iter().any(|row| row.selected) => return Some(Reply::message(Message::Open)),
            Key::F(10) if mods.shift => {
                // 選んだ行があればその下に、なければ一覧の左上に出す
                let shown = self.cursor >= self.top() && self.rows.get(self.cursor).is_some_and(|row| row.selected);
                let y = match shown {
                    true => layout.body.y + (self.cursor - self.top() + 1) as i32 * layout.row,
                    false => layout.body.y + look.px(8),
                };
                return Some(Reply::message(Message::Menu(Point {
                    x: layout.body.x + look.px(24),
                    y: y.min(layout.body.bottom()),
                })));
            }
            Key::Char('a') if mods.ctrl && self.multi => {
                return Some(if self.select(|_| true) { Reply::message(Message::Select) } else { Reply::REDRAW });
            }
            Key::Char(c) if c != ' ' && !mods.ctrl && !mods.alt => return Some(self.type_ahead(c)),
            _ => return None,
        };
        if count == 0 {
            return Some(Reply::REDRAW);
        }
        // 何も選んでいなければ、最初の1回はカーソルの行を選ぶだけ
        let moving = mods.shift || self.rows.iter().any(|row| row.selected);
        let to = (self.cursor as i32 + if moving { step } else { 0 }).clamp(0, count - 1) as usize;
        let changed = if mods.shift && self.multi { self.range(to) } else { self.select_only(Some(to)) };
        self.show(to);
        Some(if changed { Reply::message(Message::Select) } else { Reply::REDRAW })
    }

    // 打った字で始まる行へ飛ぶ。1字目は次の行から、続きは今の行から探す
    fn type_ahead(&mut self, c: char) -> Reply {
        if self.now.wrapping_sub(self.typed_at) > TYPE_AHEAD {
            self.typed.clear();
        }
        self.typed_at = self.now;
        self.typed.extend(c.to_lowercase());
        let count = self.rows.len();
        let start = self.cursor + (self.typed.chars().count() == 1) as usize;
        let starts = |row: &Row| {
            let mut name = row.cells.first().map_or("", |cell| cell.as_str()).chars().flat_map(char::to_lowercase);
            self.typed.chars().all(|c| name.next() == Some(c))
        };
        let Some(found) = (0..count).map(|i| (start + i) % count).find(|&i| starts(&self.rows[i])) else {
            return Reply::REDRAW;
        };
        let changed = self.select_only(Some(found));
        self.show(found);
        if changed { Reply::message(Message::Select) } else { Reply::REDRAW }
    }

    fn paint_head(&self, canvas: &mut Canvas, head: Rect) {
        let look = canvas.look;
        let line = look.line();
        for (index, column) in self.columns.iter().enumerate() {
            let cell = self.column(look, head, index);
            let face = if self.over == Over::Head(index) { skin::HEAD_HOT } else { skin::HEAD };
            canvas.fill(cell, face);
            canvas.fill(Rect { h: line, ..cell }, skin::BUTTON_TOP);
            canvas.fill(Rect { x: cell.right() - line, w: line, ..cell }, skin::HEAD_LINE);
            canvas.fill(Rect { y: cell.bottom() - line, h: line, ..cell }, skin::HEAD_LINE);
            let text =
                Rect { x: cell.x + look.px(8), w: (cell.w - look.px(8) - line).max(0), h: cell.h - line, ..cell };
            canvas.text(text, Align::Left, skin::INK, &column.title);
            if let Some((_, ascending)) = self.sort.filter(|&(sorted, _)| sorted == index) {
                let mark = Rect { x: text.x + canvas.text_width(&column.title) + look.px(6), w: look.px(8), ..text };
                let clip = canvas.clip(text);
                canvas.arrow(mark, if ascending { Way::Up } else { Way::Down }, skin::ARROW);
                canvas.set_clip(clip);
            }
        }
    }

    fn paint_row(&self, canvas: &mut Canvas, area: Rect, index: usize) {
        let look = canvas.look;
        let row = &self.rows[index];
        let ink = if self.disabled || row.dim && !row.selected {
            skin::OFF_INK
        } else if row.selected && self.focus {
            skin::SELECT_INK
        } else {
            skin::INK
        };
        if row.selected {
            if self.focus {
                canvas.frame(area, 0, look.line(), canvas.accent, canvas.selection(), 0xeaf6ff);
            } else {
                canvas.fill(area, skin::SELECT_OFF);
            }
        } else if self.over == Over::Row(index) {
            canvas.fill(area, skin::ROW_HOT);
        }
        for (at, text) in row.cells.iter().enumerate().take(self.columns.len().max(1)) {
            let cell = self.column(look, area, at);
            let mut text_area = Rect { x: cell.x + look.px(8), w: (cell.w - 2 * look.px(8)).max(0), ..cell };
            if let Some(icon) = row.icon.and_then(|icon| self.icons.get(icon)).filter(|_| at == 0) {
                let clip = canvas.clip(text_area);
                let y = cell.y + (cell.h - look.px(icon.height as i32)) / 2;
                canvas.icon(Point { x: text_area.x, y }, icon, if row.dim || self.disabled { 102 } else { 256 });
                canvas.set_clip(clip);
                let used = look.px(icon.width as i32) + look.px(5);
                text_area = Rect { x: text_area.x + used, w: (text_area.w - used).max(0), ..text_area };
            }
            let align = self.columns.get(at).map_or(Align::Left, |column| column.align);
            canvas.text(text_area, align, ink, text);
        }
        if self.focus && canvas.keyboard && index == self.cursor() {
            canvas.dotted(area, ink);
        }
    }
}

impl Widget for List {
    fn size(&self, _fonts: &Fonts, look: Look) -> Size {
        Size { w: look.px(240), h: look.px(124) }
    }

    fn paint(&self, canvas: &mut Canvas, rect: Rect) {
        let look = canvas.look;
        let (line, radius) = (look.line(), look.px(3));
        let layout = self.layout(look, rect);
        let mut bar = self.bar.clone();
        (bar.total, bar.page) = (self.rows.len() as i32, layout.body.h / layout.row);
        canvas.frame(rect, radius, line, skin::LINE, skin::CONTENT, skin::FIELD_TOP);
        canvas.keep_corners(rect, radius, |canvas| {
            self.paint_head(canvas, layout.head);
            let clip = canvas.clip(layout.body);
            let top = bar.top() as usize;
            for index in top..self.rows.len() {
                let area = Rect { y: layout.body.y + (index - top) as i32 * layout.row, h: layout.row, ..layout.body };
                if area.y >= layout.body.bottom() {
                    break;
                }
                self.paint_row(canvas, area, index);
            }
            canvas.set_clip(clip);
            bar.paint(canvas, layout.bar);
        });
        // スクロールバーの外側の線は、枠の線に隠れる
        let across = Rect { x: layout.bar.x, w: layout.bar.w - radius, h: line, ..rect };
        canvas.fill(across, skin::LINE);
        canvas.fill(Rect { y: rect.bottom() - line, ..across }, skin::LINE);
        canvas.fill(Rect::new(rect.right() - line, rect.y + radius, line, rect.h - 2 * radius), skin::LINE);
    }

    fn event(&mut self, fonts: &Fonts, look: Look, rect: Rect, event: Event) -> Reply {
        if self.disabled {
            return Reply::NONE;
        }
        let layout = self.layout(look, rect);
        self.sync(&layout);
        let before = (self.over, self.focus, self.bar.top(), self.cursor);
        let bar = |list: &mut List, event: Event| list.bar.event(fonts, look, layout.bar, event).redraw;
        let mut redraw = false;
        let mut message = None;
        match event {
            Event::Tick(now) => {
                self.now = now;
                redraw = self.pressed_bar && bar(self, event);
            }
            Event::Move(at) => {
                let over = if self.pressed_bar { Over::Bar } else { self.over(look, &layout, at) };
                if over == Over::Bar {
                    redraw = bar(self, event);
                } else if self.over == Over::Bar {
                    redraw = bar(self, Event::Leave);
                }
                self.over = over;
            }
            Event::Leave => {
                self.over = Over::None;
                redraw = bar(self, event);
            }
            Event::Down(at, button, mods) => match (self.over(look, &layout, at), button) {
                (Over::Bar, Mouse::Left) => {
                    self.pressed_bar = true;
                    redraw = bar(self, event);
                }
                (Over::Head(column), Mouse::Left) => self.pressed_head = Some(column),
                (Over::Bar | Over::Head(_), _) => {}
                (over, Mouse::Left) => {
                    let row = if let Over::Row(row) = over { Some(row) } else { None };
                    if self.press(row, mods) {
                        message = Some(Message::Select);
                    }
                }
                (over, Mouse::Right) => {
                    // 選んでいない行の上なら、その行だけを選んでからメニューを出す
                    let row = if let Over::Row(row) = over { Some(row) } else { None };
                    if !row.is_some_and(|row| self.rows[row].selected) {
                        self.select_only(row);
                    }
                    message = Some(Message::Menu(at));
                }
            },
            Event::Up(at, Mouse::Left) => {
                if core::mem::take(&mut self.pressed_bar) {
                    bar(self, event);
                    redraw = true;
                }
                self.over = self.over(look, &layout, at);
                if let Some(column) = self.pressed_head.take().filter(|&column| self.over == Over::Head(column)) {
                    message = Some(Message::Sort(column));
                }
            }
            Event::Double(at) => {
                if let Over::Row(_) = self.over(look, &layout, at) {
                    message = Some(Message::Open);
                }
            }
            Event::Wheel(..) => redraw = bar(self, event),
            Event::Key(key, mods) => return self.key(look, &layout, key, mods).unwrap_or(Reply::NONE),
            Event::Focus | Event::Blur => self.focus = event == Event::Focus,
            _ => return Reply::NONE,
        }
        match message {
            Some(message) => Reply::message(message),
            None => Reply::redraw_if(redraw || before != (self.over, self.focus, self.bar.top(), self.cursor)),
        }
    }

    fn disabled(&self) -> bool {
        self.disabled
    }
}
