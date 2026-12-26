// なめらかなスクロール（ホイール、キー、JS の behavior: 'smooth'）
use engine::NodeId;

use crate::frame::Frame;
use crate::kit::Kit;
use crate::live;
use crate::pulse::{self, Ground};

pub(crate) const USER_MS: f64 = 120.0;   // ホイールとキー
const SMOOTH_MS: f64 = 350.0; // behavior: 'smooth'

pub struct Glide {
    node: Option<NodeId>, // 中を動かす要素（None はページ）
    from: (i32, i32),
    to: (i32, i32),
    at: (i32, i32), // 最後に動かした位置
    start: f64,
    ms: f64,
}

impl Frame {
    // スクリプトを動かす前に、ページの様子を pulse に貸す（reclaim まで）。動かせないページなら、貸さない
    pub(crate) fn lend(&mut self) {
        if !pulse::running() || self.frames.outside.is_some() {
            return;
        }
        self.reclaim();
        let kit = self.kit.as_ref();
        let still = !self.own_scrollbar || self.lidded || self.live.is_none() || kit.is_none_or(Kit::popped) || self.asking() || self.holding();
        let screen = self.screen.borrow();
        if still || screen.visible_media().is_some() {
            return;
        }
        let locked = screen.locked();
        drop(screen);
        let (left, right) = self.scroll_sides();
        let [x, y, w, h] = self.rect;
        let glide = self.glides.iter().find(|glide| glide.node.is_none() && glide.at == self.at());
        pulse::lend(Ground {
            screen: self.screen.clone(),
            page: self.live.as_mut().map_or(core::ptr::null_mut(), live::Live::page_ptr),
            area: self.content(),
            scale: self.scale,
            at: self.at(),
            fine: self.fine,
            min: (left, 0),
            max: (right, self.max_scroll() as i32),
            locked,
            glide: glide.map(|glide| pulse::Gliding { from: glide.from, to: glide.to, start: glide.start, ms: glide.ms }),
            over: kit.into_iter().flat_map(Kit::painted).map(|rect| [rect.x, rect.y, rect.w, rect.h]).collect(),
            bar: Some([x + w - self.bar_width(), y, self.bar_width(), h]),
        });
    }

    // 貸したものを返してもらう
    pub(crate) fn reclaim(&mut self) {
        // 貸したのは、いちばん外の文書
        if self.frames.outside.is_none() && pulse::reclaim() {
            // スクロールバーも、上に重ねた部品も描き直す
            self.drawn_scroll = (i32::MIN, i32::MIN);
            self.ahead = true;
        }
    }

    // 画面に出ている位置へ、ページの位置を合わせる。なめらかなスクロールは、そこから続ける。
    // 返すのは、まだ動かしていない分
    pub(crate) fn catch_up(&mut self) -> Option<(i32, i32)> {
        let (dx, dy) = pulse::take_lead()?;
        let at = self.at();
        let Some(i) = self.glides.iter().position(|glide| glide.node.is_none() && glide.at == at) else { return Some((dx, dy)) };
        let lead = (at.0.saturating_add(dx), at.1.saturating_add(dy));
        let Glide { from, to, start, ms, .. } = self.glides[i];
        let glide = pulse::Gliding { from, to, start, ms }.lead(lead, live::now_ms());
        let (x, y) = pulse::further(lead, at, to);
        self.scroll_across(x);
        self.scroll_to(y.max(0) as u32);
        let now = self.at();
        self.glides[i] = Glide { node: None, from: glide.from, to, at: now, start: glide.start, ms: glide.ms };
        Some((lead.0 - now.0, lead.1 - now.1))
    }

