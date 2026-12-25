// ページ内検索
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use web::host::Point;

use crate::api::Find;
use crate::frame::Frame;

#[derive(Default)]
pub struct Finder {
    query: String,
    found: Vec<(Point, Point)>,
    at: usize, // found の中の、今出している所
}

impl Frame {
    // text を探して、見つけた所を出す。空なら終える
    pub fn find(&mut self, to: Find, text: &str) {
        let now = self.finder.found.get(self.finder.at).copied();
        let same = self.finder.query == text;
        let found = if text.is_empty() { Vec::new() } else { self.screen.borrow_mut().find(text) };
        let count = found.len();
        // 前に出していた所。文書が変わって見つからなければ、見えている所から
        let last = now.and_then(|(start, _)| found.iter().position(|f| f.0 == start));
        let at = match (last, to) {
            (Some(at), Find::Next) if same => (at + 1) % count,
            (Some(at), Find::Previous) if same => (at + count - 1) % count,
            (Some(at), _) => at,
            (None, _) => {
                let top = self.scroll as i32;
                let mut screen = self.screen.borrow_mut();
                found.partition_point(|&f| screen.place_of(f).is_none_or(|r| r.y < top)) % count.max(1)
            }
        };
        let shown = found.get(at).copied();
        self.finder = Finder { query: text.into(), found, at };
        self.screen.borrow_mut().set_found(shown);
        let place = shown.and_then(|f| self.screen.borrow_mut().place_of(f).map(|r| (f.0.0, r)));
        if let Some((node, rect)) = place {
            self.reveal(node, rect, true);
        }
        self.dirty = true;
    }

    // 「何番目/いくつ」。探していなければ空
    pub fn found(&self) -> String {
        let Finder { query, found, at } = &self.finder;
        if query.is_empty() { String::new() } else { format!("{}/{}", if found.is_empty() { 0 } else { at + 1 }, found.len()) }
    }
}
