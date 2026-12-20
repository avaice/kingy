//! kingy::ui の部品（ボタン・入力欄・リストなど）を、スクリプトから番号で扱えるようにする

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use icecript::{ScriptError, Value};
use kingy::ui::{Area, Button, Checkbox, ControlEvent, FocusGroup, Focusable, Key, SelectableList, Slider, TextArea, TextField, UiEvent};

const MAX_WIDGETS: usize = 64;
const FIELD_BYTES: usize = 1024;
const AREA_BYTES: usize = 8 * 1024;

// 部品は作ったら消さない（スクリプトの間ずっと使う）。文字は、消えない場所に置く
fn keep(text: &str) -> &'static str {
    Box::leak(text.to_string().into_boxed_str())
}

pub enum Widget {
    Button(Button<'static>),
    Checkbox(&'static str, Checkbox<'static>),
    Field(TextField<'static>),
    Area(TextArea<'static>),
    List { list: SelectableList<'static>, rows: usize, items: &'static [&'static str] },
    Slider(Slider, u64),
}

impl Widget {
    fn focusable(&mut self) -> Option<&mut dyn Focusable> {
        match self {
            Widget::Button(widget) => Some(widget),
            Widget::Checkbox(_, widget) => Some(widget),
            Widget::Field(widget) => Some(widget),
            Widget::Area(widget) => Some(widget),
            Widget::List { list, .. } => Some(list),
            Widget::Slider(widget, _) => Some(widget),
        }
    }
}

pub struct Ui {
    widgets: Vec<Widget>,
    focus: FocusGroup<usize>,
}

pub enum Event {
    None,
    Focus(usize),
    Press(usize),
    Change(usize),
    Select(usize),
    Escape,
}

impl Ui {
    pub fn new() -> Self {
        Self { widgets: Vec::new(), focus: FocusGroup::new(0) }
    }

    pub fn add(&mut self, widget: Widget) -> Result<usize, ScriptError> {
        if self.widgets.len() >= MAX_WIDGETS {
            return Err(ScriptError::new(format!("too many widgets (max {MAX_WIDGETS})")));
        }
        self.widgets.push(widget);
        Ok(self.widgets.len() - 1)
    }

    pub fn button(label: &str) -> Widget {
        Widget::Button(Button::new(keep(label)))
    }

    pub fn checkbox(label: &str, checked: bool) -> Widget {
        let label = keep(label);
        Widget::Checkbox(label, Checkbox::new(label, checked))
    }

    pub fn field(text: &str) -> Result<Widget, ScriptError> {
        let mut field = TextField::new(Box::leak(alloc::vec![0u8; FIELD_BYTES].into_boxed_slice()));
        if !field.set_value(text) {
            return Err(ScriptError::new("the text is too long for a field").hint("a field holds up to 1000 bytes; use textarea() for more"));
        }
        Ok(Widget::Field(field))
    }

    pub fn textarea(text: &str, rows: usize) -> Result<Widget, ScriptError> {
        let mut area = TextArea::new(Box::leak(alloc::vec![0u8; AREA_BYTES].into_boxed_slice())).rows(rows.clamp(1, 40));
        if !area.set_value(text) {
            return Err(ScriptError::new("the text is too long for a textarea").hint("a textarea holds up to 8000 bytes"));
        }
        Ok(Widget::Area(area))
    }

    pub fn list(items: &[String], rows: usize, selected: usize) -> Widget {
        let strs: Vec<&'static str> = items.iter().map(|item| keep(item)).collect();
        let items: &'static [&'static str] = Box::leak(strs.into_boxed_slice());
        let rows = rows.clamp(1, 40);
        Widget::List { list: SelectableList::new(items).rows(rows).select(selected), rows, items }
    }

    pub fn slider(value: u64, max: u64) -> Widget {
        Widget::Slider(Slider::new(value, max), max)
    }

    pub fn widget(&mut self, id: usize) -> Result<&mut Widget, ScriptError> {
        let count = self.widgets.len();
        self.widgets.get_mut(id).ok_or_else(|| ScriptError::new(format!("there is no widget {id}")).hint(format!("widgets are numbered from 0; {count} created so far")))
    }

    pub fn get(&mut self, id: usize) -> Result<Value, ScriptError> {
        Ok(match self.widget(id)? {
            Widget::Button(_) => Value::Void,
            Widget::Checkbox(_, widget) => Value::Bool(widget.checked()),
            Widget::Field(widget) => Value::str(widget.value()),
            Widget::Area(widget) => Value::str(widget.value()),
            Widget::List { list, .. } => list.selected().map_or(Value::Void, |index| Value::Num(index as f64)),
            Widget::Slider(widget, _) => Value::Num(widget.value() as f64),
        })
    }

    pub fn set(&mut self, id: usize, value: &Value) -> Result<(), ScriptError> {
        let wrong = |what: &str| ScriptError::new(format!("cannot set this widget to a {what}"));
        match self.widget(id)? {
            Widget::Button(widget) => *widget = Button::new(keep(&value.display())),
            Widget::Checkbox(label, widget) => *widget = Checkbox::new(label, value.truthy()),
            Widget::Field(widget) => {
                if !widget.set_value(&value.display()) {
                    return Err(ScriptError::new("the text is too long for a field"));
                }
            }
            Widget::Area(widget) => {
                if !widget.set_value(&value.display()) {
                    return Err(ScriptError::new("the text is too long for a textarea"));
                }
            }
            Widget::List { list, rows, items } => match value {
                Value::Array(new_items) => {
                    let new_items: Vec<String> = new_items.borrow().iter().map(|item| item.display()).collect();
                    let selected = list.selected().unwrap_or(0);
                    if let Widget::List { list: new_list, items: kept, .. } = Ui::list(&new_items, *rows, selected) {
                        *list = new_list;
                        *items = kept;
                    }
                }
                Value::Num(index) => *list = SelectableList::new(items).rows(*rows).select((*index).max(0.0) as usize),
                other => return Err(wrong(other.type_name())),
            },
            Widget::Slider(widget, max) => match value {
                Value::Num(n) => widget.set_value((*n).max(0.0).min(*max as f64) as u64),
                other => return Err(wrong(other.type_name())),
            },
        }
        Ok(())
    }

    /// 部品を (x, y) に幅 width で描いて、高さを返す
    pub fn draw(&mut self, id: usize, x: u64, y: u64, width: u64) -> Result<u64, ScriptError> {
        let focused = self.focus.focused() == id;
        let area = Area::new(x, y, width, 0);
        Ok(match self.widget(id)? {
            Widget::Button(widget) => {
                widget.draw(area, focused);
                widget.height()
            }
            Widget::Checkbox(_, widget) => {
                widget.draw(area, focused);
                widget.height()
            }
            Widget::Field(widget) => {
                widget.draw(area, focused);
                widget.height()
            }
            Widget::Area(widget) => {
                widget.draw(area, focused);
                widget.height()
            }
            Widget::List { list, .. } => {
                list.draw(area, focused);
                list.height()
            }
            Widget::Slider(widget, _) => {
                widget.draw(area, focused);
                widget.height()
            }
        })
    }

    pub fn focused(&self) -> usize {
        self.focus.focused()
    }

    pub fn focus(&mut self, id: usize) -> Result<(), ScriptError> {
        self.widget(id)?;
        self.focus = FocusGroup::new(id);
        Ok(())
    }

    /// キーを、フォーカスのある部品に渡す。Tab で次の部品に移る
    pub fn key(&mut self, key: Key) -> Event {
        let mut controls: Vec<(usize, &mut dyn Focusable)> = self.widgets.iter_mut().enumerate().filter_map(|(id, widget)| Some((id, widget.focusable()?))).collect();
        match self.focus.dispatch(key, &mut controls, None) {
            None => Event::None,
            Some(UiEvent::Changed) => Event::Focus(self.focus.focused()),
            Some(UiEvent::Control { id, event }) => match event {
                ControlEvent::Changed => Event::Change(id),
                ControlEvent::Activated => Event::Press(id),
                ControlEvent::Selected(_) => Event::Select(id),
            },
            Some(UiEvent::DismissRequested) => Event::Escape,
            Some(UiEvent::Dialog(_)) => Event::None,
        }
    }
}
