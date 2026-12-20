use super::{
    Area, BORDER, Color, FACE, FACE_EDGE, FOCUS, FontSize, GAP, HitArea, Key, ON_FACE, OUTLINE, PAD_X,
    SCROLL_WIDTH, Style, activates, control_height, focus_ring, outline, scroll_indicator,
    text_width,
};

const BUTTON_PAD_X: u64 = 18; // ボタンの端とラベルの間
const BUTTON_EDGE: u64 = 3; // ボタンの下の縁の高さ
const ROW_PAD_Y: u64 = 4; // リストの行の上下の余白
const SLIDER_TRACK: u64 = 6; // スライダーの溝の太さ
const SLIDER_KNOB: u64 = 12; // スライダーのつまみの幅

pub struct Button<'a> {
    label: &'a str,
    pub(super) hit: HitArea,
    font_size: FontSize,
}

impl<'a> Button<'a> {
    pub const fn new(label: &'a str) -> Self {
        Self {
            label,
            hit: HitArea::new(),
            font_size: FontSize::Normal,
        }
    }

    pub const fn font_size(mut self, font_size: FontSize) -> Self {
        self.font_size = font_size;
        self
    }

    /// ラベルがちょうど入る幅です。
    pub fn width(&self) -> u64 {
        text_width(self.label.as_bytes(), self.font_size) + 2 * BUTTON_PAD_X
    }

    pub const fn height(&self) -> u64 {
        control_height(self.font_size)
    }

    /// areaの左上に、areaの幅で描きます。
    pub fn draw(&self, area: Area, focused: bool) {
        let area = Area { height: self.height(), ..area };
        self.hit.set(area);
        if focused {
            focus_ring(area);
        }
        area.fill(FACE);
        let face_height = area.height - BUTTON_EDGE;
        Area { y: area.y + face_height, height: BUTTON_EDGE, ..area }.fill(FACE_EDGE);

        let line_height = self.font_size.line_height();
        let inner = area.shrink(PAD_X, 0);
        let width = text_width(self.label.as_bytes(), self.font_size).min(inner.width);
        Area {
            x: inner.x + (inner.width - width) / 2,
            y: area.y + (face_height - line_height) / 2,
            width,
            height: line_height,
        }
        .text(self.label.as_bytes(), Style::new().font_size(self.font_size).color(ON_FACE));
    }

    pub fn handle_key(&self, key: Key, focused: bool) -> bool {
        match key {
            Key::Click { x, y } => self.hit.at(x, y).is_some(),
            _ => focused && activates(key),
        }
    }
}

pub struct Checkbox<'a> {
    label: &'a str,
    checked: bool,
    pub(super) hit: HitArea,
    font_size: FontSize,
}

impl<'a> Checkbox<'a> {
    pub const fn new(label: &'a str, checked: bool) -> Self {
        Self {
            label,
            checked,
            hit: HitArea::new(),
            font_size: FontSize::Normal,
        }
    }

    pub const fn font_size(mut self, font_size: FontSize) -> Self {
        self.font_size = font_size;
        self
    }

    pub fn checked(&self) -> bool {
        self.checked
    }

    pub const fn height(&self) -> u64 {
        self.font_size.line_height()
    }

    /// areaの左上に描きます。ラベルはareaの幅までです。
    pub fn draw(&self, area: Area, focused: bool) {
        let area = Area { height: self.height(), ..area };
        let line_height = self.font_size.line_height();
        let size = line_height.min(22).min(area.width);
        let mark = Area {
            y: area.y + (area.height - size) / 2,
            width: size,
            height: size,
            ..area
        };
        let indent = size + GAP;
        let label = Area {
            x: area.x + indent,
            y: area.y + (area.height - line_height) / 2,
            width: area.width.saturating_sub(indent),
            height: line_height,
        };
        let label_width = text_width(self.label.as_bytes(), self.font_size).min(label.width);
        let hit = Area { width: (indent + label_width).min(area.width), ..area };
        self.hit.set(hit);
        if focused {
            focus_ring(hit);
        }

        if self.checked {
            mark.fill(FACE);
            draw_check(mark);
        } else {
            mark.frame(BORDER, FACE_EDGE);
        }
        label.text(self.label.as_bytes(), Style::new().font_size(self.font_size));
    }

