//! スクリプトから呼べる関数（画面・キー・ファイル）

use crate::env::{Env, key_name};
use crate::ui::{Event, Ui};
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use icecript::{Host, HostError, HostSpec, NativeSpec, ScriptError, Value, int, num, string};
use kingy::ui::{Area, Dialog, DialogResult, FontSize, Key, Prompt, text_width};

pub const SCRIPT_MAX: usize = 1 << 20;
pub const OUTPUT_KEPT: usize = 20;
pub const MARGIN: u64 = 8;

const NATIVES: &[NativeSpec] = &[
    NativeSpec { name: "clear", min: 0, max: 1, usage: "clear(color?)  fills the screen (default BLACK)" },
    NativeSpec { name: "rect", min: 5, max: 5, usage: "rect(x, y, w, h, color)" },
    NativeSpec { name: "text", min: 3, max: 4, usage: "text(x, y, text, color?)  default color WHITE" },
    NativeSpec { name: "smallText", min: 3, max: 4, usage: "smallText(x, y, text, color?)" },
    NativeSpec { name: "screen", min: 0, max: 0, usage: "screen()  -> {w, h}" },
    NativeSpec { name: "key", min: 0, max: 0, usage: "key()  -> \"\" or a key name: \"a\" \"Space\" \"Enter\" \"Escape\" \"Left\" \"Right\" \"Up\" \"Down\" \"Backspace\" \"Tab\" \"F1\"..\"F12\"" },
    NativeSpec { name: "frame", min: 0, max: 0, usage: "frame()  shows what was drawn and waits for the next frame (30 per second)" },
    NativeSpec { name: "sleep", min: 1, max: 1, usage: "sleep(milliseconds)" },
    NativeSpec { name: "time", min: 0, max: 0, usage: "time()  -> seconds since the script started" },
    NativeSpec { name: "now", min: 0, max: 0, usage: "now()  -> seconds since 1970" },
    NativeSpec { name: "readFile", min: 1, max: 1, usage: "readFile(path)  -> text" },
    NativeSpec { name: "writeFile", min: 2, max: 2, usage: "writeFile(path, text)  creates folders as needed" },
    NativeSpec { name: "listDir", min: 1, max: 1, usage: "listDir(path)  -> names (folders end with /)" },
    NativeSpec { name: "deleteFile", min: 1, max: 1, usage: "deleteFile(path)  a file or an empty folder" },
    NativeSpec { name: "makeDir", min: 1, max: 1, usage: "makeDir(path)" },
    NativeSpec { name: "exists", min: 1, max: 1, usage: "exists(path)  -> true or false (files only)" },
    NativeSpec { name: "input", min: 0, max: 1, usage: "input(prompt?)  -> typed text (not with frame())" },
    NativeSpec { name: "exit", min: 0, max: 0, usage: "exit()  ends the script" },
    NativeSpec { name: "uiButton", min: 1, max: 1, usage: "uiButton(label)  -> widget number" },
    NativeSpec { name: "uiCheckbox", min: 1, max: 2, usage: "uiCheckbox(label, checked?)  -> widget number" },
    NativeSpec { name: "uiField", min: 0, max: 1, usage: "uiField(text?)  one-line text input -> widget number" },
    NativeSpec { name: "uiTextarea", min: 0, max: 2, usage: "uiTextarea(text?, rows?)  multi-line text input -> widget number" },
    NativeSpec { name: "uiList", min: 1, max: 3, usage: "uiList(items, rows?, selected?)  items: array of text -> widget number" },
    NativeSpec { name: "uiSlider", min: 2, max: 2, usage: "uiSlider(value, max)  0 to max, moved with Left/Right -> widget number" },
    NativeSpec { name: "uiGet", min: 1, max: 1, usage: "uiGet(widget)  field/textarea: text, checkbox: bool, list: selected index, slider: number" },
    NativeSpec { name: "uiSet", min: 2, max: 2, usage: "uiSet(widget, value)  text, bool, number, or (list) an array of items or a selected index" },
    NativeSpec { name: "uiDraw", min: 4, max: 4, usage: "uiDraw(widget, x, y, width)  draws it and returns its height" },
    NativeSpec { name: "uiFocus", min: 0, max: 1, usage: "uiFocus(widget?)  gives the focus (Tab moves it in creation order); returns the focused widget" },
    NativeSpec { name: "uiEvent", min: 0, max: 0, usage: "uiEvent()  next key -> void, or {key, id, type, value}. The focused widget gets the key. type: \"press\" (button) \"change\" \"select\" (list Enter) \"focus\" \"escape\" or \"\"" },
    NativeSpec { name: "uiConfirm", min: 1, max: 3, usage: "uiConfirm(message, ok?, cancel?)  dialog -> true or false" },
    NativeSpec { name: "uiPrompt", min: 1, max: 2, usage: "uiPrompt(message, initial?)  dialog -> text, or void if cancelled" },
    NativeSpec { name: "textWidth", min: 1, max: 2, usage: "textWidth(text, small?)  width in pixels" },
];

