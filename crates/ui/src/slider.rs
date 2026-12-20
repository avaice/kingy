use font::Fonts;

use crate::{Canvas, Event, Key, Look, Message, Mouse, Rect, Reply, Size, Widget, skin};

pub struct Slider {
    pub min: i32,
    pub max: i32,
    pub disabled: bool,
    value: i32,
    hover: bool,
    focus: bool,
    drag: bool,
}

impl Slider {
    pub fn new(min: i32, max: i32, value: i32) -> Slider {
        let max = max.max(min);
        Slider { min, max, disabled: false, value: value.clamp(min, max), hover: false, focus: false, drag: false }
    }

    pub fn value(&self) -> i32 {
        self.value
    }

    pub fn set_value(&mut self, value: i32) -> bool {
        let value = value.clamp(self.min, self.max);
        core::mem::replace(&mut self.value, value) != value
    }

    // つまみが動ける幅（つまみの左端の位置で数える）
    fn travel(look: Look, rect: Rect) -> i32 {
        (rect.w - look.px(10)).max(1)
    }

    fn thumb(&self, look: Look, rect: Rect) -> i32 {
        let range = (self.max - self.min).max(1) as i64;
        ((Self::travel(look, rect) as i64 * (self.value - self.min) as i64 + range / 2) / range) as i32
    }

    // 横位置 x につまみの中心が来る値にする
    fn drag_to(&mut self, look: Look, rect: Rect, x: i32) -> bool {
        let (travel, range) = (Self::travel(look, rect) as i64, (self.max - self.min) as i64);
        let offset = (x - rect.x - look.px(5)) as i64;
        self.set_value(self.min + ((offset * range + travel / 2).div_euclid(travel)) as i32)
    }
}

impl Widget for Slider {
    fn fade_hover(&self) -> bool {
        true
    }

    fn size(&self, _fonts: &Fonts, look: Look) -> Size {
        Size { w: look.px(140), h: look.px(22) }
    }

    fn paint(&self, canvas: &mut Canvas, rect: Rect) {
        let look = canvas.look;
        let x = self.thumb(look, rect);
        let track = Rect::new(rect.x, rect.y + look.px(9), rect.w, look.px(4));
        canvas.frame(track, look.px(2), look.line(), skin::LINE, skin::TRACK, skin::TRACK);
        if !self.disabled {
            canvas.fill(
                Rect::new(track.x + look.line(), track.y + look.line(), x, track.h - 2 * look.line()),
                canvas.accent,
            );
        }
        let thumb = Rect::new(rect.x + x, rect.y + look.px(2), look.px(10), look.px(18));
        let (line, face, top) = if self.disabled {
            (skin::BUTTON_OFF_LINE, skin::BUTTON_OFF, skin::BUTTON_TOP)
        } else if self.drag {
            (canvas.accent, skin::BUTTON_DOWN, skin::BUTTON_DOWN_TOP)
        } else {
            let edge = canvas.hot(self.hover, skin::LINE, canvas.accent);
            let face = canvas.hot(self.hover, skin::BUTTON, canvas.selection());
            (edge, face, skin::BUTTON_TOP)
        };
        canvas.frame(thumb, look.px(2), look.line(), line, face, top);
        if !self.drag && !self.disabled {
            canvas.bevel(thumb, face);
        }
        if self.focus && canvas.keyboard {
            canvas.dotted(rect.inset(-2 * look.line()), skin::INK);
        }
    }

    fn event(&mut self, _fonts: &Fonts, look: Look, rect: Rect, event: Event) -> Reply {
        if self.disabled {
            return Reply::NONE;
        }
        let before = (self.hover, self.focus, self.drag);
        let changed = match event {
            Event::Move(at) => {
                self.hover = self.drag || rect.contains(at);
                self.drag && self.drag_to(look, rect, at.x)
            }
            Event::Leave => {
                self.hover = false;
                false
            }
            Event::Down(at, Mouse::Left, _) => {
                (self.hover, self.drag) = (true, true);
                self.drag_to(look, rect, at.x)
            }
            Event::Up(at, Mouse::Left) => {
                self.drag = false;
                self.hover = rect.contains(at);
                false
            }
            Event::Focus | Event::Blur => {
                self.focus = event == Event::Focus;
                false
            }
            Event::Key(key, _) => {
                let value = match key {
                    Key::Left | Key::Down => self.value - 1,
                    Key::Right | Key::Up => self.value + 1,
                    Key::PageDown => self.value - 3,
                    Key::PageUp => self.value + 3,
                    Key::Home => self.min,
                    Key::End => self.max,
                    _ => return Reply::NONE,
                };
                self.set_value(value)
            }
            _ => return Reply::NONE,
        };
        if changed {
            Reply::message(Message::Change)
        } else {
            Reply::redraw_if(before != (self.hover, self.focus, self.drag))
        }
    }

    fn disabled(&self) -> bool {
        self.disabled
    }
}
