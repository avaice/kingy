// HTML の中の部品。<k-button> などの要素と、字を打つ <input>・<textarea> を、crates/ui の部品で描いて動かす。
//
//   <k-button disabled>字</k-button>              click
//   <k-checkbox checked>字</k-checkbox>           change
//   <k-radio name="組" checked>字</k-radio>        change
//   <k-slider min max value>                      input・change
//   <k-field value>・<k-textarea value>           input（k-field は Enter で change・submit）
//   <k-select value><option value>字</option>…    change
//   <k-progress value max>
//   <k-list selected="行の番号"><k-item>字</k-item>…  change・open
//   <k-webview src>                               change・linkhover（中のページは view.rs が動かす）
//
// 場所と大きさは CSS が決める。状態は属性に置き、JS からは同じ名前のプロパティで読み書きする（api.rs）
use crate::api;
use crate::field::{PageField, Place};
use crate::styled::{fill_fonts, read_font};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use engine::{Atom, Document, NodeId, NodeKind, names};
use font::Fonts;
use kingy::ui::Key;
use ui::{Button, Canvas, Checkbox, Choice, Dialog, Edit, Event, Icon, Id, Item, Label, List, Look, Message, Mods, Panel, Point, Progress, Radio, Rect, Row, Scrollbar, Select, Slider, TextArea, TextField, Widget};

// 部品の大きさと、中の字を描かないための決まり（ページのスタイルシートより先に入れる）
pub const STYLE: &str = "\
k-button, k-checkbox, k-radio, k-slider, k-field, k-textarea, k-select, k-progress { display: inline-block; box-sizing: border-box; vertical-align: middle; height: 22px; font: 12px sans-serif; color: transparent; white-space: nowrap; overflow: hidden }
k-button { min-width: 75px; padding: 0 12px; line-height: 22px; text-align: center }
k-checkbox, k-radio { height: 20px; padding-left: 20px; line-height: 20px }
k-slider { width: 120px }
k-field { width: 160px }
k-textarea { width: 240px; height: 80px }
k-select { width: 120px }
k-progress { width: 150px; height: 16px }
k-list { display: block; height: 120px; overflow: hidden }
k-webview { display: inline-block; width: 300px; height: 150px; overflow: hidden }
k-select > *, k-list > *, k-field > *, k-textarea > *, k-webview > * { display: none }
";

const COMPOSE: usize = 256; // 未確定の文字列と、確定した文字列を置く場所
const CONTEXT: usize = 127; // 日本語入力に渡す、未確定の文字列の手前の文字数
const LINE: usize = 512; // ダイアログの文の 1 行に入れる文字数の上限

// 入力欄の右クリックメニューの項目
const UNDO: u32 = 1;
const CUT: u32 = 2;
const COPY: u32 = 3;
const PASTE: u32 = 4;
const DELETE: u32 = 5;
const SELECT_ALL: u32 = 6;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Button,
    Checkbox,
    Radio,
    Slider,
    Field,
    Area,
    Select,
    Progress,
    List,
    Input,    // <input type="text"> など
    Textarea, // <textarea>
}

struct Slot {
    node: NodeId,
    id: Id,
    kind: Kind,
    used: bool,
    rect: Rect,
    clip: Rect, // 描いてよい範囲
    items: Vec<String>, // k-select の選択肢の値、k-list の行の字
}

