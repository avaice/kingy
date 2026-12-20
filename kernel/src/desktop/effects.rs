use super::*;
use graphics::glass::Snapshot;

pub(super) fn quality() -> u8 {
    let flags = layout().effects;
    if flags & 128 == 0 {
        return 1;
    }
    match flags & 3 {
        0 => {
            if cfg!(target_arch = "x86") {
                2
            } else {
                3
            }
        }
        preset => preset,
    }
}
pub(super) fn motion() -> bool {
    quality() > 1 && layout().effects & 8 != 0 && !system_ui::booting() && !process::confirming()
}
pub(super) fn now() -> u64 {
    crate::entropy::rdtsc() / (timer::tsc_hz() / 1000).max(1)
}
pub(super) fn expand(area: Rect, n: usize) -> Rect {
    let x = area.x.saturating_sub(n);
    let y = area.y.saturating_sub(n);
    Rect::new(x, y, area.right() + n - x, area.bottom() + n - y)
}
pub(super) fn extent() -> usize {
    if layout().effects & 4 != 0 {
        graphics::px(if quality() == 1 { 4 } else { 14 })
    } else {
        0
    }
}
// Squared falloff cached for each distance, never scan the opaque interior.
const fn falloff() -> [u32; 65] {
    let mut table = [0; 65];
    let mut i = 0;
    while i < 64 {
        table[i] = ((64 - i) * (64 - i) * 112 / 4096) as u32;
        i += 1
    }
    table
}
const SHADOW: [u32; 65] = falloff();
pub(super) fn shadow(area: Rect, front: bool) {
    let n = extent();
    if n == 0 {
        return;
    }
    let whole = expand(area, n);
    for strip in around(whole, area) {
        if strip.w == 0 || strip.h == 0 {
            continue;
        }
        graphics::blend(strip, strip, |x, y| {
            let x = x + strip.x;
            let y = y + strip.y;
            let dx = area.x.saturating_sub(x) + (x + 1).saturating_sub(area.right());
            let dy = (area.y.saturating_sub(y) * 2) + (y + 1).saturating_sub(area.bottom());
            let d = dx.max(dy) + dx.min(dy) / 2;
            let alpha = SHADOW[(d * 64 / n).min(64)];
            (if front { alpha } else { alpha / 2 }) << 24
        })
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Action {
    Open,
    Close,
    Minimize,
    Restore,
}
struct Animation {
    image: Snapshot,
    normal: Rect,
    small: Rect,
    last: Rect,
    start: Option<u64>,
    frames: u64,
    last_tick: u64,
    action: Action,
    task: usize,
}
static mut ANIMATION: Option<Animation> = None;
pub(super) fn cancel() {
    unsafe { *(&raw mut ANIMATION) = None }
}
pub(super) fn active() -> bool {
    unsafe { (&*(&raw const ANIMATION)).is_some() }
}
pub(super) fn skip() -> Option<usize> {
    unsafe { (&*(&raw const ANIMATION)).as_ref() }
        .filter(|a| matches!(a.action, Action::Open | Action::Restore))
        .map(|a| a.task)
}
pub(super) fn begin(task: usize, win: Window, action: Action) -> bool {
    if !motion()
        || win.bare()
        || !win.shown()
        || win.frame.is_none()
        || process::foreground() != task
    {
        return false;
    }
    let Some(area) = graphics::unshift(win.bounds().pixels()) else {
        return false;
    };
    cancel();
    let Some(image) = Snapshot::capture(area) else {
        return false;
    };
    let small = if quality() == 2 {
        area
    } else if matches!(action, Action::Minimize | Action::Restore) {
        let (left, span) = win.target;
        let w = span.clamp(22, 176).min(graphics::width());
        let x = if span == 0 {
            (graphics::width() - w) / 2
        } else {
            left.min(graphics::width() - w)
        };
        Rect::new(x, graphics::height().saturating_sub(25), w, 22).pixels()
    } else {
        let pct = if action == Action::Open { 4 } else { 3 };
        let (dx, dy) = (area.w * pct / 200, area.h * pct / 200);
        Rect::new(
            area.x + dx,
            area.y + dy + graphics::px(5),
            area.w - 2 * dx,
            area.h - 2 * dy,
        )
    };
    unsafe {
        ANIMATION = Some(Animation {
            image,
            normal: area,
            small,
            last: area,
            start: None,
            frames: 0,
            last_tick: 0,
            action,
            task,
        })
    }
    true
}
// true while the composed desktop is the fixed background of the animation.
pub(super) fn tick() -> bool {
    let Some(a) = (unsafe { &mut *(&raw mut ANIMATION) }).as_mut() else {
        return false;
    };
    let now = now();
    let elapsed = now.saturating_sub(*a.start.get_or_insert(now));
    let duration = match a.action {
        Action::Open => 160,
        Action::Close => 120,
        _ => 180,
    };
    if elapsed >= duration || !motion() {
        if crate::qemu::serial_enabled() {
            use crate::log::Part::{Number, Text};
            let name: &[u8] = match a.action {
                Action::Open => b"open",
                Action::Close => b"close",
                Action::Minimize => b"minimize",
                Action::Restore => b"restore",
            };
            crate::log::line(&[
                Text(b"glass "),
                Text(name),
                Text(b" frames="),
                Number(a.frames),
                Text(b" ms="),
                Number(elapsed),
                Text(b" quality="),
                Number(quality() as u64),
            ]);
        }
        cancel();
        return false;
    }
    if elapsed != 0 && now.saturating_sub(a.last_tick) < if quality() == 2 { 32 } else { 14 } {
        return true;
    }
    a.frames += 1;
    a.last_tick = now;
    let t = elapsed as usize * 256 / duration as usize;
    let k = if matches!(a.action, Action::Open | Action::Restore) {
        256 - t
    } else {
        t
    };
    let p = 256 - k * k / 256;
    let lerp = |x: usize, y: usize| (x * (256 - p) + y * p) / 256;
    let (x, y) = (a.small, a.normal);
    let dest = Rect::new(
        lerp(x.x, y.x),
        lerp(x.y, y.y),
        lerp(x.w, y.w),
        lerp(x.h, y.h),
    );
    if !a.image.render(a.last, dest, p as u32) {
        cancel();
        return false;
    }
    a.last = dest;
    true
}
