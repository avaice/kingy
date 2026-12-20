use alloc::string::String;
use alloc::vec::Vec;

use font::Fonts;

use crate::{
    Align, Canvas, Event, Icon, Key, Look, Message, Mouse, Point, Rect, Reply, Scrollbar, Size, Way, Widget, skin,
};

/// ツリーの1行。子は、すぐ後ろに depth を1つ深くして並べる
pub struct Node {
    pub text: String,
    pub icon: Option<usize>, // Tree の icons の番号
    pub depth: usize,
    pub expanded: bool,
    pub more: bool, // 子をまだ並べていない。開いたら Message::Change が届くので、呼ぶ側が子を足して false にする
}

impl Node {
    pub fn new(text: &str, depth: usize) -> Node {
        Node { text: text.into(), icon: None, depth, expanded: false, more: false }
    }

    pub fn icon(self, icon: usize) -> Node {
        Node { icon: Some(icon), ..self }
    }

    pub fn expanded(self, expanded: bool) -> Node {
        Node { expanded, ..self }
    }
}

// 行とスクロールバーの場所
struct Layout {
    body: Rect,
    bar: Option<Rect>, // 行が収まらないときだけ出す
    row: i32,
}

/// 1つを選ぶツリー。選んだら Message::Select、開閉したら Message::Change が届く
pub struct Tree {
    pub nodes: Vec<Node>,
    pub icons: Vec<Icon>,
    pub disabled: bool,
    selected: usize,
    reveal: bool, // 選んだ行を、次に見える所まで送る
    bar: Scrollbar,
    focus: bool,
    over: Option<usize>,
    over_bar: bool,
    pressed_bar: bool,
}

impl Tree {
    pub fn new(nodes: Vec<Node>) -> Tree {
        Tree {
            nodes,
            icons: Vec::new(),
            disabled: false,
            selected: 0,
            reveal: false,
            bar: Scrollbar::new(),
            focus: false,
            over: None,
            over_bar: false,
            pressed_bar: false,
        }
    }

    /// 選んでいる行（nodes の番号）
    pub fn selected(&self) -> Option<usize> {
        (!self.nodes.is_empty()).then_some(self.selected.min(self.nodes.len() - 1))
    }

    /// 先頭に見えている行（見えている行の中での番号）
    pub fn top(&self) -> usize {
        self.bar.top() as usize
    }

    /// index を選ぶ。閉じた行の中なら、そこまで開く
    pub fn select(&mut self, index: usize) {
        let Some(last) = self.nodes.len().checked_sub(1) else { return };
        self.selected = index.min(last);
        let mut at = self.selected;
        while let Some(parent) = self.parent(at) {
            self.nodes[parent].expanded = true;
            at = parent;
        }
        self.reveal = true;
    }

    fn parent(&self, index: usize) -> Option<usize> {
        (0..index).rev().find(|&above| self.nodes[above].depth < self.nodes[index].depth)
    }

    fn has_children(&self, index: usize) -> bool {
        self.nodes[index].more || self.nodes.get(index + 1).is_some_and(|next| next.depth > self.nodes[index].depth)
    }

    // 見えている行（閉じた行の中は除く）
    fn rows(&self) -> Vec<usize> {
        let mut rows = Vec::new();
        let mut closed: Option<usize> = None; // この深さより深い行は、閉じた行の中
        for (index, node) in self.nodes.iter().enumerate() {
            if closed.is_some_and(|depth| node.depth > depth) {
                continue;
            }
            rows.push(index);
            closed = (!node.expanded).then_some(node.depth);
        }
        rows
    }

    fn layout(&self, look: Look, rect: Rect, rows: usize) -> Layout {
        let inner = rect.inset(look.line());
        let row = look.px(20).max(1);
        let bar =
            (rows as i32 * row > inner.h).then(|| Rect::new(rect.right() - look.px(16), rect.y, look.px(16), rect.h));
        let width = bar.map_or(inner.w, |bar| (bar.x - inner.x).max(0));
        Layout { body: Rect { w: width, ..inner }, bar, row }
    }

    // 開閉の印の左端
    fn twisty(&self, look: Look, body: Rect, index: usize) -> i32 {
        body.x + look.px(8) + self.nodes[index].depth as i32 * look.px(16)
    }