// 部品で起きたことを、文書とページに伝えるもの
pub struct Effect {
    pub node: NodeId,
    pub attr: Option<(Atom, Option<String>)>, // 書き換える属性（None なら外す）
    pub value: Option<(String, (&'static str, Option<String>))>, // 書き換える <input>・<textarea> の値と、InputEvent の inputType・data
    pub selection: Option<(u32, u32, bool)>,  // 入力欄のカーソルと選択（UTF-16 の始まり, 終わり, 後ろ向きか）
    pub option: Option<NodeId>,               // 選んだ <option>
    pub events: &'static [&'static str],      // 出すイベント。"click" はクリックとして、"native-submit" はフォームの送信として扱う
}

pub struct Kit {
    fonts: Fonts,
    absent: Vec<&'static str>, // 読めなかったフォント
    panel: Panel,
    slots: Vec<Slot>,
    owner: Id,                          // ダイアログの持ち主（隠した部品）
    dialogs: Vec<api::DialogRequest>,   // 出す順に並べたダイアログ。先頭が出ているもの
    drawn: bool,                        // 出しているダイアログを、もう描いた
    showing: bool,                      // dialogs の先頭を出している
    answers: Vec<(api::DialogCallback, usize, String)>, // ダイアログの答え（callback, ボタンの番号, 入力欄の字）
    ime: kingy::ime::Ime,
    candidate_box: Rect,
    compose: [u8; COMPOSE],
    editing: bool,               // フォーカスが、部品ではなくページの編集できる要素にある
    marks: Vec<(Rect, u32)>,     // その要素のカーソルと、変換中の文字列の下線
    marked: Vec<Rect>,           // marks を最後に描いた所
    anchor: Option<Rect>,        // 変換の候補を出す所
    bar: Option<(Id, [i32; 6])>, // ページのスクロールバーと、最後に渡した場所・total・page・top
    bar_moved: bool,             // スクロールバーが動かされた
    told: Option<(NodeId, (u32, u32, bool))>, // ページに伝えた、入力欄のカーソルと選択
    revealed: Option<(NodeId, u32, usize, [i32; 4])>, // 最後に見える所へ出したカーソル（中身の版, 位置, 欄の範囲）
    options: Vec<NodeId>,        // 出している <select> のメニューの選択肢
    menu: bool,                  // メニューかダイアログを描いた（閉じた跡を消すまで、空にしない）
    painted: Vec<Rect>,          // 要素の部品を描いた所
    moved: Vec<Rect>,            // 動いた部品が、前にあった所
}

// OS のクリップボードの文字
pub fn clipboard() -> String {
    let size = kingy::read_clipboard(&mut []).unwrap_or(0);
    let mut buf = alloc::vec![0; size];
    let size = kingy::read_clipboard(&mut buf).unwrap_or(0).min(size);
    String::from_utf8_lossy(&buf[..size]).into_owned()
}

fn kind_of(doc: &Document, node: NodeId) -> Option<Kind> {
    if doc.kind(node) != NodeKind::Element {
        return None;
    }
    if doc.is_html(node, names::TEXTAREA) {
        return Some(Kind::Textarea);
    }
    if doc.is_html(node, names::INPUT) {
        let ty = doc.attr(node, names::TYPE).unwrap_or("text");
        let other = ["hidden", "checkbox", "radio", "submit", "button", "reset", "image", "file", "range", "color", "date", "month", "week", "time", "datetime-local"];
        return (!other.iter().any(|t| ty.eq_ignore_ascii_case(t))).then_some(Kind::Input);
    }
    Some(match doc.atoms().name(doc.tag(node)).strip_prefix("k-")? {
        "button" => Kind::Button,
        "checkbox" => Kind::Checkbox,
        "radio" => Kind::Radio,
        "slider" => Kind::Slider,
        "field" => Kind::Field,
        "textarea" => Kind::Area,
        "select" => Kind::Select,
        "progress" => Kind::Progress,
        "list" => Kind::List,
        _ => return None,
    })
}

// 字を打つ部品か
pub fn types_text(doc: &Document, node: NodeId) -> bool {
    matches!(kind_of(doc, node), Some(Kind::Field | Kind::Area | Kind::Input | Kind::Textarea))
}

// ダイアログの注意の絵
fn warning_icon() -> Option<Icon> {
    let image = image::decode(include_bytes!("../../../assets/icons/warning-32.png"), None).ok()?;
    Some(Icon { width: image.width as usize, height: image.height as usize, pixels: image.pixels })
}

fn label(doc: &Document, node: NodeId) -> String {
    doc.text_content(node).unwrap_or_default().trim().into()
}

fn number(doc: &Document, node: NodeId, name: Atom, default: i32) -> i32 {
    doc.attr(node, name).and_then(|v| v.trim().parse().ok()).unwrap_or(default)
}

fn elements(doc: &Document, node: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    doc.children(node).filter(|&child| doc.kind(child) == NodeKind::Element)
}

// <input>・<textarea> の今の値
pub fn html_value(doc: &Document, node: NodeId) -> String {
    if let Some(value) = doc.user_value(node) {
        return value.into();
    }
    if doc.is_html(node, names::TEXTAREA) {
        doc.first_child(node).filter(|&c| doc.kind(c) == NodeKind::Text).map(|c| doc.text(c).into()).unwrap_or_default()
    } else {
        doc.attr(node, names::VALUE).unwrap_or("").into()
    }
}

fn convert(key: Key, shift: bool, ctrl: bool) -> Option<(ui::Key, Mods)> {
    let mods = |shift| Mods { shift, ctrl, alt: false };
    Some(match key {
        Key::Character(c) => (ui::Key::Char(c as char), mods(shift)),
        Key::Enter => (ui::Key::Enter, mods(shift)),
        Key::Backspace => (ui::Key::Backspace, mods(shift)),
        Key::Delete => (ui::Key::Delete, mods(shift)),
        Key::Tab => (ui::Key::Tab, mods(false)),
        Key::BackTab => (ui::Key::Tab, mods(true)),
        Key::Escape => (ui::Key::Escape, mods(shift)),
        Key::Up => (ui::Key::Up, mods(shift)),
        Key::Down => (ui::Key::Down, mods(shift)),
        Key::Left => (ui::Key::Left, mods(shift)),
        Key::Right => (ui::Key::Right, mods(shift)),
        Key::ShiftLeft => (ui::Key::Left, mods(true)),
        Key::ShiftRight => (ui::Key::Right, mods(true)),
        Key::Home => (ui::Key::Home, mods(shift)),
        Key::End => (ui::Key::End, mods(shift)),
        Key::PageUp => (ui::Key::PageUp, mods(shift)),
        Key::PageDown => (ui::Key::PageDown, mods(shift)),
        Key::F1 => (ui::Key::F(1), mods(shift)),
        Key::F2 => (ui::Key::F(2), mods(shift)),
        Key::F3 => (ui::Key::F(3), mods(shift)),
        Key::F4 => (ui::Key::F(4), mods(shift)),
        Key::F5 => (ui::Key::F(5), mods(shift)),
        Key::F6 => (ui::Key::F(6), mods(shift)),
        Key::F7 => (ui::Key::F(7), mods(shift)),
        Key::F8 => (ui::Key::F(8), mods(shift)),
        Key::F9 => (ui::Key::F(9), mods(shift)),
        Key::F10 => (ui::Key::F(10), mods(shift)),
        Key::F11 => (ui::Key::F(11), mods(shift)),
        Key::F12 => (ui::Key::F(12), mods(shift)),
        Key::Click { .. } | Key::Kana(_) | Key::Meta => return None,
    })
}

// 入力欄のカーソルと選択（UTF-16 の始まり, 終わり, 後ろ向きか）
fn units(field: &PageField) -> (u32, u32, bool) {
    let (anchor, cursor) = field.caret_range();
    let at = |at: usize| field.text().get(..at).map_or(0, |s| s.encode_utf16().count()) as u32;
    (at(anchor.min(cursor)), at(anchor.max(cursor)), cursor < anchor)
}

impl Kit {
    // scale は倍率（%）。部品の字のフォントが読めなければ None
    pub fn new(scale: i32) -> Option<Kit> {
        let mut fonts = Fonts::new();
        let look = loop {
            match Look::new(&mut fonts, scale) {
                Ok(look) => break look,
                Err(missing) => fonts.add(read_font(&missing.file())?).ok()?,
            }
        };
        let mut panel = Panel::new(look, ui::skin::FACE);
        let owner = panel.add(Rect::default(), Label::new(""));
        panel.hide(&fonts, owner, true);
        Some(Kit { fonts, absent: Vec::new(), panel, slots: Vec::new(), owner, dialogs: Vec::new(), drawn: false, showing: false, answers: Vec::new(), ime: kingy::new_ime(), candidate_box: Rect::default(), compose: [0; COMPOSE], editing: false, marks: Vec::new(), marked: Vec::new(), anchor: None, bar: None, bar_moved: false, told: None, revealed: None, options: Vec::new(), menu: false, painted: Vec::new(), moved: Vec::new() })
    }

    // text の字を部品で描けるようにする。幅を測る前と、部品に渡す前に呼ぶ
    fn prepare(&mut self, text: &str) {
        fill_fonts(&mut self.fonts, &mut self.absent, self.panel.look.font, text);
    }

    // フォーカスのある部品に、字を入れる
    fn write(&mut self, edit: Edit) -> Option<(Id, Message)> {
        if let Edit::Insert(text) | Edit::Compose(text, _) = edit {
            self.prepare(text);
        }
        self.panel.edit(&self.fonts, edit)
    }

    fn slot(&self, id: Id) -> Option<usize> {
        self.slots.iter().position(|slot| slot.used && slot.id == id)
    }

    // フォーカスのある部品の要素
    pub fn focused(&self) -> Option<NodeId> {
        self.panel.focused().and_then(|id| self.slot(id)).map(|index| self.slots[index].node)
    }

    // at（画素）が部品の上か、部品が入力を受け取っている最中（押している・メニューを出している）か
    pub fn wants(&self, at: Point) -> bool {
        self.panel.captured() || self.panel.menu_open() || self.panel.dialog_open() || self.panel.hit(&self.fonts, at).is_some()
    }

    // at にある、ページの入力欄（<input>・<textarea>）
    pub fn field_at(&self, at: Point) -> Option<NodeId> {
        if self.panel.captured() || self.panel.menu_open() || self.panel.dialog_open() {
            return None;
        }
        let index = self.slot(self.panel.hit(&self.fonts, at)?)?;
        matches!(self.slots[index].kind, Kind::Input | Kind::Textarea).then_some(self.slots[index].node)
    }

    // at にある入力欄を by 画素スクロールする（field_scrolls が場所を決める）
    pub fn scroll_field(&mut self, at: Point, by: i32) {
        if let Some(id) = self.panel.hit(&self.fonts, at)
            && let Some(field) = self.panel.get_mut::<PageField>(id)
        {
            field.scroll_pixels(by);
        }
    }

    // フォーカスのあるページの入力欄
    fn field(&self) -> Option<(NodeId, &PageField)> {
        let slot = &self.slots[self.panel.focused().and_then(|id| self.slot(id))?];
        Some((slot.node, self.panel.get::<PageField>(slot.id)?))
    }

    pub fn focused_field(&self) -> Option<NodeId> {
        self.field().map(|(node, _)| node)
    }

