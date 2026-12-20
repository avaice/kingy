use alloc::string::String;
use alloc::vec::Vec;

use font::Fonts;

use crate::{Align, Canvas, Event, Look, Rect, Reply, Size, Widget, skin};

/// ウィンドウの下端に置く、字の欄の並び。最初の欄が余りの幅を取り、残りは字の幅で右に寄る
pub struct StatusBar {
    pub cells: Vec<String>,
}

impl StatusBar {
    pub fn new(cells: &[&str]) -> StatusBar {
        StatusBar { cells: cells.iter().map(|&cell| cell.into()).collect() }
    }
}

impl Widget for StatusBar {
    fn size(&self, _fonts: &Fonts, look: Look) -> Size {
        Size { w: look.px(150), h: look.px(22) + look.line() }
    }

    fn paint(&self, canvas: &mut Canvas, rect: Rect) {
        let look = canvas.look;
        let (line, pad, gap) = (look.line(), look.px(8), look.px(4));
        canvas.fill(Rect { h: line, ..rect }, skin::BAR_LINE);
        let band = Rect { y: rect.y + line, h: rect.h - line, ..rect };
        let mut right = rect.right() - look.px(2);
        for (index, cell) in self.cells.iter().enumerate().rev() {
            let width = if index == 0 { right - rect.x - look.px(2) } else { canvas.text_width(cell) + 2 * pad };
            let area = Rect { x: right - width + pad, w: (width - 2 * pad).max(0), ..band };
            canvas.text(area, Align::Left, skin::INK, cell);
            right -= width + gap;
        }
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
