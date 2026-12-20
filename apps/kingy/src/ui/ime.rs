//! 入力欄に出す、日本語入力の目印。変換の処理は shared/ime.rs にあります。

use super::{Area, BORDER, Color, FOCUS, FontSize, ON_FACE, PAD_X, SCROLL_WIDTH, Style};
pub(super) use crate::ime::Ime;

pub(super) fn new() -> Ime {
    Ime::new(crate::dictionary, crate::convert_sentence)
}

/// 日本語を打っている間、フォーカスのある入力欄の右上に目印を出します。
pub(super) fn draw_mark(area: Area) {
    if !crate::ime::on() {
        return;
    }
    let size = FontSize::Small.line_height();
    let mark = Area {
        x: area.x + area.width.saturating_sub(BORDER + SCROLL_WIDTH + PAD_X + size),
        y: area.y.saturating_sub(size / 2),
        width: size + 4,
        height: size,
    };
    mark.fill(FOCUS);
    Area { x: mark.x + 2, ..mark }.text("あ".as_bytes(), Style::new().font_size(FontSize::Small).color(ON_FACE));
}

/// 未確定の文字列の下に引く線です。areaは、その文字列の幅の行です。
pub(super) fn underline(area: Area, font_size: FontSize, selected: bool) {
    let glyph = match font_size {
        FontSize::Normal => 24,
        FontSize::Small => 16,
    };
    let thickness = if selected { 3 } else { 1 };
    Area { y: area.y + glyph + 1 - thickness, height: thickness, ..area }.fill(Color::Normal);
}