    // ページの入力欄の値を、文書に合わせる。cancel なら、最後の編集を先に取り消す
    pub fn follow_value(&mut self, node: NodeId, doc: &Document, cancel: bool) {
        let Some(index) = self.slots.iter().position(|slot| slot.used && slot.node == node) else { return };
        if cancel && let Some(field) = self.panel.get_mut::<PageField>(self.slots[index].id) {
            field.revert();
            self.ime.reset();
            self.told = None;
        }
        if doc.is_alive(node) {
            self.update(index, doc);
        }
    }

    // ページの入力欄で選んでいる字（伏せている欄は空）
    pub fn selected_text(&self) -> Option<String> {
        self.field()?.1.selection().map(String::from)
    }

    // フォーカスのあるページの入力欄に書き込めるか
    pub fn writable(&self) -> bool {
        self.field().is_some_and(|(_, field)| !field.disabled && !field.read_only)
    }

    // ページの入力欄で選んでいる範囲（UTF-16）
    pub fn field_selection(&self) -> Option<(NodeId, u32, u32)> {
        let (node, field) = self.field()?;
        let (start, end, _) = units(field);
        (start < end).then_some((node, start, end))
    }

    // ページが入力欄の選択を変えていたら、部品を合わせる
    pub fn follow_selection(&mut self, now: (u32, u32, bool)) {
        let Some((node, field)) = self.field() else { return };
        if self.told == Some((node, now)) || units(field) == now {
            self.told = Some((node, now));
            return;
        }
        let byte = |at: u32| {
            let mut left = at as usize;
            field.text().chars().take_while(|c| left.checked_sub(c.len_utf16()).inspect(|&rest| left = rest).is_some()).map(char::len_utf8).sum::<usize>()
        };
        let (start, end) = (byte(now.0), byte(now.1));
        let (anchor, cursor) = if now.2 { (end, start) } else { (start, end) };
        self.told = Some((node, now));
        if let Some(id) = self.panel.focused()
            && let Some(field) = self.panel.get_mut::<PageField>(id)
        {
            field.select(anchor, cursor);
        }
    }

    // 変えるスクロールの位置（画素）。カーソルが欄の外へ出たら見える所へ、フォーカスのない <input> は先頭へ。now は今の位置
    pub fn field_scrolls(&mut self, now: impl Fn(NodeId) -> (i32, i32)) -> Vec<(NodeId, (i32, i32))> {
        let mut out = Vec::new();
        let focus = self.panel.focused();
        for index in 0..self.slots.len() {
            let slot = &self.slots[index];
            if !slot.used || !matches!(slot.kind, Kind::Input | Kind::Textarea) {
                continue;
            }
            let (node, id) = (slot.node, slot.id);
            let (x, y) = now(node);
            let Some(field) = self.panel.get_mut::<PageField>(id) else { continue };
            let (wheel, pixels) = field.take_wheel();
            let (place, [left, top, width, height]) = (&field.place, field.place.inner);
            let (Some(first), Some(last)) = (place.lines.first(), place.lines.last()) else { continue };
            let cursor = field.caret_range().1;
            let caret = place.caret(field.text(), cursor);
            let state = (node, field.version(), cursor, place.inner);
            let moved = focus == Some(id) && self.revealed != Some(state);
            let to = if field.multiline {
                let most = (last.y - first.y + place.pitch - height).max(0);
                let mut to = y + wheel * 3 * place.pitch + pixels;
                if let Some((_, at, tall)) = caret.filter(|_| moved) {
                    let (above, below) = (at - top, at + tall - top - height);
                    to += if above < 0 { above } else { below.max(0) };
                }
                (x, to.clamp(0, most))
            } else if focus == Some(id) {
                let (Some(&from), Some(&end)) = (first.stops.first(), first.stops.last()) else { continue };
                let mut to = x;
                if let Some((at, ..)) = caret.filter(|_| moved) {
                    let (before, after) = (at - left, at + 1 - left - width);
                    to += if before < 0 { before } else { after.max(0) };
                }
                (to.clamp(0, (end - from + 1 - width).max(0)), y)
            } else {
                (0, y)
            };
            if moved {
                self.revealed = Some(state);
            }
            if to != (x, y) {
                out.push((node, to));
            }
        }
        out
    }

    // <select> の選択肢のメニューを at に出す
    pub fn open_select(&mut self, doc: &Document, node: NodeId, at: Point) {
        self.finish_compose();
        self.options = doc.descendants(node).filter(|&n| doc.is_html(n, names::OPTION)).collect();
        let current = crate::form::chosen(doc, &self.options, node);
        let texts: Vec<String> = self.options.iter().map(|&option| doc.attr(option, names::LABEL).filter(|v| !v.is_empty()).map_or_else(|| label(doc, option), String::from)).collect();
        for text in &texts {
            self.prepare(text);
        }
        let items = self
            .options
            .iter()
            .zip(&texts)
            .enumerate()
            .map(|(index, (&option, text))| {
                let off = doc.attr(option, names::DISABLED).is_some() || doc.parent(option).is_some_and(|p| doc.is_html(p, names::OPTGROUP) && doc.attr(p, names::DISABLED).is_some());
                Item::new(index as u32, if text.is_empty() { " " } else { text }).checked(current == Some(option)).disabled(off)
            })
            .collect();
        self.panel.popup(&self.fonts, self.owner, items, at);
        self.menu = true;
    }

    // 要素の部品にフォーカスを移す（部品でなければ何もしない）
    pub fn focus(&mut self, node: NodeId) -> bool {
        let Some(id) = self.slots.iter().find(|slot| slot.used && slot.node == node).map(|slot| slot.id) else { return false };
        if self.panel.focused() != Some(id) {
            self.finish_compose();
            self.panel.focus(&self.fonts, id);
        }
        true
    }

    // 描くもの（部品・ダイアログ）も、消すもの（前に描いたもの）もない
    pub fn is_empty(&self) -> bool {
        !self.slots.iter().any(|slot| slot.used) && !self.panel.dialog_open() && !self.panel.menu_open() && self.bar.is_none() && !self.covered()
    }

    // 前の paint で、文書の上に描いた（ページのスクロールバーは、文書の外にある）
    fn covered(&self) -> bool {
        !self.painted.is_empty() || !self.marks.is_empty() || !self.marked.is_empty() || self.popped()
    }

    // 前の paint で、メニュー・ダイアログ・候補の一覧を描いた
    pub fn popped(&self) -> bool {
        self.menu || self.candidate_box.w != 0
    }

    // 前の paint で、要素の部品を描いた所
    pub fn painted(&self) -> impl Iterator<Item = &Rect> {
        self.painted.iter().chain(&self.marked)
    }

    // ページのスクロールバーを rect に出す。total・page・top は同じ単位
    pub fn set_scrollbar(&mut self, rect: [i32; 4], total: i32, page: i32, top: i32) {
        let id = match self.bar {
            Some((id, _)) => id,
            None => self.panel.add(Rect::default(), Scrollbar::new()),
        };
        let now = [rect[0], rect[1], rect[3], total, page, top];
        if self.bar.is_some_and(|(_, before)| before == now) {
            return;
        }
        if let Some(bar) = self.panel.get_mut::<Scrollbar>(id) {
            bar.total = total;
            bar.page = page;
            bar.scroll_to(top);
        }
        let rect = Rect::new(rect[0], rect[1], rect[2], rect[3]);
        self.panel.set_rect(id, rect);
        self.panel.damage(rect);
        self.bar = Some((id, now));
    }