pub const COLORS: &[(&str, f64)] = &[
    ("BLACK", 0.0),
    ("BLUE", 1.0),
    ("GREEN", 2.0),
    ("CYAN", 3.0),
    ("RED", 4.0),
    ("MAGENTA", 5.0),
    ("BROWN", 6.0),
    ("LIGHT_GRAY", 7.0),
    ("GRAY", 8.0),
    ("LIGHT_BLUE", 9.0),
    ("LIGHT_GREEN", 10.0),
    ("LIGHT_CYAN", 11.0),
    ("LIGHT_RED", 12.0),
    ("LIGHT_MAGENTA", 13.0),
    ("YELLOW", 14.0),
    ("WHITE", 15.0),
];

pub const SPEC: HostSpec = HostSpec { natives: NATIVES, constants: COLORS };

pub struct Runner<E: Env> {
    pub env: E,
    /// frame() を使うスクリプト（画面を自分で描く）。使わないスクリプトは、print が画面に出る
    pub graphical: bool,
    /// AI が動かすとき。AI に見せない場所（system/ には API キーがある）は読み書きさせず、apps/ は書かせない
    pub restricted: bool,
    ui: Ui,
    pub output: VecDeque<String>,
    keys: VecDeque<Key>,
    console_y: u64,
}

impl<E: Env> Runner<E> {
    pub fn new(mut env: E, graphical: bool, restricted: bool) -> Self {
        env.start(graphical);
        Self { env, graphical, restricted, ui: Ui::new(), output: VecDeque::new(), keys: VecDeque::new(), console_y: MARGIN }
    }

    fn console_line(&mut self, text: &str) {
        let (width, height) = self.env.size();
        let line = FontSize::Small.line_height();
        if self.console_y + line > height {
            self.env.rect(0, 0, width, height, 0);
            self.console_y = MARGIN;
        }
        self.env.text(MARGIN, self.console_y, text, 15, true);
        self.console_y += line;
    }

    fn input(&mut self, prompt: &str) -> Result<String, HostError> {
        let mut text = String::new();
        loop {
            let (width, _) = self.env.size();
            let line = FontSize::Small.line_height();
            self.env.rect(0, self.console_y, width, line, 0);
            self.env.text(MARGIN, self.console_y, &format!("{prompt}{text}_"), 15, true);
            self.env.wait_key(&mut self.keys)?;
            match self.keys.pop_front() {
                Some(Key::Enter) => {
                    self.env.rect(0, self.console_y, width, line, 0);
                    self.console_line(&format!("{prompt}{text}"));
                    return Ok(text);
                }
                Some(Key::Backspace) => {
                    text.pop();
                }
                Some(Key::Character(c)) => text.push(c as char),
                _ => {}
            }
        }
    }

    fn confirm(&mut self, message: &str, ok: &str, cancel: &str) -> Result<bool, HostError> {
        let (width, height) = self.env.size();
        let (w, h) = ((width.saturating_sub(40)).min(480), 140u64.min(height));
        let area = Area::new((width - w) / 2, (height - h) / 2, w, h);
        let mut dialog = Dialog::new(message).actions(ok, cancel);
        self.env.modal(self.graphical, true);
        let result = loop {
            self.env.scoped(&mut || dialog.draw(area));
            self.env.wait_key(&mut self.keys)?;
            if let Some(result) = self.keys.pop_front().and_then(|key| dialog.handle_key(key)) {
                break result == DialogResult::Confirm;
            }
        };
        self.env.modal(self.graphical, false);
        Ok(result)
    }

