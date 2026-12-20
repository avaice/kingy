use alloc::string::String;

use font::Fonts;

use crate::canvas::text_width;
use crate::{Align, Canvas, Event, Look, Rect, Reply, Size, Widget, skin};

/// 字だけの部品
pub struct Label {
    pub text: String,
    pub align: Align,
    pub disabled: bool,
}

impl Label {
    pub fn new(text: &str) -> Label {
        Label { text: text.into(), align: Align::Left, disabled: false }
    }
}

impl Widget for Label {
    fn size(&self, fonts: &Fonts, look: Look) -> Size {
        Size { w: text_width(fonts, look, &self.text), h: look.px(20) }
    }

    fn paint(&self, canvas: &mut Canvas, rect: Rect) {
        canvas.text(rect, self.align, if self.disabled { skin::OFF_INK } else { skin::INK }, &self.text);
    }

    fn event(&mut self, _fonts: &Fonts, _look: Look, _rect: Rect, _event: Event) -> Reply {
        Reply::NONE
    }

    fn disabled(&self) -> bool {
        self.disabled
    }

    fn focusable(&self) -> bool {
        false
    }
}