    // スクロールバーが動かされていたら、その先頭
    pub fn take_scrolled(&mut self) -> Option<i32> {
        let (id, _) = self.bar?;
        core::mem::take(&mut self.bar_moved).then(|| self.panel.get::<Scrollbar>(id).map(Scrollbar::top)).flatten()
    }

    pub fn blur(&mut self) {
        self.finish_compose();
        self.panel.blur(&self.fonts);
    }

    // 文書の部品を探して、中身と場所を合わせる。rect_of は要素の場所（画素。画面の左上から）
    // layers は部品より手前に出る要素（要素, z-index, 色を塗る場所）。部品より z-index が大きければ、その場所を避けて描く
    // clip は文書を出している四角、clip_of は要素を切り抜く祖先の四角。部品はその外に出さない
    pub fn sync(&mut self, doc: &Document, rect_of: impl Fn(NodeId) -> Option<[i32; 4]>, clip_of: impl Fn(NodeId) -> Option<[i32; 4]>, layers: &[(NodeId, i32, Vec<[i32; 4]>)], clip: [i32; 4], mut places: Vec<(NodeId, Place)>) {
        const FAR: i32 = 1 << 20;
        let clip = Rect::new(clip[0], clip[1], clip[2], clip[3]);
        let margin = 2 * self.panel.look.line(); // フォーカスの枠が出る分
        let mut seen = alloc::vec![false; self.slots.len()];
        for node in doc.flat_descendants(doc.root()) {
            let Some(kind) = kind_of(doc, node) else { continue };
            let rect = rect_of(node).map(|[x, y, w, h]| Rect::new(x, y, w, h)).filter(|rect| rect.w > 0 && rect.h > 0);
            let index = match self.slots.iter().position(|slot| slot.used && slot.node == node) {
                Some(index) if self.slots[index].kind == kind => index,
                found => {
                    let index = found.or_else(|| self.slots.iter().position(|slot| !slot.used));
                    self.create(index, node, kind)
                }
            };
            if index >= seen.len() {
                seen.resize(index + 1, false);
            }
            seen[index] = true;
            let mut changed = self.update(index, doc);
            if let Some(field) = self.panel.get_mut::<PageField>(self.slots[index].id) {
                let place = places.iter().position(|place| place.0 == node).map(|at| places.swap_remove(at).1).unwrap_or_default();
                if field.place != place {
                    field.place = place;
                    changed = true;
                }
            }
            let slot = &mut self.slots[index];
            self.panel.hide(&self.fonts, slot.id, rect.is_none());
            // 部品の z-index は、いちばん近い手前の要素のもの（なければ 0）
            let inside = |root: NodeId| core::iter::successors(doc.flat_parent(node), |&a| doc.flat_parent(a)).any(|a| a == root);
            let own = layers.iter().filter(|(root, ..)| inside(*root)).map(|&(_, z, _)| z).last().unwrap_or(0);
            let cut = clip_of(node).map_or(clip, |[x, y, w, h]| clip.intersect(Rect::new(x, y, w, h)));
            let Rect { x: cx, y: cy, w: cw, h: ch } = cut;
            let outside = [Rect::new(-FAR, -FAR, 2 * FAR, cy + FAR), Rect::new(-FAR, cy + ch, 2 * FAR, FAR), Rect::new(-FAR, cy, cx + FAR, ch), Rect::new(cx + cw, cy, FAR, ch)];
            let area = rect.map(|rect| rect.inset(-margin));
            let covers = layers
                .iter()
                .filter(|(root, z, _)| *z > own && !inside(*root))
                .flat_map(|(.., rects)| rects.iter().map(|&[x, y, w, h]| Rect::new(x, y, w, h)))
                .chain(outside)
                .filter(|cover| area.is_some_and(|area| cover.intersect(area).w > 0 && cover.intersect(area).h > 0))
                .collect();
            self.panel.set_covers(slot.id, covers);
            if let Some(rect) = rect
                && (changed || rect != slot.rect || cut != slot.clip)
            {
                // 動く前の場所は、ページを描き直してもらう
                if slot.rect.w > 0 {
                    self.moved.push(slot.rect.inset(-margin));
                }
                slot.rect = rect;
                slot.clip = cut;
                self.panel.set_rect(slot.id, rect);
            }
            if rect.is_none() {
                slot.rect = Rect::default();
            }
        }
        for (index, slot) in self.slots.iter_mut().enumerate() {
            if slot.used && !seen[index] {
                slot.used = false;
                self.panel.hide(&self.fonts, slot.id, true);
            }
        }
    }

    // 部品を作る（index があれば、その場所の部品と入れ替える）
    fn create(&mut self, index: Option<usize>, node: NodeId, kind: Kind) -> usize {
        let id = index.map(|index| self.slots[index].id);
        macro_rules! put {
            ($widget:expr) => {
                match id {
                    Some(id) => {
                        self.panel.replace(id, $widget);
                        id
                    }
                    None => self.panel.add(Rect::default(), $widget),
                }
            };
        }
        let id = match kind {
            Kind::Button => put!(Button::new("")),
            Kind::Checkbox => put!(Checkbox::new("", false)),
            Kind::Radio => put!(Radio::new("", false)),
            Kind::Slider => put!(Slider::new(0, 100, 0)),
            Kind::Input | Kind::Textarea => put!(PageField::new(kind == Kind::Textarea)),
            Kind::Field => {
                let mut field = TextField::new("");
                field.submit = true;
                put!(field)
            }
            Kind::Area => put!(TextArea::new("")),
            Kind::Select => put!(Select::new(&[], 0)),
            Kind::Progress => put!(Progress::new(0, 100)),
            Kind::List => {
                let mut list = List::new(Vec::new());
                list.multi = false;
                put!(list)
            }
        };
        let slot = Slot { node, id, kind, used: true, rect: Rect::default(), clip: Rect::default(), items: Vec::new() };
        match index {
            Some(index) => {
                self.slots[index] = slot;
                index
            }
            None => {
                self.slots.push(slot);
                self.slots.len() - 1
            }
        }
    }