    fn prompt(&mut self, message: &str, initial: &str) -> Result<Option<String>, HostError> {
        let (width, height) = self.env.size();
        let mut buffer = alloc::vec![0u8; 1024];
        let mut prompt = Prompt::new(message, &mut buffer);
        prompt.set_value(initial);
        let w = width.saturating_sub(40).min(560);
        let area = Area::new((width - w) / 2, height.saturating_sub(prompt.height()) / 2, w, 0);
        self.env.modal(self.graphical, true);
        let result = loop {
            self.env.scoped(&mut || prompt.draw(area));
            self.env.wait_key(&mut self.keys)?;
            if let Some(result) = self.keys.pop_front().and_then(|key| prompt.handle_key(key)) {
                break (result == DialogResult::Confirm).then(|| prompt.value().to_string());
            }
        };
        self.env.modal(self.graphical, false);
        Ok(result)
    }

    fn path<'a>(&self, args: &'a [Value], name: &str, write: bool) -> Result<&'a str, ScriptError> {
        let path = string(args, 0, name)?.trim_start_matches('/');
        if self.restricted {
            let first = path.split('/').next().unwrap_or("");
            let denied = path.split('/').any(|part| part == "..") || first.eq_ignore_ascii_case("system") || write && first.eq_ignore_ascii_case("apps");
            if denied {
                return Err(ScriptError::new(format!("\"{path}\" is not allowed here")).hint("system/ cannot be used and apps/ cannot be written when run by the AI"));
            }
        }
        Ok(path)
    }
}

fn color(args: &[Value], i: usize, name: &str, default: u8) -> Result<u8, ScriptError> {
    if args.len() <= i {
        return Ok(default);
    }
    let n = int(args, i, name)?;
    if !(0..=15).contains(&n) {
        return Err(ScriptError::new(format!("{name} must be 0 to 15, got {n}")).hint("use BLACK, BLUE, GREEN, CYAN, RED, MAGENTA, BROWN, LIGHT_GRAY, GRAY, LIGHT_BLUE, LIGHT_GREEN, LIGHT_CYAN, LIGHT_RED, LIGHT_MAGENTA, YELLOW or WHITE"));
    }
    Ok(n as u8)
}

// 部品の番号
fn widget(args: &[Value], i: usize, name: &str) -> Result<usize, ScriptError> {
    let n = int(args, i, name)?;
    if n < 0 {
        return Err(ScriptError::new(format!("{name} must be a widget number from uiButton, uiField, ..., got {n}")));
    }
    Ok(n as usize)
}

pub fn make_parents(path: &str) {
    for (i, c) in path.char_indices() {
        if c == '/' && i > 0 {
            kingy::create_dir(&path[..i]);
        }
    }
}

fn max(a: f64, b: f64) -> f64 {
    if a > b { a } else { b }
}

fn min(a: f64, b: f64) -> f64 {
    if a < b { a } else { b }
}

impl<E: Env> Host for Runner<E> {
    fn print(&mut self, text: &str) {
        if self.output.len() >= OUTPUT_KEPT {
            self.output.pop_front();
        }
        self.output.push_back(text.to_string());
        if !self.graphical {
            for line in text.split('\n') {
                self.console_line(line);
            }
        }
    }

