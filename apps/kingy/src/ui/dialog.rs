use super::{Area, Button, Color, FontSize, GAP, HitArea, Key, PANEL, Style, TextField, TextView, activates};

const PADDING: u64 = 16; // ダイアログの端と中身の間
const MARGIN: u64 = 4; // ダイアログと後ろの画面の間
const MIN_BUTTON_WIDTH: u64 = 96;
const LABEL_GAP: u64 = 6; // メッセージと入力欄の間

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DialogResult {
    Confirm,
    Cancel,
}

pub struct Dialog<'a> {
    message: &'a str,
    labels: Option<(&'a str, &'a str)>, // (決定, キャンセル)。None なら設定言語の OK と Cancel
    selected: DialogResult,
    confirm_hit: HitArea,
    cancel_hit: HitArea,
    font_size: FontSize,
}

impl<'a> Dialog<'a> {
    pub const fn new(message: &'a str) -> Self {
        Self {
            message,
            labels: None,
            selected: DialogResult::Cancel,
            confirm_hit: HitArea::new(),
            cancel_hit: HitArea::new(),
            font_size: FontSize::Normal,
        }
    }

    pub const fn font_size(mut self, font_size: FontSize) -> Self {
        self.font_size = font_size;
        self
    }

    pub const fn actions(mut self, confirm: &'a str, cancel: &'a str) -> Self {
        self.labels = Some((confirm, cancel));
        self
    }

    pub(super) fn selected_action(&self) -> DialogResult {
        self.selected
    }

    /// areaいっぱいに描きます。ボタンは右下に並びます。
    pub fn draw(&self, area: Area) {
        let (confirm, cancel) = self.labels.unwrap_or_else(|| ("OK", crate::tr("Cancel", "キャンセル")));
        let cancel = Button::new(cancel).font_size(self.font_size);
        let confirm = Button::new(confirm).font_size(self.font_size);
        let mut inner = area.inset(PADDING);
        if inner.width <= GAP || inner.height < confirm.height() {
            self.confirm_hit.clear();
            self.cancel_hit.clear();
            return;
        }

        area.grow(MARGIN).fill(Color::Black);
        area.fill(PANEL);

        let message_height = inner.height.saturating_sub(confirm.height() + PADDING);
        TextView::new(self.message)
            .style(Style::new().font_size(self.font_size))
            .draw(inner.take_top(message_height));

        // 2つのボタンは同じ幅にそろえる
        let button_width = cancel
            .width()
            .max(confirm.width())
            .max(MIN_BUTTON_WIDTH)
            .min((inner.width - GAP) / 2);
        let buttons = Area {
            x: inner.x + inner.width - button_width,
            y: inner.y + inner.height - confirm.height(),
            width: button_width,
            height: confirm.height(),
        };
        let cancel_area = Area { x: buttons.x - GAP - button_width, ..buttons };
        self.confirm_hit.set(buttons);
        self.cancel_hit.set(cancel_area);
        confirm.draw(buttons, self.selected == DialogResult::Confirm);
        cancel.draw(cancel_area, self.selected == DialogResult::Cancel);
    }

    /// EnterまたはSpaceで選択中の操作を実行し、Escでキャンセルします。
    pub fn handle_key(&mut self, key: Key) -> Option<DialogResult> {
        match key {
            Key::Left | Key::ShiftLeft => self.selected = DialogResult::Cancel,
            Key::Right | Key::ShiftRight => self.selected = DialogResult::Confirm,
            Key::Tab | Key::BackTab => {
                self.selected = match self.selected {
                    DialogResult::Confirm => DialogResult::Cancel,
                    DialogResult::Cancel => DialogResult::Confirm,
                };
            }
            Key::Click { x, y } => {
                if self.confirm_hit.at(x, y).is_some() {
                    return Some(DialogResult::Confirm);
                }
                if self.cancel_hit.at(x, y).is_some() {
                    return Some(DialogResult::Cancel);
                }
            }
            Key::Escape => return Some(DialogResult::Cancel),
            key if activates(key) => return Some(self.selected),
            _ => {}
        }
        None
    }
}

/// 一行の入力を求めるダイアログです。
pub struct Prompt<'a> {
    message: &'a str,
    field: TextField<'a>,
    buttons: Dialog<'a>,
    font_size: FontSize,
}

impl<'a> Prompt<'a> {
    pub fn new(message: &'a str, buffer: &'a mut [u8]) -> Self {
        Self {
            message,
            field: TextField::new(buffer),
            buttons: Dialog { selected: DialogResult::Confirm, ..Dialog::new("") },
            font_size: FontSize::Normal,
        }
    }

    pub fn font_size(mut self, font_size: FontSize) -> Self {
        self.field = self.field.font_size(font_size);
        self.buttons = self.buttons.font_size(font_size);
        self.font_size = font_size;
        self
    }

    pub fn set_message(&mut self, message: &'a str) {
        self.message = message;
    }

    pub fn value(&self) -> &str {
        self.field.value()
    }

    pub fn clear(&mut self) {
        self.field.set_value("");
    }

    /// 入っている文字を置き換える。入らなければ false
    pub fn set_value(&mut self, value: &str) -> bool {
        self.field.set_value(value)
    }

    pub const fn height(&self) -> u64 {
        2 * PADDING + self.font_size.line_height() + LABEL_GAP + self.field.height()
            + GAP + Button::new("").font_size(self.font_size).height()
    }

    /// areaの左上に、areaの幅で描きます。
    pub fn draw(&self, area: Area) {
        let area = Area { height: self.height(), ..area };
        self.buttons.draw(area);

        let mut inner = area.inset(PADDING);
        TextView::new(self.message)
            .style(Style::new().font_size(self.font_size))
            .draw(inner.take_top(self.font_size.line_height()));
        inner.skip(LABEL_GAP);
        self.field.draw(inner, true);
    }

    /// Enterで確定し、Escでキャンセルします。ほかのキーは入力欄に渡します。
    /// 日本語入力の未確定の文字列がある間は、EnterとEscも入力欄に渡します。
    pub fn handle_key(&mut self, key: Key) -> Option<DialogResult> {
        match key {
            Key::Enter if !self.field.composing() => Some(DialogResult::Confirm),
            Key::Escape if !self.field.composing() => Some(DialogResult::Cancel),
            Key::Click { .. } if !self.field.composing() => {
                self.field.handle_key(key, true);
                self.buttons.handle_key(key)
            }
            key => {
                self.field.handle_key(key, true);
                None
            }
        }
    }
}