    // 属性と中身を部品に写す。変わったら true
    fn update(&mut self, index: usize, doc: &Document) -> bool {
        let slot = &mut self.slots[index];
        let (node, id) = (slot.node, slot.id);
        let disabled = doc.attr(node, names::DISABLED).is_some();
        let checked = doc.attr(node, names::CHECKED).is_some();
        let set = |target: &mut bool, value: bool| core::mem::replace(target, value) != value;
        let font = self.panel.look.font;
        let mut prepare = |text: &str| fill_fonts(&mut self.fonts, &mut self.absent, font, text);
        let mut set_text = |target: &mut String, value: String| {
            let changed = *target != value;
            if changed {
                prepare(&value);
                *target = value;
            }
            changed
        };
        match slot.kind {
            Kind::Button => {
                let Some(button) = self.panel.get_mut::<Button>(id) else { return false };
                set(&mut button.disabled, disabled) | set_text(&mut button.text, label(doc, node))
            }
            Kind::Checkbox => {
                let Some(check) = self.panel.get_mut::<Checkbox>(id) else { return false };
                set(&mut check.disabled, disabled) | set(&mut check.checked, checked) | set_text(&mut check.text, label(doc, node))
            }
            Kind::Radio => {
                let Some(radio) = self.panel.get_mut::<Radio>(id) else { return false };
                set(&mut radio.disabled, disabled) | set(&mut radio.checked, checked) | set_text(&mut radio.text, label(doc, node))
            }
            Kind::Slider => {
                let Some(slider) = self.panel.get_mut::<Slider>(id) else { return false };
                let (min, max) = (number(doc, node, names::MIN, 0), number(doc, node, names::MAX, 100));
                let mut changed = set(&mut slider.disabled, disabled);
                if (slider.min, slider.max) != (min, max.max(min)) {
                    (slider.min, slider.max) = (min, max.max(min));
                    changed = true;
                }
                changed | slider.set_value(number(doc, node, names::VALUE, min))
            }
            Kind::Input | Kind::Textarea => {
                let Some(field) = self.panel.get_mut::<PageField>(id) else { return false };
                let value = html_value(doc, node);
                let mut changed = set(&mut field.disabled, disabled) | set(&mut field.read_only, doc.attr(node, names::READONLY).is_some());
                field.secret = doc.attr(node, names::TYPE).is_some_and(|v| v.eq_ignore_ascii_case("password"));
                field.limit = doc.attr(node, names::MAXLENGTH).and_then(|v| v.trim().parse().ok());
                if field.text() != value {
                    field.set_text(&value);
                    self.told = None; // 選択も、ページのものに合わせ直す
                    changed = true;
                }
                changed
            }
            Kind::Field => {
                let value = doc.attr(node, names::VALUE).unwrap_or("");
                let Some(field) = self.panel.get_mut::<TextField>(id) else { return false };
                let mut changed = set(&mut field.disabled, disabled) | set(&mut field.read_only, doc.attr(node, names::READONLY).is_some());
                if field.text() != value {
                    prepare(value);
                    field.set_text(value);
                    changed = true;
                }
                changed
            }
            Kind::Area => {
                let value = doc.attr(node, names::VALUE).unwrap_or("");
                let Some(area) = self.panel.get_mut::<TextArea>(id) else { return false };
                let mut changed = set(&mut area.disabled, disabled) | set(&mut area.read_only, doc.attr(node, names::READONLY).is_some());
                if area.text() != value {
                    prepare(value);
                    area.set_text(value);
                    changed = true;
                }
                changed
            }
            Kind::Select => {
                let options: Vec<NodeId> = elements(doc, node).collect();
                let texts: Vec<String> = options.iter().map(|&option| label(doc, option)).collect();
                let values: Vec<String> = options.iter().zip(&texts).map(|(&option, text)| doc.attr(option, names::VALUE).map_or_else(|| text.clone(), String::from)).collect();
                let selected = doc.attr(node, names::VALUE).and_then(|value| values.iter().position(|v| v == value)).unwrap_or(0);
                let Some(select) = self.panel.get_mut::<Select>(id) else { return false };
                let mut changed = set(&mut select.disabled, disabled);
                // 選択肢の字は、値と一緒に items に控えておく（字, 値 の順）
                let all: Vec<String> = texts.iter().chain(&values).cloned().collect();
                if slot.items != all {
                    texts.iter().for_each(|text| prepare(text));
                    select.set_options(&texts.iter().map(String::as_str).collect::<Vec<_>>());
                    slot.items = all;
                    changed = true;
                }
                if select.selected() != selected.min(texts.len().saturating_sub(1)) {
                    select.select(selected);
                    changed = true;
                }
                changed
            }
            Kind::Progress => {
                let Some(progress) = self.panel.get_mut::<Progress>(id) else { return false };
                let (value, max) = (number(doc, node, names::VALUE, 0), number(doc, node, names::MAX, 100));
                let changed = (progress.value, progress.max) != (value, max);
                (progress.value, progress.max) = (value, max);
                changed
            }
            Kind::List => {
                let rows: Vec<String> = elements(doc, node).map(|row| label(doc, row)).collect();
                let selected = doc.attr(node, names::SELECTED).and_then(|v| v.trim().parse::<usize>().ok()).filter(|&i| i < rows.len());
                let Some(list) = self.panel.get_mut::<List>(id) else { return false };
                let mut changed = set(&mut list.disabled, disabled);
                if slot.items != rows {
                    rows.iter().for_each(|row| prepare(row));
                    list.rows = rows.iter().map(|row| Row::new(&[row.as_str()])).collect();
                    slot.items = rows;
                    changed = true;
                }
                if list.selected().next() != selected {
                    changed |= list.select_only(selected);
                }
                changed
            }
        }
    }

    // 入力欄の右クリックメニュー
    fn text_menu(&mut self, id: Id, at: Point) {
        let page = self.panel.get::<PageField>(id);
        let read_only = page.map(|field| field.read_only).or_else(|| self.panel.get::<TextField>(id).map(|field| field.read_only)).or_else(|| self.panel.get::<TextArea>(id).map(|area| area.read_only)).unwrap_or(true);
        let selected = page.and_then(Widget::selection).or_else(|| self.panel.get::<TextField>(id).and_then(Widget::selection)).or_else(|| self.panel.get::<TextArea>(id).and_then(Widget::selection)).is_some_and(|s| !s.is_empty());
        let empty = kingy::read_clipboard(&mut []).unwrap_or(0) == 0;
        let ja = kingy::language() == kingy::Language::Japanese;
        let name = |en, jp| if ja { jp } else { en };
        let items = alloc::vec![
            Item::new(UNDO, name("Undo", "元に戻す")).shortcut("Ctrl+Z").disabled(read_only),
            Item::separator(),
            Item::new(CUT, name("Cut", "切り取り")).shortcut("Ctrl+X").disabled(read_only || !selected),
            Item::new(COPY, name("Copy", "コピー")).shortcut("Ctrl+C").disabled(!selected),
            Item::new(PASTE, name("Paste", "貼り付け")).shortcut("Ctrl+V").disabled(read_only || empty),
            Item::new(DELETE, name("Delete", "削除")).shortcut("Del").disabled(read_only || !selected),
            Item::separator(),
            Item::new(SELECT_ALL, name("Select All", "すべて選択")).shortcut("Ctrl+A"),
        ];
        self.panel.popup(&self.fonts, id, items, at);
    }

    // text を幅 width（論理）で折り返す。rows 行より多ければ、残りを省く
    pub fn wrap(&mut self, text: &str, width: i32, rows: usize) -> String {
        let look = self.panel.look;
        let room = look.px(width) * font::UNIT;
        let mut out: Vec<String> = Vec::new();
        'lines: for line in text.split('\n') {
            let mut rest = line;
            loop {
                // 1 行に入るのは多くても LINE 字。長い文でも、測るのは見せる分だけにする
                let head = rest.char_indices().nth(LINE).map_or(rest, |(end, _)| &rest[..end]);
                let head: String = head.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
                self.prepare(&head);
                // 前後の字で幅が変わる字もあるので、続けて書いたときの幅で決める
                let (fits, _) = self.fonts.fit(look.font, &head, room);
                let mut cut = fits.max(head.chars().next().map_or(0, char::len_utf8));
                if head[cut..].starts_with(|c: char| c != ' ' && c.is_ascii()) {
                    // 単語の途中なら、その前の空白か、折れる字の後で折る
                    let after = head[..cut].char_indices().rev().find(|&(_, c)| c == ' ' || !c.is_ascii());
                    cut = after.map_or(cut, |(at, c)| at + c.len_utf8());
                }
                out.push(head[..cut].into());
                // 制御文字は空白 1 つに替えたので、字の数で進める
                let taken = head[..cut].chars().count();
                rest = rest.char_indices().nth(taken).map_or("", |(at, _)| &rest[at..]);
                if out.len() > rows {
                    out.truncate(rows);
                    if let Some(last) = out.last_mut() {
                        last.push('…');
                    }
                    break 'lines;
                }
                if rest.is_empty() {
                    break;
                }
            }
        }
        out.join("\n")
    }

