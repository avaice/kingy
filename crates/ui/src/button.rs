use alloc::string::String;

use font::Fonts;

use crate::canvas::text_width;
use crate::{Align, Canvas, Event, Icon, Key, Look, Message, Mouse, Point, Rect, Reply, Size, Widget, skin};

/// 押す部品に共通の状態。離したときに実行し、押したまま外へ出ると取り消す
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Press {
    pub hover: bool,
    pub focus: bool,
    held: bool,  // マウスで押し始めて、まだ離していない
    armed: bool, // 押したまま、上にいる
    key: bool,   // Space を押している
}

impl Press {
    pub fn down(&self) -> bool {
        self.armed || self.key
    }

    /// 入力を状態に写す。実行するときは fired が true
    pub fn event(&mut self, rect: Rect, event: Event) -> (Reply, bool) {
        let before = (self.hover, self.focus, self.down());
        let mut fired = false;
        let mut used = true;
        match event {
            Event::Move(at) => {
                self.hover = rect.contains(at);
                self.armed = self.held && self.hover;
            }
            Event::Leave => (self.hover, self.armed) = (false, false),
            Event::Down(_, Mouse::Left, _) => (self.hover, self.held, self.armed) = (true, true, true),
            Event::Up(at, Mouse::Left) => {
                fired = self.armed;
                (self.hover, self.held, self.armed) = (rect.contains(at), false, false);
            }
            Event::Key(Key::Char(' '), _) => self.key = true,
            Event::KeyUp(Key::Char(' ')) => fired = core::mem::take(&mut self.key),
            Event::Focus => self.focus = true,
            Event::Blur => (self.focus, self.key) = (false, false),
            _ => used = false,
        }
        let redraw = fired || before != (self.hover, self.focus, self.down());
        (Reply { redraw, used, message: None }, fired)
    }
}

pub struct Button {
    pub text: String,
    pub disabled: bool,
    press: Press,
    pub(crate) enter: bool, // 今 Enter を押したら、このボタンが押される
}

impl Button {
    pub fn new(text: &str) -> Button {
        Button { text: text.into(), disabled: false, press: Press::default(), enter: false }
    }
}

impl Widget for Button {
    fn fade_hover(&self) -> bool {
        true
    }

    fn size(&self, fonts: &Fonts, look: Look) -> Size {
        Size {
            w: (text_width(fonts, look, &self.text) + look.px(20) + 2 * look.line()).max(look.px(72)),
            h: look.px(22),
        }
    }

    fn paint(&self, canvas: &mut Canvas, rect: Rect) {
        let look = canvas.look;
        let down = self.press.down() && !self.disabled;
        let (ink, line, face, top) = if self.disabled {
            (skin::OFF_INK, skin::BUTTON_OFF_LINE, skin::BUTTON_OFF, skin::BUTTON_TOP)
        } else if down {
            (skin::INK, skin::LINE, skin::BUTTON_DOWN, skin::BUTTON_DOWN_TOP)
        } else {
            let edge = canvas.hot(self.press.hover, skin::LINE, canvas.accent);
            let face = canvas.hot(self.press.hover, skin::BUTTON, canvas.selection());
            (skin::INK, edge, face, skin::BUTTON_TOP)
        };
        if self.enter && !self.disabled {
            // 青い二重の枠は「Enter で押されるボタン」
            canvas.frame(rect, look.px(3), 2 * look.line(), canvas.accent, face, face);
        } else {
            canvas.frame(rect, look.px(3), look.line(), line, face, top);
        }
        if !down && !self.disabled && !self.enter {
            canvas.bevel(rect, face);
        }
        let label = Rect { y: rect.y + down as i32 * look.line(), ..rect };
        canvas.text(label.inset(look.line()), Align::Center, ink, &self.text);
        if self.press.focus && canvas.keyboard {
            canvas.dotted(rect.inset(look.px(3)), skin::INK);
        }
    }

    fn event(&mut self, _fonts: &Fonts, _look: Look, rect: Rect, event: Event) -> Reply {
        if self.disabled {
            return Reply::NONE;
        }
        if matches!(event, Event::Key(Key::Enter, _)) {
            return Reply::message(Message::Click);
        }
        match self.press.event(rect, event) {
            (_, true) => Reply::message(Message::Click),
            (reply, false) => reply,
        }
    }

    fn disabled(&self) -> bool {
        self.disabled
    }
}

/// 絵だけのボタン（ツールバー用）。フォーカスは受けない
pub struct ToolButton {
    pub icon: Icon,
    pub disabled: bool,
    press: Press,
}

impl ToolButton {
    pub fn new(icon: Icon) -> ToolButton {
        ToolButton { icon, disabled: false, press: Press::default() }
    }
}

impl Widget for ToolButton {
    fn fade_hover(&self) -> bool {
        true
    }

    fn size(&self, _fonts: &Fonts, look: Look) -> Size {
        Size { w: look.px(24), h: look.px(22) }
    }

    fn paint(&self, canvas: &mut Canvas, rect: Rect) {
        let look = canvas.look;
        let down = self.press.down() && !self.disabled;
        // 枠と面は、ポインターが乗っている間だけ出る
        if down {
            canvas.frame(rect, look.px(3), look.line(), skin::LINE, skin::BUTTON_DOWN, skin::BUTTON_DOWN_TOP);
        } else if !self.disabled && canvas.hover.map_or(self.press.hover, |v| v != 0) {
            let edge = canvas.hot(self.press.hover, skin::FACE, skin::LINE);
            let face = canvas.hot(self.press.hover, skin::FACE, skin::BUTTON);
            canvas.frame(rect, look.px(3), look.line(), edge, face, skin::BUTTON_TOP);
        }
        let (width, height) = (look.px(self.icon.width as i32), look.px(self.icon.height as i32));
        let at =
            Point { x: rect.x + (rect.w - width) / 2, y: rect.y + (rect.h - height) / 2 + down as i32 * look.line() };
        canvas.icon(at, &self.icon, if self.disabled { 90 } else { 256 });
    }

    fn event(&mut self, _fonts: &Fonts, _look: Look, rect: Rect, event: Event) -> Reply {
        if self.disabled {
            return Reply::NONE;
        }
        match self.press.event(rect, event) {
            (_, true) => Reply::message(Message::Click),
            (reply, false) => Reply { used: false, ..reply },
        }
    }

    fn disabled(&self) -> bool {
        self.disabled
    }

    fn focusable(&self) -> bool {
        false
    }
}
