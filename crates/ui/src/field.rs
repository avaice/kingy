use font::Fonts;

use crate::edit::{self, Editor, Line};
use crate::{Canvas, Edit, Event, Icon, Key, Look, Message, Mouse, Point, Rect, Reply, Size, Widget, skin};

pub(crate) const BLINK: u32 = 500; // カーソルが点いている間・消えている間（ミリ秒）

/// 1行の入力欄
pub struct TextField {
    pub disabled: bool,
    pub read_only: bool,
    pub submit: bool, // Enter で Message::Submit を返す（false なら、Enter は既定のボタンへ行く）
    pub icon: Option<Icon>,
    edit: Editor,
    scroll: i32, // 左へ送っている幅
    hover: bool,
    focus: bool,
    drag: bool,
    now: u32,
    shown_at: u32, // カーソルを点け直した時刻
}

impl TextField {
    pub fn new(text: &str) -> TextField {
        let mut edit = Editor::new(false);
        edit.set_text(text);
        TextField {
            disabled: false,
            read_only: false,
            submit: false,
            icon: None,
            edit,
            scroll: 0,
            hover: false,
            focus: false,
            drag: false,
            now: 0,
            shown_at: 0,
        }
    }

    pub fn text(&self) -> &str {
        self.edit.text()
    }

    /// 中身を入れ替える。取り消しの履歴は消える
    pub fn set_text(&mut self, text: &str) {
        self.edit.set_text(text);
        self.scroll = 0;
    }

    pub fn select_all(&mut self) {
        self.edit.select_all();
    }

    // 字の入る範囲
    fn inner(&self, look: Look, rect: Rect) -> Rect {
        let icon = self.icon.as_ref().map_or(0, |icon| look.px(icon.width as i32) + look.px(5));
        let left = look.line() + look.px(6) + icon;
        Rect {
            x: rect.x + left,
            y: rect.y + look.line(),
            w: (rect.w - left - look.line() - look.px(6)).max(0),
            h: rect.h - 2 * look.line(),
        }
    }

    fn index_at(&self, fonts: &Fonts, look: Look, rect: Rect, at: Point) -> usize {
        edit::index_at(fonts, look, self.edit.text(), at.x - self.inner(look, rect).x + self.scroll)
    }

    // カーソルが見えるように送る
    fn reveal(&mut self, fonts: &Fonts, look: Look, rect: Rect) {
        let room = (self.inner(look, rect).w - look.line()).max(0);
        let caret = edit::offset(fonts, look, self.edit.text(), self.edit.cursor);
        let end = edit::offset(fonts, look, self.edit.text(), self.edit.text().len());
        self.scroll = self.scroll.clamp(caret - room, caret).clamp(0, (end - room).max(0));
    }

    fn caret(&self) -> bool {
        self.focus && (self.now.wrapping_sub(self.shown_at) / BLINK).is_multiple_of(2)
    }

    fn state(&self) -> (u32, usize, usize, i32, bool, bool, bool) {
        (self.edit.version, self.edit.cursor, self.edit.anchor, self.scroll, self.hover, self.focus, self.caret())
    }

    // 入力のあとの後始末。カーソルを見える所に置いて点け直し、変わったことを伝える
    fn finish(
        &mut self,
        fonts: &Fonts,
        look: Look,
        rect: Rect,
        before: (u32, usize, usize, i32, bool, bool, bool),
        used: bool,
    ) -> Reply {
        if (before.0, before.1, before.2) != (self.edit.version, self.edit.cursor, self.edit.anchor) {
            self.shown_at = self.now;
        }
        self.reveal(fonts, look, rect);
        let message = (before.0 != self.edit.version).then_some(Message::Change);
        Reply { redraw: before != self.state(), used, message }
    }
}

impl Widget for TextField {
    fn size(&self, _fonts: &Fonts, look: Look) -> Size {
        Size { w: look.px(110), h: look.px(22) }
    }