    // text を幅 width（論理）に収める。長ければ頭を省く（ホスト名は後ろが大事）
    pub fn fit_end(&mut self, text: &str, width: i32) -> String {
        let whole = text;
        let text = text.char_indices().rev().nth(LINE - 1).map_or(text, |(at, _)| &text[at..]);
        self.prepare(text);
        let look = self.panel.look;
        let room = look.px(width) * font::UNIT;
        if text.len() == whole.len() && self.fonts.width(look.font, text) <= room {
            return text.into();
        }
        let cut = text.char_indices().map(|(at, _)| at).find(|&at| self.fonts.width(look.font, &text[at..]) + self.fonts.width(look.font, "…") <= room);
        format!("…{}", &text[cut.unwrap_or(text.len())..])
    }

    pub fn dialog_drawn(&self) -> bool {
        self.drawn
    }

    // kingy.dialog のダイアログを出す（出ているものがあれば、閉じてから）
    pub fn dialog(&mut self, request: api::DialogRequest) {
        self.dialogs.push(request);
        self.show_dialog();
    }

    pub fn menu_open(&self) -> bool {
        self.panel.menu_open()
    }

    pub fn dialog_open(&self) -> bool {
        self.panel.dialog_open()
    }

    // 出ているダイアログの [x, y, 幅, 高さ]（画素）
    pub fn dialog_rect(&self) -> Option<[i32; 4]> {
        self.panel.dialog_rect().map(|rect| [rect.x, rect.y, rect.w, rect.h])
    }

    // 答えの出たダイアログ（callback, ボタンの番号, 入力欄の字）
    pub fn take_answers(&mut self) -> Vec<(api::DialogCallback, usize, String)> {
        core::mem::take(&mut self.answers)
    }

    pub fn answered(&self) -> bool {
        !self.answers.is_empty()
    }

    fn show_dialog(&mut self) {
        if self.showing || self.dialogs.is_empty() {
            return;
        }
        self.finish_compose();
        let request = &self.dialogs[0];
        for text in request.buttons.iter().chain([&request.title, &request.text]).chain(&request.field) {
            fill_fonts(&mut self.fonts, &mut self.absent, self.panel.look.font, text);
        }
        let choices: Vec<Choice> = request
            .buttons
            .iter()
            .enumerate()
            .map(|(index, label)| {
                let choice = Choice::new(label, index as u32);
                let choice = if index == request.default { choice.default() } else { choice };
                if index == request.cancel { choice.cancel() } else { choice }
            })
            .collect();
        let icon = request.warning.then(warning_icon).flatten();
        let mut dialog = Dialog::new(&self.fonts, self.panel.look, &request.title, icon, &request.text, &choices);
        if let Some(text) = &request.field {
            dialog = dialog.field(&self.fonts, text);
        }
        self.panel.dialog(&self.fonts, self.owner, dialog);
        (self.showing, self.drawn) = (true, false);
    }

    // 部品で起きたことを、文書への変更とイベントにする
    fn effect(&mut self, result: Option<(Id, Message)>, doc: &Document, out: &mut Vec<Effect>) {
        let Some((id, message)) = result else { return };
        if let (true, Message::Answer(button)) = (id == self.owner, message) {
            let request = self.dialogs.remove(0);
            self.showing = false;
            self.answers.push((request.callback, button as usize, self.panel.answer_text().into()));
            self.show_dialog();
            return;
        }
        if let (true, Message::Command(index)) = (id == self.owner, message) {
            if let Some(&option) = self.options.get(index as usize) {
                out.push(Effect { node: option, attr: None, value: None, selection: None, option: Some(option), events: &[] });
            }
            return;
        }
        if self.bar.is_some_and(|(bar, _)| bar == id) {
            self.bar_moved |= message == Message::Change;
            return;
        }
        let Some(index) = self.slot(id) else { return };
        let (node, kind) = (self.slots[index].node, self.slots[index].kind);
        let attr = |name: Atom, value: Option<String>, events| Effect { node, attr: Some((name, value)), value: None, selection: None, option: None, events };
        let plain = |events| Effect { node, attr: None, value: None, selection: None, option: None, events };
        let text = matches!(kind, Kind::Field | Kind::Area | Kind::Input | Kind::Textarea);
        match (kind, message) {
            (_, Message::Menu(at)) if text => self.text_menu(id, at),
            (_, Message::Command(command)) if text => {
                let edit = match command {
                    UNDO => Edit::Undo,
                    CUT => Edit::Cut,
                    COPY => Edit::Copy,
                    PASTE => Edit::Paste,
                    DELETE => Edit::Insert(""),
                    _ => Edit::SelectAll,
                };
                let result = self.with_clipboard(|kit| kit.panel.edit(&kit.fonts, edit));
                self.effect(result, doc, out);
            }
            (Kind::Button, Message::Click) => out.push(plain(&["click"])),
            (Kind::Checkbox, Message::Change) => {
                let checked = self.panel.get::<Checkbox>(id).is_some_and(|check| check.checked);
                out.push(attr(names::CHECKED, checked.then(String::new), &["change"]));
            }
            (Kind::Radio, Message::Change) => {
                // 同じ name のほかのラジオを外す
                let name = doc.attr(node, names::NAME);
                for other in self.slots.iter().filter(|slot| slot.used && slot.kind == Kind::Radio && slot.node != node) {
                    if doc.attr(other.node, names::NAME) == name && doc.attr(other.node, names::CHECKED).is_some() {
                        out.push(Effect { node: other.node, attr: Some((names::CHECKED, None)), value: None, selection: None, option: None, events: &[] });
                    }
                }
                out.push(attr(names::CHECKED, Some(String::new()), &["change"]));
            }
            (Kind::Slider, Message::Change) => {
                let value = self.panel.get::<Slider>(id).map_or(0, Slider::value);
                out.push(attr(names::VALUE, Some(format!("{value}")), &["input", "change"]));
            }
            (Kind::Field, Message::Change) => {
                let text = self.panel.get::<TextField>(id).map_or("", TextField::text);
                out.push(attr(names::VALUE, Some(text.into()), &["input"]));
            }
            (Kind::Field, Message::Submit) => out.push(plain(&["change", "submit"])),
            (Kind::Area, Message::Change) => {
                let text = self.panel.get::<TextArea>(id).map_or("", TextArea::text);
                out.push(attr(names::VALUE, Some(text.into()), &["input"]));
            }
            (Kind::Select, Message::Change) => {
                let selected = self.panel.get::<Select>(id).map_or(0, Select::selected);
                let values = &self.slots[index].items;
                let value = values.get(values.len() / 2 + selected).cloned().unwrap_or_default();
                out.push(attr(names::VALUE, Some(value), &["change"]));
            }
            (Kind::List, Message::Select) => {
                let selected = self.panel.get::<List>(id).and_then(|list| list.selected().next());
                out.push(attr(names::SELECTED, selected.map(|row| format!("{row}")), &["change"]));
            }
            (Kind::List, Message::Open) => out.push(plain(&["open"])),
            (Kind::Input | Kind::Textarea, Message::Change) => {
                let Some(field) = self.panel.get::<PageField>(id) else { return };
                let selection = units(field);
                out.push(Effect { node, attr: None, value: Some((field.text().into(), field.action().clone())), selection: Some(selection), option: None, events: &[] });
                self.told = Some((node, selection));
            }
            (Kind::Input, Message::Submit) => out.push(plain(&["native-submit"])),
            _ => {}
        }
    }

