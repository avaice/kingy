use crate::{graphics, timer};

struct Dot {
    x: i8,
    y: i8,
    red: bool,
    radius: u8,
    angle: u8,
    phase: u8,
}

include!(concat!(env!("OUT_DIR"), "/ripple.rs"));

const GATHER: u64 = 600;
const HOLD: u64 = 100;
const BATCH: usize = 32;

struct Animation {
    previous: [(u16, u16, u8); COUNT],
    next: usize,
    frame: u64,
    start: Option<u64>,
    settled: bool,
    painted: Option<u64>,
}

// タイマー割り込みと、割り込みを止めたホームタスクだけが触る。
static mut ANIMATION: Animation = Animation {
    previous: [(0, 0, 0); COUNT],
    next: 0,
    frame: 0,
    start: None,
    settled: false,
    painted: None,
};

pub(super) fn ready() -> bool {
    let now = timer::ticks();
    let a = unsafe { &mut *(&raw mut ANIMATION) };
    a.start.get_or_insert(now);
    a.painted.is_some_and(|done| now - done >= HOLD)
}

fn sin(angle: i32) -> i32 {
    SIN[(angle & 255) as usize] as i32
}

pub(super) fn tick(now: u64) {
    let a = unsafe { &mut *(&raw mut ANIMATION) };
    // 約24fps。遅れたフレームを追いかけず、1回の割り込みでは最大32点だけ動かす。
    if a.next == 0 {
        if a.frame != 0 && (now - a.frame < 42 || a.painted.is_some()) {
            return;
        }
        a.frame = now;
    }
    let t = a.frame as i32;
    let elapsed = a.start.map_or(0, |start| a.frame.saturating_sub(start));
    let progress = (elapsed.min(GATHER) * 256 / GATHER) as i32;
    // 0〜256 の固定小数点。収束の始めと終わりを滑らかにする。
    let finish = progress * progress * (768 - 2 * progress) >> 16;
    let focus = sin(t / 15) / 2;
    let (w, h) = (graphics::pixel_width(), graphics::pixel_height());
    let scale = (w / 340).min(h / 290).clamp(1, 3) as i32;
    // VRAM が遅い機種では約 1/8 ms を目安に残りを次回に回す。
    let budget = timer::tsc_hz() >> 13;
    let before = crate::entropy::rdtsc();
    let end = (a.next + BATCH).min(COUNT);
    graphics::on_screen(|| {
        for i in a.next..end {
            let d = &DOTS[i];
            let angle = d.angle as i32 + t / 68;
            let wave = sin(d.phase as i32 - (t * 163 >> 10));
            let x = d.radius as i32 * sin(angle + 64) >> 7;
            let y = (d.radius as i32 * sin(angle) + 24 * wave) >> 8;
            // 焦点が左右に移り、輪郭の一部分だけが現れてはほどける。
            let distance = (d.x as i32 - focus).abs();
            let pull = (42 + (180 - distance * 3).max(0)) * t.min(950) / 950;
            let q = pull + ((256 - pull) * finish >> 8);
            let position = |center: usize, from: i32, to: i32| {
                center as i32 + ((from * (256 - q) + to * q) * scale >> 8)
            };
            let px = position(w / 2, x, d.x as i32);
            let py = position(h / 2, y, d.y as i32);
            let size = if finish == 256 {
                3 * scale - 1
            } else {
                scale + ((scale * q) >> 8) + i32::from(q > 155 || wave > 64)
            };
            let color = if d.red && q > 130 {
                0xff5858
            } else if q > 130 || wave > 80 {
                0xe4faff
            } else if wave > -40 {
                0x65d8ff
            } else {
                0x387894
            };
            let (ox, oy, old) = a.previous[i];
            // 最後の一周は消去せず重なりで欠けた点を補う。
            if old != 0 && !a.settled {
                graphics::fill_pixels(
                    graphics::Rect::new(ox as usize, oy as usize, old as usize, old as usize),
                    0,
                );
            }
            graphics::fill_pixels(
                graphics::Rect::new(px as usize, py as usize, size as usize, size as usize),
                color,
            );
            a.previous[i] = (px as u16, py as u16, size as u8);
            a.next = i + 1;
            if a.next % 8 == 0 && crate::entropy::rdtsc().wrapping_sub(before) >= budget {
                break;
            }
        }
    });
    if a.next == COUNT {
        a.next = 0;
        a.painted = a.settled.then_some(now);
        a.settled = finish == 256;
    }
}
