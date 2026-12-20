use alloc::string::String;
use alloc::vec::Vec;

use font::Fonts;

use crate::canvas::text_width;
use crate::{Align, Canvas, Event, Key, Look, Message, Mouse, Point, Rect, Reply, Size, Widget, skin};

/// タブと、その下のページの枠。ページの中身は、この上に重ねて置く（Panel::pages で、選んだページの部品だけを出す）
pub struct Tabs {
    pub titles: Vec<String>,
    selected: usize,
    hover: Option<usize>,
    focus: bool,
}

impl Tabs {
    pub fn new(titles: &[&str]) -> Tabs {
        Tabs { titles: titles.iter().map(|&title| title.into()).collect(), selected: 0, hover: None, focus: false }
    }

    pub fn selected(&self) -> usize {
        self.selected.min(self.titles.len().saturating_sub(1))
    }

    pub fn select(&mut self, index: usize) {
        self.selected = index;
    }

    /// ページの枠（タブの並びの下）
    pub fn frame(look: Look, rect: Rect) -> Rect {
        let strip = look.px(24).min(rect.h);
        Rect { y: rect.y + strip, h: rect.h - strip, ..rect }
    }

    /// ページの中で、部品を置ける範囲（枠と余白の内側）
    pub fn page(look: Look, rect: Rect) -> Rect {
        Tabs::frame(look, rect).inset(look.line() + look.px(12))
    }

    // タブ index の場所。選んだタブは少し高く、下はページの枠の線に重なる
    fn tab(&self, fonts: &Fonts, look: Look, rect: Rect, index: usize) -> Rect {
        let line = look.line();
        let width = |index: usize| text_width(fonts, look, &self.titles[index]) + 2 * look.px(10) + 2 * line;
        let x = rect.x + (0..index).map(|index| width(index) - line).sum::<i32>();
        let bottom = Tabs::frame(look, rect).y;
        let top = if index == self.selected() { rect.y + look.px(1) } else { rect.y + look.px(3) };
        Rect { x, y: top, w: width(index), h: bottom - top }
    }

    fn tab_at(&self, fonts: &Fonts, look: Look, rect: Rect, at: Point) -> Option<usize> {
        // 選んだタブは隣に 1px 重なるので、先に見る
        let order = core::iter::once(self.selected()).chain(0..self.titles.len());
        order.filter(|&index| index < self.titles.len()).find(|&index| self.tab(fonts, look, rect, index).contains(at))
    }

    fn choose(&mut self, index: usize) -> Option<Message> {
        (core::mem::replace(&mut self.selected, index) != index).then_some(Message::Change)
    }
}

impl Widget for Tabs {
    fn size(&self, fonts: &Fonts, look: Look) -> Size {
        let titles: i32 =
            self.titles.iter().map(|title| text_width(fonts, look, title) + 2 * look.px(10) + look.line()).sum();
        Size { w: titles + look.line(), h: look.px(24) }
    }

    fn paint(&self, canvas: &mut Canvas, rect: Rect) {
        let look = canvas.look;
        let (line, radius) = (look.line(), look.px(3));
        let frame = Tabs::frame(look, rect);
        canvas.fill(frame, skin::TAB_LINE);
        canvas.fill(frame.inset(line), skin::PAGE);
        let selected = self.selected();
        // 選んだタブを最後に描いて、隣のタブとページの枠の線に重ねる
        for index in (0..self.titles.len())
            .filter(|&index| index != selected)
            .chain((selected < self.titles.len()).then_some(selected))
        {
            let tab = self.tab(canvas.fonts, look, rect, index);
            let face = match (index == selected, self.hover == Some(index)) {
                (true, _) => skin::PAGE,
                (false, true) => skin::TAB_HOT,
                (false, false) => skin::TAB,
            };
            // 上の角だけ丸い。選んだタブは、下の線を消してページとつなげる
            let body = if index == selected { Rect { h: tab.h + line, ..tab } } else { tab };
            let clip = canvas.clip(body);
            canvas.frame(Rect { h: body.h + radius + line, ..body }, radius, line, skin::TAB_LINE, face, face);
            canvas.set_clip(clip);
            let text = if index == selected { Rect { y: tab.y + look.px(1), ..tab } } else { tab };
            canvas.text(text, Align::Center, skin::INK, &self.titles[index]);
            if index == selected && self.focus && canvas.keyboard {
                canvas.dotted(tab.inset(look.px(3)), skin::INK);
            }
        }
    }

    fn event(&mut self, fonts: &Fonts, look: Look, rect: Rect, event: Event) -> Reply {
        let count = self.titles.len();
        if count == 0 {
            return Reply::NONE;
        }
        self.selected = self.selected();
        let before = (self.selected, self.hover, self.focus);
        let mut used = false;
        let mut message = None;
        match event {
            Event::Move(at) => self.hover = self.tab_at(fonts, look, rect, at),
            Event::Leave => self.hover = None,
            Event::Focus | Event::Blur => self.focus = event == Event::Focus,
            Event::Down(at, Mouse::Left, _) => {
                if let Some(index) = self.tab_at(fonts, look, rect, at) {
                    message = self.choose(index);
                }
            }
            Event::Key(key @ (Key::Left | Key::Right), _) => {
                used = true;
                message = self.choose((self.selected + if key == Key::Right { 1 } else { count - 1 }) % count);
            }
            _ => {}
        }
        Reply { redraw: before != (self.selected, self.hover, self.focus), used, message }
    }

    fn disabled(&self) -> bool {
        false
    }

    fn hit(&self, fonts: &Fonts, look: Look, rect: Rect, at: Point) -> bool {
        self.tab_at(fonts, look, rect, at).is_some()
    }
}