    // マウスの入力（座標は画素）と時刻（Event::Tick）
    pub fn event(&mut self, event: Event, doc: &Document) -> Vec<Effect> {
        let mut out = Vec::new();
        if matches!(event, Event::Down(..)) {
            self.finish_compose_into(doc, &mut out);
        }
        if matches!(event, Event::Tick(_)) {
            self.panel.set_appearance(kingy::appearance());
        }
        let result = self.panel.event(&self.fonts, event);
        self.effect(result, doc, &mut out);
        if !matches!(event, Event::Tick(_)) {
            self.caret(&mut out);
        }
        out
    }

    // フォーカスのある入力欄のカーソルと選択が動いていたら、ページに伝える
    fn caret(&mut self, out: &mut Vec<Effect>) {
        let Some((node, field)) = self.field() else { return };
        let now = (node, units(field));
        if self.told != Some(now) {
            self.told = Some(now);
            out.push(Effect { node, attr: None, value: None, selection: Some(now.1), option: None, events: &[] });
        }
    }

    // OS のクリップボードを面に読んでから f をして、面のクリップボードが変わっていたら OS に書く
    fn with_clipboard<R>(&mut self, f: impl FnOnce(&mut Kit) -> R) -> R {
        self.panel.clipboard = clipboard();
        let before = self.panel.clipboard.clone();
        self.prepare(&before);
        let result = f(self);
        if self.panel.clipboard != before {
            kingy::write_clipboard(&self.panel.clipboard);
        }
        result
    }

    // JS から頼まれた編集（kingy.edit）を、要素の入力欄にする。フォーカスもそこへ移す
    pub fn command(&mut self, node: NodeId, command: &api::Command, doc: &Document) -> Vec<Effect> {
        let mut out = Vec::new();
        if !self.focus(node) {
            return out;
        }
        self.finish_compose_into(doc, &mut out);
        let edit = match command {
            api::Command::Undo => Edit::Undo,
            api::Command::Redo => Edit::Redo,
            api::Command::Cut => Edit::Cut,
            api::Command::Copy => Edit::Copy,
            api::Command::Paste => Edit::Paste,
            api::Command::SelectAll => Edit::SelectAll,
            api::Command::Insert(text) => Edit::Insert(text),
        };
        let result = if matches!(edit, Edit::Cut | Edit::Copy | Edit::Paste) {
            self.with_clipboard(|kit| kit.panel.edit(&kit.fonts, edit))
        } else {
            self.write(edit)
        };
        self.effect(result, doc, &mut out);
        self.caret(&mut out);
        out
    }

    // 編集できる要素のカーソルなど（色と画素の場所）と、変換の候補を出す所を決める
    pub fn mark(&mut self, editing: bool, marks: Vec<([i32; 4], u32)>, anchor: Option<[i32; 4]>) {
        let rect = |[x, y, w, h]: [i32; 4]| Rect::new(x, y, w, h);
        self.editing = editing;
        self.marks = marks.into_iter().map(|(r, color)| (rect(r), color)).collect();
        self.anchor = anchor.map(rect);
    }

    // 未確定の文字列
    pub fn composed(&self) -> &str {
        core::str::from_utf8(&self.compose[..self.ime.shown()]).unwrap_or("")
    }

    // 編集できる要素の未確定の文字列を取り出して、変換を終える
    pub fn take_composed(&mut self) -> Option<String> {
        let text = String::from(self.composed());
        self.ime.reset();
        self.anchor = None;
        (!text.is_empty()).then_some(text)
    }

    // 未確定の文字列のうち、変換している所（UTF-16）
    pub fn segment(&self) -> Option<(u32, u32)> {
        let range = self.ime.selected()?;
        let units = |to: usize| self.composed().get(..to).map_or(0, |s| s.encode_utf16().count() as u32);
        Some((units(range.start), units(range.end)))
    }

    // 字を打てる所にフォーカスがあれば Some（変換中なら true）
    fn composing(&self) -> Option<bool> {
        if self.editing && !self.panel.dialog_open() { Some(self.ime.shown() > 0) } else { self.panel.composing() }
    }

    // 未確定の文字列を、そのまま確定する
    fn finish_compose(&mut self) -> Option<(Id, Message)> {
        let shown = self.ime.shown();
        self.ime.reset();
        if shown == 0 {
            return None;
        }
        self.panel.edit(&self.fonts, Edit::Compose("", None));
        let compose = self.compose;
        let text = core::str::from_utf8(&compose[..shown]).unwrap_or("");
        self.write(Edit::Insert(text))
    }

    // 変換を終えて、確定したことをページに伝える
    pub fn finish(&mut self, doc: &Document) -> Vec<Effect> {
        let mut out = Vec::new();
        self.finish_compose_into(doc, &mut out);
        out
    }

    fn finish_compose_into(&mut self, doc: &Document, out: &mut Vec<Effect>) {
        let result = self.finish_compose();
        self.effect(result, doc, out);
    }

    // 日本語入力が使うキーなら Some（変換中なら true）。フォーカスのある入力欄で、日本語を打っているときの記号・英数字と、変換中のキー
    pub fn ime_key(&self, key: Key, ctrl: bool) -> Option<bool> {
        let composing = self.composing()?;
        if ctrl {
            return None;
        }
        if composing {
            return Some(true);
        }
        (kingy::ime::on() && matches!(key, Key::Character(0x21..=0x7E))).then_some(false)
    }

    // 入力欄の手前の文字（変換の文脈）と、未確定の文字列を並べたもの。手前の文字の長さも返す
    fn composition(&self, before: &str) -> ([u8; 4 * CONTEXT + COMPOSE], usize) {
        let mut buffer = [0; 4 * CONTEXT + COMPOSE];
        let before = &before[before.char_indices().rev().nth(CONTEXT - 1).map_or(0, |(at, _)| at)..];
        let context = before.len();
        buffer[..context].copy_from_slice(before.as_bytes());
        let shown = self.ime.shown();
        buffer[context..context + shown].copy_from_slice(&self.compose[..shown]);
        (buffer, context)
    }

    // キーを待つ間に呼ぶ。日本語入力の候補の一覧の続きを作る。一覧が変わったら true（描き直す）
    pub fn ime_idle(&mut self) -> bool {
        if !self.ime.pending() || self.composing().is_none() {
            return false;
        }
        let (buffer, context) = self.composition(self.field().map_or("", |(_, field)| field.before()));
        let end = context + self.ime.shown();
        self.ime.idle(&buffer[..context + COMPOSE], end, end)
    }

    // キーを日本語入力に渡す。使ったら、確定した字を返す（未確定の文字列は composed）。before は手前の文字
    pub fn ime_feed(&mut self, key: Key, numpad: bool, before: &str) -> Option<String> {
        // 確定した字は、手前の文字と未確定の文字列の間に入って返ってくる
        let (mut buffer, context) = self.composition(before);
        let shown = self.ime.shown();
        let (mut len, mut cursor) = (context + shown, context + shown);
        if !self.ime.handle_key(key, numpad, &mut buffer[..context + COMPOSE], &mut len, &mut cursor) {
            return None;
        }
        let shown = self.ime.shown().min(cursor - context);
        self.compose[..shown].copy_from_slice(&buffer[cursor - shown..cursor]);
        Some(core::str::from_utf8(&buffer[context..cursor - shown]).unwrap_or("").into())
    }

