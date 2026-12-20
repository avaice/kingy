use alloc::format;
use alloc::string::String;
use font::Fonts;
use ui::{Align, Canvas, Event, Look, Mods, Mouse, Point, Rect, Slider, Widget, skin};
use web::media::ControlState;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Play,
    Timeline,
    Mute,
}

pub struct Bar {
    pub bounds: Rect,
    play: Rect,
    timeline: Rect,
    mute: Rect,
    elapsed: Rect,
    duration: Rect,
    scale: i32,
}

impl Bar {
    pub fn new(video: Rect, scale: i32) -> Option<Self> {
        let px = |v: i32| (v * scale / 100).max(1);
        if video.w < px(48) || video.h < px(34) {
            return None;
        }
        let inset = px(14).min(video.w / 10).min(video.h / 10);
        let width = (video.w - inset * 2).min(px(760));
        let height = px(34).min(video.h - inset * 2);
        let bounds = Rect::new(video.x + (video.w - width) / 2, video.bottom() - inset - height, width, height);
        let pad = px(6);
        let button_height = height.min(px(22));
        let button_width = px(26);
        let y = bounds.y + (height - button_height) / 2;
        let play = Rect::new(bounds.x + pad, y, button_width, button_height);
        let mute_width = if width >= px(132) { button_width } else { 0 };
        let mute = Rect::new(bounds.right() - pad - mute_width, y, mute_width, button_height);
        let time_width = if width >= px(260) { px(48) } else { 0 };
        let elapsed = Rect::new(play.right() + pad, y, time_width, button_height);
        let duration = Rect::new(mute.x - pad - time_width, y, time_width, button_height);
        let start = elapsed.right() + pad;
        let track_width = duration.x - pad - start;
        let timeline = if track_width >= px(10) && button_height >= px(22) {
            Rect::new(start, y, track_width, button_height)
        } else {
            Rect::default()
        };
        Some(Self { bounds, play, timeline, mute, elapsed, duration, scale })
    }

    pub fn hit(&self, at: Point) -> Option<Part> {
        if self.play.contains(at) {
            Some(Part::Play)
        } else if self.mute.contains(at) {
            Some(Part::Mute)
        } else if self.timeline.contains(at) {
            Some(Part::Timeline)
        } else {
            None
        }
    }

    pub fn translated(mut self, dx: i32, dy: i32) -> Self {
        for r in [&mut self.bounds, &mut self.play, &mut self.timeline, &mut self.mute, &mut self.elapsed, &mut self.duration] {
            r.x += dx;
            r.y += dy;
        }
        self
    }

    pub fn fraction(&self, x: i32) -> Option<f64> {
        let center = self.timeline.x + 5 * self.scale / 100;
        let travel = (self.timeline.w - 10 * self.scale / 100).max(1);
        (self.timeline.w > 0).then(|| (f64::from(x - center) / f64::from(travel)).clamp(0.0, 1.0))
    }

