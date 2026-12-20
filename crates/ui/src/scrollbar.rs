use font::Fonts;

use crate::{Canvas, Event, Look, Message, Mouse, Point, Rect, Reply, Size, Way, Widget, skin};

const DELAY: u32 = 400; // 押しっぱなしで繰り返し始めるまで（ミリ秒）
const REPEAT: u32 = 50; // 繰り返す間隔

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Part {
    #[default]
    None,
    Up,
    Down,
    Thumb,
    Before, // 溝の、つまみより上
    After,
}

/// 縦のスクロールバー。total・page・top は同じ単位（行でも画素でもよい）
#[derive(Clone, Default)]
pub struct Scrollbar {
    pub total: i32, // 全体の長さ
    pub page: i32,  // 見えている長さ
    top: i32,
    hover: Part,
    held: Part,
    pointer: Point,
    grab: (i32, i32), // つまみをつかんだときの、ポインターの縦位置と top
    now: u32,
    next: u32, // 次に繰り返す時刻
}

impl Scrollbar {
    pub fn new() -> Scrollbar {
        Scrollbar::default()
    }

    pub fn top(&self) -> i32 {
        self.top.clamp(0, self.max())
    }

    fn max(&self) -> i32 {
        (self.total - self.page).max(0)
    }

    /// 先頭を top にする。変わったら true
    pub fn scroll_to(&mut self, top: i32) -> bool {
        let top = top.clamp(0, self.max());
        core::mem::replace(&mut self.top, top) != top
    }

    fn up(look: Look, rect: Rect) -> Rect {
        Rect { h: look.px(16).min(rect.h / 2), ..rect }
    }

    fn down(look: Look, rect: Rect) -> Rect {
        let h = look.px(16).min(rect.h / 2);
        Rect { y: rect.bottom() - h, h, ..rect }
    }

    // 矢印の間
    fn track(look: Look, rect: Rect) -> Rect {
        let up = Self::up(look, rect);
        Rect { y: up.bottom(), h: rect.h - 2 * up.h, ..rect }
    }

    // つまみ。動かす余地がなければ None
    fn thumb(&self, look: Look, rect: Rect) -> Option<Rect> {
        let (max, track) = (self.max(), Self::track(look, rect));
        if max == 0 || track.h < look.px(16) {
            return None;
        }
        let h = ((track.h as i64 * self.page as i64 / self.total as i64) as i32).clamp(look.px(16), track.h);
        let y = ((track.h - h) as i64 * self.top() as i64 + max as i64 / 2) / max as i64;
        Some(Rect { y: track.y + y as i32, h, ..rect })
    }

    fn part(&self, look: Look, rect: Rect, at: Point) -> Part {
        let Some(thumb) = self.thumb(look, rect).filter(|_| rect.contains(at)) else { return Part::None };
        if Self::up(look, rect).contains(at) {
            Part::Up
        } else if Self::down(look, rect).contains(at) {
            Part::Down
        } else if at.y < thumb.y {
            Part::Before
        } else if at.y >= thumb.bottom() {
            Part::After
        } else {
            Part::Thumb
        }
    }

    // 押している所に応じて1回動かす
    fn step(&mut self, look: Look, rect: Rect) -> bool {
        let page = (self.page - 1).max(1);
        let Some(thumb) = self.thumb(look, rect) else { return false };
        match self.held {
            Part::Up if self.hover == Part::Up => self.scroll_to(self.top() - 1),
            Part::Down if self.hover == Part::Down => self.scroll_to(self.top() + 1),
            // 溝は、つまみが押した位置に来るまで1ページずつ
            Part::Before if self.pointer.y < thumb.y => self.scroll_to(self.top() - page),
            Part::After if self.pointer.y >= thumb.bottom() => self.scroll_to(self.top() + page),
            _ => false,
        }
    }

    fn piece(&self, canvas: &mut Canvas, rect: Rect, part: Part) {
        let pressed = self.held == part && (part == Part::Thumb || self.hover == part);
        let hot = self.hover == part && (self.held == Part::None || self.held == part);
        let line = if hot { canvas.accent } else { skin::LINE };
        let (face, top) = if pressed {
            (skin::BUTTON_DOWN, skin::BUTTON_DOWN_TOP)
        } else if hot {
            (canvas.selection(), skin::BUTTON_TOP)
        } else {
            (skin::BUTTON, skin::BUTTON_TOP)
        };
        canvas.frame(rect, 0, canvas.look.line(), line, face, top);
        let ink = if self.max() == 0 { skin::ARROW_OFF } else { skin::ARROW };
        let shift = Rect { y: rect.y + pressed as i32 * canvas.look.line(), ..rect };
        match part {
            Part::Up => canvas.arrow(shift, Way::Up, ink),
            Part::Down => canvas.arrow(shift, Way::Down, ink),
            _ => {}
        }
    }
}

impl Widget for Scrollbar {
    fn size(&self, _fonts: &Fonts, look: Look) -> Size {
        Size { w: look.px(16), h: look.px(120) }
    }

    fn paint(&self, canvas: &mut Canvas, rect: Rect) {
        let look = canvas.look;
        canvas.fill(rect, skin::TRACK);
        self.piece(canvas, Self::up(look, rect), Part::Up);
        self.piece(canvas, Self::down(look, rect), Part::Down);
        if let Some(thumb) = self.thumb(look, rect) {
            self.piece(canvas, thumb, Part::Thumb);
        }
    }

    fn event(&mut self, _fonts: &Fonts, look: Look, rect: Rect, event: Event) -> Reply {
        let before = (self.hover, self.held);
        let changed = match event {
            Event::Move(at) => {
                self.pointer = at;
                self.hover = self.part(look, rect, at);
                match self.thumb(look, rect) {
                    Some(thumb) if self.held == Part::Thumb => {
                        let (travel, max) = ((Self::track(look, rect).h - thumb.h).max(1) as i64, self.max() as i64);
                        let moved = (at.y - self.grab.0) as i64 * max;
                        self.scroll_to(self.grab.1 + ((moved + travel / 2).div_euclid(travel)) as i32)
                    }
                    _ => false,
                }
            }
            Event::Leave => {
                self.hover = Part::None;
                false
            }
            Event::Down(at, Mouse::Left, _) => {
                self.pointer = at;
                self.held = self.part(look, rect, at);
                self.hover = self.held;
                self.grab = (at.y, self.top());
                self.next = self.now.wrapping_add(DELAY);
                self.step(look, rect)
            }
            Event::Up(at, Mouse::Left) => {
                self.held = Part::None;
                self.hover = self.part(look, rect, at);
                false
            }
            Event::Wheel(_, notches) => self.scroll_to(self.top() + 3 * notches),
            Event::Tick(now) => {
                self.now = now;
                // 時刻が一周しても止まらないように、差で比べる
                if self.held != Part::None && now.wrapping_sub(self.next) < u32::MAX / 2 {
                    self.next = now.wrapping_add(REPEAT);
                    self.step(look, rect)
                } else {
                    false
                }
            }
            _ => return Reply::NONE,
        };
        if changed { Reply::message(Message::Change) } else { Reply::redraw_if(before != (self.hover, self.held)) }
    }

    fn disabled(&self) -> bool {
        false
    }

    fn focusable(&self) -> bool {
        false
    }
}