    // キー。フォーカスのある入力欄では、日本語入力を先に通す。numpad は、テンキーのキー
    pub fn key(&mut self, key: Key, numpad: bool, shift: bool, ctrl: bool, doc: &Document) -> Vec<Effect> {
        let mut out = Vec::new();
        if self.panel.composing().is_some() && !ctrl {
            let before = String::from(self.field().map_or("", |(_, field)| field.before()));
            if let Some(committed) = self.ime_feed(key, numpad, &before) {
                if !committed.is_empty() {
                    self.panel.edit(&self.fonts, Edit::Compose("", None));
                    let result = self.write(Edit::Insert(&committed));
                    self.effect(result, doc, &mut out);
                }
                let compose = self.compose;
                let text = core::str::from_utf8(&compose[..self.ime.shown()]).unwrap_or("");
                let result = self.write(Edit::Compose(text, self.ime.selected()));
                self.effect(result, doc, &mut out);
                return out;
            }
        }
        if ctrl {
            self.finish_compose_into(doc, &mut out);
        }
        if let Some((key, mods)) = convert(key, shift, ctrl) {
            let event = Event::Key(key, mods);
            let before = self.focused();
            // Ctrl+C・X・V は、面がクリップボードを使う
            let result = if ctrl { self.with_clipboard(|kit| kit.panel.event(&kit.fonts, event)) } else { self.panel.event(&self.fonts, event) };
            self.effect(result, doc, &mut out);
            if key == ui::Key::Tab && self.focused() != before {
                out.extend(self.select_line());
            }
        }
        self.caret(&mut out);
        out
    }

    // Tab で入った <input> の字を、全部選ぶ
    pub fn select_line(&mut self) -> Vec<Effect> {
        let mut out = Vec::new();
        if self.field().is_some_and(|(_, field)| !field.multiline) {
            self.panel.edit(&self.fonts, Edit::SelectAll);
            self.caret(&mut out);
        }
        out
    }

    // 次の paint で、rect（画素）に重なる部品を描き直す
    // ページの rect が描き直された（重なる部品を描き直す）
    pub fn touch(&mut self, rect: [i32; 4]) {
        self.panel.touch(Rect::new(rect[0], rect[1], rect[2], rect[3]));
    }

    // 枠の上も背後にクリックを通さない。行の上だけ番号キーと同じ操作にする。
    pub fn candidate_at(&self, at: Point) -> Option<Option<Key>> {
        let rect = self.candidate_box;
        if !rect.contains(at) {
            return None;
        }
        let look = self.panel.look;
        let row = (at.y - rect.y - look.line()).div_euclid(look.px(22).max(1));
        Some((rect.inset(look.line()).contains(at) && (row as usize) < self.ime.candidates().rows().len())
            .then(|| Key::Character(b'1' + row as u8)))
    }

    pub fn candidate_rect(&self) -> Option<[i32; 4]> {
        let rect = self.candidate_box;
        (rect.w > 0 && rect.h > 0).then_some([rect.x, rect.y, rect.w, rect.h])
    }

    fn candidate_anchor(&self) -> Option<Rect> {
        if self.panel.menu_open() || self.ime.candidates().rows().len() == 0 {
            return None;
        }
        if self.panel.dialog_open() {
            return self.panel.dialog_rect(); // 入力欄の場所は分からないので、ダイアログの下に出す
        }
        if self.editing {
            return self.anchor;
        }
        let id = self.panel.focused()?;
        let rect = self.panel.rect(id);
        if let Some(field) = self.panel.get::<PageField>(id) {
            let at = field.caret_range().1.checked_sub(self.ime.shown())? + self.ime.selected()?.start;
            let (x, y, h) = field.place.caret(field.text(), at)?;
            return Some(Rect::new(rect.x + x, rect.y + y, 1, h));
        }
        Some(rect)
    }

    // 変わった部品を描いて、描いた範囲を返す（何も描かなければ None）
    // under は、部品の下のページを描き直す。all なら、部品の動く前の場所は、もうページを描き直してある
    pub fn paint(&mut self, pixels: &mut [u32], width: usize, height: usize, stride: usize, all: bool, mut under: impl FnMut(&mut [u32], [i32; 4])) -> Option<[i32; 4]> {
        let look = self.panel.look;
        let anchor = self.candidate_anchor();
        self.panel.damage(core::mem::take(&mut self.candidate_box));
        if anchor.is_some() {
            for (word, _) in self.ime.candidates().rows() {
                fill_fonts(&mut self.fonts, &mut self.absent, look.font, word);
            }
        }
        let moved = core::mem::take(&mut self.moved);
        let marked = core::mem::take(&mut self.marked);
        if !all {
            moved.into_iter().chain(marked).for_each(|rect| self.panel.damage(rect));
        }
        let mut canvas = Canvas::with_stride(pixels, width, height, stride, &mut self.fonts, look);
        let bounds = canvas.bounds();
        let mut under = |pixels: &mut [u32], rect: Rect| under(pixels, [rect.x, rect.y, rect.w, rect.h]);
        let mut rect = self.panel.paint_over(&mut canvas, all, Some(&mut under)).intersect(bounds);
        canvas.set_clip(bounds);
        for &(mark, color) in &self.marks {
            canvas.fill(mark, color);
            self.marked.push(mark);
            rect = rect.union(mark.intersect(bounds));
        }
        if let Some(anchor) = anchor {
            use ui::skin;
            let list = self.ime.candidates();
            let pad = look.px(8);
            let number = look.px(18);
            let row = look.px(22).max(1);
            let edge = look.line();
            let w = (list.rows().map(|(s, _)| canvas.text_width(s)).max().unwrap_or(0) + 2 * pad + number)
                .max(look.px(96)).min(bounds.w);
            let h = row * list.rows().len() as i32 + 2 * edge;
            let below = anchor.bottom() + edge;
            let top = if below + h <= bounds.h || bounds.h - below >= anchor.y { below } else { anchor.y - h - edge };
            let popup = Rect::new(anchor.x.clamp(0, bounds.w - w), top.clamp(0, (bounds.h - h).max(0)), w, h);
            canvas.set_clip(bounds);
            canvas.fill(popup, skin::LINE);
            canvas.fill(popup.inset(edge), skin::CONTENT);
            for (i, (word, selected)) in list.rows().enumerate() {
                let band = Rect::new(popup.x + edge, popup.y + edge + row * i as i32, w - 2 * edge, row);
                if selected {
                    canvas.fill(band, skin::SELECT);
                }
                let digit = &"123456789"[i..i + 1];
                canvas.text(Rect { x: popup.x + pad, w: number, ..band }, ui::Align::Left, skin::SHORTCUT, digit);
                canvas.text(Rect { x: popup.x + pad + number, w: w - 2 * pad - number, ..band }, ui::Align::Left, skin::INK, word);
            }
            self.candidate_box = popup.intersect(bounds);
            rect = rect.union(self.candidate_box);
        }
        self.menu = self.panel.menu_open() || self.panel.dialog_open();
        self.drawn = self.panel.dialog_open();
        let margin = 2 * look.line(); // フォーカスの枠が出る分
        self.painted = self.slots.iter().filter(|slot| slot.used && slot.rect.w > 0).map(|slot| slot.rect.inset(-margin)).collect();
        (rect.w > 0 && rect.h > 0).then_some([rect.x, rect.y, rect.w, rect.h])
    }
}
