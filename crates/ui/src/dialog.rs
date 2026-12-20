use alloc::string::String;
use alloc::vec::Vec;

use font::Fonts;

use crate::button::Press;
use crate::canvas::text_width;
use crate::{
    Align, Button, Canvas, Edit, Event, Icon, Id, Key, Label, Look, Message, Mods, Mouse, Panel, Point, Rect, Reply,
    Size, TextField, Widget, skin,
};

/// ダイアログのボタン。押すと value が届く
#[derive(Clone)]
pub struct Choice {
    pub text: String,
    pub value: u32,
    pub default: bool, // Enter で押す。最初にフォーカスがある
    pub cancel: bool,  // Esc と閉じるボタンで押す（なければ最後のボタン）
}

impl Choice {
    pub fn new(text: &str, value: u32) -> Choice {
        Choice { text: text.into(), value, default: false, cancel: false }
    }

    pub fn default(self) -> Choice {
        Choice { default: true, ..self }
    }

    pub fn cancel(self) -> Choice {
        Choice { cancel: true, ..self }
    }
}

// 絵だけの部品
struct Picture(Icon);

impl Widget for Picture {
    fn size(&self, _fonts: &Fonts, look: Look) -> Size {
        Size { w: look.px(self.0.width as i32), h: look.px(self.0.height as i32) }
    }

    fn paint(&self, canvas: &mut Canvas, rect: Rect) {
        canvas.icon(Point { x: rect.x, y: rect.y }, &self.0, 256);
    }

    fn event(&mut self, _fonts: &Fonts, _look: Look, _rect: Rect, _event: Event) -> Reply {
        Reply::NONE
    }

    fn disabled(&self) -> bool {
        false
    }

    fn focusable(&self) -> bool {
        false
    }
}

/// 絵・文・ボタン（と入力欄）のダイアログ。Panel::dialog で出す
pub struct Dialog {
    title: String,
    panel: Panel,
    ids: Vec<Id>,
    buttons: Vec<(Id, u32)>,
    field: Option<Id>,
    cancel: u32,
    rect: Rect,
    close: Press,
    active: bool,
    dirty: bool,       // 枠ごと描き直す
    close_dirty: bool, // 閉じるボタンだけ描き直す
}

impl Dialog {
    /// text は "\n" で行を分ける
    pub fn new(fonts: &Fonts, look: Look, title: &str, icon: Option<Icon>, text: &str, choices: &[Choice]) -> Dialog {
        let px = |v: i32| look.px(v);
        let line = look.line();
        let lines: Vec<&str> = text.split('\n').collect();
        let row = px(18);
        let text_size = Size {
            w: lines.iter().map(|line| text_width(fonts, look, line)).max().unwrap_or(0),
            h: row * lines.len() as i32,
        };
        let icon_size = icon
            .as_ref()
            .map_or(Size { w: 0, h: 0 }, |icon| Size { w: px(icon.width as i32), h: px(icon.height as i32) });
        let gap = if icon.is_some() { px(12) } else { 0 };
        let body = text_size.h.max(icon_size.h);
        let sizes: Vec<Size> = choices.iter().map(|choice| Button::new(&choice.text).size(fonts, look)).collect();
        let buttons = sizes.iter().map(|size| size.w + px(8)).sum::<i32>() - px(8);
        let bar = px(8) + text_width(fonts, look, title) + px(6) + px(20) + px(3);
        let inner = (px(16) + icon_size.w + gap + text_size.w + px(16)).max(px(12) + buttons + px(12)).max(bar);
        let top = line + px(24) + px(16);
        let rect = Rect::new(0, 0, inner + 2 * line, top + body + px(12) + px(22) + px(12) + line);

        let mut panel = Panel::new(look, skin::FACE);
        let mut ids = Vec::new();
        let left = line + px(16);
        if let Some(icon) = icon {
            let at = Rect::new(left, top + (body - icon_size.h) / 2, icon_size.w, icon_size.h);
            ids.push(panel.add(at, Picture(icon)));
        }
        for (index, text) in lines.into_iter().enumerate() {
            let y = top + (body - text_size.h) / 2 + row * index as i32;
            ids.push(panel.add(Rect::new(left + icon_size.w + gap, y, text_size.w, row), Label::new(text)));
        }
        let mut x = rect.w - line - px(12) - buttons;
        let mut ends = Vec::new();
        for (choice, size) in choices.iter().zip(&sizes) {
            let id = panel.add(Rect::new(x, top + body + px(12), size.w, size.h), Button::new(&choice.text));
            ends.push((id, choice.value));
            x += size.w + px(8);
        }
        ids.extend(ends.iter().map(|&(id, _)| id));
        let find = |wanted: fn(&Choice) -> bool| choices.iter().position(wanted).map(|index| ends[index]);
        let cancel = find(|choice| choice.cancel).or(ends.last().copied());
        let first = find(|choice| choice.default);
        if let Some((id, _)) = cancel {
            panel.set_cancel(id);
        }
        if let Some((id, _)) = first {
            panel.set_default(id);
        }
        if let Some((id, _)) = first.or(ends.first().copied()) {
            panel.focus(fonts, id);
        }
        Dialog {
            title: title.into(),
            panel,
            ids,
            buttons: ends,
            field: None,
            cancel: cancel.map_or(0, |(_, value)| value),
            rect,
            close: Press::default(),
            active: true,
            dirty: true,
            close_dirty: false,
        }
    }

