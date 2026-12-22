//! 入力欄に出す、日本語入力の目印。変換の処理は shared/ime.rs にあります。

use super::{Area, BORDER, Color, FOCUS, FontSize, ON_FACE, PAD_X, SCROLL_WIDTH, Style};
pub(super) use crate::ime::Ime;

pub(super) fn new() -> Ime {
    crate::new_ime()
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

// 入力欄より後に描く部品に隠れないよう、描画ループの最後に重ねる。
static mut POPUP: Option<(Area, crate::ime::Candidates)> = None;

pub(super) fn queue(ime: &Ime, anchor: Area) {
    if ime.candidates().rows().len() > 0 {
        // アプリの描画ループだけが読み書きする。
        unsafe { POPUP = Some((anchor, *ime.candidates())) };
    }
}

// 表示したフレームの座標で判定する。
static mut HIT: Option<(Area, u64)> = None;

pub(super) fn click(x: u64, y: u64) -> Option<super::Key> {
    let Some((area, row)) = (unsafe { HIT }) else { return Some(super::Key::Click { x, y }) };
    if !area.contains(x, y) {
        return Some(super::Key::Click { x, y });
    }
    let inner = area.inset(BORDER);
    inner.contains(x, y).then(|| super::Key::Character(b'1' + ((y - inner.y) / row) as u8))
}

pub(super) fn draw_candidates() {
    unsafe { HIT = None };
    let Some((anchor, list)) = (unsafe { (&mut *(&raw mut POPUP)).take() }) else { return };
    let screen = Area::screen();
    let font = FontSize::Small;
    let row = font.line_height() + 4;
    let width = list.rows().map(|(s, _)| super::text_width(s.as_bytes(), font) + 40).max().unwrap_or(0)
        .max(112).min(screen.width);
    let height = row * list.rows().len() as u64 + 2 * BORDER;
    let x = anchor.x.min(screen.width - width);
    let below = anchor.y + anchor.height + BORDER;
    let y = if below + height <= screen.height { below } else { anchor.y.saturating_sub(height + BORDER) };
    let area = Area::new(x, y, width, height);
    unsafe { HIT = Some((area, row)) };
    area.fill(super::FACE_EDGE);
    let style = Style::new().font_size(font).color(ON_FACE);
    for (i, (word, selected)) in list.rows().enumerate() {
        let band = Area::new(x + BORDER, y + BORDER + i as u64 * row, width.saturating_sub(2 * BORDER), row);
        band.fill(if selected { FOCUS } else { super::FACE });
        band.shrink(6, 2).text(&[b'1' + i as u8], style);
        Area { x: band.x + 26, y: band.y + 2, width: band.width.saturating_sub(30), ..band }.text(word.as_bytes(), style);
    }
}
