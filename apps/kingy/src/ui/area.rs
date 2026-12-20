use super::{Color, Style, draw_line};

/// 部品を置く長方形の範囲です。
#[derive(Clone, Copy)]
pub struct Area {
    pub x: u64,
    pub y: u64,
    pub width: u64,
    pub height: u64,
}

impl Area {
    pub const fn new(x: u64, y: u64, width: u64, height: u64) -> Self {
        Self { x, y, width, height }
    }

    pub fn contains(self, x: u64, y: u64) -> bool {
        x.checked_sub(self.x).is_some_and(|dx| dx < self.width)
            && y.checked_sub(self.y).is_some_and(|dy| dy < self.height)
    }

    /// アプリが描ける範囲の全体です。
    pub fn screen() -> Self {
        let (width, height) = crate::screen_size();
        Self::new(0, 0, width, height)
    }

    /// 四辺を padding だけ内側に寄せます。
    pub fn inset(self, padding: u64) -> Self {
        self.shrink(padding, padding)
    }

    /// 中央に置いた width × height の範囲です。入りきらない分は切り詰めます。
    pub fn center(self, width: u64, height: u64) -> Self {
        let width = width.min(self.width);
        let height = height.min(self.height);
        Self {
            x: self.x + (self.width - width) / 2,
            y: self.y + (self.height - height) / 2,
            width,
            height,
        }
    }

    /// 上から height だけ切り出します。残りはその分だけ下に縮みます。
    pub fn take_top(&mut self, height: u64) -> Self {
        let height = height.min(self.height);
        let top = Self { height, ..*self };
        self.y += height;
        self.height -= height;
        top
    }

    /// 上を height だけ空けます。
    pub fn skip(&mut self, height: u64) {
        self.take_top(height);
    }

    pub(super) fn shrink(self, x: u64, y: u64) -> Self {
        Self {
            x: self.x.saturating_add(x),
            y: self.y.saturating_add(y),
            width: self.width.saturating_sub(2 * x),
            height: self.height.saturating_sub(2 * y),
        }
    }

    // 四辺を margin だけ外に広げる。画面の左上からははみ出さない
    pub(super) fn grow(self, margin: u64) -> Self {
        let x = self.x.saturating_sub(margin);
        let y = self.y.saturating_sub(margin);
        Self {
            x,
            y,
            width: self.width + (self.x - x) + margin,
            height: self.height + (self.y - y) + margin,
        }
    }

    pub(super) fn fill(self, color: Color) {
        if self.width > 0 && self.height > 0 {
            crate::rect(self.x, self.y, self.width, self.height, color.palette_index());
        }
    }

    // 内側は塗らずに、枠だけを描く
    pub(super) fn frame(self, thickness: u64, color: Color) {
        if self.width <= 2 * thickness || self.height <= 2 * thickness {
            return self.fill(color);
        }
        let bottom = self.y + self.height - thickness;
        let right = self.x + self.width - thickness;
        Self { height: thickness, ..self }.fill(color);
        Self { y: bottom, height: thickness, ..self }.fill(color);
        Self { width: thickness, ..self }.fill(color);
        Self { x: right, width: thickness, ..self }.fill(color);
    }

    /// 一行だけ描きます。幅に入りきるところまで表示します。
    pub fn text(self, bytes: &[u8], style: Style) {
        if self.height >= style.font_size.line_height() {
            draw_line(bytes, style, self.x, self.y, self.width);
        }
    }
}
