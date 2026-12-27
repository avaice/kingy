// コピー・貼り付けなどの編集の操作。Ctrl のキーと、アプリのメニュー（<k-webview> の edit）から使う
use alloc::vec::Vec;
use engine::{Document, NodeId, NodeKind};
use kingy::keyboard::Key;
use web::host::{self, Point};

use crate::frame::Frame;
use crate::kit;

// 編集の名前に当たる、Ctrl と押すキー
pub(crate) fn key(name: &str) -> Option<u8> {
    Some(match name {
        "undo" => b'z',
        "redo" => b'y',
        "cut" => b'x',
        "copy" => b'c',
        "paste" => b'v',
        "selectAll" => b'a',
        _ => return None,
    })
}

impl Frame {
    // アプリのメニューで選んだ編集を、フォーカスのある所にする
    pub fn command(&mut self, name: &str) {
        if let Some(frame) = self.frames_key() {
            return frame.command(name);
        }
        let Some(key) = key(name) else { return };
        // メニューを押したときに、部品のフォーカスは外れている
        self.refocus();
        self.shortcut(key, false);
        self.dirty = true;
    }

    // Ctrl と c を押したときの編集。使わなければ false
    pub(crate) fn shortcut(&mut self, c: u8, shift: bool) -> bool {
        if !matches!(c, b'a' | b'c' | b'v' | b'x' | b'y' | b'z') {
            return false;
        }
        let widget = self.kit.as_ref().is_some_and(|kit| kit.focused().is_some());
        if !widget {
            self.finish_editor();
        }
        match c {
            b'c' | b'x' => {
                let field = self.kit.as_ref().and_then(|kit| kit.selected_text());
                if !(widget && field.is_none()) {
                    let text = field.unwrap_or_else(|| self.screen.borrow().selected_text());
                    // 編集できない所の切り取りは、ページが中身を入れたときだけ書く
                    let writes = c == b'c' || if widget { self.kit.as_ref().is_some_and(|kit| kit.writable()) } else { self.editing_host().is_some() };
                    let Some(live) = self.live.as_mut() else { return false };
                    let (out, prevented) = host::copy(live.vm(), c == b'x', &text);
                    if let Some(out) = out.filter(|_| writes || prevented) {
                        kingy::write_clipboard(&out);
                    }
                    self.edited();
                    if prevented || !widget || c == b'c' {
                        return true;
                    }
                }
            }
            b'v' => {
                let png = read_png();
                let Some(live) = self.live.as_mut() else { return false };
                let done = host::paste(live.vm(), &kit::clipboard(), &png);
                self.edited();
                if done || !self.kit.as_ref().is_some_and(|kit| kit.focused().is_some()) {
                    return true;
                }
            }
            _ if widget => {}
            b'a' => {
                match self.editing_host() {
                    Some(host) => {
                        let ends = self.screen.borrow().doc().map(|doc| edges(doc, host));
                        self.select(ends);
                    }
                    None => self.select_all(),
                }
                return true;
            }
            _ => {
                let used = self.edit(if c == b'y' || shift { "historyRedo" } else { "historyUndo" }, None);
                self.edited();
                return used;
            }
        }
        self.kit_key(Key::Character(c), false, shift, true)
    }

    // ページのスクリプトが動いたあと、部品とカーソルを合わせる
    fn edited(&mut self) {
        self.follow_focus();
        self.follow_field();
        self.touch_caret(true);
        self.sync_selection();
    }

    // フォーカスのある部品にキーを渡す
    pub(crate) fn kit_key(&mut self, key: Key, numpad: bool, shift: bool, ctrl: bool) -> bool {
        self.follow_field();
        let effects = {
            let Some(kit) = self.kit.as_mut() else { return false };
            let screen = self.screen.borrow();
            let Some(doc) = screen.doc() else { return false };
            kit.key(key, numpad, shift, ctrl, doc)
        };
        self.apply(effects);
        self.answer();
        self.tell_focus();
        true
    }
}

// node の中の、最初と最後の位置。端が字なら字の中
fn edges(doc: &Document, node: NodeId) -> (Point, Point) {
    let (mut start, mut end) = (node, node);
    while let Some(child) = doc.children(start).next() {
        start = child;
    }
    while let Some(child) = doc.children(end).last() {
        end = child;
    }
    let text = |node: NodeId| doc.kind(node) == NodeKind::Text;
    let from = if text(start) { start } else { node };
    let to = if text(end) { (end, doc.text(end).encode_utf16().count() as u32) } else { (node, doc.children(node).count() as u32) };
    ((from, 0), to)
}

// クリップボードの画像（PNG。なければ空）
fn read_png() -> Vec<u8> {
    let size = kingy::read_clipboard_as(kingy::ClipFormat::Png, &mut []).unwrap_or(0);
    let mut buf = alloc::vec![0; size];
    let size = kingy::read_clipboard_as(kingy::ClipFormat::Png, &mut buf).unwrap_or(0);
    buf.truncate(size);
    buf
}