    pub fn draw(&self, canvas: &mut Canvas, state: Option<ControlState>, hover: Option<Part>, pressed: Option<Part>, scrub: Option<f64>, focused: bool) {
        let px = |v: i32| (v * self.scale / 100).max(1);
        let line = if focused { skin::ACCENT } else { skin::BAR_LINE };
        canvas.frame(self.bounds, px(4), canvas.look.line(), line, skin::FACE, skin::BUTTON_TOP);

        let playable = state.is_some();
        let foreground = if playable { skin::INK } else { skin::OFF_INK };
        let button = |canvas: &mut Canvas, rect: Rect, part| {
            let hot = hover == Some(part);
            let down = playable && hot && pressed == Some(part);
            let (line, face, top) = if !playable {
                (skin::BUTTON_OFF_LINE, skin::BUTTON_OFF, skin::BUTTON_TOP)
            } else if down {
                (skin::LINE, skin::BUTTON_DOWN, skin::BUTTON_DOWN_TOP)
            } else if hot {
                (skin::ACCENT, skin::BUTTON_HOT, skin::BUTTON_TOP)
            } else {
                (skin::LINE, skin::BUTTON, skin::BUTTON_TOP)
            };
            canvas.frame(rect, px(3), canvas.look.line(), line, face, top);
            Rect { y: rect.y + i32::from(down) * canvas.look.line(), ..rect }
        };
        let play = button(canvas, self.play, Part::Play);
        let center = |r: Rect, w: i32, h: i32| Rect::new(r.x + (r.w - w) / 2, r.y + (r.h - h) / 2, w, h);
        let point = |r: Rect| Point { x: r.x, y: r.y };
        if state.is_some_and(|s| !s.paused) {
            let bars = center(play, px(9), px(12));
            for x in [bars.x, bars.right() - px(3)] {
                canvas.fill(Rect::new(x, bars.y, px(3), bars.h), foreground);
            }
        } else if state.is_some_and(|s| s.ended) {
            let origin = point(center(play, px(18), px(18)));
            canvas.stroke(origin, &[(29, 14), (26, 8), (20, 5), (12, 6), (7, 11), (5, 18), (8, 25), (14, 30), (22, 30), (28, 26)], 2, foreground);
            canvas.stroke(origin, &[(30, 5), (30, 15), (20, 14)], 2, foreground);
        } else {
            let triangle = center(play, px(9), px(12));
            for x in 0..triangle.w {
                let half = ((triangle.w - x) * triangle.h / (2 * triangle.w)).max(1);
                canvas.fill(Rect::new(triangle.x + x, triangle.y + triangle.h / 2 - half, 1, 2 * half), foreground);
            }
        }

        if self.mute.w > 0 {
            let mute = button(canvas, self.mute, Part::Mute);
            let origin = point(center(mute, px(20), px(20)));
            canvas.stroke(origin, &[(5, 16), (10, 16), (19, 9), (19, 31), (10, 24), (5, 24), (5, 16)], 2, foreground);
            if state.is_some_and(|s| s.muted) {
                canvas.stroke(origin, &[(25, 16), (34, 24)], 2, foreground);
                canvas.stroke(origin, &[(34, 16), (25, 24)], 2, foreground);
            } else {
                canvas.stroke(origin, &[(25, 15), (28, 20), (25, 25)], 2, foreground);
                canvas.stroke(origin, &[(31, 10), (35, 15), (37, 20), (35, 25), (31, 30)], 2, foreground);
            }
        }

        let duration = state.and_then(|s| s.duration);
        let time = scrub.zip(duration).map_or_else(|| state.map_or(0.0, |s| s.time), |(fraction, duration)| fraction * duration);
        if self.elapsed.w > 0 {
            canvas.text(self.elapsed, Align::Center, skin::INK, &clock(time));
            let total = duration.map_or_else(|| String::from("–:––"), clock);
            canvas.text(self.duration, Align::Center, skin::SHORTCUT, &total);
        }
        if self.timeline.w > 0 {
            const STEPS: i32 = 10_000;
            let value = duration.map_or(0, |duration| ((time / duration).clamp(0.0, 1.0) * f64::from(STEPS)) as i32);
            let mut slider = Slider::new(0, STEPS, value);
            slider.disabled = duration.is_none();
            let at = point(self.timeline);
            if scrub.is_some() {
                slider.event(canvas.fonts, canvas.look, self.timeline, Event::Down(at, Mouse::Left, Mods::default()));
                slider.set_value(value);
            } else if hover == Some(Part::Timeline) {
                slider.event(canvas.fonts, canvas.look, self.timeline, Event::Move(at));
            }
            slider.paint(canvas, self.timeline);
        }
    }
}

pub fn look(fonts: &mut Fonts, scale: i32) -> Option<Look> {
    loop {
        match Look::new(fonts, scale) {
            Ok(look) => return Some(look),
            Err(missing) => fonts.add(crate::styled::read_font(&missing.file())?).ok()?,
        }
    }
}

fn clock(seconds: f64) -> String {
    let seconds = seconds as u64;
    let (minutes, seconds) = (seconds / 60, seconds % 60);
    if minutes >= 60 {
        format!("{}:{:02}:{seconds:02}", minutes / 60, minutes % 60)
    } else {
        format!("{minutes}:{seconds:02}")
    }
}
