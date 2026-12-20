use alloc::vec::Vec;

use font::Fonts;

use crate::canvas::text_width;
use crate::{
    Align, Canvas, Closed, Event, Item, Key, Look, MenuRequest, Message, Mouse, Rect, Reply, Size, Way, Widget, skin,
};

/// 選択欄。押すと下に選択肢が開く
pub struct Select {
    pub disabled: bool,
    items: Vec<Item>, // 選択肢。id は番号
    selected: usize,
    hover: bool,
    focus: bool,
    open: bool,
    swallow: bool, // 開いている欄を押して閉じた。同じ押下でもう一度開かない
}

impl Select {
    pub fn new(options: &[&str], selected: usize) -> Select {
        let mut select = Select {
            disabled: false,
            items: Vec::new(),
            selected,
            hover: false,
            focus: false,
            open: false,
            swallow: false,
        };
        select.set_options(options);
        select
    }

    pub fn set_options(&mut self, options: &[&str]) {
        self.items = options.iter().enumerate().map(|(index, option)| Item::new(index as u32, option)).collect();
        self.selected = self.selected.min(options.len().saturating_sub(1));
    }

    pub fn selected(&self) -> usize {
        self.selected
    }

    pub fn select(&mut self, index: usize) {
        self.selected = index.min(self.items.len().saturating_sub(1));
    }

    /// 選んでいる選択肢の字
    pub fn text(&self) -> &str {
        self.items.get(self.selected).map_or("", |item| &item.text)
    }

    fn choose(&mut self, index: usize) -> Option<Message> {
        (core::mem::replace(&mut self.selected, index) != index).then_some(Message::Change)
    }
}

impl Widget for Select {
    fn size(&self, fonts: &Fonts, look: Look) -> Size {
        let widest = self.items.iter().map(|item| text_width(fonts, look, &item.text)).max().unwrap_or(0);
        Size { w: (widest + look.px(6 + 24) + 2 * look.line()).max(look.px(110)), h: look.px(22) }
    }

    fn paint(&self, canvas: &mut Canvas, rect: Rect) {
        let look = canvas.look;
        let (line, radius) = (look.line(), look.px(3));
        let (edge, face, ink, button, arrow) = match (self.disabled, self.hover || self.open) {
            (true, _) => (skin::BUTTON_OFF_LINE, skin::BUTTON_OFF, skin::OFF_INK, skin::BUTTON_OFF, skin::ARROW_OFF),
            (false, true) => (skin::FIELD_HOT_LINE, skin::CONTENT, skin::INK, skin::BUTTON_HOT, skin::INK),
            (false, false) => (skin::LINE, skin::CONTENT, skin::INK, skin::BUTTON, skin::INK),
        };
        canvas.frame(rect, radius, line, edge, face, if self.disabled { face } else { skin::FIELD_TOP });
        // 右端の、下向きの矢印のボタン
        let drop = Rect::new(rect.right() - line - look.px(18), rect.y + line, look.px(18), rect.h - 2 * line);
        canvas.keep_corners(rect, radius, |canvas| {
            canvas.fill(drop, button);
            canvas.fill(Rect { w: line, ..drop }, if self.disabled { edge } else { skin::LINE });
        });
        canvas.arrow(Rect { x: drop.x + line, w: drop.w - line, ..drop }, Way::Down, arrow);
        let text = Rect {
            x: rect.x + line + look.px(6),
            w: (drop.x - look.px(6) - rect.x - line - look.px(6)).max(0),
            ..rect
        };
        canvas.text(text, Align::Left, ink, self.text());
        if self.focus && canvas.keyboard {
            canvas.dotted(rect.inset(look.px(3)), skin::INK);
        }
    }

    fn event(&mut self, _fonts: &Fonts, _look: Look, rect: Rect, event: Event) -> Reply {
        if self.disabled || self.items.is_empty() {
            return Reply::NONE;
        }
        let before = (self.hover, self.focus, self.open, self.selected);
        let swallow = core::mem::take(&mut self.swallow);
        let last = self.items.len() - 1;
        let mut used = true;
        let mut message = None;
        match event {
            Event::Move(_) => self.hover = true,
            Event::Leave => self.hover = false,
            Event::Focus | Event::Blur => self.focus = event == Event::Focus,
            Event::Down(at, Mouse::Left, _) => self.open = rect.contains(at) && !swallow,
            Event::Key(Key::Char(' ') | Key::F(4), _) => self.open = true,
            Event::Key(Key::Down, mods) if mods.alt => self.open = true,
            Event::Key(Key::Down, _) => message = self.choose((self.selected + 1).min(last)),
            Event::Key(Key::Up, _) => message = self.choose(self.selected.saturating_sub(1)),
            Event::Key(Key::Home, _) => message = self.choose(0),
            Event::Key(Key::End, _) => message = self.choose(last),
            _ => used = false,
        }
        Reply { redraw: before != (self.hover, self.focus, self.open, self.selected), used, message }
    }

    fn disabled(&self) -> bool {
        self.disabled
    }

    fn menu(&self, _fonts: &Fonts, look: Look, rect: Rect) -> Option<MenuRequest<'_>> {
        let at = crate::Point { x: rect.x, y: rect.bottom() - look.line() };
        self.open.then_some(MenuRequest { key: 0, items: &self.items, at, min_width: rect.w, hot: Some(self.selected) })
    }

    fn menu_closed(&mut self, _fonts: &Fonts, _look: Look, rect: Rect, how: Closed) -> Reply {
        self.open = false;
        let message = match how {
            Closed::Picked(id) => self.choose(id as usize),
            Closed::Outside(at) => {
                self.swallow = rect.contains(at);
                None
            }
            _ => None,
        };
        Reply { redraw: true, used: true, message }
    }
}