    /// 値が切り替わったら true を返します。
    pub fn handle_key(&mut self, key: Key, focused: bool) -> bool {
        let activate = match key {
            Key::Click { x, y } => self.hit.at(x, y).is_some(),
            _ => focused && activates(key),
        };
        if !activate {
            return false;
        }
        self.checked = !self.checked;
        true
    }
}

// 8×8 のマスに描いたチェックの印。各マスは下に1マス伸ばして太くする
const CHECK: [(u64, u64); 6] = [(1, 3), (2, 4), (3, 5), (4, 4), (5, 3), (6, 2)];

fn draw_check(mark: Area) {
    let unit = mark.width / 8;
    let left = mark.x + (mark.width - unit * 8) / 2;
    let top = mark.y + (mark.height - unit * 8) / 2;
    for (x, y) in CHECK {
        Area::new(left + x * unit, top + y * unit, unit, unit * 2).fill(ON_FACE);
    }
}

/// 描画したリストのうち、項目が並ぶ範囲です。
#[derive(Clone, Copy)]
pub struct ListRows {
    area: Area,
    row_height: u64,
    first: usize,
    count: usize,
}

impl ListRows {
    pub fn row_at(self, x: u64, y: u64) -> Option<usize> {
        if !self.area.contains(x, y) {
            return None;
        }
        let row = ((y - self.area.y) / self.row_height) as usize;
        (row < self.count).then_some(self.first + row)
    }
}

pub struct SelectableList<'a> {
    items: &'a [&'a str],
    selected: usize,
    first_visible: usize,
    rows: usize,
    pub(super) hit: HitArea,
    font_size: FontSize,
}

impl<'a> SelectableList<'a> {
    pub const fn new(items: &'a [&'a str]) -> Self {
        Self {
            items,
            selected: 0,
            first_visible: 0,
            rows: 4,
            hit: HitArea::new(),
            font_size: FontSize::Normal,
        }
    }

    pub const fn font_size(mut self, font_size: FontSize) -> Self {
        self.font_size = font_size;
        self
    }

    /// 一度に見せる行数を決めます。
    pub const fn rows(mut self, rows: usize) -> Self {
        self.rows = if rows == 0 { 1 } else { rows };
        let first = (self.selected + 1).saturating_sub(self.rows); // 選択中の行が見えるように
        if self.first_visible < first {
            self.first_visible = first;
        }
        self
    }

    /// 選択しておく項目を指定します。
    pub const fn select(mut self, index: usize) -> Self {
        self.selected = if index < self.items.len() { index } else { self.items.len().saturating_sub(1) };
        self.first_visible = (self.selected + 1).saturating_sub(self.rows);
        self
    }

    pub fn selected(&self) -> Option<usize> {
        (!self.items.is_empty()).then_some(self.selected)
    }

    const fn row_height(&self) -> u64 {
        self.font_size.line_height() + 2 * ROW_PAD_Y
    }

    pub const fn height(&self) -> u64 {
        self.rows as u64 * self.row_height() + 2 * BORDER
    }

    /// areaの左上に、areaの幅で描きます。
    pub fn draw(&self, area: Area, focused: bool) -> ListRows {
        let area = Area { height: self.height(), ..area };
        self.hit.set(area);
        area.fill(outline(focused));
        let inner = area.inset(BORDER);
        inner.fill(Color::Black);

        let rows = self.visible_rows(area);
        if rows.area.width < inner.width {
            scroll_indicator(inner, self.items.len(), self.rows, self.first_visible);
        }
        let mut content = rows.area;
        for (row, item) in self.items.iter().skip(self.first_visible).take(self.rows).enumerate() {
            let row_area = content.take_top(self.row_height());
            let mut color = Color::Normal;
            if self.first_visible + row == self.selected {
                row_area.fill(if focused { FOCUS } else { OUTLINE });
                if focused {
                    color = ON_FACE;
                }
            }
            row_area
                .shrink(PAD_X, ROW_PAD_Y)
                .text(item.as_bytes(), Style::new().font_size(self.font_size).color(color));
        }
        rows
    }

    fn visible_rows(&self, area: Area) -> ListRows {
        let mut inner = Area { height: self.height(), ..area }.inset(BORDER);
        if self.items.len() > self.rows && inner.width > SCROLL_WIDTH {
            inner.width -= SCROLL_WIDTH;
        }
        ListRows {
            area: inner,
            row_height: self.row_height(),
            first: self.first_visible,
            count: self.items.len().saturating_sub(self.first_visible).min(self.rows),
        }
    }

    pub(super) fn row_at(&self, x: u64, y: u64) -> Option<usize> {
        self.visible_rows(self.hit.at(x, y)?).row_at(x, y)
    }

    /// Enterまたはクリックで決定された項目のインデックスを返します。
    pub fn handle_key(&mut self, key: Key) -> Option<usize> {
        match key {
            Key::Up => self.selected = self.selected.saturating_sub(1),
            Key::Down if self.selected + 1 < self.items.len() => self.selected += 1,
            Key::Enter => return self.selected(),
            Key::Click { x, y } => {
                self.selected = self.row_at(x, y)?;
                return self.selected();
            }
            _ => {}
        }
        // 選択中の行が見える位置までスクロールする
        self.first_visible = self
            .first_visible
            .clamp((self.selected + 1).saturating_sub(self.rows), self.selected);
        None
    }
}