    // ボタンを渡す前に、ページを、最後に描いた位置に合わせる。渡したスクロールの届き方が先に描いたときと違っても、見えている所に届く
    pub(crate) fn face_pointer(&mut self) {
        self.catch_up();
        let at = self.at();
        if let Some((x, y)) = pulse::take_seen().filter(|&seen| seen != at) {
            self.scroll_across(x);
            self.scroll_to(y.max(0) as u32);
            let now = self.at();
            if let Some(glide) = self.glides.iter_mut().find(|glide| glide.node.is_none() && glide.at == at) {
                (glide.from, glide.at, glide.start) = (now, now, live::now_ms());
            }
        }
        self.settle_scroll();
    }

    // 今の位置と、動ける範囲（画素）
    fn scroll_range(&self, node: Option<NodeId>) -> Option<[(i32, i32); 3]> {
        match node {
            None => {
                let (left, right) = self.scroll_sides();
                Some([(self.scroll_x, self.scroll as i32), (left, 0), (right, self.max_scroll() as i32)])
            }
            Some(node) => self.screen.borrow().scroller(node).map(|s| [s.at, s.min, s.max]),
        }
    }

    fn glide_to(&mut self, node: Option<NodeId>, to: (i32, i32), ms: f64) {
        let Some([at, min, max]) = self.scroll_range(node) else { return };
        let to = (to.0.clamp(min.0, max.0), to.1.clamp(min.1, max.1));
        self.glides.retain(|glide| glide.node != node);
        if to != at {
            self.glides.push(Glide { node, from: at, to, at, start: live::now_ms(), ms });
        }
    }

    // 利用者が by（画素）だけ動かした。続けて動かしていれば、行き先に足す。行き先が変われば true
    pub(crate) fn glide_by(&mut self, node: Option<NodeId>, by: (i32, i32)) -> bool {
        let Some([at, min, max]) = self.scroll_range(node) else { return false };
        let last = self.glides.iter().find(|glide| glide.node == node && glide.at == at).map_or(at, |glide| glide.to);
        let to = (last.0.saturating_add(by.0).clamp(min.0, max.0), last.1.saturating_add(by.1).clamp(min.1, max.1));
        if to != last {
            self.glide_to(node, to, USER_MS);
        }
        to != last
    }

    // target から外へ、中でスクロールできるいちばん近い要素を動かす
    pub(crate) fn glide_from(&mut self, target: NodeId, by: (i32, i32)) -> bool {
        let node = self.screen.borrow().scroller_from(target, by.0, by.1);
        node.is_some_and(|node| {
            self.glide_by(Some(node), by);
            true
        })
    }

    // 今の時刻の位置へ動かす。ほかで動かされていたら、やめる
    pub(crate) fn glide_tick(&mut self) {
        let asked = self.live.as_mut().map(live::Live::take_smooth).unwrap_or_default();
        for (node, x, y) in asked {
            self.glide_to(node, (x, y), SMOOTH_MS);
        }
        let now = live::now_ms();
        for mut glide in core::mem::take(&mut self.glides) {
            let Some([at, ..]) = self.scroll_range(glide.node) else { continue };
            if at != glide.at {
                continue;
            }
            let t = ((now - glide.start) / glide.ms).clamp(0.0, 1.0);
            let rest = (1.0 - t) * (1.0 - t) * (1.0 - t);
            let step = |from: i32, to: i32| to - (f64::from(to - from) * rest) as i32;
            let to = (step(glide.from.0, glide.to.0), step(glide.from.1, glide.to.1));
            match glide.node {
                None => {
                    self.scroll_across(to.0);
                    self.scroll_to(to.1 as u32);
                }
                Some(node) => {
                    if let Some(live) = self.live.as_mut() {
                        live.scroll_node(node, to.0, to.1);
                    }
                }
            }
            if let Some([at, ..]) = self.scroll_range(glide.node).filter(|[at, ..]| t < 1.0 && *at != glide.to) {
                glide.at = at;
                self.glides.push(glide);
            }
        }
        let nodes = self.glides.iter().map(|glide| glide.node).collect();
        if let Some(live) = self.live.as_mut() {
            live.set_gliding(nodes);
        }
    }
}