    /// 文の下に入力欄を置く（初めは text を全部選んである）。答えたときの字は Panel::answer_text で読む
    pub fn field(mut self, fonts: &Fonts, text: &str) -> Dialog {
        let look = self.panel.look();
        let (line, height, gap) = (look.line(), look.px(22), look.px(12));
        let width = (self.rect.w - 2 * line - look.px(32)).max(look.px(260));
        let wider = width + 2 * line + look.px(32) - self.rect.w;
        let y = self.buttons.first().map_or(self.rect.h - line - gap - height, |&(id, _)| self.panel.rect(id).y);
        for &(id, _) in &self.buttons {
            let rect = self.panel.rect(id);
            self.panel.set_rect(id, Rect { x: rect.x + wider.max(0), y: rect.y + height + gap, ..rect });
        }
        self.rect.w += wider.max(0);
        self.rect.h += height + gap;
        let id = self.panel.add(Rect::new(line + look.px(16), y, width, height), TextField::new(text));
        self.ids.push(id);
        self.field = Some(id);
        self.panel.focus(fonts, id);
        self
    }

    /// 入力欄の字（入力欄がなければ空）
    pub(crate) fn text(&self) -> &str {
        self.field.and_then(|id| self.panel.get::<TextField>(id)).map_or("", TextField::text)
    }

    // 入力欄に日本語入力やクリップボードの操作を渡す。clipboard は呼ぶ側の面のもの
    pub(crate) fn edit(&mut self, fonts: &Fonts, edit: Edit, clipboard: &mut String) {
        core::mem::swap(&mut self.panel.clipboard, clipboard);
        self.panel.edit(fonts, edit);
        core::mem::swap(&mut self.panel.clipboard, clipboard);
    }

    pub(crate) fn composing(&self) -> Option<bool> {
        self.panel.composing()
    }

    /// 枠を含めた大きさ
    pub fn size(&self) -> Size {
        Size { w: self.rect.w, h: self.rect.h }
    }

    pub(crate) fn rect(&self) -> Rect {
        self.rect
    }

    pub(crate) fn keyboard(&self) -> bool {
        self.panel.keyboard()
    }

    // 出す前に、下の面の様子（キーボードで操作中か、前面にあるか）を引き継ぐ
    pub(crate) fn start(&mut self, fonts: &Fonts, keyboard: bool, active: bool) {
        self.panel.set_keyboard(keyboard);
        if !active {
            self.event_inner(fonts, Event::Blur);
        }
    }

    // within の中央に置く
    pub(crate) fn place(&mut self, within: Rect) {
        let center = |from: i32, room: i32, size: i32| (from + (room - size) / 2).min(from + room - size).max(from);
        let (x, y) = (center(within.x, within.w, self.rect.w), center(within.y, within.h, self.rect.h));
        let (dx, dy) = (x - self.rect.x, y - self.rect.y);
        if (dx, dy) == (0, 0) {
            return;
        }
        for &id in &self.ids {
            let rect = self.panel.rect(id);
            self.panel.set_rect(id, Rect { x: rect.x + dx, y: rect.y + dy, ..rect });
        }
        (self.rect.x, self.rect.y, self.dirty) = (x, y, true);
    }

    // タイトルバー（枠の内側の明るい線を含む）と、閉じるボタン
    fn bar(&self, look: Look) -> (Rect, Rect) {
        let inner = self.rect.inset(look.line());
        let bar = Rect { h: look.px(24), ..inner };
        (bar, Rect::new(bar.right() - look.px(3 + 20), bar.y + look.px(3), look.px(20), look.px(18)))
    }

    /// 入力を受ける。ボタンが押されたら、その値を返す。clipboard は呼ぶ側の面のもの（入力欄の Ctrl+C・X・V）
    pub(crate) fn event(&mut self, fonts: &Fonts, event: Event, clipboard: &mut String) -> Option<u32> {
        core::mem::swap(&mut self.panel.clipboard, clipboard);
        let answer = self.event_inner(fonts, event);
        core::mem::swap(&mut self.panel.clipboard, clipboard);
        answer
    }

