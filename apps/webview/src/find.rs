// ページ内検索
use alloc::format;
use alloc::string::String;
use alloc::rc::Rc;
use alloc::vec::Vec;
use engine::NodeId;
use layout::Rect;
use web::host::Point;

use crate::api::Find;
use crate::frame::Frame;

#[derive(Clone, PartialEq)]
struct Found {
    path: Rc<[NodeId]>, // 外から順に、入っている iframe
    range: (Point, Point),
}

#[derive(Default)]
pub struct Finder {
    query: String,
    found: Vec<Found>,
    at: usize, // found の中の、今出している所
}

impl Frame {
    // text を探して、見つけた所を出す。空なら終える
    pub fn find(&mut self, to: Find, text: &str) {
        let now = self.finder.found.get(self.finder.at).cloned();
        let same = self.finder.query == text;
        let mut found = Vec::new();
        if !text.is_empty() {
            self.collect(text, &mut Vec::new(), &mut found);
        }
        let count = found.len();
        // 前に出していた所。文書が変わって見つからなければ、見えている所から
        let last = now.and_then(|now| found.iter().position(|f| f.path == now.path && f.range.0 == now.range.0));
        let at = match (last, to) {
            (Some(at), Find::Next) if same => (at + 1) % count,
            (Some(at), Find::Previous) if same => (at + count - 1) % count,
            (Some(at), _) => at,
            (None, _) => {
                let top = self.scroll as i32;
                let mut screen = self.screen.borrow_mut();
                let own = found.partition_point(|f| f.path.is_empty());
                found[..own].partition_point(|f| screen.place_of(f.range).is_none_or(|r| r.y < top)) % count.max(1)
            }
        };
        let shown = found.get(at).cloned();
        self.finder = Finder { query: text.into(), found, at };
        self.show_found(shown.as_ref().map(|f| (&*f.path, f.range)));
    }

    // 文書と、その中の iframe から探す。path は外から順に、ここまでの iframe
    fn collect(&mut self, text: &str, path: &mut Vec<NodeId>, out: &mut Vec<Found>) {
        let here: Rc<[NodeId]> = path.as_slice().into();
        out.extend(self.screen.borrow_mut().find(text).into_iter().map(|range| Found { path: here.clone(), range }));
        for (node, _) in self.frames_shown() {
            if let Some(frame) = self.frames.frame(node) {
                path.push(node);
                frame.collect(text, path, out);
                path.pop();
            }
        }
    }

    // 見つけた所に色を付けて、見える所へ出す。出した場所（この文書の画素）を返す
    fn show_found(&mut self, found: Option<(&[NodeId], (Point, Point))>) -> Option<Rect> {
        self.dirty = true;
        let own = found.filter(|(path, _)| path.is_empty()).map(|(_, range)| range);
        self.screen.borrow_mut().set_found(own);
        let mut shown = None;
        for (node, place) in self.frames_shown() {
            let inside = found.and_then(|(path, range)| path.split_first().filter(|(first, _)| **first == node).map(|(_, rest)| (rest, range)));
            if let Some(frame) = self.frames.frame(node)
                && let Some(r) = frame.show_found(inside)
            {
                shown = Some((node, Rect { x: r.x - frame.scroll_x + place[0], y: r.y - frame.scroll as i32 + place[1], ..r }));
            }
        }
        if let Some(range) = own {
            shown = self.screen.borrow_mut().place_of(range).map(|r| (range.0.0, r));
        }
        let (node, rect) = shown?;
        self.reveal(node, rect, true);
        match own {
            // 中の箱がスクロールして、場所が変わっている
            Some(range) => self.screen.borrow_mut().place_of(range),
            None => Some(rect),
        }
    }

    // 「何番目/いくつ」。探していなければ空
    pub fn found(&self) -> String {
        let Finder { query, found, at } = &self.finder;
        if query.is_empty() { String::new() } else { format!("{}/{}", if found.is_empty() { 0 } else { at + 1 }, found.len()) }
    }
}