    fn call(&mut self, index: usize, args: &[Value]) -> Result<Value, HostError> {
        let (width, height) = self.env.size();
        match index {
            // clear
            0 => {
                let c = color(args, 0, "clear color", 0)?;
                self.env.rect(0, 0, width, height, c);
            }
            // rect
            1 => {
                let (x, y) = (num(args, 0, "rect x")?, num(args, 1, "rect y")?);
                let (w, h) = (num(args, 2, "rect w")?, num(args, 3, "rect h")?);
                let c = color(args, 4, "rect color", 15)?;
                let (x0, y0) = (max(x, 0.0), max(y, 0.0));
                let (x1, y1) = (min(x + w, width as f64), min(y + h, height as f64));
                if x1 > x0 && y1 > y0 {
                    self.env.rect(x0 as u64, y0 as u64, (x1 - x0) as u64, (y1 - y0) as u64, c);
                }
            }
            // text, smallText
            2 | 3 => {
                let (x, y) = (num(args, 0, "text x")?, num(args, 1, "text y")?);
                let text = args[2].display();
                let c = color(args, 3, "text color", 15)?;
                if x >= 0.0 && y >= 0.0 && x < width as f64 && y < height as f64 {
                    self.env.text(x as u64, y as u64, &text, c, index == 3);
                }
            }
            // screen
            4 => return Ok(Value::dict([("w", Value::Num(width as f64)), ("h", Value::Num(height as f64))])),
            // key
            5 => {
                self.env.pump(&mut self.keys);
                while let Some(key) = self.keys.pop_front() {
                    if let Some(name) = key_name(key) {
                        return Ok(Value::str(&name));
                    }
                }
                return Ok(Value::str(""));
            }
            // frame
            6 => self.env.frame(self.graphical, &mut self.keys)?,
            // sleep
            7 => {
                let ms = num(args, 0, "sleep milliseconds")?.max(0.0) as u64;
                self.env.sleep(ms, &mut self.keys)?;
            }
            // time
            8 => return Ok(Value::Num(self.env.time())),
            // now
            9 => return Ok(Value::Num(kingy::time() as f64)),
            // readFile
            10 => {
                let path = self.path(args, "readFile path", false)?;
                let missing = || ScriptError::new(format!("cannot read file \"{path}\"")).hint("check the path with listDir(\"\")");
                let size = kingy::read_file(path, &mut []).ok_or_else(missing)?;
                if size > SCRIPT_MAX * 4 {
                    return Err(ScriptError::new(format!("file \"{path}\" is too large ({size} bytes)")).into());
                }
                let mut bytes = alloc::vec![0; size];
                kingy::read_file(path, &mut bytes).ok_or_else(missing)?;
                return Ok(Value::str(&String::from_utf8_lossy(&bytes)));
            }
            // writeFile
            11 => {
                let path = self.path(args, "writeFile path", true)?;
                let text = args[1].display();
                if kingy::write_file(path, text.as_bytes()).is_none() {
                    make_parents(path);
                    kingy::write_file(path, text.as_bytes()).ok_or_else(|| ScriptError::new(format!("cannot write file \"{path}\"")).hint("the disk may be full or the name too long"))?;
                }
            }
            // listDir
            12 => {
                let path = self.path(args, "listDir path", false)?;
                let mut buf = alloc::vec![0; 16 * 1024];
                let entries = kingy::read_dir(path, &mut buf).ok_or_else(|| ScriptError::new(format!("cannot list folder \"{path}\"")).hint("the folder does not exist"))?;
                let names: Vec<Value> = entries.map(|e| Value::str(&if e.dir { format!("{}/", e.name) } else { e.name.to_string() })).collect();
                return Ok(Value::array(names));
            }
            // deleteFile
            13 => {
                let path = self.path(args, "deleteFile path", true)?;
                kingy::delete(path).ok_or_else(|| ScriptError::new(format!("cannot delete \"{path}\"")).hint("only files and empty folders can be deleted"))?;
            }
            // makeDir
            14 => {
                let path = self.path(args, "makeDir path", true)?;
                make_parents(&format!("{path}/"));
            }
            // exists
            15 => {
                let path = self.path(args, "exists path", false)?;
                return Ok(Value::Bool(kingy::read_file(path, &mut []).is_some()));
            }
            // input
            16 => {
                if self.graphical {
                    return Err(ScriptError::new("input() cannot be used in a script that calls frame()").hint("read keys with key() instead").into());
                }
                let prompt = if args.is_empty() { String::new() } else { args[0].display() };
                return Ok(Value::str(&self.input(&prompt)?));
            }
            // exit
            17 => return Err(HostError::Halt),
            // uiButton, uiCheckbox, uiField, uiTextarea, uiList, uiSlider
            18..=23 => {
                let created = match index {
                    18 => Ui::button(&string(args, 0, "uiButton label")?.to_string()),
                    19 => Ui::checkbox(&string(args, 0, "uiCheckbox label")?.to_string(), args.get(1).is_some_and(Value::truthy)),
                    20 => Ui::field(&args.first().map_or(String::new(), Value::display))?,
                    21 => Ui::textarea(&args.first().map_or(String::new(), Value::display), args.get(1).map_or(Ok(4), |_| int(args, 1, "uiTextarea rows").map(|n| n.max(1) as usize))?)?,
                    22 => {
                        let Value::Array(items) = &args[0] else {
                            return Err(ScriptError::new(format!("uiList items must be an array, got {}", args[0].type_name())).into());
                        };
                        let items: Vec<String> = items.borrow().iter().map(Value::display).collect();
                        let rows = if args.len() > 1 { int(args, 1, "uiList rows")?.max(1) as usize } else { items.len().clamp(1, 8) };
                        let selected = if args.len() > 2 { int(args, 2, "uiList selected")?.max(0) as usize } else { 0 };
                        Ui::list(&items, rows, selected)
                    }
                    _ => Ui::slider(int(args, 0, "uiSlider value")?.max(0) as u64, int(args, 1, "uiSlider max")?.max(0) as u64),
                };
                return Ok(Value::Num(self.ui.add(created)? as f64));
            }
            // uiGet
            24 => return Ok(self.ui.get(widget(args, 0, "uiGet widget")?)?),
            // uiSet
            25 => self.ui.set(widget(args, 0, "uiSet widget")?, &args[1])?,
            // uiDraw
            26 => {
                let id = widget(args, 0, "uiDraw widget")?;
                let (x, y, w) = (num(args, 1, "uiDraw x")?.max(0.0) as u64, num(args, 2, "uiDraw y")?.max(0.0) as u64, num(args, 3, "uiDraw width")?.max(0.0) as u64);
                let ui = &mut self.ui;
                let mut height = Ok(0);
                self.env.scoped(&mut || height = ui.draw(id, x, y, w));
                return Ok(Value::Num(height? as f64));
            }
            // uiFocus
            27 => {
                if !args.is_empty() {
                    self.ui.focus(widget(args, 0, "uiFocus widget")?)?;
                }
                return Ok(Value::Num(self.ui.focused() as f64));
            }
            // uiEvent
            28 => {
                self.env.pump(&mut self.keys);
                let Some(key) = self.keys.pop_front() else {
                    return Ok(Value::Void);
                };
                let name = key_name(key).unwrap_or_default();
                let (id, kind) = match self.ui.key(key) {
                    Event::None => (None, ""),
                    Event::Focus(id) => (Some(id), "focus"),
                    Event::Press(id) => (Some(id), "press"),
                    Event::Change(id) => (Some(id), "change"),
                    Event::Select(id) => (Some(id), "select"),
                    Event::Escape => (None, "escape"),
                };
                let value = match id {
                    Some(id) => self.ui.get(id)?,
                    None => Value::Void,
                };
                return Ok(Value::dict([
                    ("key", Value::str(&name)),
                    ("id", id.map_or(Value::Void, |id| Value::Num(id as f64))),
                    ("type", Value::str(kind)),
                    ("value", value),
                ]));
            }
            // uiConfirm
            29 => {
                let message = args[0].display();
                let ok = args.get(1).map_or_else(|| "OK".to_string(), Value::display);
                let cancel = args.get(2).map_or_else(|| "Cancel".to_string(), Value::display);
                return Ok(Value::Bool(self.confirm(&message, &ok, &cancel)?));
            }
            // uiPrompt
            30 => {
                let message = args[0].display();
                let initial = args.get(1).map_or(String::new(), Value::display);
                return Ok(self.prompt(&message, &initial)?.map_or(Value::Void, |text| Value::str(&text)));
            }
            // textWidth
            _ => {
                let text = args[0].display();
                let size = if args.get(1).is_some_and(Value::truthy) { FontSize::Small } else { FontSize::Normal };
                let mut width = 0;
                self.env.scoped(&mut || width = text_width(text.as_bytes(), size));
                return Ok(Value::Num(width as f64));
            }
        }
        Ok(Value::Void)
    }
}
