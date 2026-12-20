use alloc::string::String;

use font::Fonts;

use crate::button::Press;
use crate::canvas::text_width;
use crate::{Align, Canvas, Event, Look, Message, Point, Rect, Reply, Size, Widget, skin};

// 印（14px）と、その右の文字
fn size(text: &str, fonts: &Fonts, look: Look) -> Size {
    Size { w: look.px(14) + look.px(6) + text_width(fonts, look, text), h: look.px(20) }
}

// 印の枠と文字を描き、印の矩形を返す
fn paint(canvas: &mut Canvas, rect: Rect, text: &str, press: &Press, disabled: bool, radius: i32) -> Rect {
    let look = canvas.look;
    let mark = Rect::new(rect.x, rect.y + (rect.h - look.px(14)) / 2, look.px(14), look.px(14));
    let line = if disabled { skin::BUTTON_OFF_LINE } else { canvas.hot(press.hover, skin::LINE, canvas.accent) };
    if press.down() && !disabled {
        canvas.frame(mark, radius, look.line(), line, skin::BUTTON_DOWN, skin::BUTTON_DOWN);
    } else {
        canvas.frame(mark, radius, look.line(), line, skin::CONTENT, skin::FIELD_TOP);
    }
    let label = Rect { x: mark.right() + look.px(6), w: (rect.right() - mark.right() - look.px(6)).max(0), ..rect };
    canvas.text(label, Align::Left, if disabled { skin::OFF_INK } else { skin::INK }, text);
    if press.focus && canvas.keyboard {
        canvas.dotted(rect.inset(-2 * look.line()), skin::INK);
    }
    mark
}

pub struct Checkbox {
    pub text: String,
    pub checked: bool,
    pub disabled: bool,
    press: Press,
}

impl Checkbox {
    pub fn new(text: &str, checked: bool) -> Checkbox {
        Checkbox { text: text.into(), checked, disabled: false, press: Press::default() }
    }
}

impl Widget for Checkbox {
    fn fade_hover(&self) -> bool {
        true
    }

    fn size(&self, fonts: &Fonts, look: Look) -> Size {
        size(&self.text, fonts, look)
    }

    fn paint(&self, canvas: &mut Canvas, rect: Rect) {
        let look = canvas.look;
        let mark = paint(canvas, rect, &self.text, &self.press, self.disabled, look.px(2));
        if self.checked {
            let color =
                if self.disabled { skin::OFF_INK } else { canvas.hot(self.press.hover, canvas.accent, skin::mix(canvas.accent, 0xffffff, 42)) };
            canvas.frame(mark, look.px(2), look.line(), color, color, canvas.selection());
            canvas.check(Point { x: mark.x + look.px(2), y: mark.y + look.px(2) }, skin::CONTENT);
        }
    }

    fn event(&mut self, _fonts: &Fonts, _look: Look, rect: Rect, event: Event) -> Reply {
        if self.disabled {
            return Reply::NONE;
        }
        match self.press.event(rect, event) {
            (_, true) => {
                self.checked = !self.checked;
                Reply::message(Message::Change)
            }
            (reply, false) => reply,
        }
    }

    fn disabled(&self) -> bool {
        self.disabled
    }
}

/// 組のうち1つだけ選べる。ほかを外すのは呼ぶ側（Panel なら group）
pub struct Radio {
    pub text: String,
    pub checked: bool,
    pub disabled: bool,
    press: Press,
}

impl Radio {
    pub fn new(text: &str, checked: bool) -> Radio {
        Radio { text: text.into(), checked, disabled: false, press: Press::default() }
    }
}

impl Widget for Radio {
    fn fade_hover(&self) -> bool {
        true
    }

    fn size(&self, fonts: &Fonts, look: Look) -> Size {
        size(&self.text, fonts, look)
    }

    fn paint(&self, canvas: &mut Canvas, rect: Rect) {
        let look = canvas.look;
        let mark = paint(canvas, rect, &self.text, &self.press, self.disabled, look.px(7));
        if self.checked {
            canvas.round(mark.inset(look.px(4)), look.px(3), if self.disabled { skin::OFF_INK } else { canvas.accent });
        }
    }

    fn event(&mut self, _fonts: &Fonts, _look: Look, rect: Rect, event: Event) -> Reply {
        if self.disabled {
            return Reply::NONE;
        }
        match self.press.event(rect, event) {
            (reply, true) if self.checked => reply,
            (_, true) => {
                self.checked = true;
                Reply::message(Message::Change)
            }
            (reply, false) => reply,
        }
    }

    fn disabled(&self) -> bool {
        self.disabled
    }
}
