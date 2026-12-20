use super::{Button, Checkbox, Dialog, DialogResult, Key, SelectableList, Slider, TextArea, TextField};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ControlEvent {
    Changed,
    Activated,
    Selected(usize),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UiEvent<Id> {
    Changed,
    Control { id: Id, event: ControlEvent },
    Dialog(DialogResult),
    DismissRequested,
}

/// フォーカスを持つ部品への入力を処理します。
pub trait Focusable {
    fn on_key(&mut self, key: Key) -> Option<ControlEvent>;

    fn hit_test(&self, _x: u64, _y: u64) -> bool {
        false
    }

    /// 日本語入力の未確定の文字列がある間は true を返します。その間は、TabやEscもこの部品に届きます。
    fn composing(&self) -> bool {
        false
    }
}

impl Focusable for Button<'_> {
    fn hit_test(&self, x: u64, y: u64) -> bool {
        self.hit.at(x, y).is_some()
    }

    fn on_key(&mut self, key: Key) -> Option<ControlEvent> {
        self.handle_key(key, true).then_some(ControlEvent::Activated)
    }
}

impl Focusable for Checkbox<'_> {
    fn hit_test(&self, x: u64, y: u64) -> bool {
        self.hit.at(x, y).is_some()
    }

    fn on_key(&mut self, key: Key) -> Option<ControlEvent> {
        self.handle_key(key, true).then_some(ControlEvent::Changed)
    }
}

impl Focusable for Slider {
    fn hit_test(&self, x: u64, y: u64) -> bool {
        self.hit.at(x, y).is_some()
    }

    fn on_key(&mut self, key: Key) -> Option<ControlEvent> {
        self.handle_key(key, true).then_some(ControlEvent::Changed)
    }
}

impl Focusable for TextField<'_> {
    fn hit_test(&self, x: u64, y: u64) -> bool {
        self.hit.at(x, y).is_some()
    }

    fn on_key(&mut self, key: Key) -> Option<ControlEvent> {
        let changed = self.handle_key(key, true);
        (changed && !matches!(key, Key::Click { .. })).then_some(ControlEvent::Changed)
    }

    fn composing(&self) -> bool {
        self.composing()
    }
}

impl Focusable for TextArea<'_> {
    fn hit_test(&self, x: u64, y: u64) -> bool {
        self.hit.at(x, y).is_some()
    }

    fn on_key(&mut self, key: Key) -> Option<ControlEvent> {
        let changed = self.handle_key(key, true);
        (changed && !matches!(key, Key::Click { .. })).then_some(ControlEvent::Changed)
    }

    fn composing(&self) -> bool {
        self.composing()
    }
}

impl Focusable for SelectableList<'_> {
    fn hit_test(&self, x: u64, y: u64) -> bool {
        self.row_at(x, y).is_some()
    }

    fn on_key(&mut self, key: Key) -> Option<ControlEvent> {
        let previous = self.selected();
        if let Some(index) = self.handle_key(key) {
            Some(ControlEvent::Selected(index))
        } else {
            (self.selected() != previous).then_some(ControlEvent::Changed)
        }
    }
}

pub struct FocusGroup<Id> {
    focused: Id,
}

impl<Id: Copy + Eq> FocusGroup<Id> {
    pub const fn new(initial: Id) -> Self {
        Self { focused: initial }
    }

    pub fn focused(&self) -> Id {
        self.focused
    }

    /// TabとShift+Tabで部品を移動し、クリックでもフォーカスを移します。
    /// ダイアログが開いている間は、そのダイアログが入力を受け取ります。
    pub fn dispatch(
        &mut self,
        key: Key,
        controls: &mut [(Id, &mut dyn Focusable)],
        dialog: Option<&mut Dialog<'_>>,
    ) -> Option<UiEvent<Id>> {
        if let Some(dialog) = dialog {
            let previous = dialog.selected_action();
            if let Some(result) = dialog.handle_key(key) {
                return Some(UiEvent::Dialog(result));
            }
            return (dialog.selected_action() != previous).then_some(UiEvent::Changed);
        }

        let active = controls.iter().position(|(id, _)| *id == self.focused);
        if let Key::Click { x, y } = key {
            if active.is_some_and(|index| controls[index].1.composing()) {
                return None;
            }
            let (id, control) = controls.iter_mut().rev()
                .find(|(_, control)| control.hit_test(x, y))?;
            self.focused = *id;
            let event = match control.on_key(key) {
                Some(event) => UiEvent::Control { id: *id, event },
                None => UiEvent::Changed,
            };
            return Some(event);
        }

        if let Some((id, control)) = active.map(|index| &mut controls[index]).filter(|(_, control)| control.composing()) {
            return control.on_key(key).map(|event| UiEvent::Control { id: *id, event });
        }

        if key == Key::Escape {
            return Some(UiEvent::DismissRequested);
        }

        if !controls.is_empty() && matches!(key, Key::Tab | Key::BackTab) {
            let next = match (key, active) {
                (Key::Tab, Some(index)) => (index + 1) % controls.len(),
                (Key::BackTab, Some(0) | None) => controls.len() - 1,
                (Key::BackTab, Some(index)) => index - 1,
                _ => 0,
            };
            let id = controls[next].0;
            if id != self.focused {
                self.focused = id;
                return Some(UiEvent::Changed);
            }
            return None;
        }

        let (id, control) = &mut controls[active?];
        control.on_key(key).map(|event| UiEvent::Control { id: *id, event })
    }
}