    // 行数とスクロールバーをそろえ、選んだ行を見える所に置く
    fn sync(bar: &mut Scrollbar, layout: &Layout, rows: &[usize], selected: usize, reveal: bool) {
        (bar.total, bar.page) = (rows.len() as i32, (layout.body.h / layout.row).max(1));
        let at = rows.iter().position(|&row| row == selected).unwrap_or(0) as i32;
        if reveal && at < bar.top() {
            bar.scroll_to(at);
        } else if reveal && at >= bar.top() + bar.page {
            bar.scroll_to(at - bar.page + 1);
        } else {
            bar.scroll_to(bar.top());
        }
    }

    // 開く・閉じる。選んでいた行が隠れたら、閉じた行を選ぶ
    fn toggle(&mut self, index: usize) {
        self.nodes[index].expanded = !self.nodes[index].expanded;
        let mut at = self.selected;
        while let Some(parent) = self.parent(at) {
            if !self.nodes[parent].expanded {
                self.selected = parent;
            }
            at = parent;
        }
    }

    fn key(&mut self, rows: &[usize], key: Key) -> bool {
        let Some(at) = rows.iter().position(|&row| row == self.selected) else { return false };
        let page = (self.bar.page - 1).max(1) as usize;
        let last = rows.len() - 1;
        let index = self.selected;
        match key {
            Key::Up => self.selected = rows[at.saturating_sub(1)],
            Key::Down => self.selected = rows[(at + 1).min(last)],
            Key::PageUp => self.selected = rows[at.saturating_sub(page)],
            Key::PageDown => self.selected = rows[(at + page).min(last)],
            Key::Home => self.selected = rows[0],
            Key::End => self.selected = rows[last],
            // ← は閉じる。閉じていれば親へ。→ は開く。開いていれば最初の子へ
            Key::Left if self.nodes[index].expanded && self.has_children(index) => self.toggle(index),
            Key::Left => self.selected = self.parent(index).unwrap_or(index),
            Key::Right if !self.has_children(index) => {}
            Key::Right if !self.nodes[index].expanded => self.toggle(index),
            Key::Right => self.selected = rows.get(at + 1).copied().unwrap_or(index),
            _ => return false,
        }
        true
    }

    fn paint_row(&self, canvas: &mut Canvas, area: Rect, index: usize) {
        let look = canvas.look;
        let node = &self.nodes[index];
        let selected = self.selected() == Some(index);
        let (ink, mark) = match (self.disabled, selected && self.focus) {
            (true, _) => (skin::OFF_INK, skin::ARROW_OFF),
            (false, true) => (skin::SELECT_INK, skin::SELECT_INK),
            (false, false) => (skin::INK, skin::ARROW),
        };
        if selected {
            canvas.fill(area, if self.focus { skin::SELECT } else { skin::SELECT_OFF });
        } else if self.over == Some(index) {
            canvas.fill(area, skin::ROW_HOT);
        }
        let mut x = self.twisty(look, area, index);
        if self.has_children(index) {
            canvas.arrow(Rect { x, w: look.px(10), ..area }, if node.expanded { Way::Down } else { Way::Right }, mark);
        }
        x += look.px(10 + 4);
        if let Some(icon) = node.icon.and_then(|icon| self.icons.get(icon)) {
            let y = area.y + (area.h - look.px(icon.height as i32)) / 2;
            canvas.icon(Point { x, y }, icon, if self.disabled { 102 } else { 256 });
            x += look.px(icon.width as i32) + look.px(4);
        }
        canvas.text(Rect { x, w: (area.right() - look.px(6) - x).max(0), ..area }, Align::Left, ink, &node.text);
        if selected && self.focus && canvas.keyboard {
            canvas.dotted(area, ink);
        }
    }
}

impl Widget for Tree {
    fn size(&self, _fonts: &Fonts, look: Look) -> Size {
        Size { w: look.px(150), h: look.px(124) }
    }

    fn paint(&self, canvas: &mut Canvas, rect: Rect) {
        let look = canvas.look;
        let (line, radius) = (look.line(), look.px(3));
        let rows = self.rows();
        let layout = self.layout(look, rect, rows.len());
        let mut bar = self.bar.clone();
        Tree::sync(&mut bar, &layout, &rows, self.selected, self.reveal);
        canvas.frame(rect, radius, line, skin::LINE, skin::CONTENT, skin::FIELD_TOP);
        canvas.keep_corners(rect, radius, |canvas| {
            let clip = canvas.clip(layout.body);
            for (at, &index) in rows.iter().enumerate().skip(bar.top() as usize) {
                let area =
                    Rect { y: layout.body.y + (at as i32 - bar.top()) * layout.row, h: layout.row, ..layout.body };
                if area.y >= layout.body.bottom() {
                    break;
                }
                self.paint_row(canvas, area, index);
            }
            canvas.set_clip(clip);
            if let Some(area) = layout.bar {
                bar.paint(canvas, area);
            }
        });
        // スクロールバーの外側の線は、枠の線に隠れる
        if let Some(area) = layout.bar {
            let across = Rect { x: area.x, w: area.w - radius, h: line, ..rect };
            canvas.fill(across, skin::LINE);
            canvas.fill(Rect { y: rect.bottom() - line, ..across }, skin::LINE);
            canvas.fill(Rect::new(rect.right() - line, rect.y + radius, line, rect.h - 2 * radius), skin::LINE);
        }
    }

