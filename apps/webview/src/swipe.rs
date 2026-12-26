// トラックパッドの2本指で、戻る・進む
use crate::frame::Frame;
use kingy::ui::Key;
use kingy::{Scroll, ScrollPhase};
use ui::Point;

const SWIPE: i32 = 150; // 横にこれだけ（論理座標）動かしたら、戻る・進む

#[derive(Default)]
enum State {
    #[default]
    Scrolling, // スクロールに使っている
    Across(i32), // 横に動かしているが、まだ何も動いていない
    Done,        // 戻る・進むに使った。次に動かし始めるまで、何も動かさない
}

#[derive(Default)]
pub struct Swipe {
    state: State,
}

impl Swipe {
    // 次に指を動かし始めるまで、何も動かさない
    pub fn done() -> Swipe {
        Swipe { state: State::Done }
    }

    // frame をスクロールする。指を動かし始めてから何も動かず、横に十分動かしたら、戻る（左）か進む（右）のキーを返す
    pub fn scroll(&mut self, frame: &mut Frame, at: Point, scroll: Scroll, mods: (bool, bool)) -> Option<Key> {
        if scroll.phase == ScrollPhase::Start {
            self.state = State::Across(0);
        }
        if matches!(self.state, State::Done) {
            return None;
        }
        let used = frame.scroll_fine(at, (scroll.dx, scroll.dy), mods);
        let State::Across(moved) = &mut self.state else { return None };
        if used || scroll.dy != 0 || mods != (false, false) || scroll.phase == ScrollPhase::Inertia {
            self.state = State::Scrolling;
            return None;
        }
        *moved += scroll.dx;
        if moved.abs() < SWIPE {
            return None;
        }
        let key = if *moved < 0 { Key::Left } else { Key::Right };
        self.state = State::Done;
        Some(key)
    }
}
