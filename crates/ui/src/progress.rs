use font::Fonts;

use crate::{Canvas, Event, Look, Rect, Reply, Size, Widget, skin};

/// 進み具合の棒
pub struct Progress {
    pub value: i32,
    pub max: i32,
}

impl Progress {
    pub fn new(value: i32, max: i32) -> Progress {
        Progress { value, max }
    }
}

impl Widget for Progress {
    fn size(&self, _fonts: &Fonts, look: Look) -> Size {
        Size { w: look.px(150), h: look.px(16) }
    }

    fn paint(&self, canvas: &mut Canvas, rect: Rect) {
        let look = canvas.look;
        let (line, radius) = (look.line(), look.px(3));
        let inner = rect.inset(line);
        let done = self.value.clamp(0, self.max.max(0)) as i64;
        let bar = (inner.w as i64 * done / self.max.max(1) as i64) as i32;
        // 棒のある側とない側に分けて枠ごと描く（棒が角の丸みに沿う）
        let split = match bar {
            0 => rect.x,
            bar if bar >= inner.w => rect.right(),
            bar => inner.x + bar,
        };
        let clip = canvas.clip(Rect { w: split - rect.x, ..rect });
        canvas.frame(
            rect,
            radius,
            line,
            skin::LINE,
            canvas.accent,
            if canvas.accent == skin::ACCENT { skin::PROGRESS_TOP } else { canvas.selection() },
        );
        canvas.set_clip(clip);
        canvas.clip(Rect { x: split, w: rect.right() - split, ..rect });
        canvas.frame(rect, radius, line, skin::LINE, skin::CONTENT, skin::FIELD_TOP);
        canvas.set_clip(clip);
    }

    fn event(&mut self, _fonts: &Fonts, _look: Look, _rect: Rect, _event: Event) -> Reply {
        Reply::NONE
    }

    fn disabled(&self) -> bool {
        false
    }

    fn focusable(&self) -> bool {
        false
    }
}