    fn paint(&self, canvas: &mut Canvas, rect: Rect) {
        let look = canvas.look;
        let (line, face, ink) = match (self.disabled, self.hover) {
            (true, _) => (skin::BUTTON_OFF_LINE, skin::BUTTON_OFF, skin::OFF_INK),
            (false, true) => (skin::FIELD_HOT_LINE, skin::CONTENT, skin::INK),
            (false, false) => (skin::LINE, skin::CONTENT, skin::INK),
        };
        canvas.frame(rect, look.px(3), look.line(), line, face, if self.disabled { face } else { skin::FIELD_TOP });
        let inner = self.inner(look, rect);
        if let Some(icon) = &self.icon {
            let at =
                Point { x: rect.x + look.line() + look.px(6), y: rect.y + (rect.h - look.px(icon.height as i32)) / 2 };
            canvas.icon(at, icon, if self.disabled { 102 } else { 256 });
        }
        let clip = canvas.clip(inner);
        let all = Line { range: 0..self.edit.text().len(), newline: false, x: inner.x - self.scroll, band: inner };
        edit::paint_line(canvas, &self.edit, all, ink, self.focus, self.caret());
        canvas.set_clip(clip);
    }

    fn event(&mut self, fonts: &Fonts, look: Look, rect: Rect, event: Event) -> Reply {
        if self.disabled {
            return Reply::NONE;
        }
        let before = self.state();
        let mut used = false;
        match event {
            Event::Move(at) => {
                self.hover = true;
                if self.drag {
                    self.edit.move_to(self.index_at(fonts, look, rect, at), true);
                }
            }
            Event::Leave => self.hover = false,
            Event::Down(at, Mouse::Left, mods) => {
                self.drag = true;
                self.edit.move_to(self.index_at(fonts, look, rect, at), mods.shift);
                self.shown_at = self.now;
            }
            Event::Down(at, Mouse::Right, _) => {
                // 選んでいない所なら、そこへカーソルを移してからメニューを出す
                let index = self.index_at(fonts, look, rect, at);
                if !self.edit.selection().contains(&index) {
                    self.edit.move_to(index, false);
                }
                let reply = self.finish(fonts, look, rect, before, true);
                return Reply { message: Some(Message::Menu(at)), ..reply };
            }
            Event::Up(_, Mouse::Left) => self.drag = false,
            Event::Double(at) => self.edit.select(self.edit.word_at(self.index_at(fonts, look, rect, at))),
            Event::Focus => {
                // Tab で入ったら、全部選んである
                self.focus = true;
                self.edit.select_all();
                self.shown_at = self.now;
            }
            Event::Blur => {
                (self.focus, self.drag) = (false, false);
                self.edit.commit();
            }
            Event::Tick(now) => self.now = now,
            Event::Key(key, mods) => {
                used = match key {
                    Key::Home | Key::End => {
                        self.edit.move_to(if key == Key::Home { 0 } else { usize::MAX }, mods.shift);
                        true
                    }
                    Key::Enter if self.submit => {
                        self.edit.commit();
                        let reply = self.finish(fonts, look, rect, before, true);
                        return Reply { message: Some(Message::Submit), ..reply };
                    }
                    key => self.edit.key(key, mods, self.read_only),
                };
                if used {
                    self.shown_at = self.now;
                }
            }
            _ => {}
        }
        self.finish(fonts, look, rect, before, used)
    }

    fn disabled(&self) -> bool {
        self.disabled
    }

    fn selection(&self) -> Option<&str> {
        Some(self.edit.selected())
    }

    fn composing(&self) -> bool {
        self.edit.composing()
    }

    fn edit(&mut self, fonts: &Fonts, look: Look, rect: Rect, edit: Edit) -> Reply {
        if self.disabled {
            return Reply::NONE;
        }
        let before = self.state();
        apply(&mut self.edit, edit, self.read_only);
        self.shown_at = self.now;
        self.finish(fonts, look, rect, before, true)
    }
}

/// 字への操作を当てる
pub(crate) fn apply(editor: &mut Editor, edit: Edit, read_only: bool) {
    match edit {
        Edit::SelectAll => editor.select_all(),
        Edit::Copy | Edit::Paste => {}
        _ if read_only => {}
        Edit::Cut => _ = editor.insert("", false),
        Edit::Insert(text) => _ = editor.insert(text, false),
        Edit::Undo => _ = editor.undo(),
        Edit::Redo => _ = editor.redo(),
        Edit::Compose(text, segment) => _ = editor.compose(text, segment),
    }
}
