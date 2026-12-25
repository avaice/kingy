// 編集できる要素（contenteditable）: カーソルを出し、キーと日本語入力をページの編集に渡す
use alloc::string::String;
use alloc::vec::Vec;
use engine::NodeId;
use web::host::{self, Point as DocPoint};

use crate::caret::Step;
use crate::frame::Frame;
use crate::live::{self, Live};
use kingy::ui::Key;

const BLINK_MS: f64 = 500.0; // カーソルが点いている間・消えている間

#[derive(Default)]
pub struct Editor {
    host: Option<NodeId>,
    goal: Option<i32>, // 上下に動くときの x（ページの画素）
    shown_at: f64,     // カーソルを出し始めた時刻
    lit: bool,
    stale: bool,       // カーソルの場所を調べ直す
    reveal: bool,      // カーソルを見える所へ出す
}

impl Frame {
    // フォーカスのある、編集できる要素
    pub(crate) fn editing_host(&mut self) -> Option<NodeId> {
        if self.kit.as_ref().is_some_and(|kit| kit.focused().is_some()) {
            return None;
        }
        self.host_of(self.focused()?)
    }

    pub(crate) fn host_of(&mut self, node: NodeId) -> Option<NodeId> {
        host::editing_host(self.live.as_mut()?.vm(), node)
    }

    // カーソルのある所（選択の、動くほうの端）と、選んだ範囲がないか
    fn caret_point(&mut self) -> Option<(DocPoint, bool)> {
        let (start, end, backward) = self.live.as_mut()?.selection()?;
        Some((if backward { start } else { end }, start == end))
    }

    // カーソルを付け直す（編集や移動のあと）
    pub(crate) fn touch_caret(&mut self, reveal: bool) {
        self.editor.shown_at = live::now_ms();
        self.editor.stale = true;
        self.editor.reveal |= reveal;
        self.dirty = true;
    }

    // フォーカスと選択に、カーソルの表示を合わせる
    pub(crate) fn sync_editor(&mut self, moved: bool) {
        let host = self.editing_host();
        if host != self.editor.host {
            self.finish_editor();
            self.editor = Editor { host, ..Editor::default() };
            // 選択がまだ中になければ、先頭に置く
            if let (Some(_), Some(live)) = (host, self.live.as_mut()) {
                host::compose(live.vm(), "");
            }
            self.touch_caret(false);
        }
        let Some(host) = host else {
            if self.editor.stale {
                self.editor.stale = false;
                self.kit.iter_mut().for_each(|kit| kit.mark(false, Vec::new(), None));
            }
            return;
        };
        let lit = ((live::now_ms() - self.editor.shown_at) / BLINK_MS) as i64 % 2 == 0;
        if !(moved || self.editor.stale || lit != self.editor.lit) {
            return;
        }
        self.dirty = true;
        (self.editor.stale, self.editor.lit) = (false, lit);
        if core::mem::take(&mut self.editor.reveal) {
            self.reveal_caret(host);
        }
        let Some((point, collapsed)) = self.caret_point() else { return };
        let composition = self.live.as_mut().and_then(|live| host::composition(live.vm()));
        let segment = self.kit.as_ref().and_then(|kit| kit.segment());
        let (dx, dy) = (self.rect[0], self.rect[1] - self.scroll as i32);
        let mut marks = Vec::new();
        let mut anchor = None;
        {
            let mut screen = self.screen.borrow_mut();
            let color = screen.text_color(point.0);
            let view = screen.visible(host);
            let one = (self.scale as i32 / 100).max(1);
            let mut add = |[x, y, w, h]: [i32; 4]| {
                let (x0, y0) = (x.max(view[0]), y.max(view[1]));
                let (x1, y1) = ((x + w).min(view[0] + view[2] + one), (y + h).min(view[1] + view[3]));
                if x1 > x0 && y1 > y0 {
                    marks.push(([x0 + dx, y0 + dy, x1 - x0, y1 - y0], color));
                }
            };
            if let Some((node, from, to)) = composition {
                for r in screen.editor_span(host, node, from, to) {
                    add([r.x, r.y + r.h - one, r.w, one]);
                }
                if let Some((a, b)) = segment {
                    for r in screen.editor_span(host, node, from + a, from + b) {
                        add([r.x, r.y + r.h - 2 * one, r.w, 2 * one]);
                    }
                }
                anchor = screen.editor_caret(host, (node, from + segment.map_or(0, |s| s.0))).map(|r| [r.x + dx, r.y + dy, 1, r.h]);
            }
            if collapsed && lit && let Some(r) = screen.editor_caret(host, point) {
                add([r.x, r.y, one, r.h]);
            }
        }
        self.kit.iter_mut().for_each(|kit| kit.mark(true, core::mem::take(&mut marks), anchor));
    }

    // カーソルが隠れていたら、入っている箱とページをスクロールして出す
    fn reveal_caret(&mut self, host: NodeId) {
        let Some((point, _)) = self.caret_point() else { return };
        let Some(mut caret) = self.screen.borrow_mut().editor_caret(host, point) else { return };
        let mut at = Some(point.0);
        while let Some(node) = at {
            let (next, found) = {
                let screen = self.screen.borrow();
                (screen.doc().and_then(|doc| doc.flat_parent(node)), screen.scroller(node).zip(screen.rect(node)))
            };
            if let Some((s, r)) = found {
                let (left, top) = (r.x + s.border.0, r.y + s.border.1);
                let by = |from: i32, to: i32, low: i32, size: i32| if from < low { from - low } else { (to - low - size).max(0) };
                let x = (s.at.0 + by(caret.x, caret.x + caret.w, left, s.view.0)).clamp(s.min.0, s.max.0);
                let y = (s.at.1 + by(caret.y, caret.y + caret.h, top, s.view.1)).clamp(s.min.1, s.max.1);
                if (x, y) != s.at {
                    self.live.iter_mut().for_each(|live| live.scroll_node(node, x, y));
                    caret.x -= x - s.at.0;
                    caret.y -= y - s.at.1;
                }
            }
            at = next;
        }
        let (top, height) = (self.scroll as i32, self.rect[3]);
        if caret.y < top {
            self.scroll_to(caret.y.max(0) as u32);
        } else if caret.y + caret.h > top + height {
            self.scroll_to((caret.y + caret.h - height) as u32);
        }
    }