    fn event_inner(&mut self, fonts: &Fonts, event: Event) -> Option<u32> {
        let (_, close) = self.bar(self.panel.look());
        let pointer = match event {
            Event::Move(_) | Event::Leave | Event::Up(_, Mouse::Left) => true,
            Event::Down(at, Mouse::Left, _) => close.contains(at),
            _ => false,
        };
        if pointer {
            let (reply, fired) = self.close.event(close, event);
            self.close_dirty |= reply.redraw;
            if fired {
                return Some(self.cancel);
            }
            if matches!(event, Event::Down(..)) {
                return None;
            }
        }
        // 矢印でもボタンを移る
        let event = match event {
            Event::Focus | Event::Blur => {
                (self.active, self.dirty) = (event == Event::Focus, true);
                event
            }
            Event::Key(Key::Right | Key::Down, _) if !self.typing() => Event::Key(Key::Tab, Mods::default()),
            Event::Key(Key::Left | Key::Up, _) if !self.typing() => {
                Event::Key(Key::Tab, Mods { shift: true, ..Mods::default() })
            }
            _ => event,
        };
        let (id, message) = self.panel.event(fonts, event)?;
        let button = self.buttons.iter().find(|&&(button, _)| button == id)?;
        (message == Message::Click).then_some(button.1)
    }

    // フォーカスが入力欄にある
    fn typing(&self) -> bool {
        self.field.is_some() && self.panel.focused() == self.field
    }

    // 枠ごと描き直す必要があるか
    pub(crate) fn stale(&mut self) -> bool {
        core::mem::take(&mut self.dirty)
    }

    fn paint_close(&self, canvas: &mut Canvas, close: Rect) {
        let look = canvas.look;
        let down = self.close.down();
        let (face, edge, top) = match (down, self.close.hover, self.active) {
            (true, ..) => (skin::CLOSE_DOWN, skin::CLOSE_LINE, skin::CLOSE_DOWN_TOP),
            (false, true, true) => (skin::CLOSE_HOT, skin::CLOSE_LINE, skin::CLOSE_TOP),
            (false, false, false) => (skin::CLOSE_OFF, skin::CLOSE_OFF_LINE, skin::CLOSE_OFF_TOP),
            _ => (skin::CLOSE, skin::CLOSE_LINE, skin::CLOSE_TOP),
        };
        canvas.fill(close, if self.active { skin::TITLE } else { skin::TITLE_OFF });
        canvas.frame(close, look.px(3), look.line(), edge, face, top);
        // ×（等倍で 10×10）
        let origin = Point { x: close.x + look.px(5), y: close.y + look.px(4) + down as i32 * look.line() };
        canvas.stroke(origin, &[(2, 2), (18, 18)], 2, skin::TITLE_INK);
        canvas.stroke(origin, &[(18, 2), (2, 18)], 2, skin::TITLE_INK);
    }

    /// 描く。all なら枠ごと（下が描き直してあること）、そうでなければ変わった所だけ。描いた範囲を返す
    pub(crate) fn paint(&mut self, canvas: &mut Canvas, all: bool) -> Rect {
        let look = canvas.look;
        let line = look.line();
        let (bar, close) = self.bar(look);
        let mut painted = Rect::default();
        if all {
            let (face, ink) =
                if self.active { (skin::TITLE, skin::TITLE_INK) } else { (skin::TITLE_OFF, skin::TITLE_OFF_INK) };
            canvas.frame(self.rect, look.px(4), line, skin::WINDOW_LINE, skin::WINDOW_RING, skin::WINDOW_RING);
            // 明るい線の内側を、タイトルバーと面に分けて塗る
            let inside = self.rect.inset(2 * line);
            let clip = canvas.clip(Rect { h: bar.bottom() - self.rect.y, ..self.rect });
            canvas.round(inside, look.px(2), face);
            canvas.set_clip(clip);
            canvas.clip(Rect { y: bar.bottom(), h: self.rect.bottom() - bar.bottom(), ..self.rect });
            canvas.round(inside, look.px(2), skin::FACE);
            canvas.set_clip(clip);
            let x = bar.x + look.px(8);
            canvas.text(Rect { x, w: (close.x - look.px(6) - x).max(0), ..bar }, Align::Left, ink, &self.title);
            painted = self.rect;
        }
        if all || self.close_dirty {
            self.paint_close(canvas, close);
            painted = painted.union(close);
        }
        self.close_dirty = false;
        painted.union(self.panel.paint(canvas, all))
    }
}