    fn event(&mut self, fonts: &Fonts, look: Look, rect: Rect, event: Event) -> Reply {
        if self.disabled || self.nodes.is_empty() {
            return Reply::NONE;
        }
        self.selected = self.selected.min(self.nodes.len() - 1);
        let rows = self.rows();
        let layout = self.layout(look, rect, rows.len());
        Tree::sync(&mut self.bar, &layout, &rows, self.selected, core::mem::take(&mut self.reveal));
        let before = (self.selected, self.over, self.focus, self.bar.top());
        let opened: Vec<bool> = self.nodes.iter().map(|node| node.expanded).collect();
        let on_bar = |at: Point| layout.bar.is_some_and(|bar| bar.contains(at));
        let bar = |tree: &mut Tree, event: Event| match layout.bar {
            Some(area) => tree.bar.event(fonts, look, area, event).redraw,
            None => false,
        };
        // at にある行と、開閉の印の上かどうか
        let row_at = |tree: &Tree, at: Point| {
            let index = *rows.get((tree.bar.top() + (at.y - layout.body.y).div_euclid(layout.row)) as usize)?;
            let x = tree.twisty(look, layout.body, index);
            let twisty = tree.has_children(index) && (x - look.px(4)..x + look.px(12)).contains(&at.x);
            layout.body.contains(at).then_some((index, twisty))
        };
        let mut redraw = false;
        let mut used = false;
        let mut menu = None;
        match event {
            Event::Tick(_) => redraw = self.pressed_bar && bar(self, event),
            Event::Move(at) => {
                let over_bar = self.pressed_bar || on_bar(at);
                if over_bar {
                    redraw = bar(self, event);
                } else if self.over_bar {
                    redraw = bar(self, Event::Leave);
                }
                self.over_bar = over_bar;
                self.over = if over_bar { None } else { row_at(self, at).map(|(index, _)| index) };
            }
            Event::Leave => {
                (self.over, self.over_bar) = (None, false);
                redraw = bar(self, event);
            }
            Event::Down(at, Mouse::Left, _) if on_bar(at) => {
                self.pressed_bar = true;
                redraw = bar(self, event);
            }
            Event::Down(at, button, _) => match row_at(self, at) {
                Some((index, true)) if button == Mouse::Left => self.toggle(index),
                Some((index, _)) => {
                    self.selected = index;
                    menu = (button == Mouse::Right).then_some(Message::Menu(at));
                }
                None => {}
            },
            Event::Up(_, Mouse::Left) => {
                if core::mem::take(&mut self.pressed_bar) {
                    bar(self, event);
                    redraw = true;
                }
            }
            // 行をダブルクリックしても開閉する
            Event::Double(at) => {
                if let Some((index, false)) = row_at(self, at).filter(|&(index, _)| self.has_children(index)) {
                    self.toggle(index);
                }
            }
            Event::Wheel(..) => redraw = bar(self, event),
            Event::Focus | Event::Blur => self.focus = event == Event::Focus,
            Event::Key(key, mods) if !mods.ctrl && !mods.alt => used = self.key(&rows, key),
            _ => {}
        }
        let toggled = self.nodes.iter().zip(&opened).any(|(node, &opened)| node.expanded != opened);
        if self.selected != before.0 || toggled {
            // 開閉で行が変わるので、数え直してから、選んだ行を見える所に置く
            let rows = self.rows();
            let layout = self.layout(look, rect, rows.len());
            Tree::sync(&mut self.bar, &layout, &rows, self.selected, self.selected != before.0);
            redraw = true;
        }
        let message = match (menu, self.selected != before.0, toggled) {
            (Some(menu), ..) => Some(menu),
            (None, true, _) => Some(Message::Select),
            (None, false, true) => Some(Message::Change),
            _ => None,
        };
        Reply { redraw: redraw || before != (self.selected, self.over, self.focus, self.bar.top()), used, message }
    }

    fn disabled(&self) -> bool {
        self.disabled
    }
}