    // 変換中の文字列を、そのまま確定する
    pub(crate) fn finish_editor(&mut self) {
        if self.editor.host.is_none() {
            return;
        }
        let Some(text) = self.kit.as_mut().and_then(|kit| kit.take_composed()) else { return };
        if let Some(live) = self.live.as_mut() {
            host::commit(live.vm(), &text);
        }
        self.touch_caret(false);
    }

    // 編集できる要素で打ったキー。使ったら true
    pub(crate) fn editor_key(&mut self, host: NodeId, key: Key, (shift, ctrl, alt): (bool, bool, bool), numpad: bool) -> bool {
        if alt {
            return false;
        }
        if !ctrl && self.editor_ime(key, numpad) {
            self.touch_caret(true);
            return true;
        }
        self.finish_editor();
        let back = matches!(key, Key::Left | Key::ShiftLeft | Key::Backspace);
        let shift = shift || matches!(key, Key::ShiftLeft | Key::ShiftRight);
        let goal = self.editor.goal.take();
        let used = match key {
            Key::Character(c) if ctrl => match c.to_ascii_lowercase() {
                b'a' => {
                    let count = self.screen.borrow().doc().map_or(0, |doc| doc.children(host).count() as u32);
                    self.select(Some(((host, 0), (host, count))));
                    true
                }
                b'c' => self.copy(),
                b'x' => self.copy() && self.edit("deleteByCut", None),
                b'v' => {
                    let text = crate::kit::clipboard();
                    self.edit("insertFromPaste", Some(&text))
                }
                b'z' => self.edit(if shift { "historyRedo" } else { "historyUndo" }, None),
                b'y' => self.edit("historyRedo", None),
                _ => return false,
            },
            Key::Character(c) => self.edit("insertText", Some((c as char).encode_utf8(&mut [0; 4]))),
            Key::Enter if !ctrl => self.edit(if shift { "insertLineBreak" } else { "insertParagraph" }, None),
            Key::Backspace | Key::Delete => self.edit(
                match (back, ctrl) {
                    (true, false) => "deleteContentBackward",
                    (true, true) => "deleteWordBackward",
                    (false, false) => "deleteContentForward",
                    (false, true) => "deleteWordForward",
                },
                None,
            ),
            Key::Left | Key::Right | Key::ShiftLeft | Key::ShiftRight => {
                self.live.iter_mut().for_each(|live| _ = host::move_caret(live.vm(), back, ctrl, shift));
                true
            }
            Key::Up | Key::Down | Key::PageUp | Key::PageDown | Key::Home | Key::End => {
                let page = self.rect[3] * 9 / 10;
                let step = match key {
                    Key::Up => Step::Up(0),
                    Key::Down => Step::Down(0),
                    Key::PageUp => Step::Up(page),
                    Key::PageDown => Step::Down(page),
                    Key::Home => Step::Home,
                    _ => Step::End,
                };
                self.move_row(host, step, goal, ctrl, shift);
                true
            }
            _ => return false,
        };
        self.touch_caret(true);
        self.sync_selection();
        used
    }

    fn edit(&mut self, kind: &str, data: Option<&str>) -> bool {
        self.live.as_mut().is_some_and(|live| host::edit(live.vm(), kind, data))
    }

    // 行をまたぐ移動と、行（Ctrl なら全体）の端への移動
    fn move_row(&mut self, host: NodeId, step: Step, goal: Option<i32>, all: bool, extend: bool) {
        let Some((start, end, backward)) = self.live.as_mut().and_then(Live::selection) else { return };
        let (anchor, focus) = if backward { (end, start) } else { (start, end) };
        let edge = matches!(step, Step::Home | Step::End);
        let to = {
            let mut screen = self.screen.borrow_mut();
            let Some(caret) = screen.editor_caret(host, focus) else { return };
            let x = goal.unwrap_or(caret.x);
            if !edge {
                self.editor.goal = Some(x);
            }
            let step = match step {
                Step::Home if all => Step::Up(i32::MAX / 4),
                Step::End if all => Step::Down(i32::MAX / 4),
                step => step,
            };
            let x = match step {
                _ if !edge => x,
                Step::Up(_) => i32::MIN / 4,
                _ => i32::MAX / 4,
            };
            screen.editor_step(host, focus, step, x)
        };
        if let Some(to) = to {
            self.select(Some((if extend { anchor } else { to }, to)));
        }
    }

    // 日本語入力が使うキーなら、変換中の文字列と確定した文字列をページに渡して true
    fn editor_ime(&mut self, key: Key, numpad: bool) -> bool {
        let (Some(live), Some(kit)) = (self.live.as_mut(), self.kit.as_mut()) else { return false };
        let before = host::text_before(live.vm());
        let Some(committed) = kit.ime_feed(key, numpad, &before) else { return false };
        let shown = String::from(kit.composed());
        let vm = live.vm();
        if !committed.is_empty() && !host::commit(vm, &committed) {
            host::edit(vm, "insertText", Some(&committed));
        }
        host::compose(vm, &shown);
        true
    }
}