/// 左右キーでつまみを動かして、0〜maxの値を選びます。
pub struct Slider {
    value: u64,
    max: u64,
    pub(super) hit: HitArea,
    font_size: FontSize,
}

impl Slider {
    pub const fn new(value: u64, max: u64) -> Self {
        Self {
            value: if value < max { value } else { max },
            max,
            hit: HitArea::new(),
            font_size: FontSize::Normal,
        }
    }

    /// 高さを、同じ大きさの文字と並べられるようにそろえます。
    pub const fn font_size(mut self, font_size: FontSize) -> Self {
        self.font_size = font_size;
        self
    }

    pub fn value(&self) -> u64 {
        self.value
    }

    pub fn set_value(&mut self, value: u64) {
        self.value = value.min(self.max);
    }

    pub const fn height(&self) -> u64 {
        self.font_size.line_height()
    }

    /// areaの左上に、areaの幅で描きます。
    pub fn draw(&self, area: Area, focused: bool) {
        let area = Area { height: self.height(), ..area };
        if area.width < SLIDER_KNOB || self.max == 0 {
            self.hit.clear();
            return;
        }
        self.hit.set(area);
        let offset = (area.width - SLIDER_KNOB) * self.value / self.max; // つまみの左端
        let track = Area {
            y: area.y + (area.height - SLIDER_TRACK) / 2,
            height: SLIDER_TRACK,
            ..area
        };
        track.fill(OUTLINE);
        Area { width: offset, ..track }.fill(if focused { FOCUS } else { FACE_EDGE });

        let knob = Area { x: area.x + offset, width: SLIDER_KNOB, ..area };
        if focused {
            focus_ring(knob);
        }
        knob.fill(FACE);
        Area { y: knob.y + knob.height - BUTTON_EDGE, height: BUTTON_EDGE, ..knob }.fill(FACE_EDGE);
    }

    /// 値が変わったら true を返します。
    pub fn handle_key(&mut self, key: Key, focused: bool) -> bool {
        let value = match key {
            Key::Left | Key::ShiftLeft => self.value.saturating_sub(1),
            Key::Right | Key::ShiftRight => (self.value + 1).min(self.max),
            Key::Click { x, y } => {
                let Some(area) = self.hit.at(x, y) else { return false };
                let travel = area.width.saturating_sub(SLIDER_KNOB);
                if travel == 0 {
                    return false;
                }
                let offset = (x - area.x).saturating_sub(SLIDER_KNOB / 2).min(travel);
                (offset * self.max + travel / 2) / travel
            }
            _ => return false,
        };
        if !focused || value == self.value {
            return false;
        }
        self.value = value;
        true
    }
}
